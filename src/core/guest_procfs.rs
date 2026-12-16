//! Stand-ins for the `/proc` files Android's app sandbox denies.
//!
//! SELinux keeps apps from reading `/proc/stat`, `/proc/uptime`,
//! `/proc/loadavg`, `/proc/vmstat`, `/proc/version` and several
//! `/proc/sys` limits. Ordinary Linux tools need them: `ps aux`
//! printed only a header and "Unable to get system boot time", `uptime`,
//! `htop`, Python's psutil and Plasma's System Monitor failed or showed
//! nothing; bubblewrap (Flatpak, Discover) stopped at "Can't read
//! /proc/sys/kernel/overflowuid". Portal binds generated files over those paths. Uptime and boot
//! time are exact. CPU time is the device's per-CPU time from the cpuidle
//! counters apps may read (`HostCpuAccount`), or else what Portal's own
//! processes used; the load average follows their runnable count.
//!
//! This module only renders the files and keeps the counters monotonic;
//! the Android side samples cpuidle and `/proc` and writes them.

use std::collections::HashMap;
use std::fmt::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Files Portal generates, relative to its fake-proc directory, with the
/// guest path each is bound over.
pub const FILES: [(&str, &str); 15] = [
    ("cmdline", "/proc/cmdline"),
    ("stat", "/proc/stat"),
    ("filesystems", "/proc/filesystems"),
    ("uptime", "/proc/uptime"),
    ("loadavg", "/proc/loadavg"),
    ("vmstat", "/proc/vmstat"),
    ("version", "/proc/version"),
    ("osrelease", "/proc/sys/kernel/osrelease"),
    ("hostname", "/proc/sys/kernel/hostname"),
    ("cap_last_cap", "/proc/sys/kernel/cap_last_cap"),
    ("overflowuid", "/proc/sys/kernel/overflowuid"),
    ("overflowgid", "/proc/sys/kernel/overflowgid"),
    ("ngroups_max", "/proc/sys/kernel/ngroups_max"),
    ("pid_max", "/proc/sys/kernel/pid_max"),
    ("max_user_namespaces", "/proc/sys/user/max_user_namespaces"),
];

/// `/proc/filesystems` as a distribution kernel lists it. Android denies
/// the real file, which libmount (`mount -t auto`), btop's physical-disk
/// filter and libselinux read. selinuxfs is not listed: the guest has no
/// SELinux policy of its own.
pub const FILESYSTEMS: &str = "nodev\tsysfs\n\
nodev\ttmpfs\n\
nodev\tbdev\n\
nodev\tproc\n\
nodev\tcgroup\n\
nodev\tcgroup2\n\
nodev\tcpuset\n\
nodev\tdevtmpfs\n\
nodev\tconfigfs\n\
nodev\tdebugfs\n\
nodev\ttracefs\n\
nodev\tsecurityfs\n\
nodev\tsockfs\n\
nodev\tbpf\n\
nodev\tpipefs\n\
nodev\tramfs\n\
nodev\thugetlbfs\n\
nodev\tdevpts\n\
\text3\n\
\text2\n\
\text4\n\
\tsquashfs\n\
\tvfat\n\
\tf2fs\n\
\terofs\n\
nodev\tfuse\n\
\tfuseblk\n\
nodev\tfusectl\n\
nodev\toverlay\n\
\texfat\n\
\tbtrfs\n\
\txfs\n\
\tiso9660\n\
nodev\tmqueue\n\
nodev\tpstore\n\
nodev\tautofs\n\
nodev\tbinfmt_misc\n";

/// Marks the `/etc/fstab` line Portal keeps for the root filesystem.
pub const FSTAB_ROOT_MARKER: &str = "# Portal: root filesystem (kept in sync with the device)";

/// `/etc/fstab` with a root entry like an installed system's. Disk tools
/// (btop, findmnt --fstab, GNOME Disks) start from fstab, and the images
/// ship an empty one. A line the user wrote for `/` wins: Portal's own
/// line is then removed. `None` when nothing changes.
pub fn render_fstab_root(existing: &str, source: &str, fstype: &str) -> Option<String> {
    let mut kept: Vec<&str> = Vec::new();
    let mut managed = false;
    let mut lines = existing.lines();
    while let Some(line) = lines.next() {
        if line.trim() == FSTAB_ROOT_MARKER {
            lines.next();
            managed = true;
            continue;
        }
        kept.push(line);
    }
    let user_root = kept.iter().any(|line| {
        let line = line.trim();
        !line.starts_with('#') && line.split_whitespace().nth(1) == Some("/")
    });
    if user_root && !managed {
        return None;
    }
    let mut out = kept.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    let valid = |s: &str| !s.is_empty() && !s.chars().any(|c| c.is_whitespace() || c == '#');
    if !user_root && valid(source) && valid(fstype) {
        out.push_str(FSTAB_ROOT_MARKER);
        out.push('\n');
        out.push_str(&format!("{source} / {fstype} rw,relatime 0 0\n"));
    }
    (out != existing).then_some(out)
}

pub const ROUTE_FILES: [(&str, &str); 2] = [
    ("route", "/proc/net/route"),
    ("ipv6_route", "/proc/net/ipv6_route"),
];

/// A unicast route from Android's active network.
pub struct NetworkRoute {
    pub interface: String,
    pub destination: IpAddr,
    pub prefix: u8,
    pub gateway: Option<IpAddr>,
}

/// Linux's legacy route files use little-endian hex for IPv4 addresses
/// and network-order hex for IPv6 addresses.
pub fn render_network_routes(routes: &[NetworkRoute]) -> (String, String) {
    let mut v4 = String::from(
        "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n",
    );
    let mut v6 = String::new();
    for route in routes {
        let iface = &route.interface;
        if iface.is_empty() || iface.chars().any(char::is_whitespace) {
            continue;
        }
        let gateway = route.gateway.filter(|address| !address.is_unspecified());
        let flags = if gateway.is_some() { 3 } else { 1 }; // RTF_UP | RTF_GATEWAY
        match (route.destination, gateway) {
            (IpAddr::V4(dst), gateway) if route.prefix <= 32 => {
                let gateway = match gateway {
                    Some(IpAddr::V4(address)) => address,
                    None => Ipv4Addr::UNSPECIFIED,
                    _ => continue,
                };
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(route.prefix))
                    .unwrap_or(0);
                let dst = u32::from_le_bytes(dst.octets());
                let gateway = u32::from_le_bytes(gateway.octets());
                let mask = u32::from_le_bytes(mask.to_be_bytes());
                let _ = writeln!(
                    v4,
                    "{iface}\t{dst:08X}\t{gateway:08X}\t{flags:04X}\t0\t0\t0\t{mask:08X}\t0\t0\t0"
                );
            }
            (IpAddr::V6(dst), gateway) if route.prefix <= 128 => {
                let gateway = match gateway {
                    Some(IpAddr::V6(address)) => address,
                    None => Ipv6Addr::UNSPECIFIED,
                    _ => continue,
                };
                let dst = u128::from_be_bytes(dst.octets());
                let gateway = u128::from_be_bytes(gateway.octets());
                let prefix = route.prefix;
                let _ = writeln!(
                    v6,
                    "{dst:032x} {prefix:02x} {zero:032x} 00 {gateway:032x} 00000000 00000000 00000000 {flags:08x} {iface}",
                    zero = 0,
                );
            }
            _ => {}
        }
    }
    (v4, v6)
}

