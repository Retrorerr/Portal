//! Project Anland GPU renderer (Android-only).
//!
//! Zero-copy Plasma presentation path, kept strictly beside the stable
//! Smithay/QPainter renderer:
//!
//! ```text
//! Plasma apps -> KWin OpenGL -> Mesa freedreno/KGSL -> Android dma-buf
//!   -> GPU sync-file fence -> queueBuffer -> SurfaceFlinger
//! ```
//!
//! Selection is explicit and durable: `<APP_FILES>/renderer-mode` containing
//! `anland` selects this path, while an explicit QPainter/Smithay value keeps
//! the known-good fallback. A missing flag is initialized by the native setup
//! owner: fresh/image-only installs select Anland, while a completed legacy
//! or older v1 Portal marker without this flag stays on `QPainter` compatibility
//! and is recorded explicitly. There is deliberately **no silent renderer
//! migration** after a choice exists.
//!
//! Anland needs Qualcomm's KGSL GPU device. On any other GPU (Mali and
//! `PowerVR` Pixels, for example) the stored choice is left alone but resolves
//! to `QPainter`, so an install that already chose Anland still boots.
//!
//! Upstream reference: `third_party/anland/` (protocol, broker/consumer
//! design, hidden window ABI) + `docs/anland-*.md` as added.

pub mod anw;
pub mod broker;
pub mod consumer;
pub mod flight;
mod pacer;
pub mod protocol;
pub mod sys;
pub mod trace;
mod ubwc;
mod vsync;
mod wake;

pub use consumer::{
    note_gamepad_input, AnlandConfig, AnlandKeySink, AnlandPointerSink, AnlandSession,
};

use std::ffi::c_void;
use std::sync::Arc;

/// Renderer selection. `Smithay` is the preserved `QPainter` fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RendererKind {
    Smithay,
    Anland,
}

/// Debug builds only: while this file exists in app files, Portal behaves as
/// if the device had no KGSL GPU, so a GPU-less first install can be tested
/// on an Adreno device.
#[cfg(feature = "portal-debug")]
pub const EMULATE_NO_GPU_FILE: &str = "emulate-no-gpu";

/// Whether the Adreno KGSL device Anland and Turnip drive exists.
pub fn kgsl_available() -> bool {
    #[cfg(feature = "portal-debug")]
    if std::path::Path::new(crate::core::config::APP_FILES_ROOT)
        .join(EMULATE_NO_GPU_FILE)
        .exists()
    {
        return false;
    }
    std::path::Path::new(crate::core::drm_nodes::KGSL_DEVICE).exists()
}

/// Anland on a device without KGSL can never present a frame.
fn without_kgsl(kind: RendererKind) -> RendererKind {
    if kind == RendererKind::Anland && !kgsl_available() {
        log::info!("anland.renderer=smithay-qpainter (no KGSL GPU on this device)");
        return RendererKind::Smithay;
    }
    kind
}

/// A distribution whose `KWin` has no `QPainter` compositor (Arch) never starts
/// a desktop on the `QPainter` renderer, so a stored `QPainter` choice (inherited
/// from Main, malformed, or a legacy default) resolves to Anland wherever
/// Anland can run. The stored choice is left as it is, as with
/// [`without_kgsl`].
fn for_distro(kind: RendererKind) -> RendererKind {
    // A console is a single client of Portal's outer Wayland server. Do
    // not change the stored graphics preference for later desktop installs.
    if crate::core::config::active_distro() == crate::core::distro::GuestDistro::ArchArm
        && crate::core::distro::arch_console_selected(&crate::core::config::rootfs())
    {
        return RendererKind::Smithay;
    }
    let distro = crate::core::config::active_distro();
    if kind == RendererKind::Smithay && !distro.has_qpainter_compositor() && kgsl_available() {
        log::info!(
            "anland.renderer=anland-gpu ({} has no QPainter compositor)",
            distro.display_name()
        );
        return RendererKind::Anland;
    }
    kind
}

/// Workspace-scoped flag file selecting the renderer (content `anland`).
pub fn mode_flag_path() -> std::path::PathBuf {
    crate::core::config::workspace_dir().join(crate::core::renderer_policy::RENDERER_MODE_FILE)
}

