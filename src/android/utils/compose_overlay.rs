//! Rust side of the Kotlin + Jetpack Compose fullscreen setup overlay.
//!
//! The overlay is a `ComposeView` in a fullscreen sibling `FrameLayout` added
//! to `GameActivity`'s own root (directly above the native
//! `InputEnabledSurfaceView`). Same window, same Activity: no `PopupWindow`,
//! no second window. The winit event loop is never recreated and the native
//! surface underneath is never touched: the overlay is a veil over the native
//! desktop, which starts through the normal event-loop resume path. The first
//! actually-presented desktop frame only latches readiness for Compose; the
//! hierarchy remains until Compose confirms a committed reveal has finished.
//!
//! Lifecycle/SavedState/ViewModel ownership comes from the real
//! `AppCompatActivity` owners, so Compose follows the Activity lifecycle
//! automatically; there is no manual owner and no host resume/suspend
//! forwarding. Input needs no custom routing: the overlay is the topmost
//! View while visible and normal Android hit-testing applies.
//!
//! Visibility is an explicit [`OverlayState`] machine driven by Kotlin
//! acknowledgements: Rust marks `Showing` when construction is requested and
//! only treats the overlay as `Visible` after Kotlin confirms successful
//! presentation; `Hidden` is entered only when Kotlin confirms removal (or
//! reports that showing failed, in which case startup falls through to the
//! normal fallback paths).
//!
//! Threading: lifecycle methods here run on the winit event-loop thread and
//! forward to the Android UI thread via `Activity.runOnUiThread` inside the
//! Kotlin object. Anland can publish readiness from its render thread through
//! the cached `AndroidApp`; renderer/Wayland lifecycle work remains owned by
//! the winit event loop.

use jni::{
    objects::{JClass, JObject, JString, JValue},
    sys::_jobject,
    JNIEnv,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use winit::platform::android::activity::AndroidApp;

/// Overlay state strings shown in the overlay UI (must match the Kotlin side).
pub const STATE_IDLE: &str = "Idle";
pub const STATE_ERROR: &str = "Error";

/// Dotted class name used with the Activity class loader (see [`overlay_class`]).
const OVERLAY_DOTTED_CLASS: &str = "app.polarbear.ComposeOverlay";

/// Explicit native-side overlay lifecycle.
///
/// - `Hidden`: nothing on screen; normal startup/recovery paths apply.
/// - `Showing`: Kotlin is constructing the popup; treated as screen-owning,
///   but not yet confirmed.
/// - `Visible`: Kotlin confirmed successful presentation.
/// - `Dismissing`: the user committed the final upward reveal; the hierarchy
///   is still alive until Kotlin confirms that it is completely offscreen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayState {
    Hidden,
    Showing,
    Visible,
    Dismissing,
}

fn overlay_state() -> &'static Mutex<OverlayState> {
    static STATE: Mutex<OverlayState> = Mutex::new(OverlayState::Hidden);
    &STATE
}

fn state() -> OverlayState {
    overlay_state()
        .lock()
        .ok()
        .map_or(OverlayState::Hidden, |state| *state)
}

fn set_state(next: OverlayState) {
    if let Ok(mut state) = overlay_state().lock() {
        *state = next;
    }
}

/// Whether the overlay currently owns the screen (under construction or
/// confirmed visible). False once dismissal starts.
pub fn is_up() -> bool {
    matches!(state(), OverlayState::Showing | OverlayState::Visible)
}

static UTILITY_INPUT: AtomicBool = AtomicBool::new(false);
static UTILITY_KEYBOARD: AtomicBool = AtomicBool::new(false);

/// A floating utility menu owns input without changing the desktop surface.
pub fn input_is_blocked() -> bool {
    is_up() || (UTILITY_INPUT.load(Ordering::Acquire) && !utility_keyboard_active())
}

pub fn utility_keyboard_active() -> bool {
    UTILITY_KEYBOARD.load(Ordering::Acquire)
}

