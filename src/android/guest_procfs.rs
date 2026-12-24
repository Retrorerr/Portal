//! Writes the generated `/proc` stand-ins (see `core::guest_procfs`) and
//! the binds that put them over the paths Android denies.

mod readers;

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use jni::objects::JString;
use jni::JNIEnv;
use winit::platform::android::activity::AndroidApp;

use crate::core::drm_nodes;
use crate::core::guest_procfs::{
    self as procfs, CpuAccount, HostCpuAccount, IdleSample, ProcessSample, ThermalZoneKind,
};
use crate::core::runtime::BindMount;
use crate::core::steam_processes::SteamScan;

static ACCOUNT: Mutex<Option<CpuAccount>> = Mutex::new(None);
/// Device-wide per-CPU time from cpuidle; locked after ACCOUNT.
static HOST: Mutex<Option<HostCpuAccount>> = Mutex::new(None);
/// Steam detection from the latest pass, for the touch controls.
static STEAM: Mutex<Option<SteamScan>> = Mutex::new(None);
static NETWORK_ROUTES: Mutex<()> = Mutex::new(());
/// Active Android network interface name for `/proc/net/dev`.
static ACTIVE_INTERFACE: Mutex<String> = Mutex::new(String::new());
/// Whether Portal bound a generated `/proc/net/dev` in this session.
static HAS_NET_DEV: AtomicBool = AtomicBool::new(false);
/// The interfaces and counter owner last written to the fake
/// `/sys/class/net`; `None` while the real directory is used.
static SYS_NET: Mutex<Option<SysNetState>> = Mutex::new(None);

#[derive(Default)]
struct SysNetState {
    interfaces: Vec<procfs::SysNetInterface>,
    /// Interface currently credited with the device-wide counters.
    counted: String,
}
/// Discovered `/sys/class/thermal/thermal_zone*/temp` files for virtual hwmon.
static THERMAL_ZONES: Mutex<ThermalZones> = Mutex::new(ThermalZones::empty());
/// Previous `(monotonic_secs, cumulative_gpu_busy_ns)` sample for `gpu_busy_percent`.
static GPU_BUSY_SAMPLE: Mutex<Option<(f64, u64)>> = Mutex::new(None);

#[derive(Default)]
struct ThermalZones {
    cpu: Vec<PathBuf>,
    gpu: Vec<PathBuf>,
    has_cpu_hwmon: bool,
    has_gpu_hwmon: bool,
}

impl ThermalZones {
    const fn empty() -> Self {
        Self {
            cpu: Vec::new(),
            gpu: Vec::new(),
            has_cpu_hwmon: false,
            has_gpu_hwmon: false,
        }
    }
}

fn directory() -> PathBuf {
    Path::new(crate::core::config::APP_FILES_ROOT).join("fake-proc")
}

fn sys_directory() -> PathBuf {
    Path::new(crate::core::config::APP_FILES_ROOT).join("fake-sys")
}

/// Bind the guest route view and any other /proc files Android hides.
/// Called once per session launch.
pub fn session_binds() -> Vec<BindMount> {
    let dir = directory();
    if let Err(error) = fs::create_dir_all(&dir) {
        log::warn!("fake /proc directory could not be created: {error}");
        return Vec::new();
    }
    if let Ok(mut account) = ACCOUNT.lock() {
        *account = Some(CpuAccount::default());
    }
    if let Ok(mut host) = HOST.lock() {
        *host = None;
    }
    write(&dir, "cap_last_cap", procfs::CAP_LAST_CAP);
    // The guest has no kernel boot arguments. A readable empty command
    // line lets boot and mount probes distinguish that from an I/O error.
    write(&dir, "cmdline", "\n");
    write(&dir, "vmstat", procfs::VMSTAT);
    write(&dir, "filesystems", procfs::FILESYSTEMS);
    for (name, contents) in procfs::SYSCTLS {
        write(&dir, name, contents);
    }
    let (release, version) = uname();
    write(&dir, "version", &procfs::render_version(&release, &version));
    write(
        &dir,
        "osrelease",
        &procfs::render_sysctl_line(&release, "unknown"),
    );
    let mut binds: Vec<BindMount> = procfs::FILES
        .iter()
        .filter(|(_, guest)| fs::File::open(guest).is_err())
        .chain(
            procfs::ROUTE_FILES
                .iter()
                .filter(|(name, _)| dir.join(name).is_file()),
        )
        .map(|(name, guest)| BindMount::new(dir.join(name), *guest))
        .collect();

    let app = crate::android::utils::application_context::get_application_context().android_app;
    let hw = device_hardware_info(&app);

    if let Some(bind) = prepare_cpuinfo_bind(&dir, &hw) {
        binds.push(bind);
    }
    if let Some(bind) = prepare_net_dev_bind(&dir, &app) {
        binds.push(bind);
    }
    if let Some(bind) = prepare_sys_net_bind() {
        binds.push(bind);
    }
    // Keep native power supplies on devices that actually expose them.
    let supply = sys_directory().join("power_supply");
    if !native_power_supply() && fs::create_dir_all(&supply).is_ok() {
        binds.push(BindMount::new(supply, "/sys/class/power_supply"));
    }
    // DesktopBrightness.kt answers what the desktop writes here.
    let backlight = sys_directory().join("backlight");
    if backlight.join("portal/brightness").is_file() {
        binds.push(BindMount::new(backlight, "/sys/class/backlight"));
    }
    if let Some(bind) = prepare_hwmon_bind() {
        binds.push(bind);
    }
    if let Some(bind) = prepare_dmi_bind(&hw) {
        binds.push(bind);
    }
    if let Some(bind) = prepare_dev_block_bind() {
        binds.push(bind);
    }

    if let Ok(mut sample) = GPU_BUSY_SAMPLE.lock() {
        *sample = clock_secs(libc::CLOCK_MONOTONIC)
            .map(|now| (now, crate::android::anland::consumer::gpu_busy_total_ns()));
    }
    refresh(true);
    binds
}