/// Workspaces used to share Main's flag. One without a flag of its own keeps
/// that shared choice: a missing flag on a completed runtime would otherwise
/// read as the legacy `QPainter` fallback and silently change its renderer.
fn inherit_shared_renderer_mode() {
    let path = mode_flag_path();
    let shared = std::path::Path::new(crate::core::config::APP_FILES_ROOT)
        .join(crate::core::renderer_policy::RENDERER_MODE_FILE);
    if path == shared || std::fs::symlink_metadata(&path).is_ok() {
        return;
    }
    let Ok(contents) = std::fs::read(&shared) else {
        return;
    };
    match crate::core::provisioning::write_atomic(&path, &contents) {
        Ok(()) => log::info!("renderer-mode inherited from Main for this workspace"),
        Err(error) => log::warn!("renderer-mode could not be inherited from Main: {error:#}"),
    }
}

/// Resolve the active renderer. Missing state defaults to Anland only for
/// fresh/uninitialised state; a completed Portal runtime without the flag
/// keeps the historical `QPainter` compatibility path. Installation setup calls
/// [`ensure_renderer_mode`] to make that choice durable before the completion
/// marker is committed.
pub fn active_renderer() -> RendererKind {
    inherit_shared_renderer_mode();
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    let runtime = artifact.classify_runtime(&crate::core::config::rootfs());
    let kind = match crate::core::renderer_policy::resolve_renderer_mode(&mode_flag_path(), runtime)
    {
        Ok(crate::core::renderer_policy::RendererSelection::Anland) => RendererKind::Anland,
        Ok(crate::core::renderer_policy::RendererSelection::QPainter) => RendererKind::Smithay,
        Err(error) => {
            log::error!(
                "renderer-mode could not be read (using safe QPainter recovery): {error:#}"
            );
            RendererKind::Smithay
        }
    };
    match kind {
        RendererKind::Anland => {
            log::info!("anland.renderer=anland-gpu selected (durable renderer-mode policy)");
        }
        RendererKind::Smithay => {
            log::info!("anland.renderer=smithay-qpainter (explicit/legacy-safe fallback)");
        }
    }
    without_kgsl(for_distro(kind))
}

/// Initialize or validate the durable renderer selection used by setup and
/// committed-install handoff. Existing values, including explicit fallback
/// values and malformed legacy values, are preserved; only missing state is
/// initialized according to the runtime's Portal classification.
pub fn ensure_renderer_mode() -> anyhow::Result<RendererKind> {
    inherit_shared_renderer_mode();
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    let runtime = artifact.classify_runtime(&crate::core::config::rootfs());
    let selection = crate::core::renderer_policy::ensure_renderer_mode(&mode_flag_path(), runtime)?;
    Ok(without_kgsl(for_distro(match selection {
        crate::core::renderer_policy::RendererSelection::Anland => RendererKind::Anland,
        crate::core::renderer_policy::RendererSelection::QPainter => RendererKind::Smithay,
    })))
}

/// Explicit repair action: select Anland even when an existing Portal install
/// previously chose (or implicitly fell back to) `QPainter`. Normal startup
/// must continue through [`ensure_renderer_mode`]; only the user-requested
/// graphics repair, and first setup undoing its own compatibility retry,
/// may intentionally change an existing choice.
pub fn force_anland_renderer() -> anyhow::Result<RendererKind> {
    anyhow::ensure!(kgsl_available(), "this device has no KGSL GPU for Anland");
    let selection = crate::core::renderer_policy::set_renderer_mode(
        &mode_flag_path(),
        crate::core::renderer_policy::RendererSelection::Anland,
    )?;
    anyhow::ensure!(
        selection == crate::core::renderer_policy::RendererSelection::Anland,
        "explicit Anland renderer selection did not persist"
    );
    Ok(RendererKind::Anland)
}

/// First setup only: the accelerated first session failed on this device,
/// so setup retries it on the `QPainter` renderer, which needs nothing from
/// the GPU stack. The Return screen offers the Anland repair afterwards.
pub fn select_compatibility_renderer() -> anyhow::Result<()> {
    let selection = crate::core::renderer_policy::set_renderer_mode(
        &mode_flag_path(),
        crate::core::renderer_policy::RendererSelection::QPainter,
    )?;
    anyhow::ensure!(
        selection == crate::core::renderer_policy::RendererSelection::QPainter,
        "compatibility renderer selection did not persist"
    );
    log::warn!("anland.renderer=smithay-qpainter selected by first setup after a failed accelerated session");
    Ok(())
}

