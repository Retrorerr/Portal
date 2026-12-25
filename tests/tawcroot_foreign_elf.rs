//! Android has no `binfmt_misc`: tawcroot itself hands an x86 program to Box64.
//! This builds the part that chooses it with the host's C compiler.

#[cfg(target_os = "linux")]
#[test]
fn x86_programs_get_the_right_box64() {
    use std::process::Command;

    let root = env!("CARGO_MANIFEST_DIR");
    let directory = tempfile::tempdir().unwrap();
    let program = directory.path().join("foreign_elf_test");
    let built = Command::new("cc")
        .args(["-std=gnu11", "-Wall", "-Werror", "-include"])
        .arg(format!("{root}/tests/tawcroot/aarch64.h"))
        .arg(format!("-I{root}/third_party/tawcroot/include"))
        .arg(format!("{root}/tests/tawcroot/foreign_elf_test.c"))
        .arg(format!("{root}/third_party/tawcroot/src/foreign_elf.c"))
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
