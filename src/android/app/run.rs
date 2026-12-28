use super::build::{PolarBearApp, PolarBearBackend};
use super::touchpad_scroll;
use crate::android::{
    accessibility::{self, AppUserEvent},
    backend::{
        pipewire_standalone_aaudio,
        status::{ErrorVariant, RecoveryAction, StatusBackend},
        wayland::{
            bind, centralize, centralize_injected_keyboard, configure_toplevel, handle,
            write_guest_output_state, CentralizedEvent, State,
        },
    },
    guest::launch::{
        is_running, launch, stop, take_failure, take_restart_request, take_session_ended,
    },
    ime, typing,
    utils::{
        compose_overlay, ndk,
        recovery_screen::{self, RecoveryKind},
        webview_handoff,
    },
};
use crate::core::android_input::committed_ascii_to_key_events;
use crate::core::config;
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::utils::Transform;
use std::sync::atomic::{AtomicU64, Ordering};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::window::WindowId;

/// Fresh surfaces a returning desktop may ask for before Portal gives it up.
const MAX_REATTACH_ATTEMPTS: u32 = 5;

fn configure_output(backend: &mut crate::android::backend::wayland::WaylandBackend) {
    let Some(winit) = backend.graphic_renderer.as_ref() else {
        return;
    };

    let window_size = winit.window_size();
    // Zero/invalid means the Android surface is temporarily unavailable:
    // preserve last valid state and resume on the next valid size. Never turn
    // 0 into fake 1px desktop geometry.
    if !crate::core::presentation::is_valid_host_size(window_size.w, window_size.h) {
        log::warn!(
            "configure_output: ignoring invalid Android surface {}x{}; preserving last valid {:?}",
            window_size.w,
            window_size.h,
            backend
                .compositor
                .state
                .authoritative_display_state
                .physical_size,
        );
        return;
    }
    let size = (window_size.w, window_size.h);
    let density_dpi = ndk::density_dpi(&backend.android_app).max(1);
    // Not `winit.scale_factor()`: that reads `AConfiguration`, which still reports the 160 dpi
    // default on the first launch and only becomes accurate after a configuration change.
    let guest_scale_factor = ndk::scale_factor(&backend.android_app);
    backend.guest_scale_factor = guest_scale_factor;
    // Report Android's effective app refresh, independently of the requested maximum.
    let observed = ndk::refresh_rate_millihz(&backend.android_app);
    if crate::core::android_integration::is_valid_refresh_millihz(observed) {
        backend.physical_refresh_millihz = observed;
        let state = &mut backend.compositor.state.authoritative_display_state;
        state.note_physical_refresh_millihz(observed);
    }
    backend
        .compositor
        .state
        .authoritative_display_state
        .refresh_rate_millihz = backend.refresh_rate_millihz;
    backend.compositor.state.size = size.into();

    // Mutate the existing authoritative state in place so resize generations,
    // requested configures, committed guest geometry and Plasma scale survive
    // suspend/resume. A fresh `new()` here would reset generation to 0 and
    // discard transitional guest state.
    let host_changed = {
        let state = &mut backend.compositor.state.authoritative_display_state;
        // Density is panel metadata, never rewrites Plasma scale/guest.
        state.update_density_dpi(density_dpi);
        // Host target: bumps generation only on real change, coalesces repeats.
        let changed = state
            .try_update_physical_size(window_size.w, window_size.h)
            .is_some();
        // Explicit display-configuration refresh (not the render path):
        // mtime-cached, parses JSON only when kwinoutputconfig.json changed.
        if crate::android::backend::wayland::output_state::sync_kwin_output_scale(state) {
            crate::android::backend::wayland::log_presentation_state(
                "plasma-scale",
                &backend.compositor.state,
            );
        }
        changed
    };
    let display_state = backend.compositor.state.authoritative_display_state;
    backend.compositor.state.coordinate_transform = display_state.coordinate_transform();
    let uniform = display_state.uniform_presentation_scale();
    backend.compositor.state.kwin_surface_scale = (uniform, uniform);
    {
        let snapshot = backend
            .compositor
            .state
            .authoritative_display_state
            .presentation_snapshot();
        backend.button_tracker.reevaluate(&snapshot);
    }
    if host_changed {
        crate::android::backend::wayland::log_presentation_state(
            "host-resize",
            &backend.compositor.state,
        );
    }

    let physical_size_mm = display_state.physical_size_mm();

    let output = backend
        .compositor
        .output
        .get_or_insert_with(|| {
            Output::new(
                "Portal Wayland Compositor".into(),
                PhysicalProperties {
                    size: physical_size_mm.into(),
                    subpixel: Subpixel::HorizontalRgb,
                    make: "Portal".into(),
                    model: config::VERSION.into(),
                },
            )
        })
        .clone();

    backend.compositor.state.output = Some(output.clone());

    if backend.compositor.output_global.is_none() {
        let dh = backend.compositor.display.handle();
        backend.compositor.output_global = Some(output.create_global::<State>(&dh));
    }

    // Stable nominal mode: VRR physical changes never reach this `Mode`.
    let mode = Mode {
        size: size.into(),
        refresh: backend.refresh_rate_millihz,
    };
    output.set_preferred(mode);
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        Some(Scale::Integer(1)),
        Some((0, 0).into()),
    );
    let guest_scale = display_state.baseline_density_scale().round().max(1.0) as i32;
    write_guest_output_state(window_size.w, window_size.h, guest_scale, density_dpi);

    let configure_size = display_state.configure_size();
    for surface in backend.compositor.state.xdg_shell_state.toplevel_surfaces() {
        output.enter(surface.wl_surface());
        let serial = configure_toplevel(surface, configure_size);
        backend
            .compositor
            .state
            .authoritative_display_state
            .note_configure_sent(serial);
    }
}

/// Bind the current Android surface and start the native Wayland runtime. This is shared by the
/// normal resume path and the event-triggered setup handoff, so a completed setup never needs to
/// recreate the `NativeActivity` or sleep for an arbitrary amount of time.
fn resume_wayland(
    backend: &mut crate::android::backend::wayland::WaylandBackend,
    event_loop: &ActiveEventLoop,
    android_app: &winit::platform::android::activity::AndroidApp,
) -> bool {
    // Project Anland: explicit renderer selection. The GPU path owns the
    // window via dequeue/queue and never creates a Smithay EGL surface.
    if crate::android::anland::is_anland_requested() {
        return resume_anland(backend, event_loop, android_app);
    }
    if backend.graphic_renderer.is_none() {
        match bind(event_loop) {
            Ok(winit) => {
                backend.graphic_renderer = Some(winit);
                backend.output_damage_tracker = None;
                backend.output_damage_signature = None;
                backend.frame_timeline = None;
                backend.frame_timeline_stats =
                    crate::android::utils::frame_pacing::FrameTimelineStats::default();
            }
            Err(error) => {
                log::error!("Failed to initialize Wayland renderer on resume: {error}");
                accessibility::set_runtime_active(false);
                event_loop.set_control_flow(ControlFlow::Wait);
                return false;
            }
        }
    } else {
        log::info!("Ignoring redundant resume while renderer is already active");
    }

    if backend.socket_watcher.is_none() {
        let (listener_fd, display_fd) = backend.compositor.socket_fds();
        if let Some(proxy) = accessibility::event_loop_proxy() {
            match crate::android::backend::wayland::WaylandSocketWatcher::spawn(
                listener_fd,
                display_fd,
                proxy,
            ) {
                Ok(watcher) => backend.socket_watcher = Some(watcher),
                Err(error) => log::error!("Failed to spawn WaylandSocketWatcher: {error}"),
            }
        }
    }

    if backend.surface_control_cursor.is_none() {
        if let Some(winit) = backend.graphic_renderer.as_ref() {
            match crate::android::backend::wayland::surface_control_cursor::SurfaceControlCursor::new(
                winit.native_window_ptr(),
            ) {
                Ok(cursor) => {
                    log::info!("presenter.cursor=surface-control release_fences=api36");
                    backend.surface_control_cursor = Some(cursor);
                }
                Err(error) => log::info!("presenter.cursor=egl reason={error}"),
            }
        }
    }

    backend.output_dirty = true;
    configure_output(backend);
    // High-refresh-rate hint is sticky per ANativeWindow: issue once per
    // window creation (resume), not per-frame. Uses only the supported NDK
    // `ANativeWindow_setFrameRate[WithChangeStrategy]` path (preferred rate
    // from the supported modes, DEFAULT, seamless) — no global settings, no
    // root, no OEM hacks. Re-issued after every suspend because suspend
    // destroys the native window; redundant resumes on the same window skip
    // the re-request. The hint rate matches the nominal `wl_output` target
    // resolved in `configure_output` so KWin, the output mode, and Android
    // all agree.
    if !backend.frame_rate_requested {
        let rate_hz = ndk::preferred_high_refresh_millihz(&backend.android_app) as f32 / 1000.0;
        crate::android::utils::frame_rate::ensure_high_refresh_rate_hz(
            &backend.android_app,
            rate_hz,
        );
        backend.frame_rate_requested = true;
        // On-device mode evidence for OxygenOS policy verification (dumpsys).
        ndk::log_display_modes(&backend.android_app);
    }
    // Prime the change detector so the first throttled poll compares against
    // the fresh resume snapshot instead of a stale pre-suspend rate.
    backend.last_refresh_poll_ms = Some(u64::from(backend.clock.now().as_millis()));
    accessibility::set_runtime_active(true);

    if let Some(winit) = backend.graphic_renderer.as_ref() {
        winit.window().request_redraw();
    }
    handle(CentralizedEvent::Redraw, backend, event_loop);
    if backend.graphic_renderer.is_none() {
        log::error!("Initial Wayland frame failed; guest session will not be launched");
        return false;
    }
    crate::android::guest::launch::set_display_paused(false);
    pipewire_standalone_aaudio::spawn_after_ready(android_app.clone());
    crate::android::backend::video_decode::spawn_after_ready();
    launch();
    // Spawn guest/audio workers first so they retain normal priority. Only
    // the NativeActivity event/render thread receives Android's foreground
    // frame priority; no affinity, root capability or guest-wide nice change.
    crate::android::utils::frame_pacing::prioritize_current_render_thread();
    true
}

