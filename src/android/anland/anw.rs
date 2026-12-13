//! Hidden `ANativeWindow` dequeue/queue API (Android-only).
//!
//! Rust mirror of `third_party/anland/consumer/anw_hidden.h`
//! (lfdevs/anland-termux, GPL-3.0). The NDK exposes `ANativeWindow` as opaque;
//! the per-slot BufferQueue API (`dequeueBuffer`/`queueBuffer` with sync-file
//! fences) is reached through dlsym'd `libnativewindow.so` symbols plus the
//! struct `perform()` op, exactly like the reference consumer.
//!
//! Layouts must match the platform ABI exactly; see the vendored header.

use std::ffi::c_void;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::raw::c_int;

pub const QUERY_MIN_UNDEQUEUED_BUFFERS: c_int = 3;
const QUERY_TRANSFORM_HINT: c_int = 8;
pub const FORMAT_RGBA_8888: c_int = 1; // == AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM

/// `AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE | GPU_FRAMEBUFFER | COMPOSER_OVERLAY`.
pub const USAGE_GPU_LINEAR: u64 = (1 << 8) | (1 << 9) | (1 << 11);
/// Qualcomm Adreno gralloc private UBWC allocation flag (`GRALLOC_USAGE_PRIVATE_ALLOC_UBWC`).
pub const GRALLOC_USAGE_PRIVATE_ALLOC_UBWC: u64 = 1 << 28;
/// GPU + HWC scanout with Qualcomm UBWC compression requested.
pub const USAGE_GPU_UBWC: u64 = USAGE_GPU_LINEAR | GRALLOC_USAGE_PRIVATE_ALLOC_UBWC;

const ANW_API_CONNECT: c_int = 13;
const ANW_API_DISCONNECT: c_int = 14;

#[repr(C)]
pub struct NativeHandle {
    pub version: c_int,
    pub num_fds: c_int,
    pub num_ints: c_int,
    // data[numFds + numInts] follows inline; fds first.
}

#[repr(C)]
struct AndroidNativeBase {
    magic: c_int,
    version: c_int,
    reserved: [*mut c_void; 4],
    incref: Option<unsafe extern "C" fn(*mut AndroidNativeBase)>,
    decref: Option<unsafe extern "C" fn(*mut AndroidNativeBase)>,
}

#[repr(C)]
pub struct ANativeWindowBuffer {
    common: AndroidNativeBase,
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    pub format: i32,
    pub usage_deprecated: i32,
    pub layer_count: usize,
    reserved: [*mut c_void; 1],
    pub handle: *const NativeHandle,
    pub usage: u64,
    _reserved_proc: [*mut c_void; 7],
}

type PerformFn = Option<unsafe extern "C" fn(*mut AnwWindow, c_int, ...) -> c_int>;

#[repr(C)]
struct AnwWindow {
    common: AndroidNativeBase,
    flags: u32,
    min_swap_interval: c_int,
    max_swap_interval: c_int,
    xdpi: f32,
    ydpi: f32,
    oem: [isize; 4],
    set_swap_interval: Option<unsafe extern "C" fn(*mut AnwWindow, c_int) -> c_int>,
    _dequeue_deprecated: Option<*mut c_void>,
    _lock_deprecated: Option<*mut c_void>,
    _queue_deprecated: Option<*mut c_void>,
    query: Option<unsafe extern "C" fn(*const AnwWindow, c_int, *mut c_int) -> c_int>,
    perform: PerformFn,
    _cancel_deprecated: Option<*mut c_void>,
    dequeue_buffer: Option<
        unsafe extern "C" fn(*mut AnwWindow, *mut *mut ANativeWindowBuffer, *mut c_int) -> c_int,
    >,
    queue_buffer:
        Option<unsafe extern "C" fn(*mut AnwWindow, *mut ANativeWindowBuffer, c_int) -> c_int>,
    cancel_buffer:
        Option<unsafe extern "C" fn(*mut AnwWindow, *mut ANativeWindowBuffer, c_int) -> c_int>,
}

