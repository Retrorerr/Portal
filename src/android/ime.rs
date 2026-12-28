//! Software-keyboard bridge for the Android `NativeActivity`.
//!
//! Winit's `NativeActivity` backend does not expose an Android `InputConnection`, so simply
//! requesting a redraw cannot make the on-screen keyboard appear. `SoftKeyboardBridge` owns a
//! tiny editor view on Android's UI thread and forwards committed text to this queue. The winit
//! event loop drains the queue and translates the supported ASCII subset into physical key
//! events; unsupported Unicode commits are retained in bounded form and explicitly logged rather
//! than being mapped to a potentially wrong keyboard layout.

use jni::{
    objects::{JClass, JObject, JString},
    JNIEnv,
};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{
    atomic::{AtomicBool, AtomicI8, AtomicU64, AtomicU8, Ordering},
    Mutex, OnceLock,
};
use winit::{
    event_loop::{EventLoopClosed, EventLoopProxy},
    platform::android::activity::AndroidApp,
};

use crate::android::{
    accessibility::AppUserEvent,
    typing::{self, Op},
    utils::ndk::run_in_jvm,
};
use crate::core::{
    ime_policy::{
        parse_ime_event, CommitQueue, FieldFlags, FieldKind, ImeEvent, Source, TapDetector,
    },
    typing::session::{Edit, Field},
};

static FIELD_GENERATION: AtomicU64 = AtomicU64::new(0);
static COMMITS: OnceLock<Mutex<CommitQueue>> = OnceLock::new();
static TAPS: Mutex<TapDetector> = Mutex::new(TapDetector::new());
static EVENT_LOOP_PROXY: Mutex<Option<EventLoopProxy<AppUserEvent>>> = Mutex::new(None);
static HARDWARE_KEYBOARD_PRESENT: AtomicBool = AtomicBool::new(false);
static DESKTOP_INPUT_PRESENT: AtomicBool = AtomicBool::new(true);
static TOUCH_POINTER: AtomicBool = AtomicBool::new(false);
// -1 hide, 0 unchanged, 1 show, 2 read current focus and keyboard state.
static VISIBILITY_REQUEST: AtomicI8 = AtomicI8::new(0);
const REFRESH_VISIBILITY: i8 = 2;

pub fn is_hardware_keyboard_present() -> bool {
    HARDWARE_KEYBOARD_PRESENT.load(Ordering::Acquire)
}

/// The desktop is used with a pointer or a keyboard rather than by touch: one is connected, or
/// fingers move the pointer (touch pointer mode). Plasma leaves tablet mode then.
pub fn is_desktop_input_present() -> bool {
    DESKTOP_INPUT_PRESENT.load(Ordering::Acquire) || TOUCH_POINTER.load(Ordering::Acquire)
}

fn set_desktop_input(source: &AtomicBool, present: bool) {
    let before = is_desktop_input_present();
    source.store(present, Ordering::Release);
    let now = is_desktop_input_present();
    if before != now {
        crate::android::tablet_mode_manager::apply_kwin_tablet_mode(now);
    }
}

fn commits() -> &'static Mutex<CommitQueue> {
    COMMITS.get_or_init(|| Mutex::new(CommitQueue::default()))
}

fn event_loop_proxy() -> &'static Mutex<Option<EventLoopProxy<AppUserEvent>>> {
    &EVENT_LOOP_PROXY
}

/// Register the winit proxy used to wake a waiting event loop after Android commits text.
/// Re-registering on a process-lifetime event loop is harmless and supports test/restart hosts.
pub fn register_event_loop_proxy(proxy: EventLoopProxy<AppUserEvent>) {
    if let Ok(mut current) = event_loop_proxy().lock() {
        *current = Some(proxy);
    }
}

/// Start authoritative Android `InputManager` monitoring. This is event-driven:
/// pogo/USB/Bluetooth keyboard hotplug wakes the existing winit loop.
pub fn start_hardware_keyboard_monitor(android_app: &AndroidApp) -> Result<(), String> {
    call_bridge(android_app, "startHardwareKeyboardMonitor")
}

