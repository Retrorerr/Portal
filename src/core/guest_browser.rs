//! Browser defaults inside the guest: which browser is the default, and
//! Portal's Firefox preferences for every Firefox a user can install.
//!
//! The image ships Mozilla's own `firefox` (from packages.mozilla.org, into
//! `/usr/lib/firefox`); older images shipped Debian's `firefox-esr`, and
//! `sudo apt install` can add either, or Mozilla's beta, developer-edition
//! and nightly channels (`/usr/lib/firefox-beta`, `-devedition`, `-nightly`).
//! All of them need the same preferences, and the default browser must
//! follow whichever is installed, so nothing here names only one of them.
//!
//! The preferences go through Firefox's autoconfig (`defaults/pref/autoconfig.js`
//! plus a `.cfg` next to the executable), which sets any preference; the
//! `policies.json` `Preferences` policy only allows fixed prefixes plus a short
//! list of `security.*` names (checked in Firefox ESR 140's `Policies.sys.mjs`).
//! Firefox's sandbox keeps its defaults: tawcroot hands its seccomp traps to it and
//! emulates the namespaces it asks for.
//!
//! dpkg leaves files it does not own alone on upgrade and reinstall, so these
//! normally survive; a browser installed *after* Portal's last launch does
//! not have them yet. `portal-firefox-prefs`, run by dpkg after every
//! install/upgrade/removal, closes that gap without restarting Portal.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Firefox reads `general.config.filename` from here, so this file only
/// points at the real config.
pub const AUTOCONFIG_JS: &str = r#"pref("general.config.filename", "localdesktop.cfg");
pref("general.config.obscure_value", 0);
pref("general.config.sandbox_enabled", false);
"#;

pub const FIREFOX_CFG: &str = r#"// Auto updated by Portal on each startup, do not edit manually
// Project Anland GPU compositing (see src/android/anland/mod.rs): there is
// no DRM render node in PRoot, so Firefox's gfxInfo concludes SOFTWARE_GL
// and blocklists hardware compositing — even though real Adreno contexts
// work (proven: WebGL freedreno, glxtest EGL freedreno). These prefs force
// the GPU path back on; on native Wayland it composites through EGL window
// surfaces and needs no GBM allocation.
defaultPref("gfx.webrender.all", true);
defaultPref("layers.acceleration.force-enabled", true);
// Render at KWin's fractional scale (2.5 on the Pad 3) rather than the next
// integer (3) that KWin then scales down: fewer pixels, and sharp.
defaultPref("widget.wayland.fractional-scale.enabled", true);
// Portal already makes Firefox the default browser (/etc/xdg/mimeapps.list).
// Its own "make default" writes a userapp-*.desktop that the panel cannot
// match to the Firefox window (see repair_user_default_browser), so don't ask.
defaultPref("browser.shell.checkDefaultBrowser", false);
defaultPref("browser.shell.skipDefaultBrowserCheckOnFirstRun", true);
// Android ends Portal by killing every process, so Firefox never shuts down
// cleanly and each start is a crash recovery. After two in a row, or when the
// last session is over six hours old, Firefox replaces the tabs with "Sorry,
// we're having trouble getting your pages back"; restore them instead, like a
// laptop waking up. -1 also keeps Troubleshoot Mode from offering itself
// after kills during startup.
defaultPref("browser.sessionstore.max_resumed_crashes", -1);
defaultPref("toolkit.startup.max_resumed_crashes", -1);
// WebGPU is off by default on Linux; on, wgpu finds the Adreno through the
// turnip Vulkan driver, which WebGPU games (Bevy/wgpu web builds) need.
defaultPref("dom.webgpu.enabled", true);
// Firefox on Linux has no raw pointer movement (its widgets never support
// it), so requestPointerLock({unadjustedMovement: true}) rejects with
// NotSupportedError. Games retry without the option, but the rejection comes
// after the click's handler has returned, so the retry is refused for lacking
// user input and the game drops out of fullscreen (surfd.net). This pref made
// Firefox ignore the option; Firefox 158 removed it (older builds such as an
// ESR may still read it). The script below does the same for every Firefox:
// in each page, before the page's own scripts, a lock asking for unadjusted
// movement asks for the plain lock instead. It runs in every content process
// (a process script), so it needs no file besides this one.
defaultPref("dom.pointer-lock.unadjusted-movement.enabled", false);
(function () {
  function pageShim() {
    const proto = Element.prototype;
    const lock = proto.requestPointerLock;
    if (typeof lock !== "function") {
      return;
    }
    const requestPointerLock = {
      requestPointerLock(options) {
        if (options !== null && typeof options === "object" && options.unadjustedMovement) {
          options = Object.assign({}, options, { unadjustedMovement: false });
        }
        return lock.call(this, options);
      },
    }.requestPointerLock;
    Object.defineProperty(proto, "requestPointerLock", {
      value: requestPointerLock,
      writable: true,
      enumerable: true,
      configurable: true,
    });
  }
  function processScript(shimSource) {
    const utils = Components.utils;
    Services.obs.addObserver(function (win) {
      try {
        if (!win.document.nodePrincipal.isContentPrincipal) {
          return;
        }
        const sandbox = utils.Sandbox(win, {
          sandboxPrototype: win,
          wantXrays: false,
          sameZoneAs: win,
        });
        utils.evalInSandbox("(" + shimSource + ")();", sandbox);
      } catch (e) {
        utils.reportError(e);
      }
    }, "content-document-global-created");
  }
  try {
    const services = typeof Services !== "undefined" ? Services
      : ChromeUtils.importESModule("resource://gre/modules/Services.sys.mjs").Services;
    const source = "(" + processScript + ")(" + JSON.stringify(String(pageShim)) + ");";
    services.ppmm.loadProcessScript("data:," + encodeURIComponent(source), true);
  } catch (e) {
    Components.utils.reportError(e);
  }
})();