/// Public `ANativeWindow` entry points, resolved via dlsym like the hidden
/// ones (avoids a build-time `libnativewindow.so` dependency the APK packager
/// cannot satisfy; the library is always present on-device).
type AcquireFn = unsafe extern "C" fn(*mut c_void);
type ReleaseFn = unsafe extern "C" fn(*mut c_void);
type GetWidthFn = unsafe extern "C" fn(*mut c_void) -> i32;
type GetHeightFn = unsafe extern "C" fn(*mut c_void) -> i32;
type SetGeometryFn = unsafe extern "C" fn(*mut c_void, i32, i32, i32) -> i32;

/// CPU-locked buffer out-param for the connect ritual below.
#[repr(C)]
pub struct ANativeWindowBufferLock {
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    pub format: i32,
    pub bits: *mut c_void,
    pub reserved: [u32; 6],
}

type LockFn = unsafe extern "C" fn(*mut c_void, *mut ANativeWindowBufferLock, *mut c_void) -> i32;
type UnlockAndPostFn = unsafe extern "C" fn(*mut c_void) -> i32;

/// # Safety
///
/// `window` must be a live `ANativeWindow*` that this session owns.
pub unsafe fn acquire(window: *mut c_void, api: &AnwApi) {
    unsafe { (api.acquire)(window) }
}

/// # Safety
///
/// `window` must be a live `ANativeWindow*` that this session owns.
pub unsafe fn release(window: *mut c_void, api: &AnwApi) {
    unsafe { (api.release)(window) }
}

/// # Safety
///
/// `window` must be a live `ANativeWindow*` that this session owns.
pub unsafe fn get_width(window: *mut c_void, api: &AnwApi) -> i32 {
    unsafe { (api.get_width)(window) }
}

/// # Safety
///
/// `window` must be a live `ANativeWindow*` that this session owns.
pub unsafe fn get_height(window: *mut c_void, api: &AnwApi) -> i32 {
    unsafe { (api.get_height)(window) }
}

/// # Safety
///
/// `window` must be a live `ANativeWindow*` that this session owns.
pub unsafe fn set_buffers_geometry(
    window: *mut c_void,
    api: &AnwApi,
    width: i32,
    height: i32,
    format: i32,
) -> i32 {
    unsafe { (api.set_geometry)(window, width, height, format) }
}

/// dlsym'd hidden entry points. `Send` (function pointers are).
pub struct AnwApi {
    acquire: libloading::Symbol<'static, AcquireFn>,
    release: libloading::Symbol<'static, ReleaseFn>,
    get_width: libloading::Symbol<'static, GetWidthFn>,
    get_height: libloading::Symbol<'static, GetHeightFn>,
    set_geometry: libloading::Symbol<'static, SetGeometryFn>,
    lock: libloading::Symbol<'static, LockFn>,
    unlock_and_post: libloading::Symbol<'static, UnlockAndPostFn>,
    set_buffer_count:
        libloading::Symbol<'static, unsafe extern "C" fn(*mut c_void, usize) -> c_int>,
    query: libloading::Symbol<
        'static,
        unsafe extern "C" fn(*const c_void, c_int, *mut c_int) -> c_int,
    >,
    dequeue_buffer: libloading::Symbol<
        'static,
        unsafe extern "C" fn(*mut c_void, *mut *mut ANativeWindowBuffer, *mut c_int) -> c_int,
    >,
    queue_buffer: libloading::Symbol<
        'static,
        unsafe extern "C" fn(*mut c_void, *mut ANativeWindowBuffer, c_int) -> c_int,
    >,
    cancel_buffer: libloading::Symbol<
        'static,
        unsafe extern "C" fn(*mut c_void, *mut ANativeWindowBuffer, c_int) -> c_int,
    >,
    /// `ANativeWindow_setBuffersTransform` (API 26); optional.
    set_buffers_transform:
        Option<libloading::Symbol<'static, unsafe extern "C" fn(*mut c_void, i32) -> i32>>,
    /// Platform `ANativeWindow_setSwapInterval` (API 30+); optional.
    set_swap_interval:
        Option<libloading::Symbol<'static, unsafe extern "C" fn(*mut c_void, c_int) -> c_int>>,
    /// Platform `ANativeWindow_setUsage` (hidden libnativewindow symbol); optional.
    set_usage: Option<libloading::Symbol<'static, unsafe extern "C" fn(*mut c_void, u64) -> c_int>>,
}

