// Exercise the real fd and dynamically loaded Choreographer implementation on
// Linux. The tests inside it replace only the Android looper API.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "../src/android/anland/pacer.rs"]
mod pacer;
#[allow(dead_code)]
#[path = "../src/android/anland/sys.rs"]
mod sys;
#[allow(dead_code)]
#[path = "../src/android/anland/vsync.rs"]
mod vsync;
#[allow(dead_code)]
#[path = "../src/android/anland/wake.rs"]
mod wake;

/// sys.rs gets its shared memory from here.
mod android {
    pub mod utils {
        pub mod ndk {
            use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

            pub fn memory_file(name: &std::ffi::CStr, size: usize) -> std::io::Result<OwnedFd> {
                // SAFETY: a valid name; the result is a new descriptor or -1.
                let file = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
                if file < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // SAFETY: nothing else owns the descriptor.
                let file = unsafe { OwnedFd::from_raw_fd(file) };
                // SAFETY: no pointers are passed.
                match unsafe { libc::ftruncate(file.as_raw_fd(), size as libc::off_t) } {
                    0 => Ok(file),
                    _ => Err(std::io::Error::last_os_error()),
                }
            }
        }
    }
}