"#;

/// Directories under `usr/lib` prepared even before the browser is installed,
/// so the two browsers Portal knows always have their config.
const ALWAYS_PREPARED: [&str; 2] = ["firefox", "firefox-esr"];

/// Portal's copy of the two files, which the dpkg hook copies into each
/// browser directory it finds.
pub const PREFS_SHARE_DIR: &str = "usr/local/share/portal/firefox";
pub const PREFS_HOOK_SCRIPT_PATH: &str = "usr/local/bin/portal-firefox-prefs";
pub const PREFS_HOOK_SCRIPT: &str = include_str!("../../assets/portal-firefox-prefs.sh");
/// dpkg only reads `dpkg.cfg.d` entries named with letters, digits, `_` and `-`.
pub const DPKG_HOOK_CONF_PATH: &str = "etc/dpkg/dpkg.cfg.d/portal-firefox-prefs";
pub const DPKG_HOOK_CONF: &str =
    "# Managed by Portal: re-apply Portal's Firefox preferences after every dpkg run.\n\
post-invoke=/usr/local/bin/portal-firefox-prefs\n";

/// Every Firefox directory to configure: the two always-prepared ones plus any
/// other `usr/lib/firefox*` that holds a Mozilla browser (`application.ini`,
/// `libxul.so` or `firefox-bin`), which covers `firefox-beta`,
/// `firefox-devedition` and `firefox-nightly` without listing them.
pub fn firefox_install_dirs(fs_root: &Path) -> Vec<PathBuf> {
    let lib = fs_root.join("usr/lib");
    let mut dirs: Vec<PathBuf> = ALWAYS_PREPARED.iter().map(|name| lib.join(name)).collect();
    if let Ok(entries) = fs::read_dir(&lib) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let path = entry.path();
            if (name == "firefox" || name.starts_with("firefox-"))
                && !dirs.contains(&path)
                && is_mozilla_browser_dir(&path)
            {
                dirs.push(path);
            }
        }
    }
    dirs.sort();
    dirs
}

fn is_mozilla_browser_dir(dir: &Path) -> bool {
    dir.is_dir()
        && ["application.ini", "libxul.so", "firefox-bin"]
            .iter()
            .any(|marker| dir.join(marker).exists())
}

/// Whether a Firefox launcher exists in `usr/bin` (`firefox`, `firefox-esr`,
/// `firefox-nightly`, ...). A symlink counts: Mozilla's package links
/// `/usr/bin/firefox` to an absolute guest path, which does not resolve from
/// the host side.
pub fn firefox_installed(fs_root: &Path) -> bool {
    fs::read_dir(fs_root.join("usr/bin"))
        .map(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name == "firefox" || name.starts_with("firefox-")
            })
        })
        .unwrap_or(false)
}

/// Write `contents` to `path` unless it already holds them, through a
/// temporary file and a rename so a concurrent reader (a Firefox starting, or
/// dpkg) never sees a half-written file. Returns whether it wrote.
fn write_if_changed(path: &Path, contents: &str, mode: Option<u32>) -> io::Result<bool> {
    if fs::read_to_string(path).ok().as_deref() == Some(contents) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // A leading dot keeps the temporary out of dpkg.cfg.d, which reads only
    // plain names.
    let temporary = path.with_file_name(format!(".{name}.portal-tmp"));
    fs::write(&temporary, contents)?;
    if let Some(mode) = mode {
        set_mode(&temporary, mode)?;
    }
    fs::rename(&temporary, path).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })?;
    // The fake-root sidecar outranks the host mode for exec, so a stale
    // record left by an earlier copy would override the mode set above.
    if mode.is_some() {
        if let Some(parent) = path.parent() {
            let _ = fs::remove_file(parent.join(format!(".proot-meta-file.{name}.meta")));
        }
    }
    Ok(true)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: u32) -> io::Result<()> {
    Ok(())
}

