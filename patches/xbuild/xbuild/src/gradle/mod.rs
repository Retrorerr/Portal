use crate::icon::Scaler;
use crate::Build;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

static BUILD_GRADLE: &[u8] = include_bytes!("./build.gradle");
static GRADLE_PROPERTIES: &[u8] = include_bytes!("./gradle.properties");
static SETTINGS_GRADLE: &[u8] = include_bytes!("./settings.gradle");
static IC_LAUNCHER: &[u8] = include_bytes!("./ic_launcher.xml");

fn copy_dir_contents(src: &Path, dst: &Path) -> Result<()> {
    if !src.exists() {
        return Ok(());
    }

    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_contents(&src_path, &dst_path)?;
        } else {
            if let Some(parent) = dst_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&src_path, &dst_path)?;
        }
    }

    Ok(())
}

fn android_source_path(root: &Path, rel: &str) -> PathBuf {
    root.join("src").join("android").join(rel)
}

/// Writes the Gradle project around `libraries` and builds the APK.
pub fn build(env: &Build, libraries: Vec<PathBuf>) -> Result<()> {
    let gradle = env.out_dir.join("gradle");
    let app = gradle.join("app");
    let main = app.join("src").join("main");
    let java = main.join("java");
    let kotlin = main.join("kotlin");
    let jnilibs = main.join("jniLibs");
    let res = main.join("res");
    let assets = main.join("assets");

    // Mirror the sources: a file deleted or renamed in the tree must not
    // linger here and keep compiling into the app. jniLibs is repopulated
    // from `libraries` below, so a removed runtime lib must not linger either.
    for sources in [&java, &kotlin, &jnilibs, &res, &assets] {
        if sources.exists() {
            std::fs::remove_dir_all(sources)?;
        }
        std::fs::create_dir_all(sources)?;
    }
    std::fs::write(gradle.join("build.gradle"), BUILD_GRADLE)?;
    std::fs::write(gradle.join("gradle.properties"), GRADLE_PROPERTIES)?;
    std::fs::write(gradle.join("settings.gradle"), SETTINGS_GRADLE)?;

    let config = &env.config;
    let mut manifest = config.manifest.clone();

    let package = manifest.package.take().unwrap_or_default();
    let target_sdk = manifest.sdk.target_sdk_version.take().unwrap();
    let compile_sdk = manifest
        .compile_sdk_version
        .take()
        .unwrap_or(target_sdk);
    let min_sdk = manifest.sdk.min_sdk_version.take().unwrap();
    let version_code = manifest.version_code.take().unwrap();
    let version_name = manifest.version_name.take().unwrap();

    // AGP rejects extractNativeLibs in a source manifest; useLegacyPackaging
    // writes it into the merged one.
    let legacy_packaging = manifest
        .application
        .extract_native_libs
        .take()
        .unwrap_or(true);
    manifest.application.has_code = Some(true);

    let mut dependencies = String::new();
    for dep in &config.dependencies {
        dependencies.push_str(&format!("implementation '{dep}'\n"));
    }

    let app_build_gradle = format!(
        r#"
            plugins {{
                id 'com.android.application'
                id 'org.jetbrains.kotlin.android'
                id 'org.jetbrains.kotlin.plugin.compose'
            }}
            android {{
                namespace = '{package}'
                compileSdk = {compile_sdk}
                defaultConfig {{
                    applicationId = '{package}'
                    minSdk = {min_sdk}
                    targetSdk = {target_sdk}
                    versionCode = {version_code}
                    versionName = '{version_name}'
                    // Portal's UI is English; drop AndroidX's translations.
                    resourceConfigurations += ['en']
                }}
                buildFeatures {{
                    compose = true
                }}
                compileOptions {{
                    sourceCompatibility = JavaVersion.VERSION_1_8
                    targetCompatibility = JavaVersion.VERSION_1_8
                }}
                kotlinOptions {{
                    jvmTarget = '1.8'
                }}
                packagingOptions {{
                    jniLibs {{
                        useLegacyPackaging = {legacy_packaging}
                    }}
                }}
                def keystoreFile = file("release-key.jks")
                if (keystoreFile.exists()) {{
                    signingConfigs {{
                        release {{
                            storeFile = keystoreFile
                            storePassword = System.getenv("ANDROID_KEYSTORE_PASSWORD")
                            keyAlias = System.getenv("ANDROID_KEY_ALIAS")
                            keyPassword = System.getenv("ANDROID_KEY_PASSWORD")
                        }}
                    }}
                }}
                buildTypes {{
                    release {{
                        if (keystoreFile.exists()) {{
                            signingConfig = signingConfigs.release
                        }}
                        minifyEnabled = true
                        // Unused AndroidX resources; res/raw/portal_keep.xml
                        // keeps what Kotlin loads by name.
                        shrinkResources = true
                        proguardFiles getDefaultProguardFile('proguard-android-optimize.txt'), 'proguard-rules.pro'
                    }}
                }}
            }}
            dependencies {{
                {dependencies}
            }}
        "#,
        package = package,
        compile_sdk = compile_sdk,
        target_sdk = target_sdk,
        min_sdk = min_sdk,
        version_code = version_code,
        version_name = version_name,
        legacy_packaging = legacy_packaging,
        dependencies = dependencies,
    );

    {
        let icon_path = &env.icon;
        let mut scaler = Scaler::open(icon_path)?;
        scaler.optimize();
        let companion = |variant: &str, extension: &str| {
            let stem = icon_path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("icon");
            icon_path.with_file_name(format!("{stem}-{variant}.{extension}"))
        };
        let foreground_path = companion("foreground", "png");
        let monochrome_path = companion("monochrome", "png");
        let mut foreground_scaler = foreground_path
            .is_file()
            .then(|| Scaler::open(&foreground_path))
            .transpose()?;
        let mut monochrome_scaler = monochrome_path
            .is_file()
            .then(|| Scaler::open(&monochrome_path))
            .transpose()?;
        if let Some(scaler) = foreground_scaler.as_mut() {
            scaler.optimize();
        }
        if let Some(scaler) = monochrome_scaler.as_mut() {
            scaler.optimize();
        }
        let anydpi = res.join("mipmap-anydpi-v26");
        std::fs::create_dir_all(&anydpi)?;
        std::fs::write(anydpi.join("ic_launcher.xml"), IC_LAUNCHER)?;
        // Prefer resolution-independent adaptive layers when the icon supplies
        // Android VectorDrawable companions. Density PNGs remain available for
        // legacy launchers and projects without vector companions.
        for variant in ["foreground", "monochrome"] {
            let vector_path = companion(variant, "xml");
            if vector_path.is_file() {
                std::fs::copy(
                    vector_path,
                    anydpi.join(format!("ic_launcher_{variant}.xml")),
                )?;
            }
        }
        let dpis = [
            ("m", 48),
            ("h", 72),
            ("xh", 96),
            ("xxh", 144),
            ("xxxh", 192),
        ];
        for (name, size) in dpis {
            let dir_name = format!("mipmap-{}dpi", name);
            let dir = res.join(dir_name);
            std::fs::create_dir_all(&dir)?;
            // Pre-API 26 devices cannot use adaptive icons (mipmap-anydpi-v26).
            {
                let mut icon = std::fs::File::create(dir.join("ic_launcher.png"))?;
                scaler.write(&mut icon, size)?;
            }
            // Adaptive layers occupy 108dp, versus 48dp for legacy launcher assets.
            let adaptive_size = size * 108 / 48;
            for variant in ["foreground", "monochrome"] {
                let mut icon =
                    std::fs::File::create(dir.join(format!("ic_launcher_{}.png", variant)))?;
                match variant {
                    "foreground" => foreground_scaler.as_mut().unwrap_or(&mut scaler),
                    "monochrome" => monochrome_scaler.as_mut().unwrap_or(&mut scaler),
                    _ => unreachable!(),
                }
                .write(&mut icon, adaptive_size)?;
            }
        }
        manifest.application.icon = Some("@mipmap/ic_launcher".into());
    }

    std::fs::write(app.join("build.gradle"), app_build_gradle)?;
    // The release build type names proguard-rules.pro; without it R8 strips
    // JNI-only classes and methods.
    let proguard_rules = android_source_path(&env.root, "proguard-rules.pro");
    if proguard_rules.is_file() {
        std::fs::copy(&proguard_rules, app.join("proguard-rules.pro"))?;
    } else {
        std::fs::write(app.join("proguard-rules.pro"), "")?;
    }
    // AGP compiles this into the APK as its baseline profile.
    let baseline_profile = android_source_path(&env.root, "baseline-prof.txt");
    if baseline_profile.is_file() {
        std::fs::copy(&baseline_profile, main.join("baseline-prof.txt"))?;
    }
    std::fs::write(
        main.join("AndroidManifest.xml"),
        quick_xml::se::to_string(&manifest)?,
    )?;

    copy_dir_contents(&android_source_path(&env.root, "java"), &java)?;

    copy_dir_contents(&android_source_path(&env.root, "kotlin"), &kotlin)?;
    copy_dir_contents(&android_source_path(&env.root, "res"), &res)?;

    let lib_dir = jnilibs.join(crate::ABI);
    std::fs::create_dir_all(&lib_dir)?;
    for lib in libraries {
        let name = lib.file_name().context("invalid path")?;
        std::fs::copy(&lib, lib_dir.join(name))?;
    }

    for asset in &config.assets {
        let source = env.root.join(asset);
        let dest = assets.join(asset.file_name().context("Asset must have a file name")?);
        if source.is_dir() {
            copy_dir_contents(&source, &dest)?;
        } else {
            std::fs::copy(&source, &dest)?;
        }
    }

    let mut cmd = if cfg!(windows) {
        let mut command = Command::new("cmd");
        command.arg("/C").arg("gradle.bat");
        command
    } else {
        Command::new("gradle")
    };
    cmd.current_dir(&gradle);
    // A daemon would outlive the build holding the caller's output handles.
    cmd.arg("--no-daemon");
    let variant = env.variant();
    cmd.arg(if env.release {
        "assembleRelease"
    } else {
        "assembleDebug"
    });
    println!("cmd: {cmd:?}");
    let status = cmd.status().context("Failed to run Gradle")?;
    if !status.success() {
        println!("[ERROR] Gradle failed: {status}");
        std::process::exit(1);
    }
    let name = match env.release {
        false => "app-debug.apk",
        true if app.join("release-key.jks").exists() => "app-release.apk",
        true => "app-release-unsigned.apk",
    };
    let output = app.join("build/outputs/apk").join(variant).join(name);
    std::fs::copy(output, env.out_dir.join(format!("{}.apk", env.name)))?;
    Ok(())
}