/// Project Anland resume: take over the window for zero-copy GPU
/// presentation instead of binding the Smithay EGL renderer. The first
/// attachment creates the persistent broker/session and launches Plasma.
/// Later Android resumes only attach a fresh surface generation to that
/// existing session; they never launch a second guest desktop.
fn resume_anland(
    backend: &mut crate::android::backend::wayland::WaylandBackend,
    event_loop: &ActiveEventLoop,
    android_app: &winit::platform::android::activity::AndroidApp,
) -> bool {
    let existing_session = backend.anland.is_some();
    if existing_session
        && backend
            .anland
            .as_ref()
            .is_some_and(crate::android::anland::AnlandSession::surface_healthy)
    {
        log::info!("Ignoring redundant Anland resume while surface session is healthy");
        return true;
    }
    if existing_session {
        // A normal suspend leaves no surface. If a surface-bound worker or
        // the broker died unexpectedly while the surface still existed,
        // retire that attachment first so resume can rebuild it safely.
        if let Some(session) = backend.anland.as_mut() {
            session.suspend_surface();
        }
    }
    if backend.graphic_renderer.is_some() {
        log::warn!(
            "anland.session Smithay renderer unexpectedly active; dropping it for the GPU takeover"
        );
        backend.graphic_renderer = None;
    }
    let (window, raw) = match crate::android::anland::create_window(event_loop) {
        Ok(pair) => pair,
        Err(error) => {
            log::error!("anland.session window creation failed: {error}");
            accessibility::set_runtime_active(false);
            event_loop.set_control_flow(ControlFlow::Wait);
            return false;
        }
    };
    let size = window.inner_size();
    if size.width == 0 || size.height == 0 {
        log::error!(
            "anland.session invalid Android surface {}x{}; refusing GPU takeover",
            size.width,
            size.height
        );
        accessibility::set_runtime_active(false);
        event_loop.set_control_flow(ControlFlow::Wait);
        return false;
    }
    // Demand-driven window display-mode requests target this activity.
    crate::android::utils::display_mode_request::attach(android_app);
    let external_display = ndk::desktop_is_external(android_app);
    let refresh_mhz = if external_display {
        ndk::active_refresh_millihz(android_app)
    } else {
        ndk::preferred_high_refresh_millihz(android_app)
    } as u32;
    // Same per-window high-refresh hint as the Smithay path; from here on
    // display_mode_request withdraws and restores it with presentation demand.
    if !backend.frame_rate_requested {
        let rate_hz = refresh_mhz as f32 / 1000.0;
        crate::android::utils::frame_rate::ensure_high_refresh_rate_hz(android_app, rate_hz);
        backend.frame_rate_requested = true;
        ndk::log_display_modes(android_app);
    }
    backend.last_refresh_poll_ms = Some(u64::from(backend.clock.now().as_millis()));
    let config = crate::android::anland::AnlandConfig {
        width: size.width,
        height: size.height,
        refresh_mhz,
        external_display,
        socket_path: crate::android::anland::host_socket_path(),
    };
    if existing_session {
        let Some(session) = backend.anland.as_mut() else {
            return false;
        };
        // SAFETY: `raw` is the ANativeWindow of `window`, created above and
        // kept alive by the session; `suspended()` detaches it before it goes.
        if let Err(error) = unsafe { session.resume_surface(raw, window, &config) } {
            log::error!("anland.surface resume failed (guest session preserved): {error}");
            accessibility::set_runtime_active(false);
            event_loop.set_control_flow(ControlFlow::Wait);
            return false;
        }
        log::info!(
            "anland.session=reattached compositor=kwin-opengl(expected) driver=freedreno(expected) window={}x{} refresh_mhz={} guest=preserved",
            size.width,
            size.height,
            refresh_mhz
        );
    } else {
        // SAFETY: as above; `suspended()` stops the session while `window`
        // is still alive.
        match unsafe { crate::android::anland::AnlandSession::start(raw, window, &config) } {
            Ok(session) => {
                log::info!(
                    "anland.session=active compositor=kwin-opengl(expected) driver=freedreno(expected) window={}x{} refresh_mhz={}",
                    size.width,
                    size.height,
                    refresh_mhz
                );
                backend.anland = Some(session);
                // KWin's Portal Stylus takes the pen as a tablet tool; the
                // QPainter path keeps winit's mouse emulation.
                winit::platform::android::set_stylus_events(true);
            }
            Err(error) => {
                log::error!(
                    "anland.session=start failed (stable QPainter path untouched): {error}"
                );
                accessibility::set_runtime_active(false);
                event_loop.set_control_flow(ControlFlow::Wait);
                return false;
            }
        }
    }

    // Re-base rotation convergence onto this fresh native window: delayed
    // resize events from the destroyed surface carry the old epoch and are
    // rejected as stale. Each epoch starts at surface generation 1.
    if let Some(session) = backend.anland.as_ref() {
        let (w, h) = session.screen_size();
        backend.surface_convergence.begin_epoch(
            session.surface_epoch(),
            crate::core::surface_geometry::SurfaceSize { w, h },
        );
        log::info!(
            "anland.rotate surface-attach epoch={} sgen=1 screen={w}x{h} ptr={:p} guest={}",
            session.surface_epoch(),
            session.native_window_ptr(),
            if existing_session {
                "preserved"
            } else {
                "launch"
            },
        );
    }
    accessibility::set_runtime_active(true);
    if let Some(session) = backend.anland.as_ref() {
        accessibility::set_anland_key_sink(session.key_sink());
        crate::android::utils::pointer_capture::attach(android_app, session.pointer_sink());
    }
    crate::android::guest::launch::set_display_paused(false);
    pipewire_standalone_aaudio::spawn_after_ready(android_app.clone());
    crate::android::backend::video_decode::spawn_after_ready();
    if existing_session {
        // A normal Android resume must not call launch(): the tracked Plasma
        // process and KWin producer are still alive and reconnect through the
        // persistent broker. A missing worker is a runtime failure, not a
        // reason to create a second desktop session.
        if !is_running()
            && !crate::android::guest::system_updates::update_in_progress()
            && !crate::android::workspace_switch::in_progress()
        {
            log::error!("anland.surface resumed but the tracked guest session is not running");
            accessibility::set_runtime_active(false);
            event_loop.set_control_flow(ControlFlow::Wait);
            return false;
        }
        log::info!("anland.session guest Plasma preserved; launch() skipped on surface resume");
    } else {
        launch();
    }
    crate::android::utils::frame_pacing::prioritize_current_render_thread();
    true
}

/// Forward raw window input to the Anland producer as fixed-size input
/// events. Pointer motion carries session-synthesized relative deltas (the
/// `KWin` backend emits both absolute and relative motion per event; zeroed
/// deltas froze the touchpad cursor). Both `CursorMoved` and `AndroidPointerMoved`
/// (touchpad/mouse hover with raw device identity) feed the same path.
///
/// Motion is hot (60Hz+): logged at info at most once per second so physical
/// tests stay observable in logcat without flooding it.
static LAST_MOTION_LOG_NS: AtomicU64 = AtomicU64::new(0);

fn note_motion_logged(x: f64, y: f64, detail: std::fmt::Arguments<'_>) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    if now.wrapping_sub(LAST_MOTION_LOG_NS.load(Ordering::Relaxed)) >= 1_000_000_000 {
        LAST_MOTION_LOG_NS.store(now, Ordering::Relaxed);
        log::info!("anland.input motion x={x:.1} y={y:.1} ({detail})");
    }
}
static LAST_PROJECTED_DROP_LOG_NS: AtomicU64 = AtomicU64::new(0);

