param([Parameter(Mandatory=$true)][string]$Serial)
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $true
$bin = "$env:LOCALAPPDATA\Android\Sdk\ndk\27.2.12479018\toolchains\llvm\prebuilt\windows-x86_64\bin"

$out = New-Item -ItemType Directory -Force "target/pad-engineering/tests"
$game = "patches/android-activity/android-games-sdk/game-activity/prefab-src/modules/game-activity"
& "$bin\aarch64-linux-android28-clang++.cmd" -std=c++17 -static-libstdc++ -ffunction-sections "-Wl,--gc-sections" "-I$game/include" -Ipatches/android-activity/android-games-sdk/src/common "$game/src/game-activity/GameActivityEvents.cpp" "$PSScriptRoot/history.cpp" -o "$out/history"
# Test the actual pacing code with the app-only thread priority hook stubbed.
@'
#![allow(dead_code)]
mod android { pub mod utils { pub mod frame_pacing { pub fn prioritize_current_render_thread() {} } } }
#[path="../../../src/android/anland/sys.rs"] mod sys;
#[path="../../../src/android/anland/protocol.rs"] mod protocol;
#[path="../../../src/core/guest_procfs.rs"] mod guest_procfs;
#[path="../../../src/android/guest_procfs/readers.rs"] mod readers;
'@ | Set-Content "$out/tests.rs"
@'
[workspace]
[package]
name="pacing"
edition="2021"
version="0.1.0"
[lib]
path="tests.rs"
[dependencies]
libc="0.2"
log="0.4"
'@ | Set-Content "$out/Cargo.toml"
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$bin\aarch64-linux-android28-clang.cmd"
$report = cargo test --offline --manifest-path "$out/Cargo.toml" --lib --target aarch64-linux-android --no-run --message-format=json
$exe = ($report | ConvertFrom-Json | Where-Object executable).executable
if (!$exe) {throw "No test executable"}
Copy-Item $exe "$out/pacing"
foreach ($test in "history","pacing") {
    $path = "/data/local/tmp/portal-$test-$(New-Guid)"
    adb -s $Serial push "$out/$test" $path
    adb -s $Serial shell "trap 'rm -f $path' EXIT; chmod 700 $path && TMPDIR=/data/local/tmp $path"
}
