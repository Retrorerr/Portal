//! Builds Portal's APK: compiles the Rust library for ARM64 Android, collects
//! the libraries it needs and hands everything to Gradle. Cut down from
//! rust-mobile/xbuild to what Portal uses.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use serde::Deserialize;
use std::collections::{BTreeSet, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

mod android_manifest;
mod cargo;
mod download;
mod gradle;
mod icon;
mod llvm;

use android_manifest::{AndroidManifest, IntentFilter, MetaData};

const ABI: &str = "arm64-v8a";

#[derive(Parser)]
#[clap(author, version, about, long_about = None)]
struct Args {
    #[clap(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Build the APK described by manifest.yaml
    Build(BuildArgs),
}

#[derive(Parser)]
struct BuildArgs {
    /// Build without release optimizations (the default)
    #[clap(long, conflicts_with = "release")]
    debug: bool,
    /// Build the release variant
    #[clap(long, short)]
    release: bool,
    /// List of features to activate
    #[clap(long, short = 'F')]
    features: Vec<String>,
    #[clap(long, value_enum, default_value = "android")]
    platform: Platform,
    #[clap(long, value_enum, default_value = "arm64")]
    arch: Arch,
    #[clap(long, value_enum, default_value = "apk")]
    format: Format,
}

#[derive(Clone, Copy, ValueEnum)]
enum Platform {
    Android,
}

#[derive(Clone, Copy, ValueEnum)]
enum Arch {
    Arm64,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Apk,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestFile {
    icon: PathBuf,
    android: Config,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    manifest: AndroidManifest,
    #[serde(default)]
    dependencies: Vec<String>,
    #[serde(default)]
    assets: Vec<PathBuf>,
    #[serde(default)]
    runtime_libs: Vec<PathBuf>,
}

#[derive(Deserialize)]
struct CargoManifest {
    package: Package,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    version: String,
}

struct Build {
    name: String,
    release: bool,
    root: PathBuf,
    out_dir: PathBuf,
    icon: PathBuf,
    config: Config,
}

impl Build {
    fn variant(&self) -> &'static str {
        if self.release {
            "release"
        } else {
            "debug"
        }
    }
}

fn main() -> Result<()> {
    let Commands::Build(args) = Args::parse().command;
    let (Platform::Android, Arch::Arm64, Format::Apk) = (args.platform, args.arch, args.format);

    let root = dunce::canonicalize(std::env::current_dir()?)?;
    let package = toml::from_str::<CargoManifest>(&read(&root.join("Cargo.toml"))?)?.package;
    let file: ManifestFile = serde_yaml::from_str(&read(&root.join("manifest.yaml"))?)?;
    let target_dir = std::env::var_os("CARGO_BUILD_TARGET_DIR")
        .or_else(|| std::env::var_os("CARGO_TARGET_DIR"))
        .map_or_else(|| root.join("target"), |dir| root.join(dir));
    let mut build = Build {
        icon: root.join(&file.icon),
        config: file.android,
        name: package.name,
        release: args.release,
        out_dir: PathBuf::new(),
        root,
    };
    build.out_dir = target_dir.join("x").join(build.variant()).join("android");
    apply_defaults(&mut build.config.manifest, &build.name, &package.version)?;

    let cache = dirs::cache_dir()
        .context("No cache directory for this user")?
        .join("x");
    println!("[1/3] Fetch the Android target and NDK sysroot");
    download::prefetch(&cache)?;

    println!("[2/3] Build rust `{}`", build.name);
    let ndk = cache.join("Android.ndk");
    let min_sdk = build
        .config
        .manifest
        .sdk
        .min_sdk_version
        .context("manifest.yaml has no min_sdk_version")?;
    let cargo_dir = build.out_dir.join("arm64").join("cargo");
    let mut cargo = cargo::CargoBuild::new(&build.root, &cargo_dir, build.release, &args.features);
    cargo.use_android_ndk(&ndk, min_sdk)?;
    cargo.exec()?;

    println!("[3/3] Create the APK");
    let opt_dir = cargo_dir.join(cargo::TRIPLE).join(build.variant());
    let libraries = collect_libraries(&build, &opt_dir, &ndk, min_sdk)?;
    gradle::build(&build, libraries)
}

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| {
        format!(
            "Could not read {}. Run this from Portal's root",
            path.display()
        )
    })
}