// Text-entry focus is reported by independent sources: Portal's own text-input-v2 global, the
// guest KWin input-method bridge (Wayland clients) and the guest IBus engine (X11/GTK clients).
// The two guest bridges are separate processes, so a focus hop between a Wayland and an X11
// field can deliver the new source's ACTIVATE before the old source's DEACTIVATE. One shared
// flag would then end inactive and hide the keyboard over a focused field.
const SOURCE_TEXT_INPUT_V2: u8 = 1 << 0;
const SOURCE_IM_BRIDGE: u8 = 1 << 1;
const SOURCE_IBUS: u8 = 1 << 2;
const SOURCE_DIRECT_INPUT: u8 = 1 << 3;
const GUEST_IM_SOURCES: u8 = SOURCE_IM_BRIDGE | SOURCE_IBUS;
static ACTIVE_SOURCES: AtomicU8 = AtomicU8::new(0);

fn set_source_active(source: u8, active: bool) {
    let sources = if active {
        ACTIVE_SOURCES.fetch_or(source, Ordering::AcqRel) | source
    } else {
        ACTIVE_SOURCES.fetch_and(!source, Ordering::AcqRel) & !source
    };
    log::info!("Portal ime: source {source:#x} active={active}, sources={sources:#x}");
    refresh_visibility();
}

/// Portal's text-input-v2 global (Smithay compositor path) enabled or disabled text entry.
pub fn set_wayland_text_input_active(active: bool) {
    set_source_active(SOURCE_TEXT_INPUT_V2, active);
}

/// A direct session receives committed text on the compositor thread. Treat
/// the console as sensitive so Android never learns or corrects commands.
pub fn set_direct_text_input_active(active: bool) {
    invalidate_fallback();
    let app = crate::android::utils::application_context::get_application_context().android_app;
    let field = if active {
        "terminalField"
    } else {
        "ordinaryField"
    };
    let _ = call_bridge(&app, field);
    set_source_active(SOURCE_DIRECT_INPUT, active);
}

pub fn request_visibility(show: bool) {
    log::info!("Portal ime: request_visibility({show})");
    queue_visibility(if show { 1 } else { -1 });
}

fn queue_visibility(request: i8) {
    VISIBILITY_REQUEST.store(request, Ordering::Release);
    wake_event_loop();
}

pub fn take_visibility_request() -> Option<bool> {
    match VISIBILITY_REQUEST.swap(0, Ordering::AcqRel) {
        1 => Some(true),
        -1 => Some(false),
        REFRESH_VISIBILITY => {
            Some(is_wayland_text_input_active() && !is_hardware_keyboard_present())
        }
        _ => None,
    }
}

pub fn refresh_visibility() {
    queue_visibility(REFRESH_VISIBILITY);
}