fn active_interface() -> String {
    ACTIVE_INTERFACE
        .lock()
        .ok()
        .map(|iface| iface.clone())
        .filter(|iface| !iface.is_empty())
        .unwrap_or_else(|| "eth0".into())
}

#[derive(Debug, Clone, Default)]
struct DeviceHardwareInfo {
    soc_manufacturer: String,
    soc_model: String,
    hardware: String,
    manufacturer: String,
    model: String,
    display_id: String,
}

fn read_build_field(env: &mut JNIEnv, field: &str) -> String {
    let raw = env
        .get_static_field("android/os/Build", field, "Ljava/lang/String;")
        .and_then(|value| value.l());
    let Ok(obj) = raw else {
        let _ = env.exception_clear();
        return String::new();
    };
    if obj.is_null() {
        return String::new();
    }
    let jstr = JString::from(obj);
    let out = env
        .get_string(&jstr)
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let _ = env.exception_clear();
    out
}

fn device_hardware_info(android_app: &AndroidApp) -> DeviceHardwareInfo {
    static INFO: OnceLock<DeviceHardwareInfo> = OnceLock::new();
    INFO.get_or_init(|| {
        crate::android::utils::ndk::run_in_jvm(
            |env, _| DeviceHardwareInfo {
                soc_manufacturer: read_build_field(env, "SOC_MANUFACTURER"),
                soc_model: read_build_field(env, "SOC_MODEL"),
                hardware: read_build_field(env, "HARDWARE"),
                manufacturer: read_build_field(env, "MANUFACTURER"),
                model: read_build_field(env, "MODEL"),
                display_id: read_build_field(env, "DISPLAY"),
            },
            android_app.clone(),
        )
    })
    .clone()
}

fn prepare_cpuinfo_bind(dir: &Path, hw: &DeviceHardwareInfo) -> Option<BindMount> {
    let soc = procfs::format_soc_name(&hw.soc_manufacturer, &hw.soc_model, &hw.hardware)?;
    let host_cpuinfo = fs::read_to_string("/proc/cpuinfo").ok()?;
    let rendered = procfs::render_cpuinfo(&host_cpuinfo, &soc)?;
    write(dir, "cpuinfo", &rendered);
    Some(BindMount::new(dir.join("cpuinfo"), "/proc/cpuinfo"))
}

fn prepare_net_dev_bind(
    dir: &Path,
    app: &winit::platform::android::activity::AndroidApp,
) -> Option<BindMount> {
    HAS_NET_DEV.store(false, Ordering::Release);
    if fs::File::open("/proc/net/dev").is_ok() {
        return None;
    }
    let counters = crate::android::utils::ndk::network_traffic_counters(app)?;
    write(
        dir,
        "net_dev",
        &procfs::render_net_dev(&active_interface(), counters),
    );
    HAS_NET_DEV.store(true, Ordering::Release);
    Some(BindMount::new(dir.join("net_dev"), "/proc/net/dev"))
}