pub fn is_anland_requested() -> bool {
    matches!(active_renderer(), RendererKind::Anland)
}

/// Host side of the broker socket, bound into the guest at
/// [`guest_socket_path`].
pub fn host_socket_path() -> std::path::PathBuf {
    std::path::Path::new(crate::core::config::APP_FILES_ROOT).join("anland/display.sock")
}

/// Guest-visible broker socket (via the session's `--bind`).
pub fn guest_socket_path() -> &'static str {
    "/tmp/anland/display.sock"
}

/// Mesa freedreno/KGSL environment for the Anland guest session.
///
/// This mirrors the upstream `anland-termux` session recipe
/// (`MESA_LOADER_DRIVER_OVERRIDE=kgsl TURNIP_KMD=kgsl GALLIUM_DRIVER=freedreno
/// FD_FORCE_KGSL=1 XWAYLAND_FORCE_KGSL_SURFACELESS=1`). `EGL_PLATFORM` is
/// deliberately NOT set (it forces `QtQuick` software fallback with
/// `OffscreenQuickView` texture failures).
///
/// The hardware path needs three guest-side pieces beyond these variables:
/// the lfdevs `KWin` stack (runtime overlay), the `mesa-kgsl-layer` overlay
/// (lfdevs Mesa 26.3 with the kgsl winsys; stock Mesa has no kgsl winsys at
/// all), and the `drmshim.so` preload, which presents the (sandbox-denied)
/// render node backed by the real /dev/kgsl-3d0 and answers the DRM version
/// probe so Mesa selects the kgsl winsys. `ANLAND_NO_DRM_DEVICE` is NOT set
/// here: the accelerated configuration is the default.
///
/// Emergency software fallback: if `<guest>/var/lib/localdesktop/kwin-glmode`
/// contains `sw`, the `KWin` wrapper forces surfaceless software rendering
/// instead (see `software_gl_fallback_requested`). That mode is explicitly
/// labelled everywhere (bare-frame READY evidence, relaxed first-frame
/// watchdog) and must never silently become the default.
/// - `XWAYLAND_FORCE_KGSL_SURFACELESS=1`: the `-91` `XWayland`'s KGSL glamor
///   backend instead of GBM (which cannot work without a render node).
///   Proven: `Xwayland glamor: using KGSL surfaceless EGL backend`.
/// - `MOZ_ENABLE_WAYLAND=1`: native Wayland backend for Firefox and
///   Thunderbird (per-launch overrides can still force X11 for A/B tests).
pub fn guest_mesa_env() -> Vec<(String, String)> {
    let mut env = vec![
        ("MESA_LOADER_DRIVER_OVERRIDE".into(), "kgsl".into()),
        ("GALLIUM_DRIVER".into(), "freedreno".into()),
        ("FD_FORCE_KGSL".into(), "1".into()),
        // PR #85 opt-in: expose linear dma-buf import/export on KGSL.
        ("FD_KGSL_ENABLE_DMABUF".into(), "1".into()),
        // Keep KGSL implicit sync on for the whole session. Freedreno turns it
        // off for a pipe after its first submit with a sync-file fence (Mesa
        // 26.3: in or out, 27: in only). KWin exports an out-fence for every
        // Anland frame, so with ANLAND_SKIP_IMPLICIT_SYNC_WAIT it sampled
        // client buffers the client's GPU had not finished, and output
        // buffers kept the stale content (Firefox strips that flickered
        // between frames). Mesa KGSL patch 0008 does the same for new layers.
        ("disable_explicit_sync_heuristic".into(), "true".into()),
        ("TURNIP_KMD".into(), "kgsl".into()),
        ("XWAYLAND_FORCE_KGSL_SURFACELESS".into(), "1".into()),
        // Flatpak apps get Portal's KGSL Mesa through the
        // org.freedesktop.Platform.GL.portal extension (installed by
        // portal-system-services) and the runtime's own Mesa (llvmpipe)
        // otherwise. The extension derives the kgsl driver from
        // FD_FORCE_KGSL, since the session's MESA_LOADER_DRIVER_OVERRIDE
        // and GALLIUM_DRIVER are unset in sandboxes: stock Mesa can't use
        // them.
        ("FLATPAK_GL_DRIVERS".into(), "portal:default:host".into()),
        // Firefox backend selection: native Wayland. With the forced
        // WebRender prefs (see core::guest_browser), Firefox 140 on
        // Wayland composites on the GPU (about:support `Compositing:
        // WebRender`, WebGL on freedreno); only its DMABUF feature fails
        // (no DRM device), which gates VA-API but not compositing. Against
        // X11 it paces to KWin's frame callbacks instead of a free-running
        // timer and skips the Xwayland hop: an animated page cost ~6 s of
        // CPU per 10 s instead of ~11 s (Pad 3, 2026-09-27).
        ("MOZ_ENABLE_WAYLAND".into(), "1".into()),
        // Firefox finds its DRM render device through EGL_EXT_device_drm_render
        // _node, which Mesa's kgsl winsys does not report, so its DMABUF
        // feature stays off ("missing DRM render device") even though the
        // fake render node (see `fake_drm_binds`) opens through drmshim.
        // Naming the node turns DMABUF on: fullscreen WebGL used ~35% less CPU
        // (Pad 3, 2026-09-29). Gecko-only, so Thunderbird gets it too.
        ("MOZ_DRM_DEVICE".into(), "/dev/dri/renderD128".into()),
        // Gecko's gfxInfo can't identify the Adreno (no real DRM device) and
        // falls back to software WebRender unless forced. The prefs in
        // core::guest_browser cover the profiles Portal finds, but a profile's
        // first start (a just-installed Flatpak, tarball or fork such as Zen
        // or LibreWolf) only sees the environment: Zen's Flatpak pegged its
        // Renderer thread on software WebRender playing 1080p60 YouTube.
        ("MOZ_WEBRENDER".into(), "1".into()),
        ("MOZ_ACCELERATED".into(), "1".into()),
        // Gecko shared memory: the parent tests memfd by reopening one
        // read-only through /proc/self/fd, which Android's SELinux denies
        // on some devices (Galaxy Z Fold5, kernel 5.15). The parent then
        // falls back to unsealed POSIX shm while content processes, which
        // skip that test, still demand F_SEAL_SHRINK on every handle; each
        // rejects the parent's ("not safe to map") and every tab crashes.
        // Without seals both sides agree; the seal only guards against a
        // SIGBUS from a shrunk file. Gecko-only, so Thunderbird too.
        ("MOZ_SHM_NO_SEALS".into(), "1".into()),
        // SDL2 prefers X11 even under Wayland. Through Xwayland a
        // SuperTuxKart race cost ~17% of a core in Xwayland alone; natively
        // it runs at the same full-panel resolution and frame rate without
        // it. X11 stays as the fallback for SDL builds without Wayland.
        ("SDL_VIDEODRIVER".into(), "wayland,x11".into()),
        // XInput2 for X11 clients: KWin forwards native touch through the
        // xwayland-touch XI2 device (direct touch, 20 slots, server-verified
        // via xinput). Without this Firefox X11 only sees KWin's pointer
        // emulation (tap works, drag/scroll/pinch don't).
        ("MOZ_USE_XINPUT2".into(), "1".into()),
        // XWayland build selection consumed by the KWin wrapper (Portal
        // build default; staged builds only after SHA validation, otherwise
        // deterministic stock fallback before Plasma).
        (
            "LOCALDESKTOP_XWAYLAND_VARIANT".into(),
            xwayland_variant().as_env().to_string(),
        ),
        // GTK_IM_MODULE is deliberately unset. GTK then picks per display:
        // native Wayland clients (Firefox) use text-input-v3 through KWin
        // and portal-ime-bridge like Qt does, X11 clients get IBus (its
        // locale default "*"), whose Portal engine bridges editable focus
        // to the Android IME. "ibus" sent Wayland GTK through IBus too, so
        // they had no keyboard whenever ibus-daemon was not up, and
        // "wayland:ibus" crashes GTK 3 on X11 (verified on device).
        ("ANLAND_SOCKET".into(), guest_socket_path().into()),
        ("ANLAND".into(), "1".into()),
        // KWin applies a client's dma-buf commit at once instead of polling
        // the buffer until the client's GPU is done (KWin patch 0013): EGL
        // implicit sync makes the composite wait for that rendering on the
        // GPU, and the consumer hears of the damage a client frame earlier.
        // `kwin_sync_wait=1` in anland-tuning restores the wait.
        (
            "ANLAND_SKIP_IMPLICIT_SYNC_WAIT".into(),
            if consumer::tuning_value("kwin_sync_wait").is_some_and(|v| v != 0) {
                "0"
            } else {
                "1"
            }
            .into(),
        ),
        // The audio engine has no host counterpart yet; skip it entirely.
        ("ANLAND_DISABLE_AUDIO".into(), "1".into()),
        // The Portal Stylus is a tablet tool; KWin gives it to clients
        // without zwp_tablet_v2 as pointer motion and left clicks instead of
        // dropping it.
        ("KWIN_WAYLAND_EMULATE_TABLET".into(), "1".into()),
        // Qt 5's X11 plugin places pens from XI2 valuators and maps them with
        // the wrong scale under Qt high-DPI scaling, which offsets Krita's
        // strokes from the pen. The event coordinates are right (and still
        // sub-pixel); Qt 6 is unaffected.
        ("QT_XCB_TABLET_LEGACY_COORDINATES".into(), "1".into()),
        // KWIN_GL_DEBUG is deliberately NOT set: it enables every GL_KHR_debug
        // message class (performance/other included), making Mesa format and
        // deliver driver chatter through KWin's callback on the compositing
        // hot path. KWin still receives GL errors without it.
    ];
    if !crate::core::config::active_distro().uses_host_mesa_layer() {
        // Native Arch KWin 6.8+ opens the fake DRM render node via drmshim.so
        // when explicitly directed to /dev/dri/renderD128.
        env.push(("KWIN_RENDER_NODES".into(), "/dev/dri/renderD128".into()));
    }
    env
}