unsafe impl Send for AnwApi {}
unsafe impl Sync for AnwApi {}

impl AnwApi {
    /// Load the hidden symbols. The library handle is intentionally leaked
    /// into `'static` (same rationale as `gl_import.rs`): the symbols must
    /// outlive every session and Android never unloads libnativewindow.
    ///
    /// # Safety
    ///
    /// The resolved symbols are called through the declared signatures,
    /// which must match the platform's libnativewindow ABI.
    pub unsafe fn load() -> Result<Self, String> {
        unsafe {
            let lib = libloading::Library::new("libnativewindow.so")
                .map_err(|e| format!("dlopen libnativewindow.so: {e}"))?;
            let leaked: &'static libloading::Library = Box::leak(Box::new(lib));
            macro_rules! sym {
                ($name:literal) => {
                    leaked
                        .get($name)
                        .map_err(|e| format!("dlsym {:?}: {e}", $name))?
                };
            }
            Ok(Self {
                acquire: sym!(b"ANativeWindow_acquire"),
                release: sym!(b"ANativeWindow_release"),
                get_width: sym!(b"ANativeWindow_getWidth"),
                get_height: sym!(b"ANativeWindow_getHeight"),
                set_geometry: sym!(b"ANativeWindow_setBuffersGeometry"),
                lock: sym!(b"ANativeWindow_lock"),
                unlock_and_post: sym!(b"ANativeWindow_unlockAndPost"),
                set_buffer_count: sym!(b"ANativeWindow_setBufferCount"),
                query: sym!(b"ANativeWindow_query"),
                dequeue_buffer: sym!(b"ANativeWindow_dequeueBuffer"),
                queue_buffer: sym!(b"ANativeWindow_queueBuffer"),
                cancel_buffer: sym!(b"ANativeWindow_cancelBuffer"),
                set_buffers_transform: leaked.get(b"ANativeWindow_setBuffersTransform").ok(),
                set_swap_interval: leaked.get(b"ANativeWindow_setSwapInterval").ok(),
                set_usage: leaked.get(b"ANativeWindow_setUsage").ok(),
            })
        }
    }

    /// Direct struct perform() connect. Retained as ABI documentation only:
    /// a misdirected indirect call here crashed on the Pad 3 (OxygenOS
    /// table layout), so sessions must use [`Self::connect_cpu_ritual`].
    ///
    /// # Safety
    ///
    /// `window` must be a live `ANativeWindow*` that this session owns.
    #[allow(dead_code)]
    pub unsafe fn api_connect(window: *mut c_void, api: c_int) -> c_int {
        unsafe {
            let w = window as *mut AnwWindow;
            match (*w).perform {
                Some(perform) => perform(w, ANW_API_CONNECT, api),
                None => -1,
            }
        }
    }

    /// Connect the window to the CPU API without touching the fragile
    /// struct `perform()` slot: the legacy lock/unlock pair connects
    /// internally. One unrendered (black) frame is posted and immediately
    /// replaced once the producer connects; the screen shows the app
    /// background until then either way.
    ///
    /// # Safety
    ///
    /// `window` must be a live `ANativeWindow*` that this session owns.
    pub unsafe fn connect_cpu_ritual(&self, window: *mut c_void) -> Result<(), String> {
        unsafe {
            let mut out: ANativeWindowBufferLock = std::mem::zeroed();
            let r = (self.lock)(window, &mut out, std::ptr::null_mut());
            if r != 0 {
                return Err(format!("ANativeWindow_lock connect ritual failed: {r}"));
            }
            let r = (self.unlock_and_post)(window);
            if r != 0 {
                return Err(format!("ANativeWindow_unlockAndPost failed: {r}"));
            }
            Ok(())
        }
    }

