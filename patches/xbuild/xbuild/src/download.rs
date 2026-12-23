use anyhow::{Context, Result};
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::Path;
use std::process::Command;

const NDK_URL: &str =
    "https://github.com/rust-mobile/xbuild/releases/download/v0.1.0+3/Android.ndk.tar.zst";

/// Adds the Rust target, and the NDK sysroot unless it is already in `cache`.
pub fn prefetch(cache: &Path) -> Result<()> {
    let status = Command::new("rustup")
        .args(["target", "add", crate::cargo::TRIPLE])
        .status()
        .context("Failed to run `rustup`. Install it from https://rustup.rs/.")?;
    anyhow::ensure!(status.success(), "failure running `rustup target add`");

    let ndk = cache.join("Android.ndk");
    if ndk.exists() {
        return Ok(());
    }
    let result = fetch_ndk(cache);
    if result.is_err() {
        std::fs::remove_dir_all(&ndk).ok();
    }
    result
}

fn fetch_ndk(cache: &Path) -> Result<()> {
    println!("Downloading {NDK_URL}");
    let download = cache.join("download");
    std::fs::create_dir_all(&download)?;
    let archive = download.join("Android.ndk.tar.zst");
    let mut response = reqwest::blocking::get(NDK_URL)?.error_for_status()?;
    std::io::copy(&mut response, &mut BufWriter::new(File::create(&archive)?))?;
    let decoder = zstd::Decoder::new(BufReader::new(File::open(&archive)?))?;
    tar::Archive::new(decoder).unpack(cache)?;
    std::fs::remove_file(&archive).ok();
    Ok(())
}