/// Validate the host-side Anland launch contract without probing or starting
/// a guest session. The actual Mesa bytes are checked by `mesa_layer`; this
/// function makes sure the environment and bind targets that `launch()` will
/// use still describe the accelerated X11/XWayland path.
pub fn validate_launch_contract() -> anyhow::Result<()> {
    let environment = guest_mesa_env();
    for (name, value) in [
        ("MESA_LOADER_DRIVER_OVERRIDE", "kgsl"),
        ("GALLIUM_DRIVER", "freedreno"),
        ("FD_FORCE_KGSL", "1"),
        ("FD_KGSL_ENABLE_DMABUF", "1"),
        ("disable_explicit_sync_heuristic", "true"),
        ("TURNIP_KMD", "kgsl"),
        ("XWAYLAND_FORCE_KGSL_SURFACELESS", "1"),
        // Firefox runs natively on Wayland; see guest_mesa_env.
        ("MOZ_ENABLE_WAYLAND", "1"),
        ("ANLAND", "1"),
        ("ANLAND_SOCKET", guest_socket_path()),
    ] {
        anyhow::ensure!(
            environment.iter().any(|(actual_name, actual_value)| {
                actual_name == name && actual_value == value
            }),
            "Anland launch environment is missing {name}={value}"
        );
    }

    if crate::core::config::active_distro().uses_host_mesa_layer() {
        let binds = session_binds();
        anyhow::ensure!(
            binds.iter().any(|bind| {
                bind.guest_path
                    .to_str()
                    .is_some_and(|path| path.starts_with("/usr/lib/aarch64-linux-gnu/libgallium-"))
            }),
            "Anland Mesa bind is missing for the gallium core"
        );
        for guest_path in [
            "/usr/lib/aarch64-linux-gnu/dri",
            "/usr/lib/aarch64-linux-gnu/gbm",
            "/usr/lib/aarch64-linux-gnu/libvulkan_freedreno.so",
            "/usr/lib/aarch64-linux-gnu/libEGL_mesa.so.0.0.0",
            "/usr/lib/aarch64-linux-gnu/libEGL_mesa.so.0",
            "/usr/lib/aarch64-linux-gnu/libGLX_mesa.so.0.0.0",
            "/usr/lib/aarch64-linux-gnu/libGLX_mesa.so.0",
            "/usr/lib/aarch64-linux-gnu/libgbm.so.1.0.0",
            "/usr/lib/aarch64-linux-gnu/libgbm.so.1",
            "/usr/share/vulkan/icd.d",
            "/usr/share/drirc.d",
        ] {
            anyhow::ensure!(
                binds
                    .iter()
                    .any(|bind| bind.guest_path == std::path::Path::new(guest_path)),
                "Anland Mesa bind is missing for {guest_path}"
            );
        }
    } else {
        let rootfs = crate::core::config::rootfs();
        for rel in [
            "usr/lib/libEGL_mesa.so.0",
            "usr/lib/libGLX_mesa.so.0",
            "usr/lib/libgbm.so.1",
            "usr/lib/libvulkan_freedreno.so",
        ] {
            anyhow::ensure!(
                rootfs.join(rel).exists(),
                "Arch native KGSL Mesa library is missing from rootfs: /{rel}"
            );
        }
    }
    Ok(())
}