/// Floating keys suppress Android's IME while letting the surrounding desktop work.
pub fn suppress_soft_keyboard() -> bool {
    is_up() || UTILITY_INPUT.load(Ordering::Acquire)
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_SessionControls_nativeUtilityKeyboard(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
    active: jni::sys::jboolean,
) {
    let active = active != 0 && UTILITY_INPUT.load(Ordering::Acquire) && is_hidden();
    let was_active = UTILITY_KEYBOARD.swap(active, Ordering::AcqRel);
    if !active {
        crate::android::accessibility::release_virtual_keys();
        // Returning from the floating keyboard makes the controls modal
        // again. Release desktop touches and hardware keys before their
        // subsequent releases are blocked by the menu.
        if was_active && UTILITY_INPUT.load(Ordering::Acquire) {
            release_desktop_input_for_controls();
        }
    }
}

fn release_desktop_input_for_controls() {
    crate::android::accessibility::release_service_keys();
    if let Some(proxy) = crate::android::accessibility::event_loop_proxy() {
        let _ = proxy.send_event(crate::android::accessibility::AppUserEvent::PortalControlsOpened);
    }
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_SessionControls_nativeUtilityInput(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
    open: jni::sys::jboolean,
) -> jni::sys::jboolean {
    let open = open != 0;
    if open && (!DESKTOP_READY.load(Ordering::Acquire) || !is_hidden()) {
        return 0;
    }
    UTILITY_INPUT.store(open, Ordering::Release);
    if !open {
        UTILITY_KEYBOARD.store(false, Ordering::Release);
        crate::android::accessibility::release_virtual_keys();
    }
    if open {
        release_desktop_input_for_controls();
    }
    1
}

/// Open the floating keyboard without the modal controls in between. The desktop stays
/// interactive throughout, so the touch that focused a text field is not released under it.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_SessionControls_nativeUtilityKeyboardInput(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) -> jni::sys::jboolean {
    if !DESKTOP_READY.load(Ordering::Acquire) || !is_hidden() {
        return 0;
    }
    UTILITY_INPUT.store(true, Ordering::Release);
    UTILITY_KEYBOARD.store(true, Ordering::Release);
    1
}

/// Whether the overlay hierarchy is fully gone. This is the only state in
/// which resume/recovery paths may act as if no overlay exists; in
/// particular `Dismissing` still counts as present.
pub fn is_hidden() -> bool {
    state() == OverlayState::Hidden
}

/// Request the existing committed-install recovery page after an explicit
/// Anland repair failure. This only sets an event-loop-owned intent; the
/// actual backend swap remains on the winit thread.
pub fn request_anland_repair_recovery() -> bool {
    if !crate::android::guest::anland_repair::anland_repair_failed() {
        return false;
    }
    ANLAND_REPAIR_RECOVERY_REQUESTED.store(true, Ordering::Release);
    super::webview_handoff::wake_event_loop();
    true
}

pub fn take_anland_repair_recovery_request() -> bool {
    ANLAND_REPAIR_RECOVERY_REQUESTED.swap(false, Ordering::AcqRel)
}

/// First-resume presentation latch. A failed show still consumes the request;
/// native startup never waits on this bit.
static SHOW_REQUESTED: AtomicBool = AtomicBool::new(false);
/// Authoritative first-presented-valid-KWin-frame latch. This is independent
/// from setup UI readiness and never dismisses the overlay by itself.
static DESKTOP_READY: AtomicBool = AtomicBool::new(false);
/// A failed targeted repair leaves the same Return screen in place until the
/// user explicitly chooses the existing committed-runtime recovery path.
static ANLAND_REPAIR_RECOVERY_REQUESTED: AtomicBool = AtomicBool::new(false);
/// Final reveal commit acknowledgement, guarded once until either removal or
/// a recovery re-show returns the veil to `Showing`.
static REVEAL_COMMITTED: AtomicBool = AtomicBool::new(false);

fn activity_object(android_app: &AndroidApp) -> JObject<'static> {
    unsafe { JObject::from_raw(android_app.activity_as_ptr().cast::<_jobject>()) }
}

/// Cached activity handle from the last overlay show, so readiness paths that
/// run off the event loop (e.g. the Anland consumer thread) can dismiss the
/// overlay without owning an `AndroidApp`.
static CACHED_APP: Mutex<Option<AndroidApp>> = Mutex::new(None);

fn cached_app() -> &'static Mutex<Option<AndroidApp>> {
    &CACHED_APP
}

/// Resolve the overlay class through the Activity's class loader.
///
/// The winit event-loop thread is attached to the JVM manually, so plain
/// `FindClass` only sees the system class loader and throws
/// `ClassNotFoundException` for app classes. Going through
/// `Activity.getClassLoader().loadClass()` uses the APK loader instead.
fn overlay_class<'local>(
    env: &mut JNIEnv<'local>,
    activity: &JObject<'_>,
) -> jni::errors::Result<JClass<'local>> {
    let loader = env
        .call_method(activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?
        .l()?;
    let name = env.new_string(OVERLAY_DOTTED_CLASS)?;
    let class = env
        .call_method(
            &loader,
            "loadClass",
            "(Ljava/lang/String;)Ljava/lang/Class;",
            &[JValue::Object(&name)],
        )?
        .l()?;
    Ok(JClass::from(class))
}

fn clear_exception(env: &JNIEnv<'_>, context: &str) {
    if env.exception_check().unwrap_or(false) {
        log::error!("Compose overlay {context} raised a Java exception");
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

fn publish_desktop_ready(android_app: &AndroidApp, ready: bool) {
    super::ndk::run_in_jvm(
        |env, app| {
            let activity = activity_object(app);
            let class = match overlay_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay");
                    return;
                }
            };
            if let Err(error) = env.call_static_method(
                class,
                "updateDesktopReady",
                "(Z)V",
                &[JValue::Bool(ready.into())],
            ) {
                log::error!("Compose overlay updateDesktopReady failed: {error}");
                clear_exception(env, "updateDesktopReady");
            }
        },
        android_app.clone(),
    );
}