/// Fills in what manifest.yaml leaves to the build: the app's version and the
/// main activity's launcher entry and window behaviour.
fn apply_defaults(manifest: &mut AndroidManifest, name: &str, version: &str) -> Result<()> {
    let code = version_code(version)?;
    manifest.version_name.get_or_insert_with(|| version.into());
    manifest.version_code.get_or_insert(code);

    let activity = manifest
        .application
        .activities
        .first_mut()
        .context("manifest.yaml lists no activity")?;
    activity.config_changes.get_or_insert_with(|| {
        [
            "orientation",
            "keyboardHidden",
            "keyboard",
            "navigation",
            "touchscreen",
            "screenSize",
            "smallestScreenSize",
            "locale",
            "layoutDirection",
            "fontScale",
            "screenLayout",
            "density",
            "uiMode",
            "colorMode",
            "fontWeightAdjustment",
            "mcc",
            "mnc",
            "grammaticalGender",
            // Android 16: a wallpaper colour or an icon or font theme changed.
            "assetsPaths",
        ]
        .join("|")
    });
    activity
        .launch_mode
        .get_or_insert_with(|| "singleTop".into());
    activity.hardware_accelerated.get_or_insert(true);
    activity.exported.get_or_insert(true);
    activity.meta_data.push(MetaData {
        name: "android.app.lib_name".into(),
        value: Some(name.replace('-', "_")),
        resource: None,
    });
    activity.intent_filters.push(IntentFilter {
        actions: vec!["android.intent.action.MAIN".into()],
        categories: vec!["android.intent.category.LAUNCHER".into()],
        data: vec![],
    });
    Ok(())
}

/// `1 << 24 | major << 16 | minor << 8 | patch`, as every released APK has it.
fn version_code(version: &str) -> Result<u32> {
    let mut code = 1;
    let mut parts = version.split(['.', '-', '+']);
    for _ in 0..3 {
        let part = parts.next().context("invalid semver")?;
        code = code << 8 | u32::from(part.parse::<u8>().context("invalid semver")?);
    }
    Ok(code)
}

/// The app's library, the bundled runtime libraries, and whatever those need
/// that Android does not provide.
fn collect_libraries(
    build: &Build,
    opt_dir: &Path,
    ndk: &Path,
    min_sdk: u32,
) -> Result<Vec<PathBuf>> {
    let library = opt_dir.join(format!("lib{}.so", build.name.replace('-', "_")));
    anyhow::ensure!(library.exists(), "failed to locate {}", library.display());
    let mut wanted = vec![library];
    for dir in &build.config.runtime_libs {
        let dir = build.root.join(dir).join(ABI);
        for entry in std::fs::read_dir(&dir)
            .with_context(|| format!("No runtime libraries at `{}`", dir.display()))?
        {
            let path = entry?.path();
            if !path.is_dir() && path.extension() == Some(OsStr::new("so")) {
                wanted.push(path);
            }
        }
    }

    // Libraries from the lowest supported release, so a newer one is reported
    // here instead of failing to load on a device.
    let sysroot_libs = ndk.join("usr/lib").join(cargo::TRIPLE);
    let mut provided: HashSet<_> = wanted
        .iter()
        .filter_map(|path| path.file_name())
        .map(ToOwned::to_owned)
        .collect();
    provided.extend(llvm::find_libs_in_dir(&sysroot_libs)?);
    provided.extend(llvm::find_libs_in_dir(
        &sysroot_libs.join(min_sdk.to_string()),
    )?);
    // The NDK has libc++_shared, devices don't.
    provided.remove(OsStr::new("libc++_shared.so"));

    let mut search_paths = cargo::lib_search_paths(opt_dir)?;
    search_paths.push(opt_dir.join("deps"));
    let search_paths: Vec<_> = search_paths.iter().map(PathBuf::as_path).collect();

    let mut libraries = BTreeSet::new();
    for library in wanted {
        let (needed, cpp_shared) =
            llvm::list_needed_libs_recursively(&library, &search_paths, &provided)
                .with_context(|| format!("Collecting what `{}` needs", library.display()))?;
        libraries.extend(needed);
        if cpp_shared {
            libraries.insert(sysroot_libs.join("libc++_shared.so"));
        }
        libraries.insert(library);
    }
    Ok(libraries.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::version_code;

    #[test]
    fn version_codes_match_released_apks() {
        assert_eq!(version_code("3.3.1").unwrap(), 0x0103_0301);
        assert_eq!(version_code("3.3.1-rc.1").unwrap(), 0x0103_0301);
        assert!(version_code("3.3").is_err());
        assert!(version_code("3.300.0").is_err());
    }
}