/// Guest flag selecting the emergency software-GL fallback (`sw`) instead of
/// the default hardware-accelerated path. Read by the `KWin` wrapper (which
/// forces the surfaceless environment) and mirrored host-side so readiness
/// and watchdog policy match the actual renderer. Absent (or anything else)
/// means hardware: genuine fenced evidence is required as usual.
pub fn kwin_glmode_flag_path() -> std::path::PathBuf {
    crate::core::config::rootfs().join("var/lib/localdesktop/kwin-glmode")
}

/// True only when the explicit emergency software fallback is requested.
/// The hardware path (default) keeps the tight fence watchdog and requires
/// fenced READY evidence; the software path (llvmpipe, CPU-synchronous)
/// labels bare frames honestly and allows a long cold first-frame budget.
pub fn software_gl_fallback_requested() -> bool {
    std::fs::read_to_string(kwin_glmode_flag_path())
        .is_ok_and(|s| s.trim().eq_ignore_ascii_case("sw"))
}

/// `XWayland` build selection. `Portal` (default) serves the pinned -91 build
/// with Portal 0006 (no window-buffer leak in the KGSL frame-callback
/// recovery) from `/usr/local/lib/portal-xwayland-default`; `Stock` is the untouched `/usr/bin/Xwayland`, which the wrapper also uses
/// whenever a staged build fails its SHA gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XwaylandVariant {
    Portal,
    Stock,
}