/// Fixed `/proc/sys` limits, with the values of a stock arm64 kernel.
pub const SYSCTLS: [(&str, &str); 5] = [
    ("overflowuid", "65534\n"),
    ("overflowgid", "65534\n"),
    ("ngroups_max", "65536\n"),
    ("pid_max", "4194304\n"),
    ("max_user_namespaces", "15000\n"),
];

/// Highest capability on Android's 5.x/6.x kernels (CAP_CHECKPOINT_RESTORE).
pub const CAP_LAST_CAP: &str = "40\n";

/// The counters `/proc/vmstat` readers (psutil's swap stats, `vmstat`) need.
pub const VMSTAT: &str = "pgpgin 0\npgpgout 0\npswpin 0\npswpout 0\npgfault 0\npgmajfault 0\n";

/// One process's CPU time, as read from `/proc/<pid>/stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessSample {
    pub pid: u32,
    /// Start time in clock ticks since boot; tells a reused pid apart.
    pub start: u64,
    /// utime + stime in clock ticks.
    pub cpu_ticks: u64,
    pub runnable: bool,
    /// The CPU it last ran on.
    pub processor: Option<usize>,
}

/// Parse the fields Portal needs from a `/proc/<pid>/stat` line.
pub fn parse_process_stat(pid: u32, line: &str) -> Option<ProcessSample> {
    // The command name may contain spaces and parentheses; fields resume
    // after the last ')'.
    let rest = &line[line.rfind(')')? + 1..];
    // /proc fields after the command are ASCII. Stop at processor (39)
    // without allocating a vector for each process and each thread.
    let mut fields = rest.split_ascii_whitespace();
    let runnable = fields.next()? == "R"; // 3
    let utime: u64 = fields.nth(10)?.parse().ok()?; // 14
    let stime: u64 = fields.next()?.parse().ok()?; // 15
    let start: u64 = fields.nth(6)?.parse().ok()?; // 22
    Some(ProcessSample {
        pid,
        start,
        cpu_ticks: utime + stime,
        runnable,
        processor: fields.nth(16).and_then(|field| field.parse().ok()), // 39
    })
}

/// Monotonic CPU and load counters built from successive process samples.
#[derive(Debug, Default)]
pub struct CpuAccount {
    seen: HashMap<(u32, u64), u64>,
    threads: HashMap<(u32, u64), u64>,
    /// Guest thread time by the CPU each thread was last seen on.
    cpu_ticks: Vec<u64>,
    busy_ticks: u64,
    load: [f64; 3],
    runnable: usize,
    processes: usize,
    sampled_at: Option<f64>,
}

impl CpuAccount {
    /// Fold in a sample of every visible process taken at `uptime_secs`.
    /// A process's time counts once; exited processes keep what they used.
    pub fn update(&mut self, uptime_secs: f64, samples: &[ProcessSample]) {
        let mut next = HashMap::with_capacity(samples.len());
        for sample in samples {
            let key = (sample.pid, sample.start);
            let previous = self.seen.get(&key).copied().unwrap_or(0);
            self.busy_ticks += sample.cpu_ticks.saturating_sub(previous);
            next.insert(key, sample.cpu_ticks.max(previous));
        }
        self.seen = next;
        self.processes = samples.len();
        self.runnable = samples.iter().filter(|sample| sample.runnable).count();
        let runnable = self.runnable as f64;
        match self.sampled_at {
            Some(previous) if uptime_secs > previous => {
                let elapsed = uptime_secs - previous;
                for (load, period) in self.load.iter_mut().zip([60.0, 300.0, 900.0]) {
                    let decay = (-elapsed / period).exp();
                    *load = *load * decay + runnable * (1.0 - decay);
                }
            }
            Some(_) => {}
            None => self.load = [runnable; 3],
        }
        self.sampled_at = Some(uptime_secs);
    }

    pub fn busy_ticks(&self) -> u64 {
        self.busy_ticks
    }

    /// Fold in every visible thread (`/proc/<pid>/task/<tid>/stat`),
    /// crediting the time each used since its last sample to the CPU it is
    /// on now: exact for a thread that stays put, as a busy one mostly does.
    pub fn update_threads(&mut self, threads: &[ProcessSample]) {
        let mut next = HashMap::with_capacity(threads.len());
        for thread in threads {
            let previous = self.threads.get(&(thread.pid, thread.start)).copied();
            next.insert(
                (thread.pid, thread.start),
                thread.cpu_ticks.max(previous.unwrap_or(0)),
            );
            if let (Some(previous), Some(cpu @ ..1024)) = (previous, thread.processor) {
                if self.cpu_ticks.len() <= cpu {
                    self.cpu_ticks.resize(cpu + 1, 0);
                }
                self.cpu_ticks[cpu] += thread.cpu_ticks.saturating_sub(previous);
            }
        }
        self.threads = next;
    }

    /// Guest CPU seconds credited to each CPU so far.
    pub fn cpu_secs(&self, ticks_per_sec: u64) -> Vec<f64> {
        self.cpu_ticks
            .iter()
            .map(|ticks| *ticks as f64 / ticks_per_sec.max(1) as f64)
            .collect()
    }
}

/// CPUs named by a sysfs CPU list such as `0-3,6\n`.
pub fn parse_cpu_list(text: &str) -> Vec<usize> {
    let mut cpus = Vec::new();
    for part in text.trim().split(',').filter(|part| !part.is_empty()) {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        if let (Ok(first), Ok(last)) = (first.parse::<usize>(), last.parse::<usize>()) {
            cpus.extend((first..=last).take_while(|cpu| *cpu < 1024));
        }
    }
    cpus
}

/// One online CPU's cpuidle totals, which Android leaves readable to apps:
/// residency (µs) and entries summed over `cpuN/cpuidle/state*/{time,usage}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleSample {
    pub cpu: usize,
    pub idle_us: u64,
    pub entries: u64,
}