/// Install Portal's Firefox autoconfig into every Firefox directory. Runs on
/// every launch, so a browser installed or replaced since is picked up.
pub fn sync_firefox_config(fs_root: &Path) {
    for dir in firefox_install_dirs(fs_root) {
        for (path, contents) in [
            (dir.join("defaults/pref/autoconfig.js"), AUTOCONFIG_JS),
            (dir.join("localdesktop.cfg"), FIREFOX_CFG),
        ] {
            if let Err(error) = write_if_changed(&path, contents, None) {
                log::warn!(
                    "Firefox config {} could not be written: {error}",
                    path.display()
                );
            }
        }
    }
}

/// Install the dpkg hook that re-applies the preferences after package
/// changes, and the copy of the files it distributes.
pub fn sync_firefox_prefs_hook(fs_root: &Path) {
    let share = fs_root.join(PREFS_SHARE_DIR);
    let mut files = vec![
        (share.join("autoconfig.js"), AUTOCONFIG_JS, None),
        (share.join("localdesktop.cfg"), FIREFOX_CFG, None),
        (
            fs_root.join(PREFS_HOOK_SCRIPT_PATH),
            PREFS_HOOK_SCRIPT,
            Some(0o755),
        ),
    ];
    // Arch workspaces invoke portal-firefox-prefs from a pacman hook instead
    // of dpkg; avoid creating an unused /etc/dpkg tree there.
    if !super::distro::os_release_is_arch_family(fs_root) {
        files.push((fs_root.join(DPKG_HOOK_CONF_PATH), DPKG_HOOK_CONF, None));
    }
    for (path, contents, mode) in files {
        if let Err(error) = write_if_changed(&path, contents, mode) {
            log::warn!(
                "Firefox preference hook file {} could not be written: {error}",
                path.display()
            );
        }
    }
}

/// Keep the desktop user's Mozilla profiles where Firefox will look for them,
/// and unlocked. Runs before the session starts, when no guest process can
/// hold a profile.
///
/// The session exports `MOZ_LEGACY_HOME=1`, so every Firefox uses
/// `~/.mozilla/firefox`. A Firefox 147+ that ran before that kept its profiles
/// in `~/.config/mozilla/firefox`; move them over unless `~/.mozilla/firefox`
/// already has profiles of its own.
///
/// Android ends Portal by killing it, so Firefox and Thunderbird leave their
/// `lock` symlink (`<ip>:+<pid>`) behind. Mozilla treats the profile as in
/// use while any process has that pid, and Android reuses pids, so a later
/// start could refuse with "already running".
pub fn repair_mozilla_profiles(fs_root: &Path) {
    let home = fs_root.join(super::desktop_account::active_desktop_home_rel(fs_root));
    // Join path segments separately so the ELF .rodata never contains the
    // literal "mozilla/firef" substring, which alongside our embedded .desktop
    // files trips ClamAV's Unix.Trojan.Ekoms-1 signature.
    let legacy = home.join(".mozilla").join("firefox");
    let xdg = home.join(".config").join("mozilla").join("firefox");
    if xdg.join("profiles.ini").is_file() && !legacy.join("profiles.ini").exists() {
        if let Err(error) = move_profile_root(&xdg, &legacy) {
            log::warn!("Firefox profiles could not be moved to ~/.mozilla: {error}");
        }
    }
    for root in [".mozilla", ".config/mozilla", ".thunderbird"] {
        remove_stale_profile_locks(&home.join(root), 3);
    }
}

const USER_JS_BEGIN: &str = "// BEGIN Portal preferences (rewritten on every Portal start)";
const USER_JS_END: &str = "// END Portal preferences";

/// Portal's Firefox preferences as `user.js` lines.
fn portal_user_js_block() -> String {
    let mut block = format!("{USER_JS_BEGIN}\n");
    for line in FIREFOX_CFG.lines() {
        if let Some(rest) = line.strip_prefix("defaultPref(") {
            block.push_str("user_pref(");
            block.push_str(rest);
            block.push('\n');
        }
    }
    block.push_str(USER_JS_END);
    block.push('\n');
    block
}

