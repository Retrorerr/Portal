# Patched dependencies

`smithay`, `winit` and `android-activity` are the upstream releases named in
their `Cargo.toml` files, with Portal's changes. Source files an ARM64 Android
build never reads (other platforms, examples, benchmarks) are left out; the
`mod` lines that name them stay, so an upstream release still merges cleanly.
Smithay's modules for protocols Portal doesn't offer (layer shell, session
lock, tablets and so on) are left out along with their `mod` lines.

To move to a newer release, merge it over the same base, then delete the files
missing from the build's dep-info (`target/aarch64-linux-android/debug/deps/*.d`).