/// Input from a tablet grab that the desktop could not take, at most once per second.
fn note_projected_drop(reason: &str) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    if now.wrapping_sub(LAST_PROJECTED_DROP_LOG_NS.load(Ordering::Relaxed)) >= 1_000_000_000 {
        LAST_PROJECTED_DROP_LOG_NS.store(now, Ordering::Relaxed);
        log::warn!("Projected pointer dropped: {reason}");
    }
}

fn forward_anland_input(
    backend: &crate::android::backend::wayland::WaylandBackend,
    event: &WindowEvent,
    time_ns: i64,
    keyboard_scancode: Option<u32>,
) {
    use crate::android::anland::protocol::InputEvent as AnlandInput;
    let Some(session) = backend.anland.as_ref() else {
        return;
    };
    // KWin delivers each event with the time Android sampled it, so clients
    // see the real motion cadence instead of the arrival jitter.
    let _stamp = crate::android::anland::consumer::InputStamp::new(time_ns);
    match event {
        WindowEvent::Touch(touch) => {
            let action = match touch.phase {
                TouchPhase::Started => crate::android::anland::protocol::INPUT_ACTION_DOWN,
                TouchPhase::Moved => crate::android::anland::protocol::INPUT_ACTION_MOVE,
                TouchPhase::Ended | TouchPhase::Cancelled => {
                    crate::android::anland::protocol::INPUT_ACTION_UP
                }
            };
            note_motion_logged(
                touch.location.x,
                touch.location.y,
                format_args!("touch action={action} id={}", touch.id),
            );
            // The points of one Android batch share a touch frame (sent by
            // flush_input), so a two-finger gesture moves both fingers at once.
            session.send_touch(
                action,
                touch.location.x as f32,
                touch.location.y as f32,
                touch.id as i32,
            );
        }
        WindowEvent::CursorMoved { position, .. } => {
            note_motion_logged(position.x, position.y, format_args!("cursor"));
            session.send_pointer_motion(position.x as f32, position.y as f32);
        }
        WindowEvent::AndroidPointerMoved {
            position,
            android_device_id,
            source,
            tool_type,
            ..
        } => {
            log::debug!(
                "anland.input pointer dev={android_device_id} src={source:#x} tool={tool_type}"
            );
            note_motion_logged(position.x, position.y, format_args!("android-pointer"));
            session.send_pointer_motion(position.x as f32, position.y as f32);
        }
        WindowEvent::AndroidStylus {
            position,
            in_range,
            down,
            eraser,
            pressure,
            tilt,
            orientation,
            distance,
            primary_button,
            secondary_button,
            ..
        } => {
            use crate::core::stylus;
            let (tilt_x, tilt_y) = stylus::tilt_degrees(*tilt, *orientation);
            let flags = stylus::tool_flags(
                *in_range,
                *down,
                *eraser,
                *primary_button,
                *secondary_button,
            );
            note_motion_logged(
                position.x,
                position.y,
                format_args!(
                    "stylus flags={flags:#x} pressure={pressure:.2} tilt=({tilt_x:.0},{tilt_y:.0}) distance={distance:.2}"
                ),
            );
            session.send_pen(
                AnlandInput::tablet_axes(tilt_x, tilt_y, stylus::unit(*distance)),
                AnlandInput::tablet_tool(
                    position.x as f32,
                    position.y as f32,
                    stylus::unit(*pressure),
                    flags,
                ),
            );
        }
        WindowEvent::AndroidTouchpadPinch { phase, scale, .. } => {
            use crate::android::anland::protocol as wire;
            let phase = match phase {
                TouchPhase::Started => wire::PINCH_BEGIN,
                TouchPhase::Moved => wire::PINCH_UPDATE,
                TouchPhase::Ended => wire::PINCH_END,
                TouchPhase::Cancelled => wire::PINCH_CANCEL,
            };
            if phase != wire::PINCH_UPDATE {
                log::info!("anland.input pinch phase={phase} scale={scale:.3}");
            }
            session.send_input(&AnlandInput::pointer_pinch(phase, *scale as f32));
        }
        WindowEvent::MouseInput { state, button, .. } => {
            let code = match button {
                MouseButton::Left => 0x110,
                MouseButton::Right => 0x111,
                MouseButton::Middle => 0x112,
                MouseButton::Back => crate::core::android_input::BUTTON_BACK_EVDEV,
                MouseButton::Forward => crate::core::android_input::BUTTON_FORWARD_EVDEV,
                MouseButton::Other(b) => 0x110 + u32::from(*b),
            };
            let pressed = *state == ElementState::Pressed;
            log::info!("anland.input button code={code:#x} pressed={pressed}");
            session.send_input(&AnlandInput::pointer_button(code, pressed));
        }
        WindowEvent::MouseWheel { delta, phase, .. } => {
            // Scroll-stop terminates live finger streams so KWin emits
            // axis-stop and kinetic scrolling settles (phase arrives with
            // zero deltas from the touchpad state machine).
            let finished = matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled);
            match delta {
                MouseScrollDelta::LineDelta(x, y) => {
                    log::debug!("anland.input wheel lines x={x} y={y}");
                    if *y != 0.0 {
                        session.send_wheel(0, -*y);
                    }
                    if *x != 0.0 {
                        session.send_wheel(1, -*x);
                    }
                }
                MouseScrollDelta::PixelDelta(pos) => {
                    // Physical touchpad smooth scroll: finger-source events.
                    // The rebuilt backend emits these with Finger source
                    // (kinetic) and applies the Portal Touchpad kcminputrc
                    // settings; the host sends raw buffer-px deltas and must
                    // not scale or invert (no double application).
                    log::debug!("anland.input finger scroll x={:.1} y={:.1}", pos.x, pos.y);
                    if pos.y != 0.0 {
                        session.send_finger_axis(0, pos.y as f32);
                    }
                    if pos.x != 0.0 {
                        session.send_finger_axis(1, pos.x as f32);
                    }
                }
            }
            if finished {
                session.send_finger_stops();
            }
        }
        WindowEvent::KeyboardInput { event, .. } => {
            if let Some(scancode) = keyboard_scancode {
                anland_key(session, scancode, event.state == ElementState::Pressed);
            }
        }
        _ => {}
    }
}

impl PolarBearApp {
    /// Show the screen for the current non-desktop state in the existing Activity: the Compose
    /// installer for setup and its failures, the Compose recovery screen for runtime failures
    /// and unsupported devices.
    ///
    /// Keeping this in one helper matters for runtime failures: replacing the Wayland backend
    /// must immediately surface the actionable screen instead of waiting for Android to emit a
    /// second `resumed` callback. Both screens update in place when already showing.
    fn show_status(&self) {
        let PolarBearBackend::Status(backend) = &self.backend else {
            return;
        };
        accessibility::set_runtime_active(false);
        let app = self.frontend.android_app.clone();
        match &backend.error {
            // Only Compose can accept first-run choices. An accepted plan is resumed by
            // setup_with_completion from its durable native record, and a failure is shown by
            // the installer with its Retry action.
            ErrorVariant::None | ErrorVariant::Setup(_) => {
                compose_overlay::show_compose_overlay(&app);
                if matches!(backend.error, ErrorVariant::Setup(_)) {
                    compose_overlay::set_compose_state(&app, compose_overlay::STATE_ERROR);
                }
            }
            ErrorVariant::Unsupported(reason) => {
                recovery_screen::show(&app, RecoveryKind::Unsupported, reason);
            }
            ErrorVariant::Runtime(reason) => {
                recovery_screen::show(&app, RecoveryKind::Runtime, reason);
            }
        }
    }

    /// Complete the runtime-error handoff after Compose confirms that the setup veil is gone,
    /// so the recovery screen never appears underneath a still-visible veil.
    fn finish_pending_runtime_error_page(&mut self) -> bool {
        if !self.pending_runtime_error_page || !compose_overlay::is_hidden() {
            return false;
        }
        self.pending_runtime_error_page = false;
        self.show_status();
        true
    }

    /// Replace a failed Wayland session with a local, graphical recovery page.
    ///
    /// This is deliberately an in-process backend swap. The `NativeActivity` and its current
    /// configuration remain alive, so Android does not briefly expose a blank native surface or
    /// require a fixed-delay activity recreation.
    fn enter_runtime_error(&mut self, reason: impl Into<String>) {
        self.enter_runtime_error_with_mode(reason.into(), false);
    }

    fn enter_initial_preferences_error(&mut self, reason: impl Into<String>) {
        // The native worker also queues this failure to wake a waiting event
        // loop. Direct launch failures are already handled on this loop, so
        // consume that edge before replacing the backend a second time.
        let _ = crate::android::guest::setup::take_initial_preferences_failure();
        self.enter_runtime_error_with_mode(reason.into(), true);
    }