/// Bounds the busy time a core's guesses may owe or be owed.
const OWED_CAP_SECS: f64 = 4.0;

#[derive(Debug, Clone, Copy, Default)]
struct Core {
    seen: bool,
    online: bool,
    was_online: bool,
    idle_us: u64,
    entries: u64,
    /// When the residency was last complete (an idle exit seen).
    resolved_at: f64,
    last_pass: f64,
    busy: f64,
    idle: f64,
    /// Busy time guessed since `resolved_at`.
    guessed: f64,
    /// Measured minus emitted busy time, paid back in later passes.
    owed: f64,
    /// Busy share of the last settled span.
    ratio: f64,
    /// Busy share judged from guest threads during a silence.
    judged: Option<f64>,
}

impl Core {
    /// Start a new span at `now`.
    fn restart(&mut self, now: f64, sample: &IdleSample) {
        self.idle_us = sample.idle_us;
        self.entries = sample.entries;
        self.resolved_at = now;
        self.last_pass = now;
        self.guessed = 0.0;
        self.judged = None;
    }
}

/// Per-CPU busy and idle time for the whole device, from cpuidle.
///
/// The kernel credits an idle period only when the CPU leaves it, so a CPU
/// with no idle exit since the last pass was either asleep (big cores sleep
/// for tens of seconds) or busy throughout. Such a silence is split by the
/// core's last busy share, then by the guest thread time on that CPU
/// (`presume`); the next exit shows what the guesses got wrong, and later
/// passes pay it back. The counters only grow, and each core's busy and
/// idle add up to the time elapsed, as the kernel's do.
#[derive(Debug, Default)]
pub struct HostCpuAccount {
    cores: Vec<Core>,
    presumed_at: Option<(f64, Vec<f64>)>,
}

impl HostCpuAccount {
    /// Fold in the online CPUs' totals read at `now` (CLOCK_MONOTONIC
    /// seconds; cpuidle residency excludes suspend like that clock does).
    pub fn update(&mut self, now: f64, samples: &[IdleSample]) {
        for core in &mut self.cores {
            core.was_online = core.online;
            core.online = false;
        }
        for sample in samples {
            if self.cores.len() <= sample.cpu {
                self.cores.resize(sample.cpu + 1, Core::default());
            }
            let core = &mut self.cores[sample.cpu];
            core.online = true;
            if !core.seen {
                // Since-boot baseline: whatever was not idle was busy.
                core.seen = true;
                core.idle = (sample.idle_us as f64 / 1e6).min(now.max(0.0));
                core.busy = now - core.idle;
                core.restart(now, sample);
                continue;
            }
            // No residency accrues while offline, and a counter that went
            // back cannot be compared: start over without counting the gap.
            if !core.was_online
                || now < core.last_pass
                || sample.idle_us < core.idle_us
                || sample.entries < core.entries
            {
                core.owed = 0.0;
                core.restart(now, sample);
                continue;
            }
            let elapsed = now - core.last_pass;
            let settled = sample.entries != core.entries;
            let guess = if settled {
                let span = now - core.resolved_at;
                // Can exceed the span: a sleep that began before it is
                // credited only now, and repays busy guessed for it.
                let idle = (sample.idle_us - core.idle_us) as f64 / 1e6;
                if span > 0.0 {
                    core.ratio = ((span - idle) / span).clamp(0.0, 1.0);
                }
                span - idle - core.guessed
            } else {
                elapsed * core.judged.unwrap_or(core.ratio)
            };
            let wanted = guess + core.owed;
            let busy = wanted.clamp(0.0, elapsed);
            core.owed = (wanted - busy).clamp(-OWED_CAP_SECS, OWED_CAP_SECS);
            core.busy += busy;
            core.idle += elapsed - busy;
            if settled {
                core.restart(now, sample);
            } else {
                core.guessed += guess;
                core.last_pass = now;
            }
        }
    }