/// Publish the process-lifetime native provisioning snapshot. The snapshot is
/// retained by Kotlin even when the Compose hierarchy is absent, so Activity
/// recreation only reattaches the observer; it never starts or restarts work.
pub fn publish_install_state(
    android_app: &AndroidApp,
    snapshot: &crate::core::provisioning::ProvisioningSnapshot,
) {
    let phase = snapshot.phase.label().to_owned();
    let message = snapshot.message.clone();
    let error = snapshot.error.clone();
    let progress = i32::from(snapshot.progress);
    let complete = snapshot.phase == crate::core::provisioning::ProvisioningPhase::Complete;
    super::ndk::run_in_jvm(
        move |env, app| {
            let activity = activity_object(app);
            let class = match overlay_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay for install state");
                    return;
                }
            };
            let phase = match env.new_string(phase) {
                Ok(value) => value,
                Err(error) => {
                    log::error!("Failed to allocate install phase string: {error}");
                    return;
                }
            };
            let message = match env.new_string(message) {
                Ok(value) => value,
                Err(error) => {
                    log::error!("Failed to allocate install message string: {error}");
                    return;
                }
            };
            let error_value = match error {
                Some(error) => match env.new_string(error) {
                    Ok(value) => JObject::from(value),
                    Err(error) => {
                        log::error!("Failed to allocate install error string: {error}");
                        JObject::null()
                    }
                },
                None => JObject::null(),
            };
            if let Err(error) = env.call_static_method(
                class,
                "updateInstallState",
                "(Ljava/lang/String;ILjava/lang/String;Ljava/lang/String;Z)V",
                &[
                    JValue::Object(&phase),
                    JValue::Int(progress),
                    JValue::Object(&message),
                    JValue::Object(&error_value),
                    JValue::Bool(complete.into()),
                ],
            ) {
                log::error!("Compose overlay updateInstallState failed: {error}");
                clear_exception(env, "updateInstallState");
            }
        },
        android_app.clone(),
    );
}

/// Publish the explicit Anland repair stream separately from installation
/// completion. Return-to-Plasma can therefore animate a real graphics repair
/// without ever treating it as a second install or guessing from UI state.
pub fn publish_anland_repair_state(
    android_app: &AndroidApp,
    status: crate::android::guest::anland_repair::AnlandRepairAvailability,
    snapshot: &crate::core::provisioning::ProvisioningSnapshot,
) {
    let status = status.code();
    let message = snapshot.message.clone();
    let error = snapshot.error.clone();
    let progress = i32::from(snapshot.progress);
    super::ndk::run_in_jvm(
        move |env, app| {
            let activity = activity_object(app);
            let class = match overlay_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay for Anland repair state");
                    return;
                }
            };
            let message = match env.new_string(message) {
                Ok(value) => value,
                Err(error) => {
                    log::error!("Failed to allocate Anland repair message string: {error}");
                    return;
                }
            };
            let error_value = match error {
                Some(error) => match env.new_string(error) {
                    Ok(value) => JObject::from(value),
                    Err(error) => {
                        log::error!("Failed to allocate Anland repair error string: {error}");
                        JObject::null()
                    }
                },
                None => JObject::null(),
            };
            if let Err(error) = env.call_static_method(
                class,
                "updateAnlandRepairState",
                "(IILjava/lang/String;Ljava/lang/String;)V",
                &[
                    JValue::Int(status),
                    JValue::Int(progress),
                    JValue::Object(&message),
                    JValue::Object(&error_value),
                ],
            ) {
                log::error!("Compose overlay updateAnlandRepairState failed: {error}");
                clear_exception(env, "updateAnlandRepairState");
            }
        },
        android_app.clone(),
    );
}

/// Rehydrate the Return-to-Plasma repair affordance after the overlay is
/// created or an Activity is recreated. The native coordinator remains the
/// sole source of availability and progress.
pub fn publish_current_anland_repair_state(android_app: &AndroidApp) {
    let (status, snapshot) = crate::android::guest::anland_repair::anland_repair_ui_snapshot();
    publish_anland_repair_state(android_app, status, &snapshot);
}

/// First-resume presentation decision. Showing the overlay does not gate or
/// defer native startup.
///
/// Returns true only once per process, when nothing is rendering yet: either
/// the backend still needs setup (status backend) or the Wayland renderer has not
/// been bound. Later resumes (rotation, suspend/resume, retry) always use the
/// normal paths so surface lifecycle, input, IME, and recovery keep working.
pub fn should_show(renderer_active: bool, is_status: bool) -> bool {
    if SHOW_REQUESTED.load(Ordering::Acquire) {
        return false;
    }
    is_status || !renderer_active
}

/// Show the fullscreen Compose overlay (UI-thread posted).
///
/// Marks `Showing` and returns immediately; `Visible` is entered only when
/// Kotlin acknowledges successful presentation, and a reported failure
/// returns to `Hidden` so startup proceeds via the fallback paths.
pub fn show_compose_overlay(android_app: &AndroidApp) {
    show_compose_overlay_with(android_app, "show");
}

/// Show the overlay in Return-to-Plasma mode for already-installed launches.
/// Same state machine, same host, same veil — Kotlin swaps the installer
/// screen for the minimal return screen with no launch intro.
pub fn show_compose_return(android_app: &AndroidApp) {
    show_compose_overlay_with(android_app, "showReturn");
}

/// Recall controls only over an authoritative, already-presented desktop.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_SessionControls_nativeOpen(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) -> jni::sys::jboolean {
    if !DESKTOP_READY.load(Ordering::Acquire) || !is_hidden() {
        return 0;
    }
    let Some(app) = cached_app().lock().ok().and_then(|app| app.clone()) else {
        return 0;
    };
    crate::android::accessibility::release_service_keys();
    if let Some(proxy) = crate::android::accessibility::event_loop_proxy() {
        let _ = proxy.send_event(crate::android::accessibility::AppUserEvent::PortalControlsOpened);
    }
    show_compose_overlay_with(&app, "showSession");
    1
}