impl XwaylandVariant {
    /// Value passed to the guest as `LOCALDESKTOP_XWAYLAND_VARIANT`.
    pub fn as_env(self) -> &'static str {
        match self {
            Self::Portal => "portal",
            Self::Stock => "stock",
        }
    }
}

/// Parse an xwayland-variant flag value (case-insensitive, trimmed): the
/// word `stock` selects stock; anything else, including absent/unreadable
/// and the retired `candidate`, is `Portal`. Pure function for unit tests.
pub fn parse_xwayland_variant(raw: &str) -> XwaylandVariant {
    match raw.trim().to_ascii_lowercase().as_str() {
        "stock" => XwaylandVariant::Stock,
        _ => XwaylandVariant::Portal,
    }
}

/// App-private flag file selecting the `XWayland` variant (content `stock`;
/// absent or anything else means the Portal build).
pub fn xwayland_variant_flag_path() -> std::path::PathBuf {
    std::path::Path::new(crate::core::config::APP_FILES_ROOT).join("xwayland-variant")
}

/// Resolve the active `XWayland` variant, logging the decision. The guest
/// session receives it as `LOCALDESKTOP_XWAYLAND_VARIANT`; the `KWin` wrapper
/// enforces stock-on-any-doubt (missing/corrupt/wrong-SHA staging).
pub fn xwayland_variant() -> XwaylandVariant {
    let variant = std::fs::read_to_string(xwayland_variant_flag_path())
        .map_or(XwaylandVariant::Portal, |s| parse_xwayland_variant(&s));
    log::info!(
        "anland.xwayland={} (write 'stock' to xwayland-variant to switch; wrapper SHA-gates staging)",
        variant.as_env()
    );
    variant
}