pub fn is_wayland_text_input_active() -> bool {
    ACTIVE_SOURCES.load(Ordering::Acquire) != 0
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Focus {
    source: u8,
    token: u64,
    private: bool,
}

static FOCUS: Mutex<Focus> = Mutex::new(Focus {
    source: 0,
    token: 0,
    private: false,
});

fn focus() -> Focus {
    *FOCUS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn is_ime_context_active() -> bool {
    focus().source != 0
}

enum Message {
    Commit(String),
    Preedit(String),
    Command(String),
}

struct Outgoing {
    focus: Focus,
    message: Message,
}

static WRITER: Mutex<Option<std::sync::mpsc::SyncSender<Outgoing>>> = Mutex::new(None);

fn enqueue(target: Focus, message: Message) -> bool {
    let Ok(writer) = WRITER.lock() else {
        return false;
    };
    writer.as_ref().is_some_and(|tx| {
        tx.try_send(Outgoing {
            focus: target,
            message,
        })
        .is_ok()
    })
}

// Only tablet mode and the room for the keyboard are independent of the active text field.
pub fn send_ime_command(cmd: &str) -> bool {
    (cmd.starts_with("TABLET_MODE:") || cmd.starts_with("ROOM:"))
        && enqueue(Focus::default(), Message::Command(cmd.trim_end().into()))
}

fn writer_loop(root: std::path::PathBuf, rx: std::sync::mpsc::Receiver<Outgoing>) {
    use std::os::unix::fs::FileTypeExt;
    let mut pending = None;
    while let Some(mut msg) = pending.take().or_else(|| rx.recv().ok()) {
        while matches!(msg.message, Message::Preedit(_)) {
            match rx.try_recv() {
                Ok(next)
                    if matches!(next.message, Message::Preedit(_)) && next.focus == msg.focus =>
                {
                    msg = next;
                }
                other => {
                    pending = other.ok();
                    break;
                }
            }
        }
        let target = msg.focus;
        let current = || target.source == 0 || focus() == target;
        if !current() {
            continue;
        }
        let path = if target.source == SOURCE_IBUS {
            "portal-ime-engine.fifo"
        } else {
            "portal-ime-commands.fifo"
        };
        // Leave the read end to the guest. A dead engine cannot accumulate commands.
        let Ok(mut file) = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(root.join(path))
        else {
            log::warn!("Input-method reader unavailable");
            continue;
        };
        if !file.metadata().is_ok_and(|m| m.file_type().is_fifo()) {
            continue;
        }
        let mut send = |command: &str| {
            let frame = if target.source == 0 {
                format!("{command}\n")
            } else {
                format!("@{}:{command}\n", target.token)
            };
            frame.len() <= 4096 && current() && write_fifo(&mut file, frame.as_bytes(), target)
        };
        let encode = crate::core::clipboard_broker::encode_base64;
        let delivered = match msg.message {
            Message::Command(cmd) => send(&cmd),
            Message::Commit(text) => crate::core::ime_policy::commit_chunks(&text).all(|chunk| {
                encode(chunk.as_bytes()).is_ok_and(|data| send(&format!("COMMIT:{data}")))
            }),
            Message::Preedit(text) => {
                encode(text.as_bytes()).is_ok_and(|data| send(&format!("PREEDIT:{data}")))
            }
        };
        if !delivered && current() {
            log::warn!("Input-method channel interrupted");
        }
    }
}

fn write_fifo(file: &mut std::fs::File, bytes: &[u8], target: Focus) -> bool {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
    while target.source == 0 || focus() == target {
        match file.write(bytes) {
            Ok(0) => return false,
            Ok(count) => return count == bytes.len(),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    log::warn!("IME command FIFO full; command dropped");
                    return false;
                }
                let mut poll = libc::pollfd {
                    fd: file.as_raw_fd(),
                    events: libc::POLLOUT,
                    revents: 0,
                };
                unsafe {
                    libc::poll(
                        &raw mut poll,
                        1,
                        left.as_millis().clamp(1, 10) as libc::c_int,
                    )
                };
            }
            Err(_) => return false,
        }
    }
    false
}