    /// In-object table dump (read-only). Retained for bring-up forensics;
    /// not used by sessions: the supposed slot addresses disagree with the
    /// dlsym'd entries on OxygenOS, so nothing may call through the table.
    ///
    /// # Safety
    ///
    /// `window` must be a live `ANativeWindow*` that this session owns.
    #[allow(dead_code)]
    pub unsafe fn dump_table(&self, window: *mut c_void) {
        unsafe {
            let w = window as *const AnwWindow;
            let slots = [
                (
                    "setSwapInterval",
                    (*w).set_swap_interval.map(|f| f as usize),
                ),
                ("query", (*w).query.map(|f| f as usize)),
                ("perform", (*w).perform.map(|f| f as usize)),
                ("dequeueBuffer", (*w).dequeue_buffer.map(|f| f as usize)),
                ("queueBuffer", (*w).queue_buffer.map(|f| f as usize)),
                ("cancelBuffer", (*w).cancel_buffer.map(|f| f as usize)),
            ];
            for (name, addr) in slots {
                match addr {
                    Some(a) => log::info!("anland.anw_table {name}=0x{a:x}"),
                    None => log::info!("anland.anw_table {name}=null"),
                }
            }
            log::info!(
            "anland.anw_sym setBufferCount=0x{:x} query=0x{:x} dequeue=0x{:x} queue=0x{:x} cancel=0x{:x} lock=0x{:x} unlockPost=0x{:x}",
            *self.set_buffer_count as usize,
            *self.query as usize,
            *self.dequeue_buffer as usize,
            *self.queue_buffer as usize,
            *self.cancel_buffer as usize,
            *self.lock as usize,
            *self.unlock_and_post as usize,
        );
        }
    }

    /// # Safety
    ///
    /// `window` must be a live `ANativeWindow*` that this session owns.
    #[allow(dead_code)]
    pub unsafe fn api_disconnect(window: *mut c_void, api: c_int) -> c_int {
        unsafe {
            let w = window as *mut AnwWindow;
            match (*w).perform {
                Some(perform) => perform(w, ANW_API_DISCONNECT, api),
                None => -1,
            }
        }
    }

    /// Swap interval 0 puts the BufferQueue in async mode: a queued buffer
    /// that SurfaceFlinger has not latched yet is replaced by the next one
    /// instead of waiting behind it. Returns `None` when the platform does
    /// not export the entry point.
    ///
    /// # Safety
    ///
    /// `window` must be a live `ANativeWindow*` that this session owns.
    pub unsafe fn set_swap_interval(&self, window: *mut c_void, interval: c_int) -> Option<c_int> {
        unsafe { self.set_swap_interval.as_ref().map(|f| f(window, interval)) }
    }

    /// Configure gralloc allocation usage flags for subsequent buffers.
    /// Returns `None` when the platform does not export `ANativeWindow_setUsage`.
    ///
    /// # Safety
    ///
    /// `window` must be a live `ANativeWindow*` that this session owns.
    pub unsafe fn set_usage(&self, window: *mut c_void, usage: u64) -> Option<c_int> {
        unsafe { self.set_usage.as_ref().map(|f| f(window, usage)) }
    }

    /// # Safety
    ///
    /// `window` must be a live `ANativeWindow*` that this session owns.
    pub unsafe fn set_buffer_count(&self, window: *mut c_void, count: usize) -> c_int {
        unsafe { (self.set_buffer_count)(window, count) }
    }

    /// # Safety
    ///
    /// `window` must be a live `ANativeWindow*` that this session owns.
    pub unsafe fn query_min_undequeued(&self, window: *mut c_void) -> Result<c_int, String> {
        unsafe {
            let mut value: c_int = 0;
            let r = (self.query)(
                window as *const c_void,
                QUERY_MIN_UNDEQUEUED_BUFFERS,
                &mut value,
            );
            if r != 0 {
                return Err(format!("ANativeWindow_query failed: {r}"));
            }
            Ok(value)
        }
    }