/// Interfaces as the guest's netlink view lists them. Apps may still use
/// the interface ioctls (tawcroot's RTM_GETLINK emulation is built on the
/// same ones); indices can be sparse, so probe past gaps.
fn probe_interfaces() -> Vec<procfs::SysNetInterface> {
    const SIOCGIFNAME: u32 = 0x8910;
    const SIOCGIFFLAGS: u32 = 0x8913;
    const SIOCGIFMTU: u32 = 0x8921;
    const SIOCGIFHWADDR: u32 = 0x8927;
    // struct ifreq: 16-byte name, then a 24-byte union.
    #[repr(C)]
    struct IfReq {
        name: [u8; 16],
        data: [u8; 24],
    }
    // SAFETY: plain socket creation; closed below.
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Vec::new();
    }
    let ioctl = |request: u32, req: &mut IfReq| -> bool {
        // SAFETY: `req` is a live ifreq-sized buffer for these requests.
        unsafe { libc::ioctl(fd, request as _, req as *mut IfReq) == 0 }
    };
    let mut out = Vec::new();
    let mut misses = 0;
    let mut index: u32 = 0;
    while misses < 32 && index < 4096 {
        index += 1;
        let mut req = IfReq {
            name: [0; 16],
            data: [0; 24],
        };
        req.data[..4].copy_from_slice(&(index as i32).to_ne_bytes());
        if !ioctl(SIOCGIFNAME, &mut req) {
            misses += 1;
            continue;
        }
        misses = 0;
        let len = req.name.iter().position(|&b| b == 0).unwrap_or(16);
        let Ok(name) = std::str::from_utf8(&req.name[..len]).map(str::to_owned) else {
            continue;
        };
        if !procfs::sys_net_name_ok(&name) {
            continue;
        }
        req.data = [0; 24];
        let flags = if ioctl(SIOCGIFFLAGS, &mut req) {
            u32::from(u16::from_ne_bytes([req.data[0], req.data[1]]))
        } else {
            0
        };
        req.data = [0; 24];
        let mtu = if ioctl(SIOCGIFMTU, &mut req) {
            i32::from_ne_bytes(req.data[..4].try_into().unwrap()).max(0) as u32
        } else {
            1500
        };
        req.data = [0; 24];
        let hw_type =
            ioctl(SIOCGIFHWADDR, &mut req).then(|| u16::from_ne_bytes([req.data[0], req.data[1]]));
        out.push(procfs::SysNetInterface {
            name,
            index,
            flags,
            mtu,
            hw_type,
        });
    }
    // SAFETY: `fd` is the socket opened above.
    unsafe { libc::close(fd) };
    out
}

fn sys_net_root() -> PathBuf {
    sys_directory().join("class-net")
}

/// Write `dir/name` only when its contents differ, so steady state costs a
/// read and readers never see a rename they don't need.
fn write_if_changed(dir: &Path, name: &str, contents: &str) {
    if fs::read_to_string(dir.join(name)).ok().as_deref() != Some(contents) {
        write(dir, name, contents);
    }
}

/// Rebuild the per-interface directories for `interfaces`, removing ones
/// that no longer exist.
fn sync_sys_net_interfaces(root: &Path, interfaces: &[procfs::SysNetInterface]) {
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !interfaces.iter().any(|iface| iface.name == name) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
    for iface in interfaces {
        let dir = root.join(&iface.name);
        let stats = dir.join("statistics");
        if let Err(error) = fs::create_dir_all(&stats) {
            log::debug!(
                "fake /sys/class/net/{} could not be created: {error}",
                iface.name
            );
            continue;
        }
        for (name, contents) in procfs::render_sys_net_attributes(iface) {
            write_if_changed(&dir, name, &contents);
        }
        for name in procfs::SYS_NET_STATISTICS {
            if !stats.join(name).is_file() {
                write(&stats, name, "0\n");
            }
        }
    }
}

fn write_sys_net_counters(root: &Path, interface: &str, counters: procfs::NetworkCounters) {
    let stats = root.join(interface).join("statistics");
    if !stats.is_dir() {
        return;
    }
    // In place, like net_dev: a rename per changed counter every refresh
    // would be idle I/O for files nobody may be reading.
    for name in procfs::SYS_NET_STATISTICS {
        let contents = procfs::render_sys_net_statistic(name, counters);
        let path = stats.join(name);
        if fs::read_to_string(&path).ok().as_deref() != Some(contents.as_str()) {
            rewrite_path(&path, &contents);
        }
    }
}

/// Android denies every path under `/sys/class/net`, so a lookup that
/// would find an interface (or ENOENT) fails with EACCES; btop treats that
/// as fatal and iproute2/psutil-style sysfs readers lose their counters.
/// Serve a Linux-shaped copy: one directory per interface the guest's
/// netlink view lists, counters as in `/proc/net/dev`.
fn prepare_sys_net_bind() -> Option<BindMount> {
    if let Ok(mut slot) = SYS_NET.lock() {
        *slot = None;
    }
    if fs::read_dir("/sys/class/net/lo").is_ok() {
        return None;
    }
    let interfaces = probe_interfaces();
    if interfaces.is_empty() {
        return None;
    }
    let root = sys_net_root();
    if let Err(error) = fs::create_dir_all(&root) {
        log::warn!("fake /sys/class/net could not be created: {error}");
        return None;
    }
    sync_sys_net_interfaces(&root, &interfaces);
    if let Ok(mut slot) = SYS_NET.lock() {
        *slot = Some(SysNetState {
            interfaces,
            counted: String::new(),
        });
    }
    Some(BindMount::new(root, "/sys/class/net"))
}