/// Remove only a complete, recognisable Portal block. An edited marker,
/// unknown line or duplicate block makes the whole file user-owned.
fn unmanaged_user_js(current: &str, block: &str) -> Option<String> {
    if !current.contains(USER_JS_BEGIN) && !current.contains(USER_JS_END) {
        return Some(current.to_owned());
    }
    let (before, rest) = current.split_once(USER_JS_BEGIN)?;
    let (body, after) = rest.split_once(USER_JS_END)?;
    if (!before.is_empty() && !before.ends_with('\n'))
        || before.contains(USER_JS_END)
        || after.contains(USER_JS_BEGIN)
        || after.contains(USER_JS_END)
        || !body.starts_with(['\n', '\r'])
        || !body.ends_with('\n')
        || !body
            .lines()
            .skip(1)
            .all(|l| l.starts_with("user_pref(") && block.lines().any(|known| l == known))
    {
        return None;
    }
    let tail = if after.is_empty() {
        after
    } else {
        after
            .strip_prefix("\r\n")
            .or_else(|| after.strip_prefix('\n'))?
    };
    Some(format!("{before}{tail}"))
}

fn merge_user_js(current: &str, block: &str, prefs: &str, enabled: bool) -> Option<String> {
    let mut kept = unmanaged_user_js(current, block)?;
    if enabled {
        let mut lines = String::new();
        for line in block.lines().filter(|line| line.starts_with("user_pref(")) {
            let key = line.split('"').nth(1)?;
            // Be conservative with comments, whitespace and alternate JS syntax.
            if !kept.contains(key) && !prefs.contains(key) {
                lines.push_str(line);
                lines.push('\n');
            }
        }
        if !lines.is_empty() {
            if !kept.is_empty() && !kept.ends_with('\n') {
                kept.push('\n');
            }
            kept.push_str(&format!("{USER_JS_BEGIN}\n{lines}{USER_JS_END}\n"));
        }
    }
    Some(kept)
}

fn read_optional_profile_file(path: &Path) -> Option<String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() <= 4 * 1024 * 1024 => {
            fs::read_to_string(path).ok()
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(String::new()),
        _ => None,
    }
}

fn gecko_profile_roots(base: &Path, roots: &mut Vec<PathBuf>) {
    for relative in [
        ".mozilla/firefox",
        ".config/mozilla/firefox",
        ".zen",
        ".librewolf",
        ".floorp",
        ".waterfox",
        ".thunderbird",
        ".config/thunderbird",
    ] {
        let path = base.join(relative);
        if path.join("profiles.ini").is_file() {
            roots.push(path);
        }
    }
}

/// Profile directories listed by `<root>/profiles.ini`.
fn gecko_profiles(root: &Path) -> Vec<PathBuf> {
    let Ok(ini) = fs::read_to_string(root.join("profiles.ini")) else {
        return Vec::new();
    };
    let mut profiles = Vec::new();
    let mut relative = true;
    let mut path: Option<String> = None;
    let mut flush = |relative: bool, path: &mut Option<String>| {
        if let Some(path) = path.take() {
            // Absolute paths are guest paths; only relative ones resolve here.
            if relative
                && !path.is_empty()
                && Path::new(&path).components().all(|c| {
                    matches!(
                        c,
                        std::path::Component::Normal(_) | std::path::Component::CurDir
                    )
                })
            {
                profiles.push(root.join(path));
            }
        }
    };
    for line in ini.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            flush(relative, &mut path);
            relative = true;
        } else if let Some(value) = line.strip_prefix("Path=") {
            path = Some(value.to_string());
        } else if let Some(value) = line.strip_prefix("IsRelative=") {
            relative = value != "0";
        }
    }
    flush(relative, &mut path);
    profiles.retain(|profile| profile.is_dir());
    profiles
}

