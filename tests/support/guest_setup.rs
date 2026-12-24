// The code that sets up and starts a Linux system, for tests that check what
// it contains: `const SETUP: &str = include!("support/guest_setup.rs");`
concat!(
    include_str!("../../src/android/guest/anland_repair.rs"),
    include_str!("../../src/android/guest/assets.rs"),
    include_str!("../../src/android/guest/debian.rs"),
    include_str!("../../src/android/guest/first_look.rs"),
    include_str!("../../src/android/guest/network_files.rs"),
    include_str!("../../src/android/guest/overlays.rs"),
    include_str!("../../src/android/guest/session_files.rs"),
    include_str!("../../src/android/guest/setup.rs"),
    include_str!("../../src/android/guest/user_config.rs"),
)