    /// Judge the silent CPUs from the guest thread time credited to each
    /// (cumulative seconds, by CPU) since the previous call.
    pub fn presume(&mut self, now: f64, guest_cpu_secs: &[f64]) {
        let previous = self.presumed_at.replace((now, guest_cpu_secs.to_vec()));
        let Some((then, before)) = previous.filter(|(then, _)| now > *then) else {
            return;
        };
        let share = |cpu: usize| {
            let used = guest_cpu_secs.get(cpu).unwrap_or(&0.0) - before.get(cpu).unwrap_or(&0.0);
            (used / (now - then)).max(0.0)
        };
        // A thread is credited to the CPU it was on when sampled, so one CPU
        // can get more than it could run while a sibling gets none: hand the
        // surplus to the silent CPUs by their spare capacity.
        let online = (0..self.cores.len()).filter(|cpu| self.cores[*cpu].online);
        let surplus: f64 = online.clone().map(|cpu| (share(cpu) - 1.0).max(0.0)).sum();
        let silent: Vec<usize> = online
            .filter(|cpu| self.cores[*cpu].resolved_at < now)
            .collect();
        let spare: f64 = silent.iter().map(|cpu| 1.0 - share(*cpu).min(1.0)).sum();
        for cpu in silent {
            let base = share(cpu).min(1.0);
            let mut judged = if spare > 0.0 {
                (base + surplus * (1.0 - base) / spare).min(1.0)
            } else {
                base
            };
            // Guest threads ran on a CPU with no idle exit all window: it ran
            // throughout (Android's own work there is invisible) unless a
            // sleep began after them, which its next exit settles.
            if self.cores[cpu].resolved_at <= then && judged > 0.05 {
                judged = 1.0;
            }
            self.cores[cpu].judged = Some(judged);
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.cores.iter().any(|core| core.online)
    }
}

/// `/proc/uptime`: seconds since boot and aggregate idle seconds.
pub fn render_uptime(
    uptime_secs: f64,
    cpus: usize,
    account: &CpuAccount,
    host: &HostCpuAccount,
    ticks_per_sec: u64,
) -> String {
    let total = uptime_secs * cpus.max(1) as f64;
    let busy = account.busy_ticks() as f64 / ticks_per_sec.max(1) as f64;
    let idle = match host.is_empty() {
        true => (total - busy).max(0.0),
        false => host.cores.iter().map(|core| core.idle).sum(),
    };
    format!("{:.2} {:.2}\n", uptime_secs, idle)
}

/// `/proc/stat` with an aggregate line, one line per CPU and the boot time.
/// With cpuidle readable the lines are the device's own time per online CPU
/// (busy as user time: nothing finer is visible), as in `host_stat_lines`.
pub fn render_stat(
    uptime_secs: f64,
    cpus: usize,
    boot_time_secs: u64,
    account: &CpuAccount,
    host: &HostCpuAccount,
    ticks_per_sec: u64,
) -> String {
    if !host.is_empty() {
        let mut text = host_stat_lines(host, ticks_per_sec);
        text.push_str(&stat_tail(boot_time_secs, account));
        return text;
    }
    let cpus = cpus.max(1);
    let total = (uptime_secs * ticks_per_sec as f64) as u64 * cpus as u64;
    let busy = account.busy_ticks().min(total);
    let idle = total - busy;
    // Guest work is user time as far as anyone can tell.
    let mut text = format!("cpu  {busy} 0 0 {idle} 0 0 0 0 0 0\n");
    for cpu in 0..cpus as u64 {
        let share = |value: u64| value / cpus as u64 + u64::from(cpu < value % cpus as u64);
        text.push_str(&format!(
            "cpu{cpu} {} 0 0 {} 0 0 0 0 0 0\n",
            share(busy),
            share(idle)
        ));
    }
    text.push_str(&stat_tail(boot_time_secs, account));
    text
}

fn host_stat_lines(host: &HostCpuAccount, ticks_per_sec: u64) -> String {
    let ticks = |secs: f64| (secs * ticks_per_sec as f64) as u64;
    // The kernel sums every possible CPU, so offline ones keep theirs.
    let busy: u64 = host.cores.iter().map(|core| ticks(core.busy)).sum();
    let idle: u64 = host.cores.iter().map(|core| ticks(core.idle)).sum();
    let mut text = format!("cpu  {busy} 0 0 {idle} 0 0 0 0 0 0\n");
    for (cpu, core) in host
        .cores
        .iter()
        .enumerate()
        .filter(|(_, core)| core.online)
    {
        let (busy, idle) = (ticks(core.busy), ticks(core.idle));
        text.push_str(&format!("cpu{cpu} {busy} 0 0 {idle} 0 0 0 0 0 0\n"));
    }
    text
}

fn stat_tail(boot_time_secs: u64, account: &CpuAccount) -> String {
    format!(
        "intr 0\nctxt 0\nbtime {boot_time_secs}\nprocesses {}\nprocs_running {}\nprocs_blocked 0\nsoftirq 0 0 0 0 0 0 0 0 0 0 0\n",
        account.processes,
        account.runnable.max(1),
    )
}

/// `/proc/loadavg`: 1, 5 and 15 minute averages, runnable/total, last pid.
pub fn render_loadavg(account: &CpuAccount, last_pid: u32) -> String {
    format!(
        "{:.2} {:.2} {:.2} {}/{} {last_pid}\n",
        account.load[0],
        account.load[1],
        account.load[2],
        account.runnable.max(1),
        account.processes.max(1),
    )
}

/// `/proc/version` from `uname`'s release and version.
pub fn render_version(release: &str, version: &str) -> String {
    format!("Linux version {release} (android@localhost) (Android clang) {version}\n")
}

/// `/proc/sys/kernel/osrelease` and `/proc/sys/kernel/hostname` from `uname`.
pub fn render_sysctl_line(value: &str, fallback: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        format!("{fallback}\n")
    } else {
        format!("{trimmed}\n")
    }
}

/// Device-wide network byte and packet counters for `/proc/net/dev`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetworkCounters {
    pub rx_bytes: u64,
    pub rx_packets: u64,
    pub tx_bytes: u64,
    pub tx_packets: u64,
}

/// The interface name the synthesized `/proc/net/dev` (and the matching
/// `/sys/class/net` statistics) credits the device-wide counters to.
pub fn net_dev_interface(interface: &str) -> &str {
    let iface = interface.trim();
    if iface.is_empty()
        || iface == "lo"
        || iface.contains(':')
        || iface.chars().any(char::is_whitespace)
    {
        "eth0"
    } else {
        iface
    }
}

/// Linux `/proc/net/dev` with loopback and one active interface.
pub fn render_net_dev(interface: &str, counters: NetworkCounters) -> String {
    let iface = net_dev_interface(interface);
    format!(
        "Inter-|   Receive                                                |  Transmit\n\
         \x20face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n\
         \x20   lo:       0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0\n\
         {iface:>6}: {:>7} {:>7}    0    0    0     0          0         0 {:>8} {:>7}    0    0    0     0       0          0\n",
        counters.rx_bytes, counters.rx_packets, counters.tx_bytes, counters.tx_packets,
    )
}

/// Per-interface counters from a real `/proc/net/dev`.
pub fn parse_net_dev(text: &str) -> Vec<(String, NetworkCounters)> {
    text.lines()
        .skip(2)
        .filter_map(|line| {
            let (name, rest) = line.split_once(':')?;
            let fields: Vec<u64> = rest
                .split_whitespace()
                .map(|field| field.parse().ok())
                .collect::<Option<_>>()?;
            (fields.len() >= 10).then(|| {
                (
                    name.trim().to_owned(),
                    NetworkCounters {
                        rx_bytes: fields[0],
                        rx_packets: fields[1],
                        tx_bytes: fields[8],
                        tx_packets: fields[9],
                    },
                )
            })
        })
        .collect()
}

/// One network interface as the guest's `/sys/class/net/<name>` shows it.
/// Android's sandbox denies every path under the real directory, so
/// `std::filesystem::exists` throws (btop) and sysfs readers fail where a
/// Linux host would answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SysNetInterface {
    pub name: String,
    pub index: u32,
    /// `SIOCGIFFLAGS` bits.
    pub flags: u32,
    pub mtu: u32,
    /// `ARPHRD_*` hardware type, when the kernel would tell.
    pub hw_type: Option<u16>,
}

pub const IFF_UP: u32 = 0x1;
pub const IFF_LOOPBACK: u32 = 0x8;
pub const IFF_RUNNING: u32 = 0x40;
const ARPHRD_ETHER: u16 = 1;
const ARPHRD_LOOPBACK: u16 = 772;

/// The counter files under `statistics/`, in kernel order.
pub const SYS_NET_STATISTICS: [&str; 12] = [
    "collisions",
    "multicast",
    "rx_bytes",
    "rx_dropped",
    "rx_errors",
    "rx_packets",
    "tx_bytes",
    "tx_dropped",
    "tx_errors",
    "tx_packets",
    "rx_missed_errors",
    "tx_carrier_errors",
];

