//! The Anland `kwin_wayland` allocates objects whose classes live in
//! `libkwin.so`, so the two files must come from the same build. A program
//! older than its library once allocated too little for `AnlandBackend`, and
//! `KWin` overwrote its own heap at every start.

use sha2::{Digest, Sha256};
use std::{fs, path::Path};

#[test]
fn anland_kwin_and_its_library_come_from_one_build() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/kwin-anland-arm64");
    let sums = fs::read_to_string(dir.join("SHA256SUMS")).unwrap();
    for file in ["libkwin.so.6.3.6", "kwin_wayland"] {
        let digest = format!("{:x}", Sha256::digest(fs::read(dir.join(file)).unwrap()));
        assert!(
            sums.lines().any(|line| line == format!("{digest}  {file}")),
            "{file} is not from the build in SHA256SUMS: copy libkwin.so.6.3.6, \
             kwin_wayland and SHA256SUMS together from one build's output"
        );
    }
}