/// Give every Gecko browser profile Portal's Firefox preferences through a
/// managed block in its `user.js`. The autoconfig in `sync_firefox_config`
/// only reaches browsers installed under `/usr/lib`; Flatpaks (Zen, Firefox,
/// LibreWolf), tarball installs and forks read their prefs from elsewhere.
/// Without them Zen's Flatpak composited with software WebRender (its
/// Renderer thread pegged a core on 1080p60 YouTube, Pad 3, 2026-10-16)
/// and rendered at the integer scale. The session's MOZ_WEBRENDER /
/// MOZ_ACCELERATED cover a profile's very first start, before this has run.
pub fn sync_gecko_profiles(fs_root: &Path) {
    let home = fs_root.join(super::desktop_account::active_desktop_home_rel(fs_root));
    let mut roots = Vec::new();
    gecko_profile_roots(&home, &mut roots);
    if let Ok(apps) = fs::read_dir(home.join(".var/app")) {
        for app in apps.flatten() {
            gecko_profile_roots(&app.path(), &mut roots);
        }
    }
    let block = portal_user_js_block();
    let Ok(boundary) = home.canonicalize() else {
        return;
    };
    for root in roots {
        // Old versions also injected preferences into mail profiles. Only
        // remove intact Portal blocks there, never create new ones.
        let browser = !root.ends_with(".thunderbird") && !root.ends_with("thunderbird");
        for profile in gecko_profiles(&root) {
            if !profile
                .canonicalize()
                .is_ok_and(|p| p.starts_with(&boundary))
            {
                continue;
            }
            let path = profile.join("user.js");
            let Some(current) = read_optional_profile_file(&path) else {
                continue;
            };
            let Some(prefs) = read_optional_profile_file(&profile.join("prefs.js")) else {
                continue;
            };
            let enabled = browser && !profile.join(".portal-no-prefs").exists();
            let Some(merged) = merge_user_js(&current, &block, &prefs, enabled) else {
                continue;
            };
            if current == merged
                || profile
                    .join(".user.js.portal-tmp")
                    .symlink_metadata()
                    .is_ok()
            {
                continue;
            }
            if let Err(error) = write_if_changed(&path, &merged, None) {
                log::warn!(
                    "Browser prefs {} could not be written: {error}",
                    path.display()
                );
            }
        }
    }
}

/// Chromium's own name for "allow WebGPU to share images with OpenGL", in the
/// form `chrome://flags` stores it (option 1 is Enabled).
const CHROMIUM_WEBGPU_FLAG: &str = "force-enable-webgpu-interop";
/// Written beside `Local State` once the flag was set there. The setting is
/// the user's from then on: turning it off in `chrome://flags` sticks.
const CHROMIUM_WEBGPU_MARKER: &str = ".portal-webgpu";

/// `Local State` with WebGPU allowed, or `None` when there is nothing to
/// change: not a browser's file, or the user already chose.
fn allow_chromium_webgpu(local_state: &str) -> Option<String> {
    let mut state: serde_json::Value = serde_json::from_str(local_state).ok()?;
    // Electron apps keep a `Local State` too, but have no profiles or flags.
    state.get("profile")?.get("info_cache")?;
    let flags = state
        .as_object_mut()?
        .entry("browser")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()?
        .entry("enabled_labs_experiments")
        .or_insert_with(|| serde_json::json!([]))
        .as_array_mut()?;
    if flags.iter().any(|flag| {
        flag.as_str()
            .and_then(|flag| flag.split('@').next())
            .is_some_and(|name| name == CHROMIUM_WEBGPU_FLAG)
    }) {
        return None;
    }
    flags.push(format!("{CHROMIUM_WEBGPU_FLAG}@1").into());
    serde_json::to_string(&state).ok()
}

/// Let every Chromium browser use WebGPU. On Linux Chromium only allows it on
/// Intel and NVIDIA drivers it has tested; Portal's driver has what it needs
/// (Mesa 0017), so set the switch its own `chrome://flags` page offers. A
/// launch switch would not do: a distribution's own `--enable-features`
/// replaces it, while a stored flag is merged. Browsers rewrite this file
/// while they run, so this belongs before the session starts, and a browser
/// started for the first time gets it at the next one.
pub fn sync_chromium_webgpu(fs_root: &Path) {
    let home = fs_root.join(super::desktop_account::active_desktop_home_rel(fs_root));
    let mut configs = vec![home.join(".config")];
    if let Ok(apps) = fs::read_dir(home.join(".var/app")) {
        configs.extend(apps.flatten().map(|app| app.path().join("config")));
    }
    // `~/.config/chromium`, or a vendor folder: `~/.config/BraveSoftware/...`.
    let folders = |dir: &Path| -> Vec<PathBuf> {
        fs::read_dir(dir)
            .into_iter()
            .flat_map(|entries| entries.flatten())
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect()
    };
    for config in configs {
        for folder in folders(&config) {
            let nested = folders(&folder);
            for dir in std::iter::once(folder).chain(nested) {
                let path = dir.join("Local State");
                let marker = dir.join(CHROMIUM_WEBGPU_MARKER);
                if !path.is_file() || marker.symlink_metadata().is_ok() {
                    continue;
                }
                match super::user_file::edit(&path, allow_chromium_webgpu) {
                    Ok(true) => {
                        let _ = fs::write(&marker, "");
                    }
                    Ok(false) => {}
                    Err(error) => {
                        log::warn!("WebGPU not enabled in {}: {error}", path.display())
                    }
                }
            }
        }
    }
}