/// Cover a desktop that comes back to the screen while its apps still sleep.
/// Unlike a recall this comes before the desktop has a frame to show.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_DesktopSleep_nativeShowVeil(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) -> jni::sys::jboolean {
    let app = cached_app().lock().ok().and_then(|app| app.clone());
    let Some(app) = app.filter(|_| is_hidden()) else {
        return 0;
    };
    show_compose_overlay_with(&app, "showWaking");
    1
}

/// Milliseconds until the apps the user is back for go on.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_DesktopSleep_nativeWaitAhead(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) -> jni::sys::jlong {
    #[cfg(target_arch = "aarch64")]
    let wait = super::hibernate::wait_ahead().as_millis();
    #[cfg(not(target_arch = "aarch64"))]
    let wait = 0u128;
    wait as jni::sys::jlong
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_DesktopSleep_nativeProtectDesktop(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) {
    #[cfg(target_arch = "aarch64")]
    super::hibernate::protect_desktop();
}

/// `DesktopMemory`, or null while the desktop is on screen, unless asked to
/// `look` now.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_DesktopSleep_nativeMemory(
    env: JNIEnv<'_>,
    _class: JObject<'_>,
    look: jni::sys::jboolean,
) -> jni::sys::jlongArray {
    #[cfg(target_arch = "aarch64")]
    let figures = super::hibernate::figures(look != 0).map(|figures| {
        let device = figures.device;
        [
            figures.used,
            figures.asleep,
            figures.stored,
            figures.freed,
            figures.written,
            figures.writable,
            figures.moves_in.unwrap_or(u64::MAX),
            device.total << 10,
            device.available << 10,
            device.swap << 10,
            device.swap_free << 10,
            device.short().into(),
        ]
    });
    #[cfg(not(target_arch = "aarch64"))]
    let figures = (look > 1).then_some([0u64; 12]);
    let array = figures.and_then(|figures| {
        let array = env.new_long_array(figures.len() as jni::sys::jsize).ok()?;
        let figures = figures.map(|figure| figure as jni::sys::jlong);
        env.set_long_array_region(&array, 0, &figures).ok()?;
        Some(array.into_raw())
    });
    array.unwrap_or(std::ptr::null_mut())
}

/// MB the user waits for in the upper half and those already back in the
/// lower; 0 once there is nothing to wait for.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_DesktopSleep_nativeWaking(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) -> jni::sys::jlong {
    #[cfg(target_arch = "aarch64")]
    let waking = super::hibernate::waking();
    #[cfg(not(target_arch = "aarch64"))]
    let waking: Option<(u64, u64)> = None;
    waking.map_or(0, |(back, wanted)| {
        ((wanted >> 20).max(1) << 32 | back >> 20) as jni::sys::jlong
    })
}

fn show_compose_overlay_with(android_app: &AndroidApp, method: &str) {
    if state() == OverlayState::Hidden {
        SHOW_REQUESTED.store(true, Ordering::Release);
        REVEAL_COMMITTED.store(false, Ordering::Release);
        set_state(OverlayState::Showing);
    } else {
        // Re-show during Dismissing (e.g. a runtime failure inside the fade)
        // cancels teardown on the Kotlin side; Showing/Visible need nothing.
        if state() == OverlayState::Dismissing {
            REVEAL_COMMITTED.store(false, Ordering::Release);
            set_state(OverlayState::Showing);
        } else {
            return;
        }
    }
    if let Ok(mut cached) = cached_app().lock() {
        *cached = Some(android_app.clone());
    }
    super::ndk::run_in_jvm(
        |env, app| {
            let activity = activity_object(app);
            match overlay_class(env, &activity) {
                Ok(class) => {
                    // Fire-and-forget: success or failure is reported back
                    // through nativeOnOverlayShown / nativeOnOverlayShowFailed.
                    if let Err(error) = env.call_static_method(
                        class,
                        method,
                        "(Landroid/app/Activity;)V",
                        &[JValue::Object(&activity)],
                    ) {
                        log::error!("Compose overlay {method} call failed: {error}");
                        clear_exception(env, method);
                        on_overlay_show_failed("JNI show call failed");
                    }
                }
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay");
                    on_overlay_show_failed("ComposeOverlay class not found");
                }
            }
        },
        android_app.clone(),
    );
    crate::android::diagnostics::host_event("compose-overlay", "overlay-show-requested");
    // Preserve a readiness signal that raced ahead of Kotlin presentation.
    // Kotlin stores it even when the ComposeView does not exist yet.
    if DESKTOP_READY.load(Ordering::Acquire) {
        publish_desktop_ready(android_app, true);
    }
    crate::android::guest::setup::publish_current_install_state(android_app);
    publish_current_anland_repair_state(android_app);
    if matches!(method, "showReturn" | "showSession" | "showWaking") {
        crate::android::guest::system_updates::publish_current(android_app);
        crate::android::guest::optional_apps::publish_current(android_app);
        crate::android::guest::arch_shell_switch::publish_arch_shell_state();
    }
}

