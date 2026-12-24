// Exercise the real fd and dynamically loaded Choreographer implementation on
// Linux. The tests inside it replace only the Android looper API.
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

/// sys.rs asks which Android it runs on; here it is one with memfd_create.
mod android {
    pub mod utils {
        pub mod ndk {
            pub fn api_level() -> i32 {
                36
            }
            pub fn shared_memory(
                _: &std::ffi::CStr,
                _: usize,
            ) -> std::io::Result<std::os::fd::OwnedFd> {
                Err(std::io::ErrorKind::Unsupported.into())
            }
        }
    }
}