    /// The session of an installed workspace failed. Portal brings the desktop
    /// back by itself if it can, behind the veil, else the user sees why it
    /// failed.
    fn handle_session_failure(&mut self, reason: String) {
        use crate::android::guest::snapshots;
        if !snapshots::can_recover(&reason) {
            self.enter_committed_install_runtime_error(reason);
            return;
        }
        log::warn!("The desktop did not start: {reason}");
        stop();
        compose_overlay::notify_desktop_suspended(&self.frontend.android_app);
        if compose_overlay::is_hidden() {
            compose_overlay::show_compose_return(&self.frontend.android_app);
        }
        snapshots::recover(reason);
    }

    /// Runtime launch failure after the installer has committed. The durable
    /// marker remains untouched and the recovery screen offers Retry Plasma;
    /// it must not be represented as setup failure.
    fn enter_committed_install_runtime_error(&mut self, reason: impl Into<String>) {
        self.enter_runtime_error_with_mode(reason.into(), false);
    }

    fn enter_runtime_error_with_mode(&mut self, reason: String, initial_preferences_setup: bool) {
        // Setup is still waiting for this session: it has to hear that the
        // session is gone, or it waits forever.
        let initial_preferences_setup = initial_preferences_setup
            || crate::android::guest::setup::fail_initial_preferences_handoff(&reason) && {
                let _ = crate::android::guest::setup::take_initial_preferences_failure();
                true
            };
        let android_app = self.frontend.android_app.clone();
        // Reap the tracked session worker before dropping the compositor. Otherwise its
        // launch guard can keep the next Retry Plasma request from starting a new session.
        stop();
        if let PolarBearBackend::Wayland(backend) = &mut self.backend {
            if let Err(error) = ime::hide(&backend.android_app) {
                log::debug!("Software keyboard bridge could not be hidden: {error}");
            }
            backend.graphic_renderer = None;
            // Project Anland: the error screen needs the window back.
            if let Some(session) = backend.anland.take() {
                session.stop();
            }
            winit::platform::android::set_stylus_events(false);
        }
        accessibility::set_runtime_active(false);
        ime::reset();
        pipewire_standalone_aaudio::suspend_output();
        // The next session must present a fresh frame before the Return veil offers the desktop.
        compose_overlay::notify_desktop_suspended(&android_app);
        log::error!("Switching to graphical runtime error screen: {reason}");
        crate::core::launch_guard::settled(std::path::Path::new(config::APP_FILES_ROOT));
        self.backend = PolarBearBackend::Status(if initial_preferences_setup {
            StatusBackend::setup_error(reason)
        } else {
            StatusBackend::runtime_error(reason)
        });
        self.pending_runtime_error_page = false;
        if initial_preferences_setup {
            // Still setup: the installer shows the failure with Retry Setup.
            self.show_status();
            return;
        }
        if compose_overlay::is_hidden() {
            self.show_status();
            return;
        }
        // Dismiss the setup veil first. nativeOnOverlayRemoved wakes the event loop, which then
        // opens the recovery screen.
        self.pending_runtime_error_page = true;
        compose_overlay::dismiss_for_runtime_recovery(&self.frontend.android_app);
        if compose_overlay::is_hidden() {
            self.finish_pending_runtime_error_page();
        }
    }

    /// Handle a Retry Plasma request from the recovery screen without blocking the winit loop.
    fn handle_recovery_actions(&mut self, event_loop: &ActiveEventLoop) {
        let retry_runtime = match &self.backend {
            PolarBearBackend::Status(backend) => {
                matches!(backend.error, ErrorVariant::Runtime(_))
                    && RecoveryAction::RetryPlasma.take()
            }
            PolarBearBackend::Wayland(_) => false,
        };
        if !retry_runtime {
            return;
        }
        self.pending_runtime_retry = true;
        self.finish_runtime_retry(event_loop);
    }

    /// Finish a Retry Plasma request once the failed guest session has stopped.
    fn finish_runtime_retry(&mut self, event_loop: &ActiveEventLoop) {
        if !self.pending_runtime_retry || is_running() {
            if self.pending_runtime_retry && is_running() {
                log::debug!("Waiting for the cancelled guest session before rebuilding Plasma");
            }
            return;
        }
        self.pending_runtime_retry = false;

        let android_app = self.frontend.android_app.clone();
        // This is normally already stopped by `enter_runtime_error`; keeping the operation
        // idempotent covers errors raised by a guest process just before the overlay appeared.
        stop();
        log::info!("Retry Plasma action accepted; rebuilding the Wayland backend");
        let backend = crate::android::guest::setup::setup(android_app.clone());
        self.backend = backend;
        if matches!(&self.backend, PolarBearBackend::Status(_)) {
            log::error!(
                "Plasma retry could not rebuild the guest backend; keeping the error screen"
            );
            self.show_status();
            return;
        }
        // Hand the screen to the Return veil, as on a normal launch: it restores the desktop
        // and offers it once the new session presents a frame. Showing it before hiding the
        // recovery screen keeps the SurfaceView from flashing in between.
        compose_overlay::show_compose_return(&android_app);
        recovery_screen::hide(&android_app);
        let resume_failed = if let PolarBearBackend::Wayland(backend) = &mut self.backend {
            !resume_wayland(backend, event_loop, &self.frontend.android_app)
        } else {
            false
        };
        if resume_failed {
            self.enter_committed_install_runtime_error(
                "Portal is installed, but the desktop could not be started again.",
            );
        }
    }

    /// Complete the explicit Anland migration after its native worker has
    /// repaired and revalidated the graphics contract. Installation remains
    /// committed throughout this path; a Wayland/Anland failure is therefore
    /// a runtime launch failure and must use the existing Retry Plasma page.
    fn handle_anland_repair_recovery_request(&mut self) -> bool {
        if !compose_overlay::take_anland_repair_recovery_request() {
            return false;
        }
        self.enter_committed_install_runtime_error(
            "Portal is installed, but Anland graphics repair failed. Tap Try again.",
        );
        true
    }

    fn handle_anland_repair_result(&mut self, event_loop: &ActiveEventLoop) -> bool {
        let Some(result) = crate::android::guest::anland_repair::take_anland_repair_result() else {
            return false;
        };
        match result {
            crate::android::guest::anland_repair::AnlandRepairResult::Failed(reason) => {
                log::error!("Anland repair did not complete: {reason}");
                if compose_overlay::is_hidden() {
                    self.enter_committed_install_runtime_error(
                        "Portal is installed, but Anland graphics repair failed. Tap Try again.",
                    );
                }
            }
            crate::android::guest::anland_repair::AnlandRepairResult::Succeeded => {
                // The old QPainter compositor still owns the guest Wayland
                // listener while the Return veil is up; the relaunch drops
                // that backend before constructing Anland.
                let relaunched = self.relaunch_committed_plasma(
                    event_loop,
                    "Portal is switching to accelerated graphics…",
                    "Portal is installed, but Anland graphics could not start. Tap Try again.",
                );
                if !relaunched {
                    crate::android::guest::anland_repair::cancel_prepared_anland_launch();
                }
            }
        }
        true
    }

    /// Restart Plasma after a system update. The worker stopped the session
    /// before touching packages, so a fresh one starts on either outcome;
    /// the Return screen already shows what happened.
    fn handle_system_update_result(&mut self, event_loop: &ActiveEventLoop) -> bool {
        if self.frontend.android_app.native_window().is_none() {
            return false;
        }
        let Some(result) = crate::android::guest::system_updates::take_update_result() else {
            return false;
        };
        if let crate::android::guest::system_updates::UpdateResult::Failed(reason) = &result {
            log::error!("System update did not complete: {reason}");
            if is_running() {
                // The user cancelled logout. Keep the current surface and process.
                return true;
            }
        }
        self.relaunch_committed_plasma(
            event_loop,
            "Portal is restarting the desktop…",
            "Portal is installed, but the desktop could not restart after the update. Tap Try again.",
        );
        true
    }

