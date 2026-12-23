use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const TRIPLE: &str = "aarch64-linux-android";

/// `cargo build` of the library, set up for the Android NDK.
pub struct CargoBuild {
    cmd: Command,
    c_flags: String,
    cxx_flags: String,
    rust_flags: String,
}

impl CargoBuild {
    pub fn new(root: &Path, target_dir: &Path, release: bool, features: &[String]) -> Self {
        let mut cmd = Command::new("cargo");
        cmd.current_dir(root).arg("build");
        cmd.arg("--target-dir").arg(target_dir);
        if release {
            cmd.arg("--release");
        }
        cmd.arg("--target").arg(TRIPLE);
        for features in features {
            cmd.arg("--features").arg(features);
        }
        cmd.arg("--lib");
        Self {
            cmd,
            c_flags: String::new(),
            cxx_flags: String::new(),
            rust_flags: String::new(),
        }
    }

    /// Compiles and links native code for `min_sdk_version`: Android's linker
    /// resolves every import when a library loads, so one function newer than
    /// that keeps the app from starting on the oldest releases it supports.
    pub fn use_android_ndk(&mut self, sysroot: &Path, min_sdk_version: u32) -> Result<()> {
        let path = dunce::canonicalize(sysroot)?;
        self.cc_env("CC", "clang");
        self.cc_env("CXX", "clang++");
        self.cc_env("AR", "llvm-ar");
        self.cargo_env("LINKER", "clang");
        self.add_cflag(&format!("--sysroot={}", path.display()));
        self.add_link_arg(&format!("--sysroot={}", path.display()));
        self.add_cxxflag("-stdlib=libc++");
        let lib_dir = path.join("usr").join("lib").join(TRIPLE);
        // The NDK leaves out API levels that added nothing (25).
        let native_sdk_version = std::fs::read_dir(&lib_dir)?
            .filter_map(|entry| {
                entry
                    .ok()?
                    .file_name()
                    .to_str()?
                    .parse::<u32>()
                    .ok()
                    .filter(|version| *version <= min_sdk_version)
            })
            .max()
            .context("ndk doesn't contain a compatible Android API library directory")?;
        let sdk_lib_dir = lib_dir.join(native_sdk_version.to_string());
        // Without a level the headers offer everything up to the newest one.
        self.add_cflag(&format!("--target={TRIPLE}{native_sdk_version}"));
        self.add_cxxflag(&format!("--target={TRIPLE}{native_sdk_version}"));
        // Report a newer function here, not on somebody's device.
        self.add_link_arg("-Wl,--no-undefined");
        self.add_link_arg("-fuse-ld=lld");
        self.add_link_arg(&format!("--target={TRIPLE}"));
        self.add_link_arg(&format!("-B{}", sdk_lib_dir.display()));
        self.add_link_arg(&format!("-L{}", sdk_lib_dir.display()));
        self.add_link_arg(&format!("-L{}", lib_dir.display()));
        self.add_link_arg("-Wl,-z,max-page-size=16384");

        Ok(())
    }

    /// Configures cargo for the target.
    fn cargo_env(&mut self, name: &str, value: &str) {
        let triple = TRIPLE.replace('-', "_").to_uppercase();
        self.cmd.env(format!("CARGO_TARGET_{triple}_{name}"), value);
    }

    /// Configures the `cc` crate for the target.
    fn cc_env(&mut self, name: &str, value: &str) {
        self.cmd.env(format!("{name}_{TRIPLE}"), value);
    }

    fn add_link_arg(&mut self, link_arg: &str) {
        self.rust_flags.push_str(&format!("-Clink-arg={link_arg} "));
    }

    fn add_cflag(&mut self, flag: &str) {
        self.c_flags.push_str(flag);
        self.c_flags.push(' ');
    }

    fn add_cxxflag(&mut self, flag: &str) {
        self.cxx_flags.push_str(flag);
        self.cxx_flags.push(' ');
    }

    pub fn exec(mut self) -> Result<()> {
        self.cargo_env("RUSTFLAGS", &self.rust_flags.clone());
        self.cc_env("CFLAGS", &self.c_flags.clone());
        // These strings already end with a space if they're non-empty:
        self.cc_env("CXXFLAGS", &format!("{}{}", self.c_flags, self.cxx_flags));
        if !self.cmd.status()?.success() {
            std::process::exit(1);
        }
        Ok(())
    }
}

/// The directories the build scripts told the linker to search.
pub fn lib_search_paths(opt_dir: &Path) -> Result<Vec<PathBuf>> {
    let build_deps_dir = opt_dir.join("build");

    let mut paths = vec![];

    for dep_dir in build_deps_dir.read_dir().with_context(|| {
        format!(
            "Scanning crate directories in `{}`",
            build_deps_dir.display()
        )
    })? {
        let output_file = dep_dir?.path().join("output");
        if output_file.is_file() {
            use std::{
                fs::File,
                io::{BufRead, BufReader},
            };
            for line in BufReader::new(File::open(output_file)?).lines() {
                let line = line?;
                if let Some(link_search) = line.strip_prefix("cargo:rustc-link-search=") {
                    let (kind, path) = link_search.split_once('=').unwrap_or(("all", link_search));
                    match kind {
                        // FIXME: which kinds of search path we interested in
                        "dependency" | "native" | "all" => paths.push(path.into()),
                        _ => (),
                    };
                }
            }
        }
    }

    Ok(paths)
}