/// Publish the update state to the Return screen. `packages` carries one
/// `name\tsecurity` line per pending Debian update, security fixes first;
/// `components` one `kind\ttitle\tdetail` line per other pending update
/// (`app`, `driver`, `chatgpt`), and `steps` one `kind\tstate\ttitle\tnote`
/// line per part of the current or last run.
pub fn publish_system_update_state(
    android_app: &AndroidApp,
    snapshot: &crate::android::guest::system_updates::UpdateSnapshot,
) {
    let status = snapshot.status.code();
    let progress = i32::from(snapshot.progress);
    let message = snapshot.message.clone();
    let total = snapshot.updates.len() as i32;
    let security = snapshot
        .updates
        .iter()
        .filter(|update| update.security)
        .count() as i32;
    let interrupted = snapshot.interrupted;
    let packages = snapshot
        .updates
        .iter()
        .map(|update| format!("{}\t{}", update.package, u8::from(update.security)))
        .collect::<Vec<_>>()
        .join("\n");
    let components = snapshot.component_lines();
    let steps = snapshot.step_lines();
    super::ndk::run_in_jvm(
        move |env, app| {
            let activity = activity_object(app);
            let class = match overlay_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay for system update state");
                    return;
                }
            };
            let (Ok(message), Ok(packages), Ok(components), Ok(steps)) = (
                env.new_string(message),
                env.new_string(packages),
                env.new_string(components),
                env.new_string(steps),
            ) else {
                log::error!("Failed to allocate system update strings");
                clear_exception(env, "allocate system update strings");
                return;
            };
            if let Err(error) = env.call_static_method(
                class,
                "updateSystemUpdateState",
                "(IILjava/lang/String;IIZLjava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
                &[
                    JValue::Int(status),
                    JValue::Int(progress),
                    JValue::Object(&message),
                    JValue::Int(total),
                    JValue::Int(security),
                    JValue::Bool(u8::from(interrupted)),
                    JValue::Object(&packages),
                    JValue::Object(&components),
                    JValue::Object(&steps),
                ],
            ) {
                log::error!("Compose overlay updateSystemUpdateState failed: {error}");
                clear_exception(env, "updateSystemUpdateState");
            }
        },
        android_app.clone(),
    );
}

/// Hand a verified Portal APK to `AppUpdateInstaller` through the overlay
/// object. The result comes back through `nativeOnAppInstallResult`.
pub fn request_app_install(android_app: &AndroidApp, apk: &std::path::Path) -> bool {
    let path = apk.to_string_lossy().into_owned();
    super::ndk::run_in_jvm(
        move |env, app| {
            let activity = activity_object(app);
            let class = match overlay_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay for app install");
                    return false;
                }
            };
            let Ok(path) = env.new_string(path) else {
                clear_exception(env, "allocate app update path");
                return false;
            };
            match env
                .call_static_method(
                    class,
                    "installAppUpdate",
                    "(Ljava/lang/String;)Z",
                    &[JValue::Object(&path)],
                )
                .and_then(jni::objects::JValueGen::z)
            {
                Ok(started) => started,
                Err(error) => {
                    log::error!("Compose overlay installAppUpdate failed: {error}");
                    clear_exception(env, "installAppUpdate");
                    false
                }
            }
        },
        android_app.clone(),
    )
}

/// Publish the app manager's per-app state: one `id<TAB>state<TAB>progress<TAB>message`
/// line per app (state codes in `optional_apps::AppState`).
pub fn publish_optional_apps_state(android_app: &AndroidApp, text: &str) {
    let text = text.to_owned();
    super::ndk::run_in_jvm(
        move |env, app| {
            let activity = activity_object(app);
            let class = match overlay_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay for optional app state");
                    return;
                }
            };
            let Ok(value) = env.new_string(text) else {
                log::error!("Failed to allocate optional app state string");
                clear_exception(env, "allocate optional app state");
                return;
            };
            if let Err(error) = env.call_static_method(
                class,
                "updateOptionalAppsState",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&value)],
            ) {
                log::error!("Compose overlay updateOptionalAppsState failed: {error}");
                clear_exception(env, "updateOptionalAppsState");
            }
        },
        android_app.clone(),
    );
}

/// Publish the Workspaces card's state (JSON from `workspace_switch`).
pub fn publish_workspaces_state(text: &str) {
    let Some(android_app) = cached_app().lock().ok().and_then(|app| app.clone()) else {
        return;
    };
    let text = text.to_owned();
    super::ndk::run_in_jvm(
        move |env, app| {
            let activity = activity_object(app);
            let class = match overlay_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay for workspace state");
                    return;
                }
            };
            let Ok(value) = env.new_string(text) else {
                log::error!("Failed to allocate workspace state string");
                clear_exception(env, "allocate workspace state");
                return;
            };
            if let Err(error) = env.call_static_method(
                class,
                "updateWorkspacesState",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&value)],
            ) {
                log::error!("Compose overlay updateWorkspacesState failed: {error}");
                clear_exception(env, "updateWorkspacesState");
            }
        },
        android_app,
    );
}