    /// Start the workspace a switch opened, or the old one again if the
    /// switch failed: either way its worker stopped the session. Waits for
    /// a window, so a switch finishing while Portal is in the background
    /// starts Plasma only once it can show it.
    fn handle_workspace_switch_result(&mut self, event_loop: &ActiveEventLoop) -> bool {
        if self.frontend.android_app.native_window().is_none() {
            return false;
        }
        let Some(result) = crate::android::workspace_switch::take_result() else {
            return false;
        };
        // Chosen on the recovery screen, where the desktop left behind could
        // not start.
        let recovering = matches!(
            &self.backend,
            PolarBearBackend::Status(backend) if matches!(backend.error, ErrorVariant::Runtime(_))
        );
        let name = match result {
            crate::android::workspace_switch::SwitchResult::Switched(workspace) => {
                crate::android::utils::application_context::refresh_active_username();
                workspace.name
            }
            crate::android::workspace_switch::SwitchResult::Broken(reason) => {
                self.enter_committed_install_runtime_error(reason);
                crate::android::workspace_switch::publish();
                return true;
            }
            crate::android::workspace_switch::SwitchResult::Failed(reason) => {
                log::error!("Workspace switch did not complete: {reason}");
                if is_running() || recovering {
                    crate::android::workspace_switch::publish();
                    return true;
                }
                crate::core::workspaces::Registry::load(std::path::Path::new(
                    config::APP_FILES_ROOT,
                ))
                .active()
                .name
                .clone()
            }
        };
        if recovering {
            // The veil covers the screen before the recovery screen goes, as
            // for a retry.
            compose_overlay::show_compose_return(&self.frontend.android_app);
            recovery_screen::hide(&self.frontend.android_app);
        }
        self.relaunch_committed_plasma(
            event_loop,
            &format!("Portal is opening {name}…"),
            &format!("Could not open {name}. Tap Try again."),
        );
        crate::android::workspace_switch::publish();
        crate::android::guest::system_updates::publish_current(&self.frontend.android_app);
        crate::android::guest::optional_apps::publish_current(&self.frontend.android_app);
        crate::android::guest::arch_shell_switch::publish_arch_shell_state();
        true
    }

    /// Replace the committed Wayland backend and start a fresh Plasma
    /// session after a native worker stopped the previous one. The old
    /// compositor is dropped first so the new one can bind the guest
    /// Wayland socket. On failure this enters the Retry Plasma page with
    /// `failure_message` and returns false.
    fn relaunch_committed_plasma(
        &mut self,
        event_loop: &ActiveEventLoop,
        placeholder: &str,
        failure_message: &str,
    ) -> bool {
        self.pending_runtime_retry = false;
        let android_app = self.frontend.android_app.clone();
        compose_overlay::notify_desktop_suspended(&android_app);
        // An Anland session has no Drop: its broker, render and event
        // threads run until stopped, so stop it before the backend goes.
        let mut had_cpu_surface = false;
        if let PolarBearBackend::Wayland(backend) = &mut self.backend {
            backend.graphic_renderer = None;
            if let Some(session) = backend.anland.take() {
                had_cpu_surface = !session.native_window_ptr().is_null();
                session.stop();
                // Only KWin's Portal Stylus takes the pen as a pen. Without this
                // it would do nothing on a desktop drawn by the CPU.
                winit::platform::android::set_stylus_events(false);
            }
        }
        let old_backend = std::mem::replace(
            &mut self.backend,
            PolarBearBackend::Status(StatusBackend::runtime_error(placeholder)),
        );
        drop(old_backend);
        let rebuild_started = std::time::Instant::now();
        let built =
            crate::android::guest::setup::build_committed_wayland_backend(android_app.clone());
        crate::android::diagnostics::host_event(
            "relaunch",
            &format!("backend build_ms={}", rebuild_started.elapsed().as_millis()),
        );
        let backend = match built {
            Ok(backend) => backend,
            Err(error) => {
                log::error!("Could not rebuild the Wayland backend for Plasma: {error:#}");
                self.enter_committed_install_runtime_error(failure_message);
                return false;
            }
        };
        self.backend = backend;
        // Anland leaves the live SurfaceView connected to the CPU buffer API.
        // EGL can only bind a fresh queue. Let Android deliver suspended/resumed
        // on this event loop, with the replacement backend already installed.
        if had_cpu_surface && !crate::android::anland::is_anland_requested() {
            log::info!("relaunch: replacing Anland surface before EGL startup");
            if ndk::recycle_native_surface(&android_app) {
                return true;
            }
            self.enter_committed_install_runtime_error(failure_message);
            return false;
        }
        let runtime = crate::android::runtime::guest::GuestRuntime::active();
        crate::android::guest::network_files::sync_guest_network_config(runtime.rootfs_path());
        let resumed = if let PolarBearBackend::Wayland(backend) = &mut self.backend {
            resume_wayland(backend, event_loop, &self.frontend.android_app)
        } else {
            false
        };
        if !resumed {
            log::error!("Wayland could not be resumed for the relaunched Plasma session");
            self.enter_committed_install_runtime_error(failure_message);
            return false;
        }
        if let PolarBearBackend::Wayland(_) = &mut self.backend {
            crate::android::tablet_mode_manager::apply_kwin_tablet_mode(
                ime::is_desktop_input_present(),
            );
        }
        true
    }

    /// Start the one provisional Plasma session needed to apply the accepted
    /// first-run appearance and `KScreen` output scale.  The persisted plan and
    /// prepared runtime are checked again by the builder; this event is only a
    /// wake after the setup popup has closed, never installation truth.
    fn handle_initial_preferences_handoff(&mut self, event_loop: &ActiveEventLoop) -> bool {
        // Setup can finish while Portal is in the background, and returning
        // delivers onStart before the surface exists. Leave the handoff
        // queued; resumed() runs it again once Android hands over the window.
        if self.frontend.android_app.native_window().is_none() {
            return false;
        }
        if !webview_handoff::take_initial_preferences_handoff() {
            return false;
        }
        if is_running() {
            webview_handoff::requeue_initial_preferences_handoff();
            return false;
        }

        let android_app = self.frontend.android_app.clone();
        let old_backend = std::mem::replace(
            &mut self.backend,
            PolarBearBackend::Status(StatusBackend::runtime_error(
                "Portal is applying your preferences…",
            )),
        );
        drop(old_backend);
        let backend = match crate::android::guest::setup::build_pending_wayland_backend(
            android_app.clone(),
        ) {
            Ok(backend) => backend,
            Err(error) => {
                let reason =
                    format!("Could not start the desktop to apply your preferences: {error:#}");
                crate::android::guest::setup::fail_initial_preferences_handoff(&reason);
                self.enter_initial_preferences_error(reason);
                return true;
            }
        };
        self.backend = backend;
        let resumed = if let PolarBearBackend::Wayland(backend) = &mut self.backend {
            resume_wayland(backend, event_loop, &android_app)
        } else {
            false
        };
        if !resumed {
            // As for a reattachment, the surface can go away again while the
            // desktop attaches to it. Failing here would blame the GPU for it.
            if crate::android::anland::active_renderer()
                == crate::android::anland::RendererKind::Anland
                && self.reattach_attempts < MAX_REATTACH_ATTEMPTS
                && crate::android::guest::setup::requeue_initial_preferences_launch()
            {
                self.reattach_attempts += 1;
                log::warn!(
                    "The first desktop did not get a window; asking for a fresh surface (attempt {})",
                    self.reattach_attempts
                );
                self.backend = PolarBearBackend::Status(StatusBackend::build());
                if ndk::recycle_native_surface(&self.frontend.android_app) {
                    return true;
                }
            }
            self.reattach_attempts = 0;
            let reason = "The desktop could not start to apply your preferences";
            crate::android::guest::setup::fail_initial_preferences_handoff(reason);
            self.enter_initial_preferences_error(reason);
            return true;
        }
        self.reattach_attempts = 0;
        if let PolarBearBackend::Wayland(_) = &self.backend {
            crate::android::tablet_mode_manager::apply_kwin_tablet_mode(
                ime::is_desktop_input_present(),
            );
        }
        true
    }

    fn handle_initial_preferences_failure(&mut self) -> bool {
        let Some(reason) = crate::android::guest::setup::take_initial_preferences_failure() else {
            return false;
        };
        self.enter_initial_preferences_error(reason);
        true
    }

    /// Transition from the completed setup status backend to the Wayland backend in-process.
    /// Returns true if a transition occurred.
    fn handle_setup_complete(&mut self, event_loop: &ActiveEventLoop) -> bool {
        // As for the preferences handoff: wait for the surface, not onStart.
        if self.frontend.android_app.native_window().is_none() {
            return false;
        }
        if !webview_handoff::take_setup_handoff() {
            return false;
        }
        let runtime = crate::android::runtime::guest::GuestRuntime::active();
        if !crate::core::provisioning::RuntimeArtifact::is_installed(runtime.rootfs_path()) {
            // The transient handoff is never installation truth. If the
            // durable marker is absent/invalid, retain the installer and let
            // its retry path repair the incomplete transaction.
            log::error!("Ignoring setup handoff because the committed runtime is not bootable");
            return false;
        }
        // The final setup callback has already closed the popup and committed
        // every required setup stage. Construct only the Wayland backend here;
        // replaying setup() would turn a successful durable install into a
        // second, failure-prone setup pass.
        let android_app = self.frontend.android_app.clone();
        let backend =
            match crate::android::guest::setup::build_committed_wayland_backend(android_app) {
                Ok(backend) => backend,
                Err(error) => {
                    log::error!(
                    "Committed Portal installation could not build the Wayland backend: {error:#}"
                );
                    self.enter_committed_install_runtime_error(
                        "Portal is installed, but the desktop could not start. Tap Try again.",
                    );
                    return true;
                }
            };
        self.backend = backend;
        let resume_failed = if let PolarBearBackend::Wayland(backend) = &mut self.backend {
            !resume_wayland(backend, event_loop, &self.frontend.android_app)
        } else {
            true
        };
        if resume_failed {
            log::error!("Committed Portal installation could not resume Wayland");
            self.enter_committed_install_runtime_error(
                "Portal is installed, but the desktop could not start. Tap Try again.",
            );
            return true;
        }
        if let PolarBearBackend::Wayland(_) = &mut self.backend {
            crate::android::tablet_mode_manager::apply_kwin_tablet_mode(
                ime::is_desktop_input_present(),
            );
        }
        true
    }
}

