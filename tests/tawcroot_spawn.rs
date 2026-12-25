//! Builds tawcroot for the host and starts programs under it: with
//! `posix_spawn` the child shares its parent's memory until it starts, so
//! anything tawcroot maps for the start would stay in the parent for good.

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn starting_programs_leaves_no_mappings_behind() {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn build(command: &mut Command) {
        let built = command.output().expect("a C compiler is needed");
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let engine = root.join("third_party/tawcroot");
    let directory = tempfile::tempdir().unwrap();
    let tawcroot = directory.path().join("tawcroot");
    let program = directory.path().join("spawn_test");

    let sources: Vec<PathBuf> = std::fs::read_dir(engine.join("src"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "c"))
        .collect();
    // The flags of third_party/tawcroot/Makefile, without its sanitizer.
    build(
        Command::new("cc")
            .args(["-O2", "-fno-strict-aliasing", "-fno-stack-protector"])
            .args(["-fvisibility=hidden", "-fno-asynchronous-unwind-tables"])
            .args(["-ffreestanding", "-D_GNU_SOURCE", "-w", "-include"])
            .arg(root.join("tests/tawcroot/host.h"))
            .arg("-I")
            .arg(engine.join("include"))
            .args(["-static", "-nostdlib", "-nostartfiles", "-no-pie"])
            .args(["-Wl,--build-id=none", "-Wl,-z,noexecstack"])
            .arg("-Wl,-Ttext-segment=0x10000000")
            .args(sources)
            .arg(engine.join("src/arch/x86_64_stub.S"))
            .arg(engine.join("src/arch/x86_64_loader_jump.S"))
            .arg("-o")
            .arg(&tawcroot),
    );
    build(
        Command::new("cc")
            .args(["-std=gnu11", "-Wall", "-Werror", "-pthread"])
            .arg(root.join("tests/tawcroot/spawn_test.c"))
            .arg("-o")
            .arg(&program),
    );

    let run = Command::new(&tawcroot)
        .args(["-r", "/", "--"])
        .arg(&program)
        .output()
        .unwrap();
    assert!(
        run.status.success() && run.stdout == b"ok\n",
        "{}: {}",
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
}