/// Publish the unified Workspace Settings state (JSON from `optional_apps`).
pub fn publish_workspace_settings_state(text: &str) {
    let Some(android_app) = cached_app().lock().ok().and_then(|app| app.clone()) else {
        return;
    };
    let text = text.to_owned();
    super::ndk::run_in_jvm(
        move |env, app| {
            let activity = activity_object(app);
            let class = match overlay_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay for workspace settings state");
                    return;
                }
            };
            let Ok(value) = env.new_string(text) else {
                log::error!("Failed to allocate workspace settings state string");
                clear_exception(env, "allocate workspace settings state");
                return;
            };
            if let Err(error) = env.call_static_method(
                class,
                "updateWorkspaceSettingsState",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&value)],
            ) {
                log::error!("Compose overlay updateWorkspaceSettingsState failed: {error}");
                clear_exception(env, "updateWorkspaceSettingsState");
            }
        },
        android_app,
    );
}

/// Publish the Arch desktop shell switcher state (JSON from `optional_apps`).
pub fn publish_arch_shell_state(text: &str) {
    let Some(android_app) = cached_app().lock().ok().and_then(|app| app.clone()) else {
        return;
    };
    let text = text.to_owned();
    super::ndk::run_in_jvm(
        move |env, app| {
            let activity = activity_object(app);
            let class = match overlay_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay for arch shell state");
                    return;
                }
            };
            let Ok(value) = env.new_string(text) else {
                log::error!("Failed to allocate arch shell state string");
                clear_exception(env, "allocate arch shell state");
                return;
            };
            if let Err(error) = env.call_static_method(
                class,
                "updateArchShellState",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&value)],
            ) {
                log::error!("Compose overlay updateArchShellState failed: {error}");
                clear_exception(env, "updateArchShellState");
            }
        },
        android_app,
    );
}

/// Update the small overlay state text (`Idle` / `Starting` / `Desktop ready` / `Error`).
pub fn set_compose_state(android_app: &AndroidApp, state: &str) {
    if state == STATE_ERROR {
        DESKTOP_READY.store(false, Ordering::Release);
    }
    super::ndk::run_in_jvm(
        |env, app| {
            let activity = activity_object(app);
            let class = match overlay_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay");
                    return;
                }
            };
            let value = match env.new_string(state) {
                Ok(value) => value,
                Err(error) => {
                    log::error!("Failed to allocate overlay state string: {error}");
                    return;
                }
            };
            if let Err(error) = env.call_static_method(
                class,
                "updateState",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&value)],
            ) {
                log::error!("Compose overlay updateState failed: {error}");
                clear_exception(env, "updateState");
            }
        },
        android_app.clone(),
    );
}

/// Smoothly uncover the desktop when a graceful logout is held open by an app
/// prompt (e.g. an unsaved document dialog). Unlike `dismiss_for_runtime_recovery`,
/// this crossfades the frosted veil back onto the current workspace and glides
/// it upward with the reverse-pill lift so the prompt emerges cleanly.
pub fn uncover_for_logout_prompt(android_app: &AndroidApp) {
    if is_hidden() {
        return;
    }
    super::ndk::run_in_jvm(
        |env, app| {
            let activity = activity_object(app);
            let class = match overlay_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay for logout prompt");
                    return;
                }
            };
            if let Err(error) = env.call_static_method(
                class,
                "uncoverForLogoutPrompt",
                "(Landroid/app/Activity;)V",
                &[JValue::Object(&activity)],
            ) {
                log::error!("Compose overlay logout-prompt uncover failed: {error}");
                clear_exception(env, "uncoverForLogoutPrompt");
            }
        },
        android_app.clone(),
    );
}

/// Remove the Compose veil before showing the existing HTML runtime recovery
/// page. This is used only when installation has already committed but the
/// first Wayland/Anland handoff fails; it keeps that launch failure separate
/// from provisioning failure and does not touch the native surface.
pub fn dismiss_for_runtime_recovery(android_app: &AndroidApp) {
    if is_hidden() {
        return;
    }
    REVEAL_COMMITTED.store(false, Ordering::Release);
    set_state(OverlayState::Dismissing);
    let requested = super::ndk::run_in_jvm(
        |env, app| {
            let activity = activity_object(app);
            let class = match overlay_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay for runtime recovery");
                    return false;
                }
            };
            if let Err(error) = env.call_static_method(
                class,
                "dismissForRuntimeRecovery",
                "(Landroid/app/Activity;)V",
                &[JValue::Object(&activity)],
            ) {
                log::error!("Compose overlay runtime recovery dismissal failed: {error}");
                clear_exception(env, "dismissForRuntimeRecovery");
                false
            } else {
                true
            }
        },
        android_app.clone(),
    );
    if !requested {
        set_state(OverlayState::Hidden);
        super::webview_handoff::wake_event_loop();
    }
}

/// Latch the authoritative native readiness proof: Portal produced and
/// presented a valid `KWin` desktop frame (generation-safe readiness plus the
/// Android present proof). This only publishes state to Compose. It never
/// translates, fades, dismisses, or removes the overlay.
pub fn notify_desktop_ready(android_app: &AndroidApp) {
    if DESKTOP_READY.swap(true, Ordering::AcqRel) {
        return;
    }
    log::info!("compose-overlay: native desktop ready latched; overlay remains fully visible");
    crate::android::diagnostics::host_event("compose-overlay", "desktop-ready overlay-retained");
    publish_desktop_ready(android_app, true);
    if crate::android::anland::is_anland_requested() {
        crate::android::guest::mesa_layer::trial_after_desktop_ready();
    }
    crate::android::guest::system_updates::schedule_background_check(android_app);
}

