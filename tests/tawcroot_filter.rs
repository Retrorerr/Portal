//! tawcroot's syscall filter runs on every syscall of every Linux app. This
//! builds the production filter with the host's C compiler and checks each
//! verdict, and that a syscall without a handler is allowed on its number
//! alone, which is what lets the kernel skip the filter for it.

#[cfg(target_os = "linux")]
#[test]
fn filter_verdicts() {
    use std::process::Command;

    let root = env!("CARGO_MANIFEST_DIR");
    let directory = tempfile::tempdir().unwrap();
    let program = directory.path().join("filter_test");
    let built = Command::new("cc")
        .args(["-std=gnu11", "-Wall", "-Werror", "-include"])
        .arg(format!("{root}/tests/tawcroot/aarch64.h"))
        .arg(format!("-I{root}/third_party/tawcroot/include"))
        .arg(format!("{root}/tests/tawcroot/filter_test.c"))
        .arg(format!("{root}/third_party/tawcroot/src/filter_build.c"))
        .arg("-o")
        .arg(&program)
        .output()
        .expect("a C compiler is needed");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let run = Command::new(&program).output().unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}
