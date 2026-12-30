//! Builds tawcroot for the host and runs programs under it.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn build(command: &mut Command) {
    let built = command.output().expect("a C compiler is needed");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
}

fn build_tawcroot(directory: &Path) -> PathBuf {
    build_tawcroot_with(directory, &[])
}

fn build_tawcroot_with(directory: &Path, options: &[&str]) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let engine = root.join("third_party/tawcroot");
    let tawcroot = directory.join("tawcroot");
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
            .args(options)
            .args(["-static", "-nostdlib", "-nostartfiles", "-no-pie"])
            .args(["-Wl,--build-id=none", "-Wl,-z,noexecstack"])
            .arg("-Wl,-Ttext-segment=0x10000000")
            .args(sources)
            .arg(engine.join("src/arch/x86_64_stub.S"))
            .arg(engine.join("src/arch/x86_64_loader_jump.S"))
            .arg("-o")
            .arg(&tawcroot),
    );
    tawcroot
}

fn build_program(directory: &Path, name: &str) -> PathBuf {
    let program = directory.join(name);
    build(
        Command::new("cc")
            .args(["-std=gnu11", "-Wall", "-Werror", "-pthread"])
            .arg(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/tawcroot")
                    .join(name)
                    .with_extension("c"),
            )
            .arg("-o")
            .arg(&program),
    );
    program
}

fn assert_ok(run: &Output) {
    assert!(
        run.status.success() && run.stdout == b"ok\n",
        "{}: {}",
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
}

/// With `posix_spawn` the child shares its parent's memory until it starts,
/// so anything tawcroot maps for the start would stay in the parent for good.
#[test]
fn starting_programs_leaves_no_mappings_behind() {
    let directory = tempfile::tempdir().unwrap();
    let tawcroot = build_tawcroot(directory.path());
    let program = build_program(directory.path(), "spawn_test");
    let run = Command::new(&tawcroot)
        .args(["-r", "/", "--"])
        .arg(&program)
        .output()
        .unwrap();
    assert_ok(&run);
}

/// Programs that run one after another share a fast core, and none of them
/// may notice.
#[test]
fn programs_keep_every_core() {
    let directory = tempfile::tempdir().unwrap();
    let tawcroot = build_tawcroot(directory.path());
    let program = build_program(directory.path(), "lane_test");
    let run = Command::new(&tawcroot)
        .args(["-r", "/", "--"])
        .arg(&program)
        .output()
        .unwrap();
    assert_ok(&run);
}

/// A program that is starting has its main thread on the fastest cores for a
/// moment. Its threads, its children and its own questions see every core.
#[test]
fn starting_programs_run_on_the_fastest_cores() {
    if std::thread::available_parallelism().is_ok_and(|cores| cores.get() < 3) {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let tawcroot = build_tawcroot_with(directory.path(), &["-DTAWCROOT_TEST_FAST=3"]);
    for name in ["start_test", "lane_test"] {
        let program = build_program(directory.path(), name);
        let run = Command::new(&tawcroot)
            .args(["-r", "/", "--"])
            .arg(&program)
            .output()
            .unwrap();
        assert_ok(&run);
    }
}

/// `WebKit` and other sandboxes bind `/dev/dri` for the GPU. On Adreno the
/// driver needs more device nodes, which come along with it.
#[test]
fn a_sandbox_with_the_gpu_gets_all_of_it() {
    let directory = tempfile::tempdir().unwrap();
    let tawcroot = build_tawcroot(directory.path());
    let program = build_program(directory.path(), "sandbox_test");
    for gpu in ["adreno", "other"] {
        let devices = directory.path().join(gpu).join("dev");
        let sandbox = directory.path().join(gpu).join("sandbox");
        for path in ["dri", "shm", "dma_heap"] {
            std::fs::create_dir_all(devices.join(path)).unwrap();
        }
        std::fs::create_dir(&sandbox).unwrap();
        for file in ["dri/renderD128", "dma_heap/system"] {
            std::fs::write(devices.join(file), "").unwrap();
        }
        if gpu == "adreno" {
            std::fs::write(devices.join("kgsl-3d0"), "").unwrap();
        }
        let run = Command::new(&tawcroot)
            .args(["-r", "/", "-b"])
            .arg(format!("{}:/dev", devices.display()))
            .arg("--")
            .arg(&program)
            .arg(&sandbox)
            .arg(gpu)
            .output()
            .unwrap();
        assert_ok(&run);
    }
}

/// Flatpak finds its way from `/` with `open_tree`, which must start at the
/// guest's root like every other open.
#[test]
fn open_tree_stays_inside_the_guest() {
    let directory = tempfile::tempdir().unwrap();
    let tawcroot = build_tawcroot(directory.path());
    let program = build_program(directory.path(), "open_tree_test");
    let guest = directory.path().join("guest");
    std::fs::create_dir_all(guest.join("only-in-guest/below")).unwrap();
    std::os::unix::fs::symlink("only-in-guest", guest.join("link")).unwrap();
    let mut run = Command::new(&tawcroot);
    run.arg("-r").arg(&guest);
    // The program and the libraries it needs.
    for path in ["/usr", "/lib", "/lib64"] {
        std::fs::create_dir_all(guest.join(path.trim_start_matches('/'))).unwrap();
        run.arg("-b").arg(format!("{path}:{path}"));
    }
    std::fs::copy(&program, guest.join("test")).unwrap();
    assert_ok(&run.args(["--", "/test"]).output().unwrap());
}

/// systemd and others notice a chroot by comparing `/proc/1/root` with `/`.
#[test]
fn process_one_has_the_guests_root() {
    let directory = tempfile::tempdir().unwrap();
    let tawcroot = build_tawcroot(directory.path());
    let program = build_program(directory.path(), "init_root_test");
    let guest = directory.path().join("guest");
    std::fs::create_dir_all(guest.join("only-in-guest/below")).unwrap();
    let mut run = Command::new(&tawcroot);
    run.arg("-r").arg(&guest);
    // Bound inside the chroot too, where the test starts itself again.
    for path in ["/usr", "/lib", "/lib64", "/proc"] {
        for root in ["", "/only-in-guest"] {
            let target = format!("{root}{path}");
            std::fs::create_dir_all(guest.join(&target[1..])).unwrap();
            run.arg("-b").arg(format!("{path}:{target}"));
        }
    }
    for root in ["", "only-in-guest"] {
        std::fs::copy(&program, guest.join(root).join("test")).unwrap();
    }
    assert_ok(&run.args(["--", "/test"]).output().unwrap());
}

/// Android refuses to describe `/dev/snd` and other devices. Sandboxes and
/// file tools must get past them all the same.
#[test]
fn denied_devices_are_there_but_closed() {
    let directory = tempfile::tempdir().unwrap();
    let tawcroot = build_tawcroot_with(
        directory.path(),
        &[
            "-DDENY_DEVICES",
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/tawcroot/deny.c"),
        ],
    );
    let program = build_program(directory.path(), "denied_test");
    // The one place below /dev where a test may create files.
    let devices = tempfile::tempdir_in("/dev/shm").unwrap();
    std::fs::write(devices.path().join("denied-node"), "").unwrap();
    for folder in ["denied-folder", "sandbox", "locked/inside"] {
        std::fs::create_dir_all(devices.path().join(folder)).unwrap();
    }
    let locked = devices.path().join("locked");
    let set_mode = |mode| {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    set_mode(0o000);
    let run = Command::new(&tawcroot)
        .args(["-r", "/", "--"])
        .arg(&program)
        .arg(devices.path())
        .output()
        .unwrap();
    set_mode(0o755);
    assert_ok(&run);
}