impl ApplicationHandler<AppUserEvent> for PolarBearApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.handle_anland_repair_recovery_request() {
            return;
        }
        if self.handle_anland_repair_result(event_loop) {
            return;
        }
        if self.handle_system_update_result(event_loop) {
            return;
        }
        if self.handle_workspace_switch_result(event_loop) {
            return;
        }
        if self.handle_initial_preferences_failure() {
            return;
        }
        // Nothing can be set up or started here: show why instead of the setup intro.
        // A runtime error with no veil up is a launch that already failed.
        if matches!(
            &self.backend,
            PolarBearBackend::Status(backend) if match backend.error {
                ErrorVariant::Unsupported(_) => true,
                ErrorVariant::Runtime(_) => compose_overlay::is_hidden(),
                _ => false,
            }
        ) {
            self.show_status();
            return;
        }
        // On the first process resume, show the Compose veil,
        // then immediately continue the normal native resume path underneath it.
        // The Activity is never recreated; later resumes use the same paths below.
        // Presentation is acknowledged asynchronously: a reported show failure
        // returns the host to Hidden so the fallback paths run instead.
        {
            let (renderer_active, is_status) = match &self.backend {
                PolarBearBackend::Wayland(backend) => (
                    backend.graphic_renderer.is_some() || backend.anland.is_some(),
                    false,
                ),
                PolarBearBackend::Status(_) => (false, true),
            };
            if compose_overlay::should_show(renderer_active, is_status) {
                let app = self.frontend.android_app.clone();
                // Launch routing on the existing durable setup marker: a
                // status backend means provisioning is still pending, so the
                // polished first-install intro shows unchanged; a Wayland
                // backend means Portal is already installed, so the minimal
                // Return to Plasma screen shows through the same overlay,
                // transition and veil. Nothing is written here; merely
                // launching never completes setup.
                if is_status {
                    compose_overlay::show_compose_overlay(&app);
                } else {
                    compose_overlay::show_compose_return(&app);
                }
                let initial = match &self.backend {
                    PolarBearBackend::Status(backend)
                        if !matches!(backend.error, ErrorVariant::None) =>
                    {
                        compose_overlay::STATE_ERROR
                    }
                    _ => compose_overlay::STATE_IDLE,
                };
                compose_overlay::set_compose_state(&app, initial);
                let target = if is_status {
                    "setup-pending"
                } else {
                    "wayland"
                };
                log::info!(
                    "compose-overlay: eager native startup requested exactly once target={target}; overlay retained"
                );
                crate::android::diagnostics::host_event(
                    "compose-overlay",
                    &format!("eager-native-start target={target}"),
                );
            }
        }
        if let Some(reason) = take_failure() {
            if matches!(&self.backend, PolarBearBackend::Wayland(_)) {
                let runtime = crate::android::runtime::guest::GuestRuntime::active();
                if crate::core::provisioning::RuntimeArtifact::is_installed(runtime.rootfs_path()) {
                    self.handle_session_failure(reason);
                } else {
                    crate::android::guest::setup::fail_initial_preferences_handoff(&reason);
                    self.enter_initial_preferences_error(reason);
                }
                return;
            }
        }
        if self.pending_runtime_error_page {
            if self.finish_pending_runtime_error_page() {
                return;
            }
            return;
        }
        if matches!(&self.backend, PolarBearBackend::Status(_)) {
            if self.handle_initial_preferences_handoff(event_loop) {
                return;
            }
            if self.handle_setup_complete(event_loop) {
                return;
            }
            // The overlay owns the screen while up; show the status screen only once it is gone.
            if compose_overlay::is_hidden() {
                self.show_status();
            }
            return;
        }

        let anland_resume = matches!(
            &self.backend,
            PolarBearBackend::Wayland(backend) if backend.anland.is_some()
        );
        let resume_failed = if let PolarBearBackend::Wayland(backend) = &mut self.backend {
            ime::reset();
            let runtime = crate::android::runtime::guest::GuestRuntime::active();
            crate::android::guest::network_files::sync_guest_network_config(runtime.rootfs_path());
            let failed = !resume_wayland(backend, event_loop, &self.frontend.android_app);
            if !failed {
                ime::refresh_visibility();
                crate::android::tablet_mode_manager::apply_kwin_tablet_mode(
                    ime::is_desktop_input_present(),
                );
            }
            failed
        } else {
            false
        };
        if resume_failed {
            // The surface can go away again while the desktop attaches to it,
            // as when the screen locks right after it woke. The guest is still
            // running, so give it another surface before giving it up.
            if anland_resume && is_running() && self.reattach_attempts < MAX_REATTACH_ATTEMPTS {
                self.reattach_attempts += 1;
                log::warn!(
                    "Reattaching the desktop failed; asking for a fresh surface (attempt {})",
                    self.reattach_attempts
                );
                if ndk::recycle_native_surface(&self.frontend.android_app) {
                    return;
                }
            }
            self.reattach_attempts = 0;
            if anland_resume {
                self.enter_committed_install_runtime_error(
                    "Portal is installed, but Anland could not reattach to the Android surface. Tap Try again.",
                );
            } else {
                self.enter_runtime_error(
                    "Wayland could not be initialized after the Activity resumed",
                );
            }
        } else {
            self.reattach_attempts = 0;
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppUserEvent) {
        if self.handle_anland_repair_recovery_request() {
            return;
        }
        if self.handle_anland_repair_result(event_loop) {
            return;
        }
        if self.handle_system_update_result(event_loop) {
            return;
        }
        if self.handle_workspace_switch_result(event_loop) {
            return;
        }
        if self.handle_initial_preferences_failure() {
            return;
        }
        if take_session_ended() {
            // Restart brings the desktop back, as on a computer.
            if take_restart_request() && self.frontend.android_app.native_window().is_some() {
                // Its worker is on the way out; wait, so a new one can start.
                stop();
                compose_overlay::show_compose_return(&self.frontend.android_app);
                self.relaunch_committed_plasma(
                    event_loop,
                    "Portal is restarting the desktop…",
                    "Portal is installed, but the desktop could not restart. Tap Try again.",
                );
                return;
            }
            ndk::close_after_logout(&self.frontend.android_app);
            return;
        }
        if let Some(reason) = take_failure() {
            if matches!(&self.backend, PolarBearBackend::Wayland(_)) {
                let runtime = crate::android::runtime::guest::GuestRuntime::active();
                if crate::core::provisioning::RuntimeArtifact::is_installed(runtime.rootfs_path()) {
                    self.handle_session_failure(reason);
                } else {
                    crate::android::guest::setup::fail_initial_preferences_handoff(&reason);
                    self.enter_initial_preferences_error(reason);
                }
                return;
            }
        }
        if self.pending_runtime_error_page {
            if self.finish_pending_runtime_error_page() {
                return;
            }
            return;
        }
        if matches!(&self.backend, PolarBearBackend::Status(_)) {
            accessibility::drain_pending_events();
            // Setup owns RetrySetup while provisioning is active. Runtime error pages are
            // handled below for RetryPlasma; draining IME commits here prevents a stale editor
            // from leaking text into a future Wayland session.
            ime::reset();
            if self.pending_runtime_retry {
                self.finish_runtime_retry(event_loop);
                return;
            }
            self.handle_recovery_actions(event_loop);
            if self.pending_runtime_retry {
                return;
            }
            // Retry Plasma may have replaced the error page with a live Wayland backend. Do not
            // run setup-completion handling against that newly installed backend.
            if !matches!(&self.backend, PolarBearBackend::Status(_)) {
                return;
            }
            if self.handle_initial_preferences_handoff(event_loop) {
                return;
            }
            if self.handle_setup_complete(event_loop) {
                return;
            }
            return;
        }

        let PolarBearBackend::Wayland(backend) = &mut self.backend else {
            return;
        };

        if let AppUserEvent::ProjectedPointer { pointer, time_ns } = event {
            if compose_overlay::input_is_blocked() {
                note_projected_drop("Portal controls hold input");
                return;
            }
            let Some(event) = touchpad_scroll::filter(backend, pointer.window_event(), time_ns)
            else {
                return;
            };
            // A click can move the caret behind the soft keyboard's back.
            if matches!(
                event,
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    ..
                }
            ) {
                ime::reset_text_context(&backend.android_app);
            }
            if let Some(session) = backend.anland.as_ref() {
                if session.surface_active() {
                    forward_anland_input(backend, &event, time_ns, None);
                    session.flush_input();
                } else {
                    note_projected_drop("no live desktop surface");
                }
            } else if backend.graphic_renderer.is_some() {
                let event = centralize(event, backend, None);
                handle(event, backend, event_loop);
            }
            return;
        }

        if event == AppUserEvent::PortalControlsOpened {
            touchpad_scroll::release(backend);
            if let Some(session) = backend.anland.as_ref() {
                session.release_surface_inputs();
            }
            backend.release_guest_input();
            if let Err(error) = ime::hide(&backend.android_app) {
                log::warn!("Could not hide guest keyboard for Portal controls: {error}");
            }
        }

        if let Some(show) = ime::take_visibility_request() {
            log::info!("Portal event loop: applying ime visibility request show={show}");
            let result = if show {
                ime::show(&backend.android_app)
            } else {
                ime::hide(&backend.android_app)
            };
            if let Err(error) = result {
                log::warn!("Could not update Android software-keyboard visibility: {error}");
            } else {
                log::info!("Portal event loop: ime visibility updated successfully show={show}");
            }
        }

        let (generation, commits) = ime::drain_commits();
        for text in commits {
            if !ime::fallback_current(generation) {
                break;
            }
            if backend.anland.is_some() {
                inject_committed_text_anland(&text, backend);
            } else if !backend.compositor.state.commit_android_text(&text) {
                inject_committed_text(&text, backend, event_loop);
            }
        }

        let virtual_key = if let AppUserEvent::DesktopKey { scancode, down } = event {
            Some(accessibility::AccessibilityKeyEvent {
                scancode,
                state: if down {
                    ElementState::Pressed
                } else {
                    ElementState::Released
                },
                event_time_ms: 0,
            })
        } else {
            None
        };
        for event in accessibility::drain_pending_events()
            .into_iter()
            .chain(virtual_key)
        {
            touchpad_scroll::key(event.scancode, event.state == ElementState::Pressed);
            // Keys queued just before the Anland sink was registered.
            if let Some(session) = backend.anland.as_ref() {
                anland_key(
                    session,
                    event.scancode,
                    event.state == ElementState::Pressed,
                );
                continue;
            }
            let event = centralize_injected_keyboard(
                event.scancode,
                event.state,
                event.event_time_ms,
                backend,
            );
            handle(event, backend, event_loop);
        }

        if let AppUserEvent::ChoreographerFrame {
            frame_time_ns,
            deadline_ns,
            expected_present_ns,
            vsync_id,
        } = event
        {
            log::debug!(
                "android.frame_callback time_ns={frame_time_ns} deadline_ns={deadline_ns} expected_present_ns={expected_present_ns} vsync_id={vsync_id}"
            );
            if let Some(event) = touchpad_scroll::step(backend, frame_time_ns) {
                if let Some(session) = backend.anland.as_ref() {
                    if session.surface_active() {
                        forward_anland_input(backend, &event, frame_time_ns, None);
                        session.flush_input();
                    }
                } else if backend.graphic_renderer.is_some() {
                    let event = centralize(event, backend, None);
                    handle(event, backend, event_loop);
                }
            }
            if backend.output_dirty {
                backend.frame_timeline =
                    Some(crate::android::utils::frame_pacing::AndroidFrameTimeline {
                        frame_time_ns,
                        deadline_ns,
                        expected_present_ns,
                        vsync_id,
                    });
                backend.frame_timeline_stats.note_callback();
                if let Some(winit) = backend.graphic_renderer.as_ref() {
                    winit.window().request_redraw();
                }
            }
        }

        if event == AppUserEvent::AndroidClipboardChanged {
            // Dedicated wake for external clipboard changes. Apply the queued
            // update and flush Wayland immediately so a later Ctrl+V observes
            // the fresh selection. `process_android_clipboard` is non-blocking
            // (no Binder/FD work) and already flushes.
            log::info!("clipdiag wake received");
            backend.compositor.sync_kwin_seat_focus();
            let applied = backend.compositor.process_android_clipboard();
            log::info!("clipdiag wake applied={applied}");
        }

        if event == AppUserEvent::WaylandTraffic {
            if let Ok(dirty) = crate::android::backend::wayland::dispatch_wayland(backend) {
                if dirty || backend.output_dirty {
                    backend.schedule_redraw();
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let WindowEvent::Focused(focused) = event {
            accessibility::set_window_focused(focused);
        }
        let runtime_failed = if let PolarBearBackend::Wayland(backend) = &mut self.backend {
            // Anland GPU mode owns no Smithay renderer; the session on
            // `backend.anland` is the renderer for liveness purposes.
            if backend.graphic_renderer.is_none() && backend.anland.is_none() {
                if matches!(event, WindowEvent::CloseRequested) {
                    event_loop.exit();
                } else {
                    log::debug!("Ignoring a window event while the renderer is suspended");
                }
                return;
            }
            if backend.graphic_renderer.is_none()
                && backend
                    .anland
                    .as_ref()
                    .is_some_and(|session| !session.surface_active())
            {
                // Delayed events from the destroyed winit window must not
                // enter input, convergence, or redraw code while no native
                // surface is attached. The persistent broker/guest continue
                // independently until resumed() supplies the new surface.
                if matches!(event, WindowEvent::CloseRequested) {
                    event_loop.exit();
                } else {
                    log::debug!("Ignoring an Anland window event while its surface is suspended");
                }
                return;
            }

            // GameActivity may still have native events queued when Compose
            // takes input. Do not re-press anything after overlay acquisition.
            if compose_overlay::input_is_blocked()
                && matches!(
                    &event,
                    WindowEvent::Touch(_)
                        | WindowEvent::KeyboardInput { .. }
                        | WindowEvent::MouseInput { .. }
                        | WindowEvent::MouseWheel { .. }
                        | WindowEvent::CursorMoved { .. }
                        | WindowEvent::AndroidPointerMoved { .. }
                        | WindowEvent::AndroidStylus { .. }
                        | WindowEvent::AndroidTouchpadPinch { .. }
                        | WindowEvent::Ime(_)
                )
            {
                return;
            }

            let time_ns = winit::platform::android::input_event_time_ns();
            let Some(event) = touchpad_scroll::filter(backend, event, time_ns) else {
                return;
            };

            // Resolve each physical key once for both renderer paths. Wayland clients
            // repeat held keys, so drop Android's repeated presses here.
            let keyboard_scancode = match &event {
                WindowEvent::KeyboardInput { event, .. } if !event.repeat => {
                    crate::android::backend::wayland::keymap::key_event_to_scancode(event).and_then(
                        |code| {
                            backend.function_keys.translate(
                                code,
                                event.state,
                                event.android_meta_state(),
                            )
                        },
                    )
                }
                _ => None,
            };
            if let (Some(code), WindowEvent::KeyboardInput { event, .. }) =
                (keyboard_scancode, &event)
            {
                touchpad_scroll::key(code, event.state == ElementState::Pressed);
            }
            let may_move_caret = match &event {
                WindowEvent::Touch(touch) => touch.phase == TouchPhase::Started,
                WindowEvent::MouseInput { state, .. } => *state == ElementState::Pressed,
                WindowEvent::KeyboardInput { event, .. } => {
                    event.state == ElementState::Pressed
                        && keyboard_scancode.is_some_and(|code| !typing::is_modifier(code))
                }
                _ => false,
            };
            if may_move_caret {
                typing::caret_may_move();
            }
            // Project Anland: mirror raw input to the GPU producer. The
            // Smithay handlers below stay warm (state machines, gesture
            // tracking) but render nothing while their renderer is None.
            forward_anland_input(backend, &event, time_ns, keyboard_scancode);

            match &event {
                // Focus changes are common during rotation, popup dismissal and app switching.
                // Only re-show the keyboard when a guest text field is still focused: losing
                // window focus hid it, and the guest sends no new ACTIVATE for a field that
                // never lost focus, so nothing else would bring it back.
                WindowEvent::Focused(true) => ime::refresh_visibility(),
                // Taps also bring back a keyboard the user dismissed over a field that kept
                // guest focus (see ime::note_touch).
                WindowEvent::Touch(touch) => {
                    let app = &backend.android_app;
                    let (x, y) = (touch.location.x, touch.location.y);
                    match touch.phase {
                        TouchPhase::Started => {
                            ime::reset_text_context(app);
                            ime::note_touch(app, touch.id, Some(true), x, y);
                        }
                        TouchPhase::Moved => ime::note_touch(app, touch.id, None, x, y),
                        TouchPhase::Ended => ime::note_touch(app, touch.id, Some(false), x, y),
                        TouchPhase::Cancelled => ime::cancel_pointer(touch.id),
                    }
                }
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    ..
                } => ime::reset_text_context(&backend.android_app),
                WindowEvent::Focused(false) => {
                    if let Err(error) = ime::hide(&backend.android_app) {
                        log::debug!("Software keyboard bridge could not be hidden: {error}");
                    }
                    ime::reset();
                }
                WindowEvent::Ime(Ime::Enabled) => {
                    if let Err(error) = ime::show(&backend.android_app) {
                        log::debug!("Software keyboard bridge could not be shown: {error}");
                    }
                }
                WindowEvent::Ime(Ime::Commit(text)) => {
                    inject_committed_text(text, backend, event_loop);
                    return;
                }
                WindowEvent::Ime(Ime::Disabled) => {
                    if let Err(error) = ime::hide(&backend.android_app) {
                        log::debug!("Software keyboard bridge could not be hidden: {error}");
                    }
                }
                WindowEvent::Ime(Ime::Preedit(_, _)) => {}
                _ => {}
            }

            // Map raw events to our own events
            let event = centralize(event, backend, keyboard_scancode);

            // Handle the centralized events
            handle(event, backend, event_loop);
            backend.graphic_renderer.is_none() && backend.anland.is_none()
        } else {
            false
        };
        if runtime_failed {
            self.enter_committed_install_runtime_error(
                "Portal is installed, but Wayland lost its renderer. Tap Try again.",
            );
        }
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        accessibility::set_runtime_active(false);
        ime::reset();
        event_loop.set_control_flow(ControlFlow::Wait);
        compose_overlay::notify_desktop_suspended(&self.frontend.android_app);

        if let PolarBearBackend::Wayland(backend) = &mut self.backend {
            crate::android::guest::launch::set_display_paused(true);
            if let Err(error) = ime::hide(&backend.android_app) {
                log::debug!("Software keyboard bridge could not be hidden on suspend: {error}");
            }
            // End input streams before the surface-owned producer generation
            // is withdrawn. The Anland session itself remains in the backend:
            // its broker and the guest Plasma/KWin process survive this
            // temporary Android surface loss.
            touchpad_scroll::release(backend);
            backend.suspend_input_and_presentation();
            if let Some(session) = backend.anland.as_mut() {
                session.suspend_surface();
            }
            backend.socket_watcher = None;
            // Drop child layers while this lifecycle generation's parent
            // ANativeWindow is still valid.
            backend.surface_control_cursor = None;
            backend.graphic_renderer = None;
            backend.output_damage_tracker = None;
            backend.output_damage_signature = None;
            backend.frame_timeline = None;
            backend.frame_timeline_stats =
                crate::android::utils::frame_pacing::FrameTimelineStats::default();
            // The ANativeWindow is destroyed on suspend; the preferred-rate hint
            // must be re-issued on the next resume's fresh window.
            backend.frame_rate_requested = false;
            backend.last_refresh_poll_ms = None;
            // Stop Android audio output unless media plays; the guest keeps
            // its PipeWire connections.
            pipewire_standalone_aaudio::enter_background();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let PolarBearBackend::Wayland(backend) = &mut self.backend {
            // winit dispatched this wake's whole Android input batch.
            if let Some(session) = backend.anland.as_ref() {
                session.flush_input();
            }
            // Rotation convergence retry: if a resize left an un-emitted
            // desire (winit and native disagreed mid-rotation), the native
            // surface may have caught up silently without a new event.
            // Event-driven (no sleeps): converges on the next loop turn.
            if backend
                .anland
                .as_ref()
                .is_some_and(super::super::anland::consumer::AnlandSession::surface_active)
                && backend.surface_convergence.has_pending()
            {
                crate::android::backend::wayland::poll_anland_convergence(backend, None);
            }
            if let Ok(dirty) = crate::android::backend::wayland::dispatch_wayland(backend) {
                if dirty || backend.output_dirty {
                    backend.schedule_redraw();
                }
            }

            let mut wake_at = crate::android::backend::wayland::poll_startup_presentation(backend);
            if backend.touch_mode == crate::android::backend::wayland::TouchMode::Undecided
                && backend.touch_points.len() == 1
            {
                if let Some(down_time) = backend.touch_down_time {
                    let now = u64::from(backend.clock.now().as_millis());
                    let elapsed = now.saturating_sub(down_time);
                    if elapsed >= backend.long_press_timeout_ms {
                        handle(CentralizedEvent::Redraw, backend, event_loop);
                    } else {
                        let remaining = backend.long_press_timeout_ms - elapsed;
                        let press =
                            std::time::Instant::now() + std::time::Duration::from_millis(remaining);
                        wake_at = Some(wake_at.map_or(press, |next| next.min(press)));
                    }
                }
            }

            event_loop.set_control_flow(wake_at.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
        } else {
            // A deadline the desktop left behind would keep the loop spinning.
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

/// Emit one evdev key edge on the Anland session (no Smithay involvement).
fn anland_key(session: &crate::android::anland::AnlandSession, scancode: u32, pressed: bool) {
    use crate::android::anland::protocol::InputEvent as AnlandInput;
    session.send_input(&AnlandInput::key(
        if pressed {
            crate::android::anland::protocol::INPUT_ACTION_DOWN
        } else {
            crate::android::anland::protocol::INPUT_ACTION_UP
        },
        scancode as i32,
    ));
}

/// Fallback for clients without a guest input context. A focused bridge
/// already receives ordered, field-scoped edits through the IME writer.
fn inject_committed_text_anland(
    text: &str,
    backend: &crate::android::backend::wayland::WaylandBackend,
) {
    let Some(session) = backend.anland.as_ref() else {
        return;
    };
    if !text.is_empty() && text.chars().all(|c| c == '\x08') {
        let count = text.chars().count();
        log::info!("anland.ime {count} backspace(s) via evdev keys");
        for _ in text.chars() {
            anland_key(session, 14, true);
            anland_key(session, 14, false);
        }
        return;
    }
    if text == "\n" || text == "\r\n" || text == "\r" {
        log::info!("anland.ime enter via evdev key");
        anland_key(session, 28, true);
        anland_key(session, 28, false);
        return;
    }
    if text.is_empty() || session.send_text(text) {
        return;
    }
    // Anland could not frame the commit. Only synthesize supported keys.
    let events = committed_ascii_to_key_events(text);
    if events.is_empty() {
        log::warn!("anland.ime commit dropped (no channel, non-ascii)");
        return;
    }
    log::info!("anland.ime ascii commit via evdev keys (degraded)");
    for (scancode, shift_required) in events {
        let shift_edge = shift_required && !backend.pressed_keys.contains(&42);
        if shift_edge {
            anland_key(session, 42, true);
        }
        anland_key(session, scancode, true);
        anland_key(session, scancode, false);
        if shift_edge {
            anland_key(session, 42, false);
        }
    }
}

/// Forward Android IME commits through the same physical-key path as a hardware keyboard.
///
/// The Smithay compositor receives evdev key events, not arbitrary Unicode strings. The
/// host-testable policy intentionally handles printable ASCII plus editing/control keys; a
/// non-ASCII commit is logged and dropped (Anland mode routes those via `TEXT_INPUT/paste`).
fn inject_committed_text(
    text: &str,
    backend: &mut crate::android::backend::wayland::WaylandBackend,
    event_loop: &ActiveEventLoop,
) {
    let events = committed_ascii_to_key_events(text);
    if events.is_empty() && !text.is_empty() {
        log::debug!("Dropping software-keyboard commit with no supported ASCII keys");
        return;
    }

    for (scancode, shift_required) in events {
        // The IME-generated Shift shares `pressed_keys`/`key_counter` with the
        // physical keyboard. If the user already holds Shift, emitting another
        // press/release would remove their physical modifier on release. Only
        // emit the Shift edge when it is not already held.
        let shift_edge = shift_required && !backend.pressed_keys.contains(&42);
        let time = u64::from(backend.clock.now().as_millis());
        if shift_edge {
            handle(
                centralize_injected_keyboard(42, ElementState::Pressed, time, backend),
                backend,
                event_loop,
            );
        }
        let time = u64::from(backend.clock.now().as_millis());
        handle(
            centralize_injected_keyboard(scancode, ElementState::Pressed, time, backend),
            backend,
            event_loop,
        );
        let time = u64::from(backend.clock.now().as_millis());
        handle(
            centralize_injected_keyboard(scancode, ElementState::Released, time, backend),
            backend,
            event_loop,
        );
        if shift_edge {
            let time = u64::from(backend.clock.now().as_millis());
            handle(
                centralize_injected_keyboard(42, ElementState::Released, time, backend),
                backend,
                event_loop,
            );
        }
    }
}