/// Bind mounts for the Anland guest session: broker socket dir + Mesa overlay.
pub fn session_binds() -> Vec<crate::core::runtime::BindMount> {
    use crate::core::runtime::BindMount;
    let files = std::path::Path::new(crate::core::config::APP_FILES_ROOT);
    let mut binds = vec![BindMount::new(files.join("anland"), "/tmp/anland")];
    if crate::core::config::active_distro().uses_host_mesa_layer() {
        let mesa = files.join("mesa-kgsl-layer");
        // Mesa overlay: lfdevs Mesa (kgsl winsys) over stock paths. Each entry
        // is skipped when the layer file is absent so QPainter sessions and
        // layer-less installs are unaffected (KWin then cannot do GPU and the
        // session fails closed instead of silently falling back).
        let lib = mesa.join("usr/lib/aarch64-linux-gnu");
        let share = mesa.join("usr/share");
        // The gallium core is named after its Mesa version, which changes when
        // Portal refreshes the layer; its drivers link it by that name.
        let gallium = crate::core::mesa_layer::gallium_library(&mesa)
            .unwrap_or_else(|_| "libgallium-26.3.0-devel.so".to_owned());
        let gallium_guest = format!("/usr/lib/aarch64-linux-gnu/{gallium}");
        let pairs = [
            (lib.join("dri"), "/usr/lib/aarch64-linux-gnu/dri"),
            (lib.join(&gallium), gallium_guest.as_str()),
            (
                lib.join("libvulkan_freedreno.so"),
                "/usr/lib/aarch64-linux-gnu/libvulkan_freedreno.so",
            ),
            (
                lib.join("libEGL_mesa.so.0.0.0"),
                "/usr/lib/aarch64-linux-gnu/libEGL_mesa.so.0.0.0",
            ),
            // Matched GLX dispatch for X11 clients: stock glvnd libGL stays,
            // but it must load the layer's libGLX_mesa (26.3) so the DRI driver
            // (layer kgsl_dri 26.3) matches its loader. Without this, GLX falls
            // back to llvmpipe (proven via glxinfo on :1).
            (
                lib.join("libGLX_mesa.so.0.0.0"),
                "/usr/lib/aarch64-linux-gnu/libGLX_mesa.so.0.0.0",
            ),
            (
                lib.join("libgbm.so.1.0.0"),
                "/usr/lib/aarch64-linux-gnu/libgbm.so.1.0.0",
            ),
            // SONAME entries: the loader resolves DT_NEEDED by SONAME, so the
            // real-name files above are dead weight unless these names resolve
            // to the layer too (otherwise stock libgbm/EGL/GLX silently win and
            // the layer never engages; proven via LD_DEBUG).
            (
                lib.join("libgbm.so.1"),
                "/usr/lib/aarch64-linux-gnu/libgbm.so.1",
            ),
            (
                lib.join("libEGL_mesa.so.0"),
                "/usr/lib/aarch64-linux-gnu/libEGL_mesa.so.0",
            ),
            (
                lib.join("libGLX_mesa.so.0"),
                "/usr/lib/aarch64-linux-gnu/libGLX_mesa.so.0",
            ),
            (lib.join("gbm"), "/usr/lib/aarch64-linux-gnu/gbm"),
            (share.join("vulkan/icd.d"), "/usr/share/vulkan/icd.d"),
            (share.join("drirc.d"), "/usr/share/drirc.d"),
        ];
        // Only for layers from before the driver had one source.
        let turnip = files.join(crate::android::guest::overlays::TURNIP_FILE);
        let own_turnip = !crate::core::mesa_layer::is_complete_driver(&mesa) && turnip.exists();
        for (host, guest) in pairs {
            if guest == "/usr/lib/aarch64-linux-gnu/libvulkan_freedreno.so"
                && host.exists()
                && own_turnip
            {
                binds.push(BindMount::new(turnip.clone(), guest));
            } else if host.exists() {
                binds.push(BindMount::new(host, guest));
            }
        }
        binds.extend(crate::android::guest::mesa_layer::release_bind());
    }
    binds.extend(fake_drm_binds(files));
    binds.extend(fake_pci_binds(files));
    binds.extend(fake_video_binds());
    binds
}

/// `/dev/video0..3` for the Portal cameras.
///
/// Apps find cameras by opening these names; the session's portal-v4l2.so
/// preload hands the opens to `PipeWire`'s V4L2 emulation, which maps
/// `/dev/videoN` to the N-th camera node. The emulation `realpath()`s the
/// name first, so it must be a real file and not a symlink: `/dev/null` is
/// bound over each one, which also answers "not a camera" (ENOTTY) to apps
/// running without the preload or when there is no camera behind a number.
fn fake_video_binds() -> Vec<crate::core::runtime::BindMount> {
    use crate::core::runtime::BindMount;

    (0..4)
        .map(|index| format!("/dev/video{index}"))
        .filter(|guest| std::fs::metadata(guest).is_err())
        .map(|guest| BindMount::new(std::path::PathBuf::from("/dev/null"), guest))
        .collect()
}

