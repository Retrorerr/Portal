//! Box64 in every Linux system, so that x86 programs run without the user
//! installing anything.

use super::{
    assets::GuestAssets,
    payload::{self, compressed_payload, CompressedPayload, GuestPayload},
};
use crate::core::box64::{retire_steam_copy, unpack_libraries, BOX64_DIR_REL};
use std::{io, path::Path};

/// Large when raw: stored xz-compressed (build.rs `COMPRESSED_PAYLOADS`).
const BOX64: CompressedPayload = compressed_payload!("guest-arm64/portal-box64");
/// x86 libraries that Box64 has no ARM replacement for, such as the C++
/// runtime. Debian has them in its amd64 packages, Arch Linux ARM nowhere.
const LIBRARIES: CompressedPayload = compressed_payload!("guest-arm64/portal-box64-libs.tar");
/// Gets any other x86 library a program is linked to, when Box64 misses it, and
/// the packages it may take them from.
const FETCH_LIBRARY: &str = include_str!("../../../assets/portal-x86-library.py");
const LIBRARY_INDEX: &[u8] = include_bytes!("../../../assets/guest-arm64/portal-x86-libraries.xz");
const LICENSE: &[u8] = include_bytes!("../../../patches/box64/LICENSE");
const LIBRARY_LICENSES: &[u8] = include_bytes!("../../../patches/box64/LIBRARY-LICENSES");

/// Keep Box64 current. Runs before every session.
pub(super) fn sync_box64(root: &Path) {
    let synced = GuestAssets::install(root, |assets| {
        let folder = Path::new(BOX64_DIR_REL);
        assets.file(folder.join("LICENSE"), LICENSE, 0o644);
        assets.file(folder.join("LIBRARY-LICENSES"), LIBRARY_LICENSES, 0o644);
        assets.payload(folder.join("libraries.xz"), LIBRARY_INDEX, 0o644);
        assets.script(folder.join("fetch-library"), FETCH_LIBRARY);
        assets.note(folder, sync_libraries(&assets.join(folder)));
        // Last, since tawcroot uses it from then on.
        assets.payload(folder.join("box64"), &BOX64, 0o755);
    });
    match synced {
        Ok(()) => retire_steam_copy(root),
        Err(error) => log::warn!("x86 programs may not run: {error}"),
    }
}

fn sync_libraries(folder: &Path) -> io::Result<()> {
    let stamp = payload::stamp_path(&folder.join("libraries"));
    let fingerprint = LIBRARIES.fingerprint();
    if std::fs::read_to_string(&stamp).is_ok_and(|current| current == fingerprint) {
        return Ok(());
    }
    let mut archive = Vec::new();
    LIBRARIES.write_to(&mut archive)?;
    unpack_libraries(folder, &archive)?;
    std::fs::write(stamp, fingerprint)
}