/// Whether `name` is safe to use as a directory under `/sys/class/net`.
pub fn sys_net_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() < 16
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.starts_with('.')
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// The attribute files of `/sys/class/net/<name>` (path relative to it,
/// contents) in the kernel's formats. Android hides MAC addresses from
/// apps, so `address` is zeros, as the guest's netlink view reports none.
pub fn render_sys_net_attributes(iface: &SysNetInterface) -> Vec<(&'static str, String)> {
    let loopback = iface.flags & IFF_LOOPBACK != 0;
    let hw_type = iface.hw_type.unwrap_or(if loopback {
        ARPHRD_LOOPBACK
    } else {
        ARPHRD_ETHER
    });
    let up = iface.flags & IFF_UP != 0;
    let running = up && iface.flags & IFF_RUNNING != 0;
    let operstate = if loopback {
        "unknown"
    } else if running {
        "up"
    } else {
        "down"
    };
    vec![
        ("addr_assign_type", "0\n".into()),
        ("addr_len", "6\n".into()),
        ("address", "00:00:00:00:00:00\n".into()),
        ("broadcast", "ff:ff:ff:ff:ff:ff\n".into()),
        ("carrier", format!("{}\n", u8::from(running || loopback))),
        ("dormant", "0\n".into()),
        ("flags", format!("{:#x}\n", iface.flags & 0xffff)),
        ("ifalias", "\n".into()),
        ("ifindex", format!("{}\n", iface.index)),
        ("iflink", format!("{}\n", iface.index)),
        ("mtu", format!("{}\n", iface.mtu)),
        ("operstate", format!("{operstate}\n")),
        (
            "tx_queue_len",
            format!("{}\n", if loopback { 1000 } else { 3000 }),
        ),
        ("type", format!("{hw_type}\n")),
    ]
}

/// `statistics/<counter>` contents for one interface.
pub fn render_sys_net_statistic(name: &str, counters: NetworkCounters) -> String {
    let value = match name {
        "rx_bytes" => counters.rx_bytes,
        "rx_packets" => counters.rx_packets,
        "tx_bytes" => counters.tx_bytes,
        "tx_packets" => counters.tx_packets,
        _ => 0,
    };
    format!("{value}\n")
}

/// Human-readable SoC name from Android `Build` fields for `/proc/cpuinfo`.
pub fn format_soc_name(manufacturer: &str, model: &str, hardware: &str) -> Option<String> {
    fn clean(s: &str) -> Option<&str> {
        let t = s.trim();
        (!t.is_empty() && !t.eq_ignore_ascii_case("unknown")).then_some(t)
    }
    let vendor = clean(manufacturer).map(|v| {
        if v.eq_ignore_ascii_case("QTI") {
            "Qualcomm"
        } else {
            v
        }
    });
    let model = clean(model);
    let hardware = clean(hardware);
    match (vendor, model) {
        (Some(v), Some(m)) => {
            if m.len() >= v.len() && m[..v.len()].eq_ignore_ascii_case(v) {
                Some(m.to_owned())
            } else {
                Some(format!("{v} {m}"))
            }
        }
        (None, Some(m)) => Some(m.to_owned()),
        (Some(v), None) => Some(hardware.map_or_else(|| v.to_owned(), |h| format!("{v} {h}"))),
        (None, None) => hardware.map(str::to_owned),
    }
}

/// Add a `model name` line to each CPU stanza of an arm64 `/proc/cpuinfo`
/// that lacks one, preserving all kernel fields verbatim.
pub fn render_cpuinfo(host_cpuinfo: &str, model_name: &str) -> Option<String> {
    let model = model_name.trim();
    if model.is_empty() {
        return None;
    }
    let has_model_name = host_cpuinfo.lines().any(|line| {
        line.split_once(':')
            .is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case("model name"))
    });
    if has_model_name {
        return None;
    }
    let mut out = String::with_capacity(host_cpuinfo.len() + 256);
    let mut saw_processor = false;
    for line in host_cpuinfo.lines() {
        out.push_str(line);
        out.push('\n');
        if line
            .split_once(':')
            .is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case("processor"))
        {
            saw_processor = true;
            let _ = writeln!(out, "model name\t: {model}");
        }
    }
    saw_processor.then_some(out)
}

/// Thermal zone category for populating virtual `/sys/class/hwmon` sensors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThermalZoneKind {
    Cpu,
    Gpu,
    Battery,
}

/// Classify a `/sys/class/thermal/thermal_zone*/type` string.
pub fn classify_thermal_zone(zone_type: &str) -> Option<ThermalZoneKind> {
    let lower = zone_type.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    // Qualcomm exposes the fixed shutdown threshold (e.g. 95000) as
    // cpu-hw-trip-0/temp alongside live die sensors.
    if lower.contains("hw-trip") {
        return None;
    }
    if lower == "battery" || lower.starts_with("battery-") || lower.starts_with("battery_") {
        return Some(ThermalZoneKind::Battery);
    }
    if lower.starts_with("gpu") || lower == "g3d" || lower.starts_with("g3d-") {
        return Some(ThermalZoneKind::Gpu);
    }
    if lower.starts_with("cpu")
        || lower.starts_with("big-cluster")
        || lower.starts_with("mid-cluster")
        || lower.starts_with("little-cluster")
    {
        return Some(ThermalZoneKind::Cpu);
    }
    None
}

/// Pick the hottest sane millidegree-Celsius reading (1 °C..=150 °C).
pub fn pick_max_temp_mdeg(readings: &[i64]) -> Option<i64> {
    readings
        .iter()
        .copied()
        .filter(|&v| (1_000..=150_000).contains(&v))
        .max()
}

/// Find a `/dev/block/...` source path in `/proc/self/mountinfo` whose
/// `major:minor` matches the guest rootfs backing filesystem.
pub fn parse_mount_block_dev_for_dev(
    mountinfo: &str,
    target_maj: u32,
    target_min: u32,
) -> Option<String> {
    parse_mount_block_source(mountinfo, target_maj, target_min).map(|(source, _)| source)
}

/// The `/dev/block/...` source and filesystem type of the mount on
/// `major:minor` in `/proc/self/mountinfo`.
pub fn parse_mount_block_source(
    mountinfo: &str,
    target_maj: u32,
    target_min: u32,
) -> Option<(String, String)> {
    for line in mountinfo.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let mut left_fields = left.split_whitespace();
        let _id = left_fields.next()?;
        let _parent = left_fields.next()?;
        let maj_min = left_fields.next()?;
        let Some((maj_s, min_s)) = maj_min.split_once(':') else {
            continue;
        };
        let (Ok(maj), Ok(min)) = (maj_s.parse::<u32>(), min_s.parse::<u32>()) else {
            continue;
        };
        if maj != target_maj || min != target_min {
            continue;
        }
        let mut right_fields = right.split_whitespace();
        let fstype = right_fields.next()?;
        let source = right_fields.next()?;
        if source.starts_with("/dev/block/") {
            return Some((source.to_owned(), fstype.to_owned()));
        }
    }
    None
}