/// Invalidate readiness when Android destroys the native window. If the
/// setup veil is still present, it returns to the quiet finishing state until
/// the replacement surface presents a new valid desktop frame.
pub fn notify_desktop_suspended(android_app: &AndroidApp) {
    if !DESKTOP_READY.swap(false, Ordering::AcqRel) {
        return;
    }
    log::info!("compose-overlay: native desktop readiness cleared for surface suspend");
    crate::android::diagnostics::host_event("compose-overlay", "desktop-ready-cleared suspend");
    publish_desktop_ready(android_app, false);
}

/// Event-loop-free variant for readiness paths that run off the winit thread
/// (Anland consumer). Uses the activity cached at overlay request time.
pub fn notify_desktop_ready_cached() {
    let app = cached_app().lock().ok().and_then(|app| app.clone());
    if let Some(app) = app {
        notify_desktop_ready(&app);
    }
}

/// JNI acknowledgement that the user committed the final reveal. Rust records
/// `Dismissing` here; native startup is already running and is not touched.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeOnRevealCommitted(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) {
    if REVEAL_COMMITTED.swap(true, Ordering::AcqRel) {
        return;
    }
    if matches!(state(), OverlayState::Showing | OverlayState::Visible) {
        set_state(OverlayState::Dismissing);
        log::info!("compose-overlay: final reveal committed; awaiting offscreen removal");
        crate::android::diagnostics::host_event("compose-overlay", "reveal-committed");
    }
}

/// JNI acknowledgement: Kotlin successfully created and showed the sibling
/// overlay. Only this transitions `Showing` to `Visible`.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeOnOverlayShown(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) {
    if state() == OverlayState::Showing {
        set_state(OverlayState::Visible);
        log::info!("compose-overlay: overlay presentation confirmed");
        crate::android::diagnostics::host_event("compose-overlay", "overlay-visible");
    }
    if DESKTOP_READY.load(Ordering::Acquire) {
        // A native frame can arrive between the show request and this
        // acknowledgement. Keep the overlay visible and publish the latch.
        if let Some(app) = cached_app().lock().ok().and_then(|app| app.clone()) {
            publish_desktop_ready(&app, true);
        }
    }
}

/// JNI acknowledgement: Kotlin failed to show the sibling overlay. Returns to `Hidden`
/// (without consuming anything else) so startup proceeds via the normal
/// fallback paths, and wakes the loop so it proceeds immediately.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeOnOverlayShowFailed(
    mut env: JNIEnv<'_>,
    _class: JObject<'_>,
    reason: JString<'_>,
) {
    let reason = env.get_string(&reason).map_or_else(
        |_| "unknown".to_string(),
        |reason| reason.to_string_lossy().into_owned(),
    );
    on_overlay_show_failed(&reason);
}

/// JNI button bridge for the first-run installer. This only asks the native
/// coordinator to start/attach; it does not perform any filesystem work on
/// the UI thread and cannot create a duplicate operation.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeBeginInstall(
    mut env: JNIEnv<'_>,
    _class: JObject<'_>,
    plan_json: JString<'_>,
) -> jni::sys::jboolean {
    let plan_json = match env.get_string(&plan_json) {
        Ok(value) => value.to_string_lossy().into_owned(),
        Err(error) => {
            log::error!("Could not read proposed install plan from Compose: {error}");
            clear_exception(&env, "read native install plan");
            return 0;
        }
    };
    u8::from(crate::android::guest::setup::begin_install(&plan_json))
}

/// JNI bridge for retrying the same app-private accepted plan. No current UI
/// selections or display metrics cross this retry edge.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeRetryInstall(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) -> jni::sys::jboolean {
    u8::from(crate::android::guest::setup::retry_install())
}

/// JNI bridge for the Return screen's Update action. The native coordinator
/// owns the worker; the event loop restarts Plasma when it finishes.
/// `include_app` is false when the user declined Android's install
/// permission, so everything else still updates.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeBeginSystemUpdate(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
    include_app: jni::sys::jboolean,
) -> jni::sys::jboolean {
    if crate::android::workspace_switch::in_progress() {
        log::warn!("Ignoring a system update while a workspace switch runs");
        return 0;
    }
    u8::from(crate::android::guest::system_updates::begin_update(
        include_app != 0,
    ))
}

/// JNI callback from `AppUpdateInstaller` when an install session ends:
/// 0 installed, 1 cancelled, 2 needs permission, 3 failed.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeOnAppInstallResult(
    mut env: JNIEnv<'_>,
    _class: JObject<'_>,
    code: jni::sys::jint,
    message: JString<'_>,
) {
    let message = env
        .get_string(&message)
        .map_or_default(|value| value.to_string_lossy().into_owned());
    crate::android::app_update::report_install_result(code, message);
}

/// JNI source of the optional-app catalog both pickers show: one
/// tab-separated line per app (see `install_plan::optional_app_catalog`),
/// with this device's availability.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeOptionalAppCatalog(
    env: JNIEnv<'_>,
    _class: JObject<'_>,
) -> jni::sys::jstring {
    let catalog = crate::android::guest::optional_apps::catalog();
    match env.new_string(catalog) {
        Ok(value) => value.into_raw(),
        Err(error) => {
            log::error!("Could not allocate the optional app catalog: {error}");
            clear_exception(&env, "allocate optional app catalog");
            std::ptr::null_mut()
        }
    }
}