pub fn handle_fifo_line(line: &str) {
    let Some(event) = parse_ime_event(line) else {
        return;
    };
    let mut target = FOCUS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let previous = *target;
    let is_current =
        |source, token| previous.source == source_bit(source) && previous.token == token;
    match event {
        ImeEvent::Activate {
            source,
            token,
            private,
        } if token > target.token => {
            *target = Focus {
                source: source_bit(source),
                token,
                private,
            }
        }
        ImeEvent::Deactivate { source, token } if is_current(source, token) => {
            *target = Focus::default();
        }
        ImeEvent::Private {
            source,
            token,
            private,
        } if is_current(source, token) => target.private = private,
        ImeEvent::KeyRequest {
            source: Source::Ibus,
            token,
            code,
            taps,
        } if is_current(Source::Ibus, token) => {
            drop(target);
            crate::android::accessibility::tap_ime_key(code, taps);
            return;
        }
        ImeEvent::Field {
            source,
            token,
            kind,
            flags,
        } if is_current(source, token) => {
            drop(target);
            *FIELD
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = (token, kind, flags);
            typing::post(Op::Describe(current_field(previous)));
            return;
        }
        ImeEvent::Around {
            source,
            token,
            selected,
            before,
            after,
        } if is_current(source, token) && !previous.private => {
            drop(target);
            typing::post(Op::Report {
                before,
                after,
                selected,
            });
            return;
        }
        ImeEvent::Reset { source, token } if is_current(source, token) => {
            drop(target);
            typing::post(Op::Reset);
            return;
        }
        ImeEvent::Synced {
            source,
            token,
            number,
        } if is_current(source, token) => {
            drop(target);
            *SYNCED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = number;
            SYNCED_CHANGED.notify_all();
            return;
        }
        _ => return,
    }
    let next = *target;
    if previous != next {
        invalidate_fallback();
    }
    drop(target);
    if previous != next {
        let app = crate::android::utils::application_context::get_application_context().android_app;
        let _ = call_bridge(
            &app,
            if next.private {
                "privateField"
            } else {
                "ordinaryField"
            },
        );
        ACTIVE_SOURCES.fetch_and(!GUEST_IM_SOURCES, Ordering::AcqRel);
        set_source_active(next.source, next.source != 0);
        let field = current_field(next);
        typing::post(if previous.token == next.token {
            Op::Describe(field)
        } else {
            Op::Focus(field)
        });
    }
}

const fn source_bit(source: Source) -> u8 {
    match source {
        Source::Wayland => SOURCE_IM_BRIDGE,
        Source::Ibus => SOURCE_IBUS,
    }
}

/// What the field with the caret asks for, with the focus it was said for.
static FIELD: Mutex<(u64, FieldKind, FieldFlags)> = Mutex::new((
    0,
    FieldKind::Text,
    FieldFlags {
        no_correct: false,
        no_caps: false,
        multiline: false,
        uppercase: false,
        titlecase: false,
    },
));

fn current_field(focus: Focus) -> Field {
    let (token, kind, flags) = *FIELD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut field = Field {
        private: focus.private,
        ..Field::default()
    };
    if token == focus.token && focus.source != 0 {
        field.kind = kind;
        field.flags = flags;
    }
    if field.kind == FieldKind::Text {
        field.kind = match APP_IN_FRONT.load(Ordering::Acquire) {
            APP_TERMINAL => FieldKind::Terminal,
            APP_CODE => FieldKind::Code,
            _ => FieldKind::Text,
        };
    }
    field
}

/// What the active window is for, where its text field may not say so.
static APP_IN_FRONT: AtomicU8 = AtomicU8::new(0);
const APP_TERMINAL: u8 = 1;
const APP_CODE: u8 = 2;

pub fn set_app_in_front(kind: u8) {
    if APP_IN_FRONT.swap(kind, Ordering::AcqRel) != kind {
        typing::post(Op::Describe(current_field(focus())));
    }
}

/// Tells Portal's keyboard, which has just started, about the field that has focus.
pub fn report_focus() {
    typing::post(Op::Focus(current_field(focus())));
}

/// Text and deletes from Portal's keyboard, in order, for the focused field.
pub fn send_edits(edits: Vec<Edit>) {
    let target = focus();
    if target.source == 0 {
        return;
    }
    for edit in edits {
        let message = match edit {
            Edit::Commit(text) => Message::Commit(text),
            Edit::Delete(count) => Message::Command(format!("DELETE:{count}")),
            Edit::Enter => Message::Command("ENTER".into()),
        };
        if !enqueue(target, message) {
            log::warn!("Input-method queue full");
        }
    }
}

static SYNCED: Mutex<u64> = Mutex::new(0);
static SYNCED_CHANGED: std::sync::Condvar = std::sync::Condvar::new();

/// Waits until the text sent so far has reached the desktop, but no longer than `limit`: a key
/// takes another way there and would arrive first.
pub fn settle_text(limit: std::time::Duration) {
    static ASKED: AtomicU64 = AtomicU64::new(0);
    let number = ASKED.fetch_add(1, Ordering::Relaxed) + 1;
    if !enqueue(focus(), Message::Command(format!("SYNC:{number}"))) {
        return;
    }
    let synced = SYNCED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _ = SYNCED_CHANGED.wait_timeout_while(synced, limit, |synced| *synced < number);
}