    /// Rotation SurfaceFlinger applies to this window's buffers for the
    /// display (`NATIVE_WINDOW_TRANSFORM_*`). `None` when the query fails or
    /// buffer transforms cannot be set on this platform.
    ///
    /// # Safety
    ///
    /// `window` must be a live `ANativeWindow*` that this session owns.
    pub unsafe fn transform_hint(&self, window: *mut c_void) -> Option<u32> {
        self.set_buffers_transform.as_ref()?;
        unsafe {
            let mut value: c_int = 0;
            let r = (self.query)(window as *const c_void, QUERY_TRANSFORM_HINT, &mut value);
            (r == 0 && value >= 0).then_some(value as u32)
        }
    }

    /// Tag the buffers queued from now on with a `NATIVE_WINDOW_TRANSFORM_*`.
    ///
    /// # Safety
    ///
    /// `window` must be a live `ANativeWindow*` that this session owns.
    pub unsafe fn set_buffers_transform(&self, window: *mut c_void, transform: u32) -> c_int {
        match self.set_buffers_transform.as_ref() {
            Some(f) => unsafe { f(window, transform as i32) },
            None => -1,
        }
    }

    /// Wait before writing, or return the outstanding acquire fence with
    /// the unchanged buffer when queuing/cancelling without rendering.
    ///
    /// # Safety
    ///
    /// `window` must be a live `ANativeWindow*` that this session owns.
    pub unsafe fn dequeue(
        &self,
        window: *mut c_void,
    ) -> Result<(*mut ANativeWindowBuffer, Option<OwnedFd>), c_int> {
        unsafe {
            let mut buf: *mut ANativeWindowBuffer = std::ptr::null_mut();
            let mut fence: c_int = -1;
            let r = (self.dequeue_buffer)(window, &mut buf, &mut fence);
            if r != 0 || buf.is_null() {
                if fence >= 0 {
                    libc::close(fence);
                }
                return Err(r);
            }
            Ok((buf, (fence >= 0).then(|| OwnedFd::from_raw_fd(fence))))
        }
    }

    /// # Safety
    ///
    /// `window` must be a live `ANativeWindow*` that this session owns, and
    /// `buf` a buffer dequeued from it and not yet queued or cancelled.
    pub unsafe fn queue(
        &self,
        window: *mut c_void,
        buf: *mut ANativeWindowBuffer,
        fence: Option<OwnedFd>,
    ) -> c_int {
        // Surface takes ownership on entry, including on error. Never close
        // this descriptor after returning. Its number may already be reused.
        let r =
            super::sys::transfer_fence(fence, |fd| unsafe { (self.queue_buffer)(window, buf, fd) });
        if r == 0 {
            crate::android::utils::desktop_frames::presented();
        }
        r
    }

    /// # Safety
    ///
    /// `window` must be a live `ANativeWindow*` that this session owns, and
    /// `buf` a buffer dequeued from it and not yet queued or cancelled.
    pub unsafe fn cancel(
        &self,
        window: *mut c_void,
        buf: *mut ANativeWindowBuffer,
        fence: Option<OwnedFd>,
    ) -> c_int {
        super::sys::transfer_fence(fence, |fd| unsafe { (self.cancel_buffer)(window, buf, fd) })
    }

    /// Read the dma-buf fd, stride, dimensions, and gralloc usage flags out of
    /// a dequeued buffer.
    /// Returns `(dup-able fd value, stride in pixels, w, h, usage)`.
    ///
    /// # Safety
    ///
    /// `buf` must point to a live `ANativeWindowBuffer` dequeued by this session.
    pub unsafe fn buffer_dma_info(
        buf: *mut ANativeWindowBuffer,
    ) -> Option<(c_int, i32, i32, i32, u64)> {
        unsafe {
            let b = &*buf;
            if b.handle.is_null() {
                return None;
            }
            let h = &*b.handle;
            if h.num_fds < 1 {
                return None;
            }
            let fd = *(h.data_ptr());
            if fd < 0 {
                return None;
            }
            Some((fd, b.stride, b.width, b.height, b.usage))
        }
    }
}

impl NativeHandle {
    unsafe fn data_ptr(&self) -> *const c_int {
        unsafe { (self as *const NativeHandle).add(1) as *const c_int }
    }
}