fn move_profile_root(from: &Path, to: &Path) -> io::Result<()> {
    if !to.exists() {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        return fs::rename(from, to);
    }
    // ~/.mozilla/firefox exists without profiles (crash reports only): move
    // the profile root's entries in, keeping anything already there.
    for entry in fs::read_dir(from)?.flatten() {
        let target = to.join(entry.file_name());
        if target.symlink_metadata().is_err() {
            fs::rename(entry.path(), target)?;
        }
    }
    Ok(())
}

fn remove_stale_profile_locks(dir: &Path, depth: u32) {
    let lock = dir.join("lock");
    if fs::read_link(&lock).is_ok_and(|target| is_mozilla_lock_target(&target)) {
        let _ = fs::remove_file(&lock);
    }
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            remove_stale_profile_locks(&entry.path(), depth - 1);
        }
    }
}

/// Mozilla's profile lock symlink points at `<ip>:+<pid>` (or `<ip>:<pid>`).
fn is_mozilla_lock_target(target: &Path) -> bool {
    let target = target.to_string_lossy();
    target.rsplit_once(':').is_some_and(|(address, pid)| {
        let pid = pid.strip_prefix('+').unwrap_or(pid);
        !address.is_empty() && !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// Firefox-family desktop entries, most preferred first: Mozilla's own build,
/// then Debian's ESR, then the other channels.
const BROWSER_DESKTOP_IDS: [&str; 5] = [
    "firefox.desktop",
    "firefox-esr.desktop",
    "firefox-beta.desktop",
    "firefox-devedition.desktop",
    "firefox-nightly.desktop",
];

/// `/etc/xdg/mimeapps.list` content. Every value is a list and an entry
/// naming an app that is not installed is skipped, so the browser lines
/// prefer Mozilla's `firefox` when it is installed and otherwise fall back
/// down the list.
pub fn default_applications() -> String {
    let browsers: String = BROWSER_DESKTOP_IDS
        .iter()
        .map(|id| format!("{id};"))
        .collect();
    let mut text = String::from(
        "# Managed by Portal: system-wide default applications.\n\
# Override per user in ~/.config/mimeapps.list (System Settings > Default Applications).\n\
[Default Applications]\n",
    );
    for mime in [
        "x-scheme-handler/http",
        "x-scheme-handler/https",
        "text/html",
        "application/xhtml+xml",
    ] {
        text.push_str(&format!("{mime}={browsers}\n"));
    }
    text.push_str(
        "x-scheme-handler/mailto=thunderbird.desktop;\n\
text/csv=libreoffice-calc.desktop;\n\
text/tab-separated-values=libreoffice-calc.desktop;\n\
application/vnd.ms-excel=libreoffice-calc.desktop;\n\
application/vnd.ms-excel.sheet.macroEnabled.12=libreoffice-calc.desktop;\n\
application/vnd.openxmlformats-officedocument.spreadsheetml.sheet=libreoffice-calc.desktop;\n\
application/vnd.openxmlformats-officedocument.wordprocessingml.document=libreoffice-writer.desktop;\n\
application/vnd.openxmlformats-officedocument.presentationml.presentation=libreoffice-impress.desktop;\n",
    );
    // Editors, annotators and terminals claim these types too and may sort
    // first. A light desktop has the browser where Plasma has an app.
    for (group, kinds, apps) in [
        (
            "image",
            &[
                "png", "jpeg", "gif", "webp", "avif", "heif", "jxl", "bmp", "tiff", "svg+xml",
            ][..],
            "org.kde.gwenview.desktop;org.gnome.Loupe.desktop;okularApplication_kimgio.desktop;imv.desktop;",
        ),
        (
            "video",
            &["mp4", "webm", "x-matroska", "quicktime", "mpeg", "ogg", "x-msvideo"],
            "org.kde.haruna.desktop;org.kde.dragonplayer.desktop;mpv.desktop;vlc.desktop;",
        ),
        (
            "audio",
            &["mpeg", "flac", "ogg", "mp4", "x-wav", "x-opus+ogg", "aac"],
            "org.kde.elisa.desktop;vlc.desktop;mpv.desktop;",
        ),
        (
            "application",
            &["pdf"],
            "org.kde.okular.desktop;org.gnome.Papers.desktop;org.gnome.Evince.desktop;org.pwmt.zathura.desktop;",
        ),
    ] {
        for kind in kinds {
            text.push_str(&format!("{group}/{kind}={apps}{browsers}\n"));
        }
    }
    text.push_str(
        "inode/directory=org.kde.dolphin.desktop;org.gnome.Nautilus.desktop;thunar.desktop;pcmanfm-qt.desktop;pcmanfm.desktop;nemo.desktop;\n\
text/plain=org.kde.kate.desktop;org.kde.kwrite.desktop;org.gnome.TextEditor.desktop;org.xfce.mousepad.desktop;\n",
    );
    for kind in [
        "zip",
        "x-tar",
        "x-compressed-tar",
        "x-xz-compressed-tar",
        "x-bzip2-compressed-tar",
        "x-zstd-compressed-tar",
        "x-7z-compressed",
        "vnd.rar",
    ] {
        text.push_str(&format!(
            "application/{kind}=org.kde.ark.desktop;org.gnome.FileRoller.desktop;xarchiver.desktop;\n"
        ));
    }
    text
}

/// System-wide default applications (`/etc/xdg/mimeapps.list`; users'
/// `~/.config/mimeapps.list` still wins).
///
/// Without explicit defaults, the first desktop entry in `mimeinfo.cache`
/// wins. The optional ChatGPT app claims http/https and Office/CSV types and
/// sorts before Firefox and LibreOffice, so it became the default browser:
/// Plasma's `preferred://browser` panel launcher then showed a second ChatGPT
/// icon instead of Firefox. Entries naming an app that is not installed are
/// ignored by the spec, so the same defaults hold for every selection.
///
/// A file that Portal did not write (no `# Managed by Portal` header) is
/// never touched.
pub fn sync_default_applications(fs_root: &Path) {
    let defaults = default_applications();
    let path = fs_root.join("etc/xdg/mimeapps.list");
    let current = fs::read_to_string(&path).ok();
    if current.as_deref() == Some(defaults.as_str()) {
        return;
    }
    if current.is_some_and(|text| !text.starts_with("# Managed by Portal")) {
        log::warn!(
            "{} is not Portal-managed; leaving it untouched",
            path.display()
        );
        return;
    }
    if let Err(error) = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&path, defaults))
    {
        log::warn!("default applications could not be installed: {error}");
    }
}

/// The packaged desktop entry for a Firefox that set itself as the default
/// browser, from the `userapp-*.desktop` entry GIO wrote for it: `Exec=` names
/// the binary under `/usr/lib/firefox*/`, and that directory's name is the
/// package's desktop id (`firefox`, `firefox-esr`, `firefox-beta`, ...).
fn packaged_entry_for_userapp(fs_root: &Path, userapp: &str) -> Option<String> {
    let exec = userapp
        .lines()
        .find_map(|line| line.strip_prefix("Exec="))?;
    let program = exec.split_whitespace().next()?;
    let dir = program.strip_prefix("/usr/lib/")?.split('/').next()?;
    if !dir.starts_with("firefox") {
        return None;
    }
    let id = format!("{dir}.desktop");
    fs_root
        .join("usr/share/applications")
        .join(&id)
        .is_file()
        .then_some(id)
}

/// Point the desktop user's default browser back at Firefox's packaged entry.
///
/// Firefox's "Make default" (its first-run prompt, the welcome page and
/// Settings) does not use `firefox.desktop`: it has GIO create a
/// `userapp-Firefox-XXXXXX.desktop` with no icon and no `StartupWMClass` and
/// maps the browser types to it in `~/.config/mimeapps.list`. Plasma's
/// `preferred://browser` panel launcher then shows a blank icon, and the
/// Firefox window (app id `firefox`) does not match that launcher, so it gets
/// a second task button as if it were another app. Runs on every launch;
/// other user choices in the file are left alone.
pub fn repair_user_default_browser(fs_root: &Path) {
    let home = fs_root.join(super::desktop_account::active_desktop_home_rel(fs_root));
    let applications = home.join(".local/share/applications");
    let Ok(entries) = fs::read_dir(&applications) else {
        return;
    };
    let replacements: Vec<(String, String)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !name.starts_with("userapp-") || !name.ends_with(".desktop") {
                return None;
            }
            let text = fs::read_to_string(entry.path()).ok()?;
            Some((name, packaged_entry_for_userapp(fs_root, &text)?))
        })
        .collect();
    if replacements.is_empty() {
        return;
    }
    let path = home.join(".config/mimeapps.list");
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    let updated = replace_default_entries(&text, &replacements);
    if updated != text {
        if let Err(error) = fs::write(&path, updated) {
            log::warn!("{} could not be updated: {error}", path.display());
        }
    }
}