pub fn dispatch_committed_text(text: String) -> bool {
    let generation = FIELD_GENERATION.load(Ordering::Acquire);
    let target = focus();
    if generation != FIELD_GENERATION.load(Ordering::Acquire) {
        return false;
    }
    if target.source != 0 {
        let message = if !text.is_empty() && text.chars().all(|c| c == '\x08') {
            Message::Command(format!("DELETE:{}", text.len()))
        } else if matches!(text.as_str(), "\n" | "\r\n" | "\r") {
            Message::Command("ENTER".into())
        } else {
            Message::Commit(text)
        };
        let queued = enqueue(target, message);
        if !queued {
            log::warn!("Input-method queue full");
        }
        return queued;
    }
    // Falling back to evdev key synthesis for non-text clients.
    if enqueue_commit(text, generation) {
        wake_event_loop();
        true
    } else {
        false
    }
}

#[cfg(target_os = "android")]
static FIFO_LISTENER_STARTED: AtomicBool = AtomicBool::new(false);
/// The events FIFO the listener should read: the running workspace's.
#[cfg(target_os = "android")]
static EVENTS_FIFO: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);

pub fn start_ime_fifo_listener(rootfs_path: &std::path::Path) {
    // A new guest session starts with no focused field. Bridges of the previous one that died
    // with a field focused never sent DEACTIVATE, and a stale flag would route commits into
    // channels nobody reads instead of the key fallback.
    *FOCUS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Focus::default();
    invalidate_fallback();
    let app = crate::android::utils::application_context::get_application_context().android_app;
    let _ = call_bridge(&app, "ordinaryField");
    set_source_active(GUEST_IM_SOURCES, false);
    typing::workspace_started(rootfs_path);
    report_focus();
    #[cfg(target_os = "android")]
    {
        let events_fifo_path = rootfs_path.join("tmp/portal-ime-events.fifo");
        let commands_fifo_path = rootfs_path.join("tmp/portal-ime-commands.fifo");
        let engine_fifo_path = rootfs_path.join("tmp/portal-ime-engine.fifo");
        let legacy_fifo_path = rootfs_path.join("tmp/portal-ime.fifo");

        log::info!(
            "Ensuring Portal IME FIFOs (events: {}, commands: {}, engine: {})",
            events_fifo_path.display(),
            commands_fifo_path.display(),
            engine_fifo_path.display()
        );

        for path in [
            &events_fifo_path,
            &commands_fifo_path,
            &engine_fifo_path,
            &legacy_fifo_path,
        ] {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Some(path_str) = path.to_str() {
                if let Ok(c_path) = std::ffi::CString::new(path_str) {
                    unsafe {
                        libc::mkfifo(c_path.as_ptr(), 0o666);
                        libc::chmod(c_path.as_ptr(), 0o666);
                    }
                }
            }
        }

        let (tx, rx) = std::sync::mpsc::sync_channel(256);
        let root = rootfs_path.join("tmp");
        *WRITER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = std::thread::Builder::new()
            .name("portal-ime-write".into())
            .spawn(move || writer_loop(root, rx))
            .ok()
            .map(|_| tx);

        let previous = EVENTS_FIFO
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace(events_fifo_path.clone());
        if !FIFO_LISTENER_STARTED.swap(true, Ordering::SeqCst) {
            std::thread::Builder::new()
                .name("portal-ime-fifo".to_string())
                .spawn(run_fifo_listener)
                .expect("Failed to spawn IME FIFO listener thread");
        } else if let Some(previous) = previous.filter(|previous| *previous != events_fifo_path) {
            // Another workspace: an empty line wakes the listener blocked
            // on the old FIFO so it moves to the new one.
            if let Ok(mut old) = std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&previous)
            {
                use std::io::Write;
                let _ = old.write_all(b"\n");
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = rootfs_path;
    }
}

#[cfg(target_os = "android")]
fn current_events_fifo() -> Option<std::path::PathBuf> {
    EVENTS_FIFO
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

#[cfg(target_os = "android")]
fn run_fifo_listener() {
    use std::io::BufRead;

    loop {
        let Some(fifo_path) = current_events_fifo() else {
            std::thread::sleep(std::time::Duration::from_millis(500));
            continue;
        };
        let fifo_path = fifo_path.as_path();
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(fifo_path)
        {
            Ok(f) => f,
            Err(err) => {
                log::warn!("Failed to open IME FIFO {}: {err}", fifo_path.display());
                std::thread::sleep(std::time::Duration::from_millis(500));
                continue;
            }
        };

        let mut reader = std::io::BufReader::new(file);
        let mut line = String::new();

        while let Ok(n) = reader.read_line(&mut line) {
            if n == 0 {
                break;
            }
            if current_events_fifo().as_deref() != Some(fifo_path) {
                break;
            }
            if !line.trim().is_empty() {
                handle_fifo_line(&line);
            }
            line.clear();
        }

        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn wake_event_loop() {
    let proxy = event_loop_proxy()
        .lock()
        .ok()
        .and_then(|proxy| proxy.clone());
    if let Some(proxy) = proxy {
        if let Err(error) = proxy.send_event(AppUserEvent::AccessibilityInputReady) {
            // A surface can be suspended while the IME sends its final commit. The queue is still
            // bounded and will be reset on suspend; this warning is useful without being fatal.
            log_proxy_error(error);
        }
    }
}

fn log_proxy_error(error: EventLoopClosed<AppUserEvent>) {
    log::debug!("Failed to wake event loop for software-keyboard input: {error}");
}

fn activity(android_app: &AndroidApp) -> JObject<'static> {
    unsafe { JObject::from_raw(android_app.activity_as_ptr().cast()) }
}

/// Resolve an application class through the Activity's class loader.
///
/// JNI calls made from a thread attached by the `NativeActivity` glue use the
/// bootstrap/native loader for string-based `call_static_method` lookups. That
/// loader cannot see classes packed in the app's classes.dex, so resolving the
/// bridge by its dotted name through `Activity.getClassLoader()` is required on
/// real Android devices (and still works with the test/runtime class loader).
fn bridge_class<'local>(
    env: &mut JNIEnv<'local>,
    activity: &JObject<'local>,
) -> Result<JClass<'local>, String> {
    let loader = env
        .call_method(activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])
        .and_then(jni::objects::JValueGen::l)
        .map_err(|error| format!("Activity.getClassLoader: {error}"))?;
    if loader.is_null() {
        return Err("Activity.getClassLoader returned null".to_string());
    }

    let class_name = env
        .new_string("app.polarbear.SoftKeyboardBridge")
        .map_err(|error| format!("allocate SoftKeyboardBridge class name: {error}"))?;
    let class = env
        .call_method(
            &loader,
            "loadClass",
            "(Ljava/lang/String;)Ljava/lang/Class;",
            &[(&class_name).into()],
        )
        .and_then(jni::objects::JValueGen::l)
        .map_err(|error| format!("ClassLoader.loadClass(SoftKeyboardBridge): {error}"))?;
    if class.is_null() {
        return Err("ClassLoader.loadClass returned null for SoftKeyboardBridge".to_string());
    }
    Ok(JClass::from(class))
}