/// An empty PCI device list over `/proc/bus/pci/devices`, which the app
/// sandbox cannot read.
///
/// libpci's default error handler calls `exit(1)` when that file cannot be
/// opened, and Chromium's GPU info collection goes through libpci: Steam's
/// GPU process (CEF) died that way six times on every start and Steam drew
/// its UI in software. With an empty list, libpci finds no devices and CEF
/// composites on the GPU through ANGLE. `lspci` stops failing too.
fn fake_pci_binds(files: &std::path::Path) -> Vec<crate::core::runtime::BindMount> {
    use crate::core::runtime::BindMount;

    const GUEST_PATH: &str = "/proc/bus/pci/devices";
    if std::fs::File::open(GUEST_PATH).is_ok() {
        return Vec::new();
    }
    let devices = files.join("fake-pci/devices");
    let created = devices
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            if devices.metadata().is_ok_and(|meta| meta.len() == 0) {
                Ok(())
            } else {
                std::fs::write(&devices, "")
            }
        });
    match created {
        Ok(()) => vec![BindMount::new(devices, GUEST_PATH)],
        Err(error) => {
            log::warn!("fake PCI device list could not be created: {error}");
            Vec::new()
        }
    }
}

/// Fake DRM render node for libdrm clients (see `core::drm_nodes`).
///
/// The app sandbox denies `/dev/dri`, so anything enumerating DRM nodes
/// through libdrm finds nothing: Chromium/Electron (which bundle libdrm)
/// then drop to software compositing and WebGL readback. The tree is built
/// from the kgsl node's real device number, because `KWin` advertises that
/// number as its dmabuf main device and clients resolve it through
/// `/sys/dev/char/<major>:<minor>/device/drm`. Skipped when the device is
/// absent so a phone without KGSL is left exactly as before.
fn fake_drm_binds(files: &std::path::Path) -> Vec<crate::core::runtime::BindMount> {
    use crate::core::drm_nodes;
    use crate::core::runtime::BindMount;
    use std::os::unix::fs::MetadataExt;

    let rdev = match std::fs::metadata(drm_nodes::KGSL_DEVICE) {
        Ok(meta) => meta.rdev(),
        Err(error) => {
            log::info!(
                "anland.drm-nodes skipped: {} unavailable ({error})",
                drm_nodes::KGSL_DEVICE
            );
            return Vec::new();
        }
    };
    let sys = std::path::Path::new("/sys");
    match drm_nodes::build_fake_drm_tree(&files.join("fake-drm"), sys, rdev) {
        Ok(tree) => {
            log::info!(
                "anland.drm-nodes fake render node for kgsl {}:{} sysfs_hidden={}",
                tree.major,
                tree.minor,
                tree.char_dir.is_some()
            );
            tree.pairs()
                .into_iter()
                .map(|(host, guest)| BindMount::new(host, guest))
                .collect()
        }
        Err(error) => {
            log::warn!("anland.drm-nodes could not build the fake DRM tree: {error}");
            Vec::new()
        }
    }
}

/// Create the winit window for Anland mode and return it with the raw
/// `ANativeWindow` pointer. No EGL surface is created: the window stays on
/// the CPU API for `dequeueBuffer`/`queueBuffer`.
pub fn create_window(
    event_loop: &winit::event_loop::ActiveEventLoop,
) -> Result<(Arc<winit::window::Window>, *mut c_void), String> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    #[allow(deprecated)]
    let window = Arc::new(
        event_loop
            .create_window(winit::window::WindowAttributes::default())
            .map_err(|e| format!("Anland create_window failed: {e}"))?,
    );
    let handle = window
        .window_handle()
        .map(|h| h.as_raw())
        .map_err(|e| format!("Anland window handle failed: {e}"))?;
    match handle {
        RawWindowHandle::AndroidNdk(h) => {
            // Lifecycle evidence: the GameActivity
            // SurfaceView ANativeWindow backing this Winit window. Anland
            // acquires and owns it for this surface generation; suspend
            // joins surface workers and releases it before Android destroys
            // the surface while the persistent broker/session remains alive.
            let ptr = h.a_native_window.as_ptr();
            log::info!("Anland create_window: AndroidNdk a_native_window={ptr:p}");
            Ok((window, ptr))
        }
        other => Err(format!("Anland requires AndroidNdk window, got {other:?}")),
    }
}