/// Convert non-overlapping GPU busy duration over a wall window into `0..=100`.
pub fn gpu_busy_percent(busy_ns: u64, elapsed_ns: u64) -> u8 {
    if elapsed_ns == 0 {
        return 0;
    }
    ((u128::from(busy_ns) * 100) / u128::from(elapsed_ns)).min(100) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(pid: u32, start: u64, cpu_ticks: u64) -> ProcessSample {
        ProcessSample {
            pid,
            start,
            cpu_ticks,
            runnable: false,
            processor: None,
        }
    }

    #[test]
    fn renders_default_and_link_routes_in_linux_format() {
        let (v4, v6) = render_network_routes(&[
            NetworkRoute {
                interface: "wlan0".into(),
                destination: "0.0.0.0".parse().unwrap(),
                prefix: 0,
                gateway: Some("192.0.2.1".parse().unwrap()),
            },
            NetworkRoute {
                interface: "wlan0".into(),
                destination: "192.0.2.0".parse().unwrap(),
                prefix: 24,
                gateway: None,
            },
            NetworkRoute {
                interface: "wlan0".into(),
                destination: "::".parse().unwrap(),
                prefix: 0,
                gateway: Some("fe80::1".parse().unwrap()),
            },
        ]);
        let mut routes = v4.lines().skip(1);
        assert_eq!(
            routes.next(),
            Some("wlan0\t00000000\t010200C0\t0003\t0\t0\t0\t00000000\t0\t0\t0")
        );
        assert_eq!(
            routes.next(),
            Some("wlan0\t000200C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0")
        );
        assert_eq!(
            v6,
            "00000000000000000000000000000000 00 00000000000000000000000000000000 00 fe800000000000000000000000000001 00000000 00000000 00000000 00000003 wlan0\n"
        );
    }

    #[test]
    fn an_offline_network_has_no_routes() {
        let (v4, v6) = render_network_routes(&[]);
        assert_eq!(v4.lines().count(), 1);
        assert!(v6.is_empty());
    }

    #[test]
    fn parses_a_command_with_spaces_and_parentheses() {
        let line = "1234 (Web Content (x)) R 1 2 3 4 5 6 7 8 9 10 70 30 0 0 20 0 9 0 4242 0 0";
        let parsed = parse_process_stat(1234, line).unwrap();
        assert_eq!(parsed.cpu_ticks, 100);
        assert_eq!(parsed.start, 4242);
        assert!(parsed.runnable);
    }

    #[test]
    fn cpu_time_only_grows_and_exited_processes_keep_theirs() {
        let mut account = CpuAccount::default();
        account.update(10.0, &[sample(1, 5, 100), sample(2, 6, 50)]);
        assert_eq!(account.busy_ticks(), 150);
        account.update(11.0, &[sample(1, 5, 130)]);
        assert_eq!(account.busy_ticks(), 180);
        // pid 2 reused by a new process: its time is new time.
        account.update(12.0, &[sample(1, 5, 130), sample(2, 900, 7)]);
        assert_eq!(account.busy_ticks(), 187);
    }

    #[test]
    fn stat_lines_add_up_and_carry_the_boot_time() {
        let mut account = CpuAccount::default();
        account.update(100.0, &[sample(1, 5, 801)]);
        let host = HostCpuAccount::default();
        let text = render_stat(100.0, 8, 1_700_000_000, &account, &host, 100);
        assert!(text.starts_with("cpu  801 0 0 79199 "));
        let per_cpu_busy: u64 = text
            .lines()
            .filter(|line| line.starts_with("cpu") && !line.starts_with("cpu "))
            .map(|line| {
                line.split_whitespace()
                    .nth(1)
                    .unwrap()
                    .parse::<u64>()
                    .unwrap()
            })
            .sum();
        assert_eq!(per_cpu_busy, 801);
        assert_eq!(
            text.lines().filter(|line| line.starts_with("cpu")).count(),
            9
        );
        assert!(text.contains("\nbtime 1700000000\n"));
    }

    #[test]
    fn uptime_and_loadavg_are_well_formed() {
        let mut account = CpuAccount::default();
        account.update(
            50.0,
            &[ProcessSample {
                runnable: true,
                ..sample(3, 1, 1000)
            }],
        );
        let host = HostCpuAccount::default();
        assert_eq!(
            render_uptime(50.0, 4, &account, &host, 100),
            "50.00 190.00\n"
        );
        assert_eq!(render_loadavg(&account, 77), "1.00 1.00 1.00 1/1 77\n");
    }

    fn idle(cpu: usize, idle_us: u64, entries: u64) -> IdleSample {
        IdleSample {
            cpu,
            idle_us,
            entries,
        }
    }

    fn host_stat(host: &HostCpuAccount) -> String {
        render_stat(0.0, 2, 1, &CpuAccount::default(), host, 100)
    }

    /// (user, idle) ticks of each named line of `host`'s `/proc/stat`.
    fn lines(host: &HostCpuAccount, names: &[&str]) -> Vec<(u64, u64)> {
        let text = host_stat(host);
        let ticks = |name| {
            let line = text
                .lines()
                .find(|line| line.split(' ').next() == Some(name))
                .unwrap();
            let fields: Vec<u64> = line
                .split_whitespace()
                .skip(1)
                .map(|f| f.parse().unwrap())
                .collect();
            (fields[0], fields[3])
        };
        names.iter().map(|name| ticks(*name)).collect()
    }

    /// (busy, idle) ticks each named line gains over `passes`.
    fn gains(
        host: &mut HostCpuAccount,
        names: &[&str],
        passes: impl FnOnce(&mut HostCpuAccount),
    ) -> Vec<(u64, u64)> {
        let before = lines(host, names);
        passes(host);
        let after = lines(host, names);
        before
            .iter()
            .zip(after)
            .map(|(b, a)| (a.0 - b.0, a.1 - b.1))
            .collect()
    }

    #[test]
    fn host_cpu_lines_follow_cpuidle_residency() {
        assert_eq!(parse_cpu_list("0-2,5\n"), vec![0, 1, 2, 5]);
        let mut host = HostCpuAccount::default();
        host.update(100.0, &[idle(0, 60_000_000, 10), idle(1, 90_000_000, 5)]);
        assert_eq!(lines(&host, &["cpu0"]), [(4000, 6000)]);
        host.update(101.0, &[idle(0, 60_250_000, 30), idle(1, 90_900_000, 9)]);
        assert_eq!(
            lines(&host, &["cpu0", "cpu"]),
            [(4075, 6025), (5085, 15115)]
        );
        // An offline CPU has no line, and its gap counts as neither.
        host.update(102.0, &[idle(0, 61_000_000, 31)]);
        assert!(!host_stat(&host).contains("\ncpu1 "));
        host.update(110.0, &[idle(0, 69_000_000, 32), idle(1, 90_900_000, 9)]);
        let back = gains(&mut host, &["cpu1"], |host| {
            host.update(111.0, &[idle(0, 69_000_000, 33), idle(1, 91_400_000, 10)])
        });
        assert_eq!(back, [(50, 50)]);
    }

    #[test]
    fn a_saturated_core_waking_now_and_then_reads_busy() {
        let mut host = HostCpuAccount::default();
        host.update(10.0, &[idle(0, 0, 0)]);
        host.update(11.0, &[idle(0, 10_000, 1)]);
        // Passes every 0.5 s; one 10 ms idle a second.
        let busy = gains(&mut host, &["cpu0"], |host| {
            for step in 1..=20u64 {
                let now = 11.0 + step as f64 * 0.5;
                host.update(now, &[idle(0, (1 + step / 2) * 10_000, 1 + step / 2)]);
                host.presume(now, &[0.0]);
            }
        });
        assert_eq!(busy, [(990, 10)]);
    }

    #[test]
    fn silent_cores_are_judged_from_guest_threads() {
        let silent = [idle(0, 0, 0), idle(1, 0, 0)];
        let judge = |guest: [f64; 2]| {
            let mut host = HostCpuAccount::default();
            host.update(10.0, &silent);
            host.presume(10.0, &[0.0; 2]);
            host.update(12.0, &silent);
            host.presume(12.0, &guest);
            gains(&mut host, &["cpu0", "cpu1"], |host| {
                host.update(13.0, &silent)
            })
        };
        // cpu0 slept; cpu1 ran guest threads part of the time and Android's
        // own work the rest, which the guest's share cannot show.
        assert_eq!(judge([0.0, 1.2]), [(0, 100), (100, 0)]);
        // Both threads were on cpu0 when sampled, but one ran on cpu1.
        assert_eq!(judge([3.6, 0.0]), [(100, 0), (100, 0)]);
    }

    #[test]
    fn misjudged_time_is_paid_back() {
        let mut host = HostCpuAccount::default();
        host.update(10.0, &[idle(0, 0, 0)]);
        // A busy span sets an 80% share, then the core sleeps unseen.
        host.update(10.5, &[idle(0, 100_000, 1)]);
        host.update(11.0, &[idle(0, 100_000, 1)]);
        host.update(11.5, &[idle(0, 100_000, 1)]);
        // The 1 s sleep is credited at its exit: 0.3 s too much was guessed,
        // and comes off the next busy half second.
        host.update(12.0, &[idle(0, 1_100_000, 2)]);
        assert_eq!(lines(&host, &["cpu0"]), [(1120, 80)]);
        host.update(12.5, &[idle(0, 1_100_000, 3)]);
        assert_eq!(lines(&host, &["cpu0"]), [(1140, 110)]);
    }

    #[test]
    fn thread_time_is_credited_to_the_cpu_it_runs_on() {
        let thread = |tid, cpu_ticks, cpu| ProcessSample {
            pid: tid,
            start: 1,
            cpu_ticks,
            runnable: true,
            processor: Some(cpu),
        };
        let mut account = CpuAccount::default();
        account.update_threads(&[thread(5, 1000, 7), thread(6, 40, 2)]);
        account.update_threads(&[thread(5, 1200, 7), thread(6, 50, 3)]);
        assert_eq!(
            account.cpu_secs(100),
            [0.0, 0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 2.0]
        );
        let line = "5 (a b) R 1 2 3 4 5 6 7 8 9 10 70 30 0 0 20 0 9 0 4242 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 17 6 0";
        assert_eq!(parse_process_stat(5, line).unwrap().processor, Some(6));
    }

    #[test]
    fn kernel_osrelease_and_hostname_are_rendered_with_newline() {
        assert!(FILES.contains(&("cmdline", "/proc/cmdline")));
        assert!(FILES.contains(&("osrelease", "/proc/sys/kernel/osrelease")));
        assert!(FILES.contains(&("hostname", "/proc/sys/kernel/hostname")));
        assert_eq!(
            render_sysctl_line("6.6.118-android15", "unknown"),
            "6.6.118-android15\n"
        );
        assert_eq!(render_sysctl_line("", "localhost"), "localhost\n");
        assert_eq!(render_sysctl_line("  pad3 \n", "localhost"), "pad3\n");
    }

    #[test]
    fn fstab_gets_a_root_entry_unless_the_user_has_one() {
        let empty = "# Static information about the filesystems.\n\n";
        let added = render_fstab_root(empty, "/dev/block/dm-9", "f2fs").unwrap();
        assert!(added.starts_with(empty));
        assert!(added.ends_with(&format!(
            "{FSTAB_ROOT_MARKER}\n/dev/block/dm-9 / f2fs rw,relatime 0 0\n"
        )));
        assert_eq!(render_fstab_root(&added, "/dev/block/dm-9", "f2fs"), None);
        let moved = render_fstab_root(&added, "/dev/block/dm-10", "f2fs").unwrap();
        assert_eq!(moved.matches(FSTAB_ROOT_MARKER).count(), 1);
        assert!(moved.contains("/dev/block/dm-10 / f2fs"));
        assert!(!moved.contains("dm-9"));
        assert_eq!(
            render_fstab_root("", "/dev/block/dm-9", "f2fs")
                .unwrap()
                .lines()
                .count(),
            2
        );
        let users = format!("{added}UUID=abc / ext4 defaults 0 1\n");
        let fixed = render_fstab_root(&users, "/dev/block/dm-9", "f2fs").unwrap();
        assert!(!fixed.contains(FSTAB_ROOT_MARKER));
        assert!(fixed.contains("UUID=abc / ext4"));
        assert_eq!(
            render_fstab_root("UUID=abc / ext4 defaults 0 1", "x", "f2fs"),
            None
        );
        assert_eq!(render_fstab_root(empty, "", "f2fs"), None);
        assert!(FILESYSTEMS.contains("\tf2fs\n") && !FILESYSTEMS.contains("selinux"));
        assert_eq!(
            parse_mount_block_source(
                "22 17 254:124 / /data rw - f2fs /dev/block/dm-124 rw\n",
                254,
                124
            ),
            Some(("/dev/block/dm-124".into(), "f2fs".into()))
        );
    }

    #[test]
    fn parses_real_net_dev_counters() {
        let text = render_net_dev(
            "wlan0",
            NetworkCounters {
                rx_bytes: 5,
                rx_packets: 6,
                tx_bytes: 7,
                tx_packets: 8,
            },
        );
        let parsed = parse_net_dev(&text);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0], ("lo".to_owned(), NetworkCounters::default()));
        assert_eq!(
            parsed[1],
            (
                "wlan0".to_owned(),
                NetworkCounters {
                    rx_bytes: 5,
                    rx_packets: 6,
                    tx_bytes: 7,
                    tx_packets: 8,
                }
            )
        );
        assert!(parse_net_dev("a\nb\n eth0: x y\n").is_empty());
    }

    #[test]
    fn renders_sys_class_net_like_linux() {
        let wlan = SysNetInterface {
            name: "wlan0".into(),
            index: 28,
            flags: IFF_UP | IFF_RUNNING | 0x1000,
            mtu: 1500,
            hw_type: None,
        };
        let attrs = render_sys_net_attributes(&wlan);
        let get = |name: &str| attrs.iter().find(|(n, _)| *n == name).unwrap().1.clone();
        assert_eq!(get("ifindex"), "28\n");
        assert_eq!(get("operstate"), "up\n");
        assert_eq!(get("carrier"), "1\n");
        assert_eq!(get("flags"), "0x1041\n");
        assert_eq!(get("type"), "1\n");
        let lo = SysNetInterface {
            name: "lo".into(),
            index: 1,
            flags: IFF_UP | IFF_LOOPBACK | IFF_RUNNING,
            mtu: 65536,
            hw_type: None,
        };
        let attrs = render_sys_net_attributes(&lo);
        assert!(attrs.contains(&("operstate", "unknown\n".into())));
        assert!(attrs.contains(&("type", "772\n".into())));
        let down = SysNetInterface {
            flags: 0,
            hw_type: Some(519),
            ..wlan
        };
        let attrs = render_sys_net_attributes(&down);
        assert!(attrs.contains(&("operstate", "down\n".into())));
        assert!(attrs.contains(&("carrier", "0\n".into())));
        assert!(attrs.contains(&("type", "519\n".into())));
        let counters = NetworkCounters {
            rx_bytes: 10,
            rx_packets: 2,
            tx_bytes: 30,
            tx_packets: 4,
        };
        assert_eq!(render_sys_net_statistic("tx_bytes", counters), "30\n");
        assert_eq!(render_sys_net_statistic("rx_errors", counters), "0\n");
        assert!(sys_net_name_ok("rmnet_data0"));
        for bad in ["", ".", "..", ".tmp", "a/b", "a b", "sixteen_chars_xx"] {
            assert!(!sys_net_name_ok(bad), "{bad}");
        }
    }

    #[test]
    fn renders_net_dev_in_linux_proc_format() {
        let text = render_net_dev(
            "wlan0",
            NetworkCounters {
                rx_bytes: 123_456,
                rx_packets: 789,
                tx_bytes: 654_321,
                tx_packets: 321,
            },
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[2].trim_start().starts_with("lo:"));
        let (iface, rest) = lines[3].split_once(':').unwrap();
        assert_eq!(iface.trim(), "wlan0");
        let fields: Vec<u64> = rest
            .split_whitespace()
            .map(|f| f.parse().unwrap())
            .collect();
        assert_eq!(fields.len(), 16);
        assert_eq!(fields[0], 123_456);
        assert_eq!(fields[1], 789);
        assert_eq!(fields[8], 654_321);
        assert_eq!(fields[9], 321);
        // Rejects empty/loopback/malformed interface names cleanly.
        assert!(render_net_dev("lo", NetworkCounters::default()).contains("eth0:"));
        assert!(render_net_dev("bad iface", NetworkCounters::default()).contains("eth0:"));
    }

    #[test]
    fn formats_soc_name_and_injects_cpuinfo_model_name() {
        assert_eq!(
            format_soc_name("QTI", "SM8750P", "qcom").as_deref(),
            Some("Qualcomm SM8750P")
        );
        assert_eq!(
            format_soc_name("Google", "Google Tensor G4", "tokay").as_deref(),
            Some("Google Tensor G4")
        );
        assert_eq!(
            format_soc_name("unknown", "unknown", "qcom").as_deref(),
            Some("qcom")
        );

        let arm64 = "processor\t: 0\nBogoMIPS\t: 38.40\n\nprocessor\t: 1\nBogoMIPS\t: 38.40\n";
        let rendered = render_cpuinfo(arm64, "Qualcomm SM8750P").unwrap();
        assert_eq!(
            rendered.matches("model name\t: Qualcomm SM8750P\n").count(),
            2
        );
        // Leaves cpuinfo alone when the kernel already provides model name.
        assert!(render_cpuinfo(&rendered, "Other").is_none());
    }

    #[test]
    fn classifies_thermal_zones_and_filters_outliers() {
        assert_eq!(
            classify_thermal_zone("cpu-0-0-0"),
            Some(ThermalZoneKind::Cpu)
        );
        assert_eq!(
            classify_thermal_zone("cpuss-1-0"),
            Some(ThermalZoneKind::Cpu)
        );
        assert_eq!(classify_thermal_zone("gpuss-5"), Some(ThermalZoneKind::Gpu));
        assert_eq!(classify_thermal_zone("g3d"), Some(ThermalZoneKind::Gpu));
        assert_eq!(
            classify_thermal_zone("battery"),
            Some(ThermalZoneKind::Battery)
        );
        assert_eq!(classify_thermal_zone("socd"), None);
        assert_eq!(classify_thermal_zone("cpu-hw-trip-1"), None);
        assert_eq!(classify_thermal_zone("gpu-hw-trip-0"), None);
        assert_eq!(
            pick_max_temp_mdeg(&[25, -1000, 58_300, 62_900, 999_999]),
            Some(62_900)
        );
        assert_eq!(pick_max_temp_mdeg(&[25, 0]), None);
    }

    #[test]
    fn parses_backing_mount_block_device_and_gpu_busy_percent() {
        let mountinfo = "17 1 254:63 / / ro,relatime - erofs /dev/block/dm-63 ro\n\
                         22 17 254:124 / /data/data/app.polarbear rw - f2fs /dev/block/dm-124 rw\n";
        assert_eq!(
            parse_mount_block_dev_for_dev(mountinfo, 254, 124).as_deref(),
            Some("/dev/block/dm-124")
        );
        assert_eq!(parse_mount_block_dev_for_dev(mountinfo, 99, 1), None);
        assert_eq!(gpu_busy_percent(500_000_000, 2_000_000_000), 25);
        assert_eq!(gpu_busy_percent(3_000_000_000, 2_000_000_000), 100);
        assert_eq!(gpu_busy_percent(100, 0), 0);
    }
}