fn clear_bridge_exception(env: &JNIEnv<'_>, context: &str) {
    if env.exception_check().unwrap_or(false) {
        log::error!("SoftKeyboardBridge {context} raised a Java exception");
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

fn call_bridge(android_app: &AndroidApp, method: &str) -> Result<(), String> {
    run_in_jvm(
        |env, app| {
            let activity = activity(app);
            let class = match bridge_class(env, &activity) {
                Ok(class) => class,
                Err(error) => {
                    clear_bridge_exception(env, "class lookup");
                    return Err(error);
                }
            };
            env.call_static_method(
                &class,
                method,
                "(Landroid/app/Activity;)V",
                &[(&activity).into()],
            )
            .map(|_| ())
            .map_err(|error| {
                let message = format!("SoftKeyboardBridge.{method}: {error}");
                clear_bridge_exception(env, method);
                message
            })
        },
        android_app.clone(),
    )
}

/// Ask Android to create/focus the hidden editor and show the software keyboard.
pub fn show(android_app: &AndroidApp) -> Result<(), String> {
    call_bridge(android_app, "show")
}

/// Hide the software keyboard and release editor focus.
pub fn hide(android_app: &AndroidApp) -> Result<(), String> {
    call_bridge(android_app, "hide")
}

/// The user tapped or clicked the desktop, which can move the guest caret behind the IME's
/// back. Drop the Android editor's mirrored text so autocorrect and deletes cannot edit text
/// that is no longer before the caret. No-op while no text field is focused.
pub fn reset_text_context(android_app: &AndroidApp) {
    typing::caret_may_move();
    if !wants_soft_keyboard() {
        return;
    }
    if let Err(error) = call_bridge(android_app, "resetContext") {
        log::debug!("Software keyboard context could not be reset: {error}");
    }
}

/// Feed a desktop touch to the tap recognizer: `Some(true)` down, `Some(false)` up, `None`
/// moved. Not a mouse or touchpad click: the keyboard would come up under the pointer, and
/// Android then sends the pointer's motion to the keyboard instead of the desktop.
pub fn note_touch(android_app: &AndroidApp, id: u64, pressed: Option<bool>, x: f64, y: f64) {
    let now = std::time::Instant::now();
    let tapped = {
        let Ok(mut taps) = TAPS.lock() else {
            return;
        };
        match pressed {
            Some(true) => {
                taps.down(id, x, y, now);
                false
            }
            Some(false) => taps.up(id, now),
            None => {
                taps.moved(id, x, y);
                false
            }
        }
    };
    if tapped && wants_soft_keyboard() {
        // Java waits briefly and checks again, so a tap that moved focus away shows nothing.
        if let Err(error) = call_bridge(android_app, "reshow") {
            log::debug!("Software keyboard could not be re-shown: {error}");
        }
    }
}

/// A desktop touch ended without completing (Android cancelled the gesture).
pub fn cancel_pointer(id: u64) {
    if let Ok(mut taps) = TAPS.lock() {
        taps.cancel(id);
    }
}

fn wants_soft_keyboard() -> bool {
    is_wayland_text_input_active()
        && !is_hardware_keyboard_present()
        && !crate::android::utils::compose_overlay::suppress_soft_keyboard()
}

/// Clear any queued commits after a surface loss or focus transition.
pub fn reset() {
    invalidate_fallback();
    if let Ok(mut taps) = TAPS.lock() {
        taps.clear();
    }
    VISIBILITY_REQUEST.store(0, Ordering::Release);
}

fn invalidate_fallback() {
    let mut queue = commits()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    FIELD_GENERATION.fetch_add(1, Ordering::AcqRel);
    queue.clear();
}

/// Drain committed text from Android's input connection.
pub fn drain_commits() -> (u64, Vec<String>) {
    let mut queue = commits()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    (FIELD_GENERATION.load(Ordering::Acquire), queue.drain())
}

pub fn fallback_current(generation: u64) -> bool {
    generation == FIELD_GENERATION.load(Ordering::Acquire) && !is_ime_context_active()
}

fn enqueue_commit(text: String, generation: u64) -> bool {
    let Ok(mut queue) = commits().lock() else {
        return false;
    };
    generation == FIELD_GENERATION.load(Ordering::Acquire) && queue.push(text)
}

/// JNI callback used by `SoftKeyboardBridge`.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_SoftKeyboardBridge_nativeOnTextCommit(
    mut env: JNIEnv<'_>,
    _bridge: JObject<'_>,
    text: JString<'_>,
) {
    let text = if let Ok(text) = env.get_string(&text) {
        text.to_string_lossy().into_owned()
    } else {
        log::warn!("Failed to decode software-keyboard commit");
        return;
    };
    dispatch_committed_text(text);
}

/// Show `text` as the guest preedit (empty clears it). Preedit only exists on the input-method
/// channels, so without an active context there is nothing to show it in.
fn send_preedit(text: &str) {
    let target = focus();
    if target.source != 0 && !enqueue(target, Message::Preedit(text.into())) {
        log::warn!("Input-method queue full");
    }
}

/// JNI callback used by `SoftKeyboardBridge` for the word the IME is composing.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_SoftKeyboardBridge_nativeOnPreedit(
    mut env: JNIEnv<'_>,
    _bridge: JObject<'_>,
    text: JString<'_>,
) {
    match env.get_string(&text) {
        Ok(text) => send_preedit(&text.to_string_lossy()),
        Err(_) => log::warn!("Failed to decode software-keyboard preedit"),
    }
}

