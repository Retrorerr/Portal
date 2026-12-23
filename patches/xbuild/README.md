# xbuild

Builds Portal's APK. Run it from the repository root, or through
`scripts/build_android_variants.sh`, which also checks the result.

```sh
cargo install --path patches/xbuild/xbuild --force
x build --release
```

It compiles the Rust library for ARM64 Android against the NDK sysroot in
`~/.cache/x/Android.ndk` (downloaded on first use), collects the shared
libraries, writes a Gradle project to `target/x/<variant>/android/gradle` from
`manifest.yaml` and `src/android`, and runs Gradle.

This is [rust-mobile/xbuild](https://github.com/rust-mobile/xbuild) (Apache-2.0
or MIT) cut down to what Portal uses.