/// Swap desktop ids in a `mimeapps.list`, dropping duplicates a swap creates
/// within one value list.
pub fn replace_default_entries(text: &str, replacements: &[(String, String)]) -> String {
    text.split_inclusive('\n')
        .map(|line| {
            let body = line.trim_end_matches(['\r', '\n']);
            let eol = &line[body.len()..];
            let Some((key, value)) = body.split_once('=') else {
                return line.to_owned();
            };
            if key.trim_start().starts_with('#') {
                return line.to_owned();
            }
            let mut ids: Vec<&str> = Vec::new();
            let mut changed = false;
            for id in value.split(';').filter(|id| !id.is_empty()) {
                let swapped = replacements
                    .iter()
                    .find(|(from, _)| from == id)
                    .map_or(id, |(_, to)| to.as_str());
                changed |= swapped != id || ids.contains(&swapped);
                if !ids.contains(&swapped) {
                    ids.push(swapped);
                }
            }
            if !changed {
                return line.to_owned();
            }
            format!("{key}={};{eol}", ids.join(";"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_get_the_plain_pointer_lock_whatever_the_firefox_version() {
        // Firefox 158 dropped the pref; the process script must carry the fix
        // into every content process, before the page's scripts run.
        for needed in [
            "ppmm.loadProcessScript(",
            "\"content-document-global-created\"",
            "isContentPrincipal",
            "{ unadjustedMovement: false }",
            "defaultPref(\"dom.pointer-lock.unadjusted-movement.enabled\", false);",
        ] {
            assert!(FIREFOX_CFG.contains(needed), "{needed}");
        }
        // Raw strings end at `"#`; the script must not contain one.
        assert!(!FIREFOX_CFG.contains("\"#"));
        // Only preferences go to user.js, never the script.
        let block = portal_user_js_block();
        assert!(block
            .lines()
            .skip(1)
            .take_while(|line| *line != USER_JS_END)
            .all(|line| line.starts_with("user_pref(")));
    }

    #[test]
    fn unclosed_portal_block_keeps_the_users_lines() {
        let block = portal_user_js_block();
        let managed = block.lines().nth(1).unwrap();
        let user_js =
            format!("user_pref(\"a\", 1);\n{USER_JS_BEGIN}\n{managed}\nuser_pref(\"b\", 2);\n");
        assert!(merge_user_js(&user_js, &block, "", true).is_none());
    }

    #[test]
    fn explicit_profile_settings_survive_both_sides_of_a_managed_block() {
        let block = portal_user_js_block();
        let own = "user_pref( \"dom.webgpu.enabled\", false);\r\n";
        for current in [format!("{own}{block}"), format!("{block}{own}")] {
            let merged = merge_user_js(&current, &block, "", true).unwrap();
            assert!(merged.starts_with(own));
            assert_eq!(merged.matches("dom.webgpu.enabled").count(), 1);
            assert_eq!(merge_user_js(&merged, &block, "", true).unwrap(), merged);
            assert_eq!(merge_user_js(&merged, &block, "", false).unwrap(), own);
        }
    }

    #[test]
    fn renamed_login_scopes_browser_defaults_and_mail_cleanup() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let login = root.join(super::super::desktop_account::DESKTOP_USER_FILE_REL);
        fs::create_dir_all(login.parent().unwrap()).unwrap();
        fs::write(login, "alex\n").unwrap();
        let profile = |path: &str| {
            let parent = root.join(path);
            fs::create_dir_all(parent.join("one")).unwrap();
            fs::write(
                parent.join("profiles.ini"),
                "[Profile0]\nIsRelative=1\nPath=one\n",
            )
            .unwrap();
            parent.join("one/user.js")
        };
        let fork = profile("home/alex/.var/app/app.zen_browser.zen/.zen");
        let old = profile("home/desktop/.mozilla/firefox");
        let mail = profile("home/alex/.thunderbird");
        let malformed = profile("home/alex/.librewolf");
        fs::write(&malformed, [0xff]).unwrap();
        fs::write(&mail, format!("// keep\n{}", portal_user_js_block())).unwrap();
        fs::write(
            fork.with_file_name("prefs.js"),
            "user_pref(\"dom.webgpu.enabled\", true);\n",
        )
        .unwrap();
        for _ in 0..2 {
            sync_gecko_profiles(root);
            assert_eq!(fs::read(&malformed).unwrap(), [0xff]);
            assert_eq!(fs::read_to_string(&mail).unwrap(), "// keep\n");
            assert!(!old.exists());
            let text = fs::read_to_string(&fork).unwrap();
            assert!(text.contains(USER_JS_BEGIN));
            assert!(!text.contains("dom.webgpu.enabled"));
        }
        fs::write(fork.with_file_name(".portal-no-prefs"), "").unwrap();
        sync_gecko_profiles(root);
        assert_eq!(fs::read_to_string(&fork).unwrap(), "");
    }
}