/// Follow interface changes (Wi-Fi to mobile data, tethering, VPN) and move
/// the device-wide counters to the active interface.
fn refresh_sys_net(counters: Option<procfs::NetworkCounters>) {
    let Ok(mut guard) = SYS_NET.lock() else {
        return;
    };
    let Some(state) = guard.as_mut() else {
        return;
    };
    let root = sys_net_root();
    let interfaces = probe_interfaces();
    if !interfaces.is_empty() && interfaces != state.interfaces {
        sync_sys_net_interfaces(&root, &interfaces);
        state.interfaces = interfaces;
    }
    // A readable /proc/net/dev has real per-interface counters.
    if let Ok(text) = fs::read_to_string("/proc/net/dev") {
        for (name, counters) in procfs::parse_net_dev(&text) {
            if procfs::sys_net_name_ok(&name) {
                write_sys_net_counters(&root, &name, counters);
            }
        }
        return;
    }
    let Some(counters) = counters else {
        return;
    };
    let active = procfs::net_dev_interface(&active_interface()).to_owned();
    if state.counted != active {
        if !state.counted.is_empty() {
            write_sys_net_counters(&root, &state.counted, procfs::NetworkCounters::default());
        }
        state.counted = active.clone();
    }
    write_sys_net_counters(&root, &active, counters);
}

fn ensure_symlink(target: &str, link: &Path) -> std::io::Result<()> {
    if fs::read_link(link).ok().as_deref() != Some(Path::new(target)) {
        let _ = fs::remove_file(link);
        symlink(target, link)?;
    }
    Ok(())
}

fn read_zone_temp(path: &Path) -> Option<i64> {
    fs::read_to_string(path).ok()?.trim().parse::<i64>().ok()
}

fn max_zone_temp(paths: &[PathBuf]) -> Option<i64> {
    let readings: Vec<i64> = paths
        .iter()
        .filter_map(|path| read_zone_temp(path))
        .collect();
    procfs::pick_max_temp_mdeg(&readings)
}

fn discover_thermal_zones() -> ThermalZones {
    let mut zones = ThermalZones::default();
    let Ok(entries) = fs::read_dir("/sys/class/thermal") else {
        return zones;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("thermal_zone") {
            continue;
        }
        let dir = entry.path();
        let Ok(zone_type) = fs::read_to_string(dir.join("type")) else {
            continue;
        };
        let temp_path = dir.join("temp");
        if read_zone_temp(&temp_path)
            .and_then(|v| procfs::pick_max_temp_mdeg(&[v]))
            .is_none()
        {
            continue;
        }
        match procfs::classify_thermal_zone(&zone_type) {
            Some(ThermalZoneKind::Cpu) => zones.cpu.push(temp_path),
            Some(ThermalZoneKind::Gpu) => zones.gpu.push(temp_path),
            Some(ThermalZoneKind::Battery) | None => {}
        }
    }
    zones
}

fn native_power_supply() -> bool {
    static NATIVE: OnceLock<bool> = OnceLock::new();
    *NATIVE.get_or_init(|| {
        fs::read_dir("/sys/class/power_supply").is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                let path = entry.path();
                fs::read_to_string(path.join("type")).is_ok_and(|kind| kind.trim() == "Battery")
                    && File::open(path.join("capacity")).is_ok()
            })
        })
    })
}

/// Only touch Portal-generated attributes. Never write to real sysfs.
fn update_attribute(dir: &Path, name: &str, value: Option<String>) {
    let path = dir.join(name);
    if let Some(value) = value {
        let line = format!("{}\n", value.trim_end());
        if fs::read_to_string(path).as_deref().ok() != Some(line.as_str()) {
            write(dir, name, &line);
        }
    } else {
        let _ = fs::remove_file(path);
    }
}