/// JNI callback: commit the guest preedit as text (the Android editor was reset while the
/// guest field kept focus, e.g. the keyboard was hidden).
#[no_mangle]
pub extern "system" fn Java_app_polarbear_SoftKeyboardBridge_nativeOnPreeditFlush(
    _env: JNIEnv<'_>,
    _bridge: JObject<'_>,
) {
    let target = focus();
    if target.source != 0 {
        enqueue(target, Message::Command("FLUSH".into()));
    }
}

/// JNI query: can the focused guest client show a preedit? Without an input-method context
/// commits fall back to synthesized keys, so the composing word must be typed live instead.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_SoftKeyboardBridge_nativeIsPreeditSupported(
    _env: JNIEnv<'_>,
    _bridge: JObject<'_>,
) -> jni::sys::jboolean {
    jni::sys::jboolean::from(is_ime_context_active())
}

/// JNI query: should the soft keyboard be up (a guest field focused, no usable hardware
/// keyboard)? Read again by the delayed re-show after a tap.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_SoftKeyboardBridge_nativeWantsSoftKeyboard(
    _env: JNIEnv<'_>,
    _bridge: JObject<'_>,
) -> jni::sys::jboolean {
    jni::sys::jboolean::from(wants_soft_keyboard())
}

/// The utility tab follows guest text focus independently of Android IME visibility.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_SessionControls_nativeTextInputActive(
    _env: JNIEnv<'_>,
    _controls: JObject<'_>,
) -> jni::sys::jboolean {
    jni::sys::jboolean::from(is_wayland_text_input_active())
}

