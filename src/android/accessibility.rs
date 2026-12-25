use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Mutex, OnceLock},
};

use crate::android::anland::AnlandKeySink;
use crate::android::function_keys::FunctionKeys;
use crate::android::utils::pointer_capture::ProjectedPointer;
use crate::core::android_input::android_keycode_to_scancode;
use jni::{
    objects::JObject,
    sys::{jboolean, jint, jlong, JNI_FALSE, JNI_TRUE},
    JNIEnv,
};
use winit::{event::ElementState, event_loop::EventLoopProxy};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AppUserEvent {
    AccessibilityInputReady,
    PortalControlsOpened,
    /// Virtual keyboard edges share event ordering with the controls-release
    /// barrier; unrelated frame/traffic wakes cannot drain them early.
    DesktopKey {
        scancode: u32,
        down: bool,
    },
    /// Tablet-controller input for a desktop on another display, with the
    /// Android sample time (`CLOCK_MONOTONIC` ns; 0 for none).
    ProjectedPointer {
        pointer: ProjectedPointer,
        time_ns: i64,
    },
    WaylandTraffic,
    /// An Android clipboard observation was queued. The worker never touches
    /// the render thread; this event only wakes the event loop so the queued
    /// update is applied and flushed before later input.
    AndroidClipboardChanged,
    /// Android's next display frame began. API 33+ supplies the preferred
    /// frame-timeline deadline, expected presentation time and vsync id; older
    /// devices leave those fields at zero/-1 and retain callback-only pacing.
    ChoreographerFrame {
        frame_time_ns: i64,
        deadline_ns: i64,
        expected_present_ns: i64,
        vsync_id: i64,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct AccessibilityKeyEvent {
    pub scancode: u32,
    pub state: ElementState,
    pub event_time_ms: u64,
}

#[derive(Default)]
struct AccessibilityBridgeState {
    proxy: Option<EventLoopProxy<AppUserEvent>>,
    runtime_active: bool,
    /// The service filters hardware keys system-wide. In split screen or a
    /// freeform window Portal stays resumed while another app has focus, so
    /// keys are only taken while Portal's own window is focused.
    window_unfocused: bool,
    /// Android key codes whose press went to the guest. Their release is
    /// still forwarded after focus moves, so no guest key is left held down.
    held_keys: HashMap<jint, u32>,
    function_keys: FunctionKeys,
    virtual_keys: HashSet<u32>,
    /// GPU (Anland) sessions take keys straight from the service's binder
    /// thread; `KWin` is fed by the session, not by Smithay's keyboard.
    anland_keys: Option<AnlandKeySink>,
    service_connected: bool,
    pending_events: VecDeque<AccessibilityKeyEvent>,
}

static ACCESSIBILITY_BRIDGE: OnceLock<Mutex<AccessibilityBridgeState>> = OnceLock::new();

const ACTION_DOWN: jint = 0;
const ACTION_UP: jint = 1;

const KEYCODE_VOLUME_UP: jint = 24;
const KEYCODE_VOLUME_DOWN: jint = 25;
const KEYCODE_POWER: jint = 26;
const KEYCODE_VOLUME_MUTE: jint = 164;
const KEYCODE_BRIGHTNESS_DOWN: jint = 220;
const KEYCODE_BRIGHTNESS_UP: jint = 221;
const KEYCODE_SLEEP: jint = 223;
const KEYCODE_WAKEUP: jint = 224;
const KEYCODE_KEYBOARD_BACKLIGHT_DOWN: jint = 305;
const KEYCODE_KEYBOARD_BACKLIGHT_UP: jint = 306;
const KEYCODE_KEYBOARD_BACKLIGHT_TOGGLE: jint = 307;
const KEYCODE_BACK: jint = 4;
const EVDEV_KEY_ESC: u32 = 1;

fn bridge() -> &'static Mutex<AccessibilityBridgeState> {
    ACCESSIBILITY_BRIDGE.get_or_init(|| Mutex::new(AccessibilityBridgeState::default()))
}

pub fn register_event_loop_proxy(proxy: EventLoopProxy<AppUserEvent>) {
    let mut bridge = bridge()
        .lock()
        .expect("Failed to lock accessibility bridge");
    bridge.proxy = Some(proxy);
}

pub fn event_loop_proxy() -> Option<EventLoopProxy<AppUserEvent>> {
    let bridge = bridge()
        .lock()
        .expect("Failed to lock accessibility bridge");
    bridge.proxy.clone()
}

pub fn set_runtime_active(active: bool) {
    let mut bridge = bridge()
        .lock()
        .expect("Failed to lock accessibility bridge");
    bridge.runtime_active = active;
    if !active {
        bridge.pending_events.clear();
        bridge.held_keys.clear();
        let _ = bridge.function_keys.release();
        bridge.virtual_keys.clear();
        bridge.anland_keys = None;
    }
}

/// Route service keys to an Anland session. Cleared whenever the runtime
/// goes inactive; each Anland resume registers the session again.
pub fn set_anland_key_sink(sink: AnlandKeySink) {
    let mut bridge = bridge()
        .lock()
        .expect("Failed to lock accessibility bridge");
    bridge.anland_keys = Some(sink);
}

/// Follow the Portal window's input focus (winit `WindowEvent::Focused`).
pub fn set_window_focused(focused: bool) {
    let mut bridge = bridge()
        .lock()
        .expect("Failed to lock accessibility bridge");
    bridge.window_unfocused = !focused;
    drop(bridge);
    if !focused {
        release_virtual_keys();
    }
}

/// Send edges as ordered events, rather than a queue drained by any wake.
fn queue_virtual_key(bridge: &AccessibilityBridgeState, scancode: u32, down: bool) {
    if let Some(proxy) = bridge.proxy.as_ref() {
        let _ = proxy.send_event(AppUserEvent::DesktopKey { scancode, down });
    }
}

pub fn release_virtual_keys() {
    let mut bridge = bridge().lock().expect("virtual keyboard bridge");
    let keys: Vec<_> = bridge.virtual_keys.drain().collect();
    for code in keys {
        queue_virtual_key(&bridge, code, false);
    }
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_SessionControls_nativeDesktopKey(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
    code: jint,
    down: jboolean,
) {
    if !(1..=127).contains(&code) {
        return;
    }
    let mut bridge = bridge().lock().expect("virtual keyboard bridge");
    let code = code as u32;
    let down = down != 0;
    if down {
        if !bridge.runtime_active
            || bridge.proxy.is_none()
            || bridge.window_unfocused
            || !crate::android::utils::compose_overlay::utility_keyboard_active()
            || crate::android::utils::compose_overlay::is_up()
            || !bridge.virtual_keys.insert(code)
        {
            return;
        }
    } else if !bridge.virtual_keys.remove(&code) {
        return;
    }
    queue_virtual_key(&bridge, code, down);
}

/// Release service-owned keys before Compose takes keyboard focus.
pub fn release_service_keys() {
    let mut bridge = bridge().lock().expect("accessibility bridge");
    let held: Vec<_> = bridge.held_keys.drain().collect();
    for (_, raw) in held {
        if let Some(scancode) = bridge
            .function_keys
            .translate(raw, ElementState::Released, 0)
        {
            if let Some(sink) = bridge.anland_keys.as_ref() {
                sink.send_key(scancode, false);
            } else {
                bridge.pending_events.push_back(AccessibilityKeyEvent {
                    scancode,
                    state: ElementState::Released,
                    event_time_ms: 0,
                });
            }
        }
    }
}

/// Tap an evdev key `count` times for the guest IME: the `IBus` engine asks for the `BackSpace`
/// and Return presses that X11 clients only accept as real keys. False while no desktop
/// session takes keys.
pub fn tap_ime_key(scancode: u32, count: usize) -> bool {
    let mut bridge = bridge()
        .lock()
        .expect("Failed to lock accessibility bridge");
    if !bridge.runtime_active {
        return false;
    }
    if let Some(sink) = bridge.anland_keys.clone() {
        drop(bridge);
        for _ in 0..count {
            sink.send_key(scancode, true);
            sink.send_key(scancode, false);
        }
        return true;
    }
    for _ in 0..count {
        for state in [ElementState::Pressed, ElementState::Released] {
            bridge.pending_events.push_back(AccessibilityKeyEvent {
                scancode,
                state,
                event_time_ms: 0,
            });
        }
    }
    let proxy = bridge.proxy.clone();
    drop(bridge);
    if let Some(proxy) = proxy {
        if let Err(err) = proxy.send_event(AppUserEvent::AccessibilityInputReady) {
            log::warn!("Failed to wake event loop for IME keys: {err}");
        }
    }
    true
}

pub fn drain_pending_events() -> Vec<AccessibilityKeyEvent> {
    let mut bridge = bridge()
        .lock()
        .expect("Failed to lock accessibility bridge");
    bridge.pending_events.drain(..).collect()
}

/// Release service-owned keys whose release Android will no longer send.
fn drop_service_keys() {
    release_service_keys();
    if let Some(proxy) = event_loop_proxy() {
        let _ = proxy.send_event(AppUserEvent::AccessibilityInputReady);
    }
}

fn set_service_connected(connected: bool) {
    if !connected {
        drop_service_keys();
    }
    let mut bridge = bridge()
        .lock()
        .expect("Failed to lock accessibility bridge");
    bridge.service_connected = connected;
    log::info!("Accessibility keyboard service connected={connected}");
}

/// Keys that control the device rather than the desktop stay with Android on
/// every route (`HardwareKeys.kt` filters them before this): Portal's sound
/// plays through Android's volume, and the guest has no screen backlight.
fn should_ignore_keycode(key_code: jint) -> bool {
    matches!(
        key_code,
        KEYCODE_VOLUME_UP
            | KEYCODE_VOLUME_DOWN
            | KEYCODE_POWER
            | KEYCODE_VOLUME_MUTE
            | KEYCODE_BRIGHTNESS_DOWN
            | KEYCODE_BRIGHTNESS_UP
            | KEYCODE_SLEEP
            | KEYCODE_WAKEUP
            | KEYCODE_KEYBOARD_BACKLIGHT_DOWN
            | KEYCODE_KEYBOARD_BACKLIGHT_UP
            | KEYCODE_KEYBOARD_BACKLIGHT_TOGGLE
    )
}

fn enqueue_key_event(
    action: jint,
    key_code: jint,
    scan_code: jint,
    meta_state: u32,
    event_time_ms: jlong,
) -> bool {
    if should_ignore_keycode(key_code) || crate::android::utils::compose_overlay::input_is_blocked()
    {
        return false;
    }

    let state = match action {
        ACTION_DOWN => ElementState::Pressed,
        ACTION_UP => ElementState::Released,
        _ => return false,
    };

    // Android's AccessibilityService legitimately reports scanCode == 0 for virtual and
    // Bluetooth keyboards. Do not inject evdev code 0 (it is not a real key); use Android's
    // stable key-code table as a fallback so those keyboards still reach the Wayland seat.
    let scancode = if key_code == KEYCODE_BACK && scan_code > 0 {
        // A hardware Back key sits where Esc belongs (the OnePlus Pad 3
        // Keyboard's Esc sends KEY_BACK), as in keymap::key_event_to_scancode.
        // Forwarded raw it reached the guest as a browser Back key, so games
        // never saw Esc and Chrome's hold-Esc fullscreen exit never fired.
        EVDEV_KEY_ESC
    } else if scan_code > 0 {
        scan_code as u32
    } else if let Some(scancode) = android_keycode_to_scancode(key_code.max(0) as u32) {
        log::debug!("Accessibility keycode {key_code} had no scan code; using evdev {scancode}");
        scancode
    } else {
        log::debug!("Dropping accessibility keycode {key_code} with no scan-code mapping");
        return false;
    };

    let mut bridge = bridge()
        .lock()
        .expect("Failed to lock accessibility bridge");
    if !bridge.runtime_active {
        return false;
    }
    let scancode = if state == ElementState::Pressed {
        if bridge.window_unfocused {
            return false;
        }
        if bridge.held_keys.contains_key(&key_code) {
            // Android auto-repeat. Wayland clients repeat held keys
            // themselves, so consume it without forwarding.
            return true;
        }
        bridge.held_keys.insert(key_code, scancode);
        scancode
    } else if let Some(held) = bridge.held_keys.remove(&key_code) {
        held
    } else if bridge.window_unfocused {
        return false;
    } else {
        scancode
    };
    let Some(scancode) = bridge.function_keys.translate(scancode, state, meta_state) else {
        return true;
    };

    if let Some(sink) = bridge.anland_keys.clone() {
        drop(bridge);
        sink.send_key(scancode, state == ElementState::Pressed);
        return true;
    }

    bridge.pending_events.push_back(AccessibilityKeyEvent {
        scancode,
        state,
        event_time_ms: event_time_ms.max(0) as u64,
    });

    let proxy = bridge.proxy.clone();
    drop(bridge);

    if let Some(proxy) = proxy {
        if let Err(err) = proxy.send_event(AppUserEvent::AccessibilityInputReady) {
            log::warn!("Failed to wake event loop for accessibility input: {err}");
        }
    }

    true
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_KeyboardAccessibilityService_nativeSetServiceConnected(
    _env: JNIEnv<'_>,
    _service: JObject<'_>,
    connected: jboolean,
) {
    set_service_connected(connected == JNI_TRUE);
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_KeyboardAccessibilityService_nativeReleaseKeys(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
) {
    drop_service_keys();
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_KeyboardAccessibilityService_nativeOnKeyEvent(
    _env: JNIEnv<'_>,
    _service: JObject<'_>,
    action: jint,
    key_code: jint,
    scan_code: jint,
    meta_state: jint,
    event_time_ms: jlong,
) -> jboolean {
    if enqueue_key_event(
        action,
        key_code,
        scan_code,
        meta_state as u32,
        event_time_ms,
    ) {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}