pub fn sync_power_supply(reading: &crate::core::battery::BatteryReading) {
    // hwmon uses millidegrees and millivolts, unlike power_supply.
    let sensor = sys_directory().join("hwmon/hwmon2");
    if fs::create_dir_all(&sensor).is_ok() {
        update_attribute(&sensor, "name", Some("battery".into()));
        update_attribute(
            &sensor,
            "temp1_input",
            reading
                .temperature_celsius
                .map(|v| format!("{:.0}", v * 1000.0)),
        );
        update_attribute(
            &sensor,
            "in0_input",
            reading.voltage.map(|v| format!("{:.0}", v * 1000.0)),
        );
    }
    if native_power_supply() {
        return;
    }
    let root = sys_directory().join("power_supply");
    let battery = root.join("BAT0");
    let charger = root.join("AC");
    if fs::create_dir_all(&battery).is_err() || fs::create_dir_all(&charger).is_err() {
        return;
    }
    for (name, value) in reading.supply_files() {
        update_attribute(&battery, name, value);
    }
    let kind = match reading.source {
        Some("usb") => "USB",
        Some("wireless") => "Wireless",
        _ => "Mains",
    };
    let online = u8::from(reading.source.is_some());
    update_attribute(&charger, "type", Some(kind.into()));
    update_attribute(&charger, "online", Some(online.to_string()));
    update_attribute(
        &charger,
        "uevent",
        Some(format!(
            "POWER_SUPPLY_NAME=AC\nPOWER_SUPPLY_TYPE={kind}\nPOWER_SUPPLY_ONLINE={online}"
        )),
    );
}

fn prepare_hwmon_bind() -> Option<BindMount> {
    if fs::read_dir("/sys/class/hwmon").is_ok() {
        if let Ok(mut slot) = THERMAL_ZONES.lock() {
            *slot = ThermalZones::default();
        }
        return None;
    }
    let mut zones = discover_thermal_zones();
    let hwmon_root = sys_directory().join("hwmon");
    if let Err(error) = fs::create_dir_all(&hwmon_root) {
        log::warn!("fake /sys/class/hwmon could not be created: {error}");
        return None;
    }

    let hwmon0 = hwmon_root.join("hwmon0");
    if let Some(temp) = max_zone_temp(&zones.cpu) {
        if fs::create_dir_all(&hwmon0).is_ok() {
            write(&hwmon0, "name", "coretemp\n");
            write(&hwmon0, "temp1_label", "Package id 0\n");
            rewrite_path(&hwmon0.join("temp1_input"), &format!("{temp}\n"));
            zones.has_cpu_hwmon = true;
        }
    } else {
        let _ = fs::remove_dir_all(&hwmon0);
    }

    let hwmon1 = hwmon_root.join("hwmon1");
    if let Some(temp) = max_zone_temp(&zones.gpu) {
        let pci_dir = hwmon_root.join(".pci");
        let pci_bus = pci_dir.join("pci");
        let pci_dev = pci_dir.join("0000:00:00.0");
        if fs::create_dir_all(&pci_bus).is_ok()
            && fs::create_dir_all(&pci_dev).is_ok()
            && fs::create_dir_all(&hwmon1).is_ok()
            && ensure_symlink("/sys/class/hwmon/.pci/pci", &pci_dev.join("subsystem")).is_ok()
            && ensure_symlink("/sys/class/hwmon/.pci/0000:00:00.0", &hwmon1.join("device")).is_ok()
        {
            let name = if crate::android::anland::kgsl_available() {
                "adreno\n"
            } else {
                "gpu\n"
            };
            write(&hwmon1, "name", name);
            write(&hwmon1, "temp1_label", "edge\n");
            rewrite_path(&hwmon1.join("temp1_input"), &format!("{temp}\n"));
            zones.has_gpu_hwmon = true;
        }
    } else {
        let _ = fs::remove_dir_all(&hwmon1);
    }

    // BatteryManager can supply temperature even with no readable thermal zones.
    if let Ok(mut slot) = THERMAL_ZONES.lock() {
        *slot = zones;
    }
    Some(BindMount::new(hwmon_root, "/sys/class/hwmon"))
}

fn prepare_dmi_bind(hw: &DeviceHardwareInfo) -> Option<BindMount> {
    if fs::read_dir("/sys/class/dmi/id").is_ok() {
        return None;
    }
    let dmi_dir = sys_directory().join("dmi/id");
    if fs::create_dir_all(&dmi_dir).is_err() {
        return None;
    }
    let mut wrote = false;
    for (file, value) in [
        ("sys_vendor", hw.manufacturer.trim()),
        ("product_name", hw.model.trim()),
        ("bios_version", hw.display_id.trim()),
        // A convertible: a screen that keyboards come and go from.
        ("chassis_type", "31"),
        // systemd and udev take a directory for a device by this file.
        ("uevent", "MODALIAS=dmi:portal"),
    ] {
        if !value.is_empty() && !value.eq_ignore_ascii_case("unknown") {
            write(&dmi_dir, file, &format!("{value}\n"));
            wrote = true;
        }
    }
    wrote.then(|| BindMount::new(dmi_dir, "/sys/class/dmi/id"))
}