/// JNI query for Portal's own keyboard when it stands in for Android's: a guest field is
/// focused and no hardware keyboard can type into it. Portal's controls do not count against
/// it, since that keyboard is one of them.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_SessionControls_nativeKeyboardWanted(
    _env: JNIEnv<'_>,
    _controls: JObject<'_>,
) -> jni::sys::jboolean {
    jni::sys::jboolean::from(is_wayland_text_input_active() && !is_hardware_keyboard_present())
}

/// JNI callback from Android's `InputDeviceListener`. Device classification is
/// performed with `InputDevice` source/type flags, never device names.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_SoftKeyboardBridge_nativeOnInputDevicesChanged(
    _env: JNIEnv<'_>,
    _bridge: JObject<'_>,
    has_physical_keyboard: jni::sys::jboolean,
    has_desktop_input: jni::sys::jboolean,
) {
    let has_physical_keyboard = has_physical_keyboard != 0;
    let has_desktop_input = has_desktop_input != 0;
    log::info!(
        "Android input devices changed: has_physical_keyboard={has_physical_keyboard}, has_desktop_input={has_desktop_input}"
    );

    let prev_keyboard = HARDWARE_KEYBOARD_PRESENT.swap(has_physical_keyboard, Ordering::AcqRel);
    if prev_keyboard != has_physical_keyboard {
        refresh_visibility();
    }

    set_desktop_input(&DESKTOP_INPUT_PRESENT, has_desktop_input);
}

/// Touch pointer mode, from the saved setting at start and whenever it is switched.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_PortalActivity_nativeSetTouchPointer(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
    enabled: jni::sys::jboolean,
) {
    set_desktop_input(&TOUCH_POINTER, enabled != 0);
}