/// JNI bridge for the Return screen's app manager. Only an allowlisted app
/// ID crosses; the native worker owns all guest work.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeRequestOptionalApp(
    mut env: JNIEnv<'_>,
    _class: JObject<'_>,
    app_id: JString<'_>,
    install: jni::sys::jboolean,
) -> jni::sys::jboolean {
    let app_id = match env.get_string(&app_id) {
        Ok(value) => value.to_string_lossy().into_owned(),
        Err(error) => {
            log::error!("Could not read the requested optional app: {error}");
            clear_exception(&env, "read optional app id");
            return 0;
        }
    };
    u8::from(crate::android::guest::optional_apps::request(
        &app_id,
        install != 0,
    ))
}

/// JNI bridge for the explicit existing-install Anland graphics repair. The
/// native coordinator owns the worker and the event-loop handoff; this call
/// never performs Debian or graphics filesystem work on the Android UI thread.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeRepairEnableAnland(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) -> jni::sys::jboolean {
    u8::from(crate::android::guest::anland_repair::repair_enable_anland())
}

/// JNI: Export diagnostics from the setup screen, as the recovery screen
/// does. The outcome comes back through
/// `ComposeOverlay.onDiagnosticsExportResult`.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeExportDiagnostics(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) -> jni::sys::jboolean {
    let Some(app) = cached_app().lock().ok().and_then(|app| app.clone()) else {
        log::warn!("Setup screen: diagnostics export requested before an activity attached");
        return 0;
    };
    let result_app = app.clone();
    u8::from(crate::android::diagnostics::export_and_share_in_background(
        app,
        move |ok, message| publish_diagnostics_export_result(&result_app, ok, message),
    ))
}

fn publish_diagnostics_export_result(android_app: &AndroidApp, ok: bool, message: String) {
    super::ndk::run_in_jvm(
        move |env, app| {
            let activity = activity_object(app);
            let class = match overlay_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    log::error!("Compose overlay class is unavailable: {error}");
                    clear_exception(env, "find ComposeOverlay for diagnostics export");
                    return;
                }
            };
            let message = match env.new_string(message) {
                Ok(value) => value,
                Err(error) => {
                    log::error!("Failed to allocate diagnostics export message: {error}");
                    return;
                }
            };
            if let Err(error) = env.call_static_method(
                class,
                "onDiagnosticsExportResult",
                "(ZLjava/lang/String;)V",
                &[JValue::Bool(ok.into()), JValue::Object(&message)],
            ) {
                log::error!("Compose overlay onDiagnosticsExportResult failed: {error}");
                clear_exception(env, "onDiagnosticsExportResult");
            }
        },
        android_app.clone(),
    );
}

/// JNI bridge for the existing committed-runtime recovery page after an
/// explicit repair failure. The actual backend transition stays on the
/// winit event-loop thread.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeRequestAnlandRepairRecovery(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) -> jni::sys::jboolean {
    u8::from(request_anland_repair_recovery())
}

fn on_overlay_show_failed(reason: &str) {
    log::error!("compose-overlay: overlay show failed: {reason}");
    crate::android::diagnostics::host_event(
        "compose-overlay",
        &format!("overlay-show-failed reason={reason}"),
    );
    if state() == OverlayState::Showing {
        // The show request stays consumed; native startup has already taken
        // the normal status/Wayland path and never waits on the overlay.
        set_state(OverlayState::Hidden);
    }
    super::webview_handoff::wake_event_loop();
}

/// JNI confirmation that the Compose hierarchy was removed on the UI thread.
/// This is the only transition to `Hidden` after a dismissal started.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeOnOverlayRemoved(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) {
    set_state(OverlayState::Hidden);
    REVEAL_COMMITTED.store(false, Ordering::Release);
    log::info!("compose-overlay: overlay hierarchy removed; native surface undisturbed");
    crate::android::diagnostics::host_event("compose-overlay", "overlay-removed");
    super::webview_handoff::wake_event_loop();
}

/// JNI: the edges of the running workspace that show a Plasma panel, as
/// "bottom,top"; the veil watches them before it calls the desktop ready.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativePanelEdges(
    env: JNIEnv<'_>,
    _class: JObject<'_>,
) -> jni::sys::jstring {
    let rootfs = crate::core::config::rootfs();
    let username = crate::core::desktop_account::active_desktop_user(&rootfs);
    let home = if username == "root" {
        rootfs.join("root")
    } else {
        rootfs.join(format!("home/{username}"))
    };
    let read =
        |name: &str| std::fs::read_to_string(home.join(".config").join(name)).unwrap_or_default();
    let edges = crate::core::plasma_panels::visible_panel_edges(
        &read("plasma-org.kde.plasma.desktop-appletsrc"),
        &read("plasmashellrc"),
    );
    let text = edges
        .iter()
        .map(|edge| edge.name())
        .collect::<Vec<_>>()
        .join(",");
    match env.new_string(text) {
        Ok(value) => value.into_raw(),
        Err(error) => {
            log::error!("Could not allocate the panel edges: {error}");
            std::ptr::null_mut()
        }
    }
}