fn prepare_dev_block_bind() -> Option<BindMount> {
    use std::os::unix::fs::MetadataExt;
    if fs::read_dir("/sys/dev/block").is_ok() {
        return None;
    }
    let meta = fs::metadata(crate::core::config::APP_FILES_ROOT).ok()?;
    let (maj, min) = drm_nodes::dev_major_minor(meta.dev());
    let mountinfo = fs::read_to_string("/proc/self/mountinfo").ok()?;
    procfs::parse_mount_block_dev_for_dev(&mountinfo, maj, min)?;
    let block_dir = sys_directory().join("dev-block");
    let disk_dir = block_dir.join(".disk/sda");
    fs::create_dir_all(&disk_dir).ok()?;
    let link_name = format!("{maj}:{min}");
    if let Ok(entries) = fs::read_dir(&block_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if s != ".disk" && s != link_name {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    ensure_symlink("/sys/dev/block/.disk/sda", &block_dir.join(&link_name)).ok()?;
    Some(BindMount::new(block_dir, "/sys/dev/block"))
}

/// Android uses per-network routing tables. Expose the active network's
/// routes in Linux's legacy format for callers such as Wine's IP Helper.
pub fn sync_network_routes(routes: &[procfs::NetworkRoute]) {
    let Ok(_guard) = NETWORK_ROUTES.lock() else {
        return;
    };
    if let Some(iface) = routes
        .iter()
        .map(|r| r.interface.trim())
        .find(|iface| !iface.is_empty() && *iface != "lo")
    {
        if let Ok(mut slot) = ACTIVE_INTERFACE.lock() {
            *slot = iface.to_owned();
        }
    }
    let dir = directory();
    if let Err(error) = fs::create_dir_all(&dir) {
        log::warn!("guest routes directory could not be created: {error}");
        return;
    }
    let (v4, v6) = procfs::render_network_routes(routes);
    for ((name, _), contents) in procfs::ROUTE_FILES.into_iter().zip([v4, v6]) {
        if !fs::read_to_string(dir.join(name)).is_ok_and(|current| current == contents) {
            write(&dir, name, &contents);
        }
    }
}

/// Tells whether something in the guest read the CPU files in the last
/// seconds, so that keeping them live is worth the walks.
pub struct CpuReaders {
    enabled: bool,
    readers: Option<readers::Readers>,
}

impl Default for CpuReaders {
    fn default() -> Self {
        Self {
            enabled: crate::android::anland::consumer::tuning_value("watch_cpu") != Some(0),
            readers: None,
        }
    }
}

impl CpuReaders {
    /// True as well when that can't be told.
    pub fn active(&mut self) -> bool {
        if !self.enabled {
            return true;
        }
        // Session setup creates the files after this thread starts.
        if self.readers.is_none() {
            match readers::Readers::watch(&directory()) {
                Ok(watch) => self.readers = Some(watch),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
                Err(_) => {}
            }
        }
        match self
            .readers
            .as_mut()
            .map(|watch| watch.active(std::time::Instant::now()))
        {
            Some(Ok(active)) => active,
            _ => {
                self.enabled = false;
                self.readers = None;
                true
            }
        }
    }

    /// Becomes readable with the next read of the files.
    pub fn descriptor(&self) -> Option<std::os::fd::RawFd> {
        self.readers.as_ref().map(readers::Readers::descriptor)
    }
}

/// Rewrite the live files (uptime, CPU time, load) and the Steam scan in
/// one pass over Portal's own processes in `/proc`. Listing `/proc` is the
/// expensive part (the kernel walks every task on the device), so the Steam
/// detection shares this walk instead of making its own.
pub fn refresh(sample_threads: bool) {
    let Some(uptime) = clock_secs(libc::CLOCK_BOOTTIME) else {
        return;
    };
    let (samples, threads, steam) = {
        let _trace = crate::android::anland::trace::section(c"portal.sampleProcesses");
        sample_processes(sample_threads)
    };
    if let Ok(mut slot) = STEAM.lock() {
        *slot = Some(steam);
    }
    #[cfg(target_arch = "aarch64")]
    crate::android::utils::hibernate::note_use(
        samples
            .iter()
            .map(|sample| (sample.pid as i32, sample.cpu_ticks)),
    );
    let last_pid = samples.iter().map(|sample| sample.pid).max().unwrap_or(1);
    let Ok(mut guard) = ACCOUNT.lock() else {
        return;
    };
    let account = guard.get_or_insert_with(CpuAccount::default);
    account.update(uptime, &samples);
    let per_cpu = sample_threads.then(|| {
        account.update_threads(&threads);
        account.cpu_secs(clock_ticks())
    });
    crate::android::anland::trace::counter(c"portal.threadsSampled", threads.len() as i64);
    write_cpu(account, per_cpu.as_deref());
    rewrite("loadavg", &procfs::render_loadavg(account, last_pid));
    drop(guard);
    // Always when something reads these files, every other pass otherwise.
    if sample_threads {
        refresh_network();
        refresh_hwmon();
        refresh_gpu_busy();
    }
}

fn refresh_network() {
    let net_dev = HAS_NET_DEV.load(Ordering::Acquire);
    let sys_net = SYS_NET.lock().is_ok_and(|slot| slot.is_some());
    if !net_dev && !sys_net {
        return;
    }
    let app = crate::android::utils::application_context::get_application_context().android_app;
    let counters = crate::android::utils::ndk::network_traffic_counters(&app);
    if let (true, Some(counters)) = (net_dev, counters) {
        rewrite(
            "net_dev",
            &procfs::render_net_dev(&active_interface(), counters),
        );
    }
    if sys_net {
        refresh_sys_net(counters);
    }
}

fn refresh_hwmon() {
    let Ok(zones) = THERMAL_ZONES.lock() else {
        return;
    };
    let hwmon_root = sys_directory().join("hwmon");
    if zones.has_cpu_hwmon {
        if let Some(temp) = max_zone_temp(&zones.cpu) {
            rewrite_path(&hwmon_root.join("hwmon0/temp1_input"), &format!("{temp}\n"));
        }
    }
    if zones.has_gpu_hwmon {
        if let Some(temp) = max_zone_temp(&zones.gpu) {
            rewrite_path(&hwmon_root.join("hwmon1/temp1_input"), &format!("{temp}\n"));
        }
    }
}

fn refresh_gpu_busy() {
    let path = drm_nodes::gpu_busy_percent_path(
        &Path::new(crate::core::config::APP_FILES_ROOT).join("fake-drm"),
    );
    if !path.is_file() {
        return;
    }
    let Some(now) = clock_secs(libc::CLOCK_MONOTONIC) else {
        return;
    };
    let total_ns = crate::android::anland::consumer::gpu_busy_total_ns();
    let Ok(mut slot) = GPU_BUSY_SAMPLE.lock() else {
        return;
    };
    let percent = match slot.replace((now, total_ns)) {
        Some((prev_secs, prev_ns)) if now > prev_secs => {
            let elapsed_ns = ((now - prev_secs) * 1e9) as u64;
            procfs::gpu_busy_percent(total_ns.saturating_sub(prev_ns), elapsed_ns)
        }
        _ => 0,
    };
    rewrite_path(&path, &format!("{percent}\n"));
}

/// Rewrite `/proc/stat` and `/proc/uptime` from fresh cpuidle readings
/// between the walks: htop samples every 1.5 s and draws an interval with
/// no time in it as empty meters.
pub fn refresh_cpu() {
    if let Ok(mut guard) = ACCOUNT.lock() {
        write_cpu(guard.get_or_insert_with(CpuAccount::default), None);
    }
}

fn write_cpu(account: &CpuAccount, guest_cpu_secs: Option<&[f64]>) {
    let (Some(uptime), Some(now), Ok(mut host)) = (
        clock_secs(libc::CLOCK_BOOTTIME),
        clock_secs(libc::CLOCK_MONOTONIC),
        HOST.lock(),
    ) else {
        return;
    };
    let host = host.get_or_insert_with(HostCpuAccount::default);
    let idle = {
        let _trace = crate::android::anland::trace::section(c"portal.sampleIdle");
        sample_idle()
    };
    host.update(now, &idle);
    if let Some(guest) = guest_cpu_secs {
        host.presume(now, guest);
    }
    let cpus = std::thread::available_parallelism().map_or(1, |count| count.get());
    let ticks = clock_ticks();
    let wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64());
    let boot_time = (wall - uptime).max(0.0) as u64;
    rewrite(
        "uptime",
        &procfs::render_uptime(uptime, cpus, account, host, ticks),
    );
    rewrite(
        "stat",
        &procfs::render_stat(uptime, cpus, boot_time, account, host, ticks),
    );
}

/// cpuidle totals of the online CPUs; none where the kernel has no cpuidle
/// driver or the sandbox hides it, and `/proc/stat` falls back.
fn sample_idle() -> Vec<IdleSample> {
    const CPU: &str = "/sys/devices/system/cpu";
    let read = |path: PathBuf| fs::read_to_string(path).ok()?.trim().parse::<u64>().ok();
    let online = fs::read_to_string(format!("{CPU}/online")).unwrap_or_default();
    let sample = |cpu| {
        let (mut sample, mut states) = (
            IdleSample {
                cpu,
                idle_us: 0,
                entries: 0,
            },
            0,
        );
        for state in fs::read_dir(format!("{CPU}/cpu{cpu}/cpuidle"))
            .ok()?
            .flatten()
        {
            if state.file_name().to_string_lossy().starts_with("state") {
                sample.idle_us += read(state.path().join("time"))?;
                sample.entries += read(state.path().join("usage"))?;
                states += 1;
            }
        }
        (states > 0).then_some(sample)
    };
    procfs::parse_cpu_list(&online)
        .into_iter()
        .filter_map(sample)
        .collect()
}

/// Update a live file in place: procps (`top`, `vmstat`) opens `/proc/stat`
/// once and rewinds it for each sample, so a file replaced by rename would
/// leave it reading the first sample forever.
fn rewrite(name: &str, contents: &str) {
    rewrite_path(&directory().join(name), contents);
}

fn rewrite_path(path: &Path, contents: &str) {
    use std::os::unix::fs::FileExt;
    let result = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .and_then(|file| {
            file.write_all_at(contents.as_bytes(), 0)?;
            file.set_len(contents.len() as u64)
        });
    if let Err(error) = result {
        log::debug!(
            "fake proc/sys file {} could not be updated: {error}",
            path.display()
        );
    }
}

fn write(dir: &Path, name: &str, contents: &str) {
    // Replace by rename so a reader never sees a half-written file.
    let path = dir.join(name);
    let temporary = dir.join(format!(".{name}.tmp"));
    if let Err(error) = fs::write(&temporary, contents).and_then(|()| fs::rename(&temporary, &path))
    {
        log::debug!("fake /proc/{name} could not be written: {error}");
    }
}

/// Portal's processes, their threads, and the Steam scan.
fn sample_processes(sample_threads: bool) -> (Vec<ProcessSample>, Vec<ProcessSample>, SteamScan) {
    let (mut samples, mut threads) = (Vec::new(), Vec::new());
    let mut steam = SteamScan::default();
    let Ok(entries) = fs::read_dir("/proc") else {
        return (samples, threads, steam);
    };
    let mut path = String::with_capacity(32);
    let mut text = String::with_capacity(512);
    let mut cmdline = Vec::with_capacity(4096);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str() else { continue };
        let Ok(number) = pid.parse::<u32>() else {
            continue;
        };
        path.clear();
        path.push_str("/proc/");
        path.push_str(pid);
        let base = path.len();
        path.push_str("/stat");
        text.clear();
        // Processes exit mid-walk; a failed read is just a gone process.
        if File::open(&path)
            .and_then(|mut file| file.read_to_string(&mut text))
            .is_err()
        {
            continue;
        }
        if let Some(sample) = procfs::parse_process_stat(number, &text) {
            samples.push(sample);
        }
        path.truncate(base);
        if sample_threads {
            path.push_str("/task/");
            let task_base = path.len();
            for task in fs::read_dir(&path).into_iter().flatten().flatten() {
                let name = task.file_name();
                let Some(id) = name.to_str() else { continue };
                let Ok(tid) = id.parse() else { continue };
                path.truncate(task_base);
                path.push_str(id);
                path.push_str("/stat");
                text.clear();
                if File::open(&path)
                    .and_then(|mut file| file.read_to_string(&mut text))
                    .is_ok()
                {
                    threads.extend(procfs::parse_process_stat(tid, &text));
                }
            }
            path.truncate(base);
        }
        path.push_str("/cmdline");
        cmdline.clear();
        if File::open(&path)
            .and_then(|mut file| file.read_to_end(&mut cmdline))
            .is_ok()
        {
            steam.add(&cmdline);
        }
    }
    (samples, threads, steam)
}

/// What the latest pass found; nothing while no session runs.
pub fn steam() -> SteamScan {
    STEAM
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .unwrap_or_default()
}

/// Forget the last pass when the session that fed it ends.
pub fn forget_steam() {
    if let Ok(mut slot) = STEAM.lock() {
        *slot = None;
    }
}

fn clock_secs(clock: libc::clockid_t) -> Option<f64> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    (unsafe { libc::clock_gettime(clock, &mut now) } == 0)
        .then(|| now.tv_sec as f64 + now.tv_nsec as f64 / 1e9)
}

fn clock_ticks() -> u64 {
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks > 0 {
        ticks as u64
    } else {
        100
    }
}

fn uname() -> (String, String) {
    let mut name: libc::utsname = unsafe { std::mem::zeroed() };
    if unsafe { libc::uname(&mut name) } != 0 {
        return ("unknown".into(), "#1 SMP".into());
    }
    let field = |raw: &[libc::c_char]| {
        let bytes: Vec<u8> = raw
            .iter()
            .take_while(|byte| **byte != 0)
            .map(|byte| byte.to_ne_bytes()[0])
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    (field(&name.release), field(&name.version))
}
