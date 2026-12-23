use crate::core::runtime::LinuxRuntime;

/// Persist host window geometry for guest-side scripts: the recovery
/// session's output mode and `localdesktop-output-scale`, which gives each
/// screen size (a foldable's cover and inner screens) its own Plasma scale.
///
/// The file lives in the guest-visible `/tmp` directory and is replaced
/// atomically, so a reader woken by inotify never sees half of it.
pub fn write_guest_output_state(width: i32, height: i32, scale: i32, density_dpi: i32) {
    if width <= 0 || height <= 0 || scale <= 0 || density_dpi <= 0 {
        return;
    }
    if let Ok(mut last) = LAST_OUTPUT_STATE.lock() {
        *last = Some((width, height, scale, density_dpi));
    }
    let runtime = crate::android::runtime::guest::GuestRuntime::active();
    write_output_state_file(runtime.rootfs_path(), width, height, scale, density_dpi);
}

/// The last window geometry Portal published, for workspaces opened later in this process.
static LAST_OUTPUT_STATE: std::sync::Mutex<Option<(i32, i32, i32, i32)>> =
    std::sync::Mutex::new(None);

/// Give a workspace whose session is starting the current window geometry. A workspace
/// switch keeps the same window, so no resize rewrites the file, and without it the new
/// workspace's scale helper would keep the scale of whatever screen it last ran on.
pub fn republish_guest_output_state(rootfs: &std::path::Path) {
    let last = LAST_OUTPUT_STATE.lock().ok().and_then(|last| *last);
    if let Some((width, height, scale, density_dpi)) = last {
        write_output_state_file(rootfs, width, height, scale, density_dpi);
    }
}

fn write_output_state_file(
    rootfs: &std::path::Path,
    width: i32,
    height: i32,
    scale: i32,
    density_dpi: i32,
) {
    let path = rootfs.join("tmp/localdesktop-output");
    let app = crate::android::utils::application_context::get_application_context().android_app;
    let profile = crate::android::utils::ndk::desktop_profile_key(&app);
    let content = format!(
        "LOCALDESKTOP_OUTPUT_MODE={width}x{height}\nLOCALDESKTOP_OUTPUT_SCALE={scale}\n\
         LOCALDESKTOP_OUTPUT_DENSITY={density_dpi}\nLOCALDESKTOP_OUTPUT_PROFILE={profile:016x}\n"
    );
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let temporary = path.with_extension("new");
    let result =
        std::fs::write(&temporary, content).and_then(|()| std::fs::rename(&temporary, &path));
    if let Err(error) = result {
        log::warn!(
            "Failed to write guest output state to {}: {error}",
            path.display()
        );
    }
}

/// The enabled output published by kscreen-doctor takes precedence over
/// historical entries in KWin's config. Cache by workspace, account, file
/// and exact timestamp, even when a switch takes us back in time.
pub fn read_kwin_output_scale() -> Option<f64> {
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::SystemTime;
    type Cached = (PathBuf, SystemTime, Option<f64>);
    static CACHE: Mutex<Option<Cached>> = Mutex::new(None);
    let root = crate::core::config::rootfs();
    let home = crate::core::desktop_account::active_desktop_home_rel(&root);
    for (path, live) in [
        (root.join("run/user/1000/portal-output-scale"), true),
        (root.join(home).join(".config/kwinoutputconfig.json"), false),
    ] {
        let Ok(time) = std::fs::metadata(&path).and_then(|m| m.modified()) else {
            continue;
        };
        let mut cache = CACHE.lock().ok()?;
        if let Some((file, stamp, value)) = cache.as_ref() {
            if *file == path && *stamp == time {
                return *value;
            }
        }
        let data = std::fs::read_to_string(&path).ok()?;
        let scale = if live {
            data.split_whitespace()
                .nth(1)
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|s| s.is_finite() && *s > 0.0 && *s <= 5.0)
        } else {
            crate::core::coordinate_transform::parse_kwin_scale_from_json(&data)
        };
        *cache = Some((path, time, scale));
        return scale;
    }
    None
}

pub fn sync_kwin_output_scale(
    state: &mut crate::core::coordinate_transform::AuthoritativeDisplayState,
) -> bool {
    read_kwin_output_scale().is_some_and(|scale| state.update_kwin_scale(scale))
}
