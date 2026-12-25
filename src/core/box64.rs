//! Portal's Box64: what starts x86 programs in every Linux system. tawcroot
//! hands them to it (`third_party/tawcroot/src/foreign_elf.c`).

use super::guest_file;
use std::{
    fs, io,
    io::Read,
    path::{Component, Path},
};

pub const BOX64_DIR_REL: &str = "usr/local/lib/portal/box64";

/// Until December 2026 Box64 came with Steam: the program in its compatibility
/// tool, the libraries where Box64 looks by itself. Packages own files there
/// too.
const STEAM_TOOL_REL: &str = "usr/share/steam/compatibilitytools.d/portal-box64";
const STEAM_LIBRARIES_REL: &str = "usr/lib/box64-x86_64-linux-gnu";
const STEAM_LIBRARIES: [&str; 3] = ["libgcc_s.so.1", "libpng12.so.0", "libstdc++.so.6"];

/// Where Box64 looks for x86 libraries once neither the program nor the system
/// has them: these folders beside itself (patches/box64/x86-libraries.patch).
const LIBRARY_FOLDERS: [&str; 2] = ["x86_64", "i386"];

/// Make the library folders in `folder` hold what `archive` does.
pub fn unpack_libraries(folder: &Path, archive: &[u8]) -> io::Result<()> {
    for name in LIBRARY_FOLDERS {
        match fs::remove_dir_all(folder.join(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    for entry in tar::Archive::new(archive).entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let mut parts = path
            .components()
            .filter(|part| !matches!(part, Component::CurDir));
        let (Some(Component::Normal(arch)), Some(Component::Normal(name)), None) =
            (parts.next(), parts.next(), parts.next())
        else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        if !LIBRARY_FOLDERS.iter().any(|known| arch == *known) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut library = Vec::new();
        entry.read_to_end(&mut library)?;
        guest_file::replace_if_changed(&folder.join(arch).join(name), &library, 0o755)?;
    }
    Ok(())
}

/// Remove the copy that came with Steam, once the shared one is there.
pub fn retire_steam_copy(root: &Path) {
    let tool = root.join(STEAM_TOOL_REL);
    for name in ["box64", ".box64.portal-stamp", "BOX64-LICENSE"] {
        let _ = fs::remove_file(tool.join(name));
    }
    let folder = root.join(STEAM_LIBRARIES_REL);
    let stamp = folder.join(".portal-stamp");
    if !stamp.is_file() {
        return;
    }
    let packaged = files_of_box64_packages(root);
    for name in STEAM_LIBRARIES {
        let listed = format!("{STEAM_LIBRARIES_REL}/{name}");
        if !packaged
            .lines()
            .any(|line| line.trim_start_matches('/') == listed)
        {
            let _ = fs::remove_file(folder.join(name));
        }
    }
    let _ = fs::remove_file(stamp);
    // Stays when something else is in it.
    let _ = fs::remove_dir(folder);
}

/// What installed Box64 packages own, a path per line, as dpkg (`<name>.list`)
/// and pacman (`<name>-<version>/files`) record it.
fn files_of_box64_packages(root: &Path) -> String {
    let mut files = String::new();
    for (database, list) in [
        ("var/lib/dpkg/info", None),
        ("var/lib/pacman/local", Some("files")),
    ] {
        let Ok(entries) = fs::read_dir(root.join(database)) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("box64") || (list.is_none() && !name.ends_with(".list")) {
                continue;
            }
            let path = list.map_or_else(|| entry.path(), |list| entry.path().join(list));
            files.push_str(&fs::read_to_string(path).unwrap_or_default());
            files.push('\n');
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(files: &[(&str, &str)]) -> Vec<u8> {
        let mut archive = tar::Builder::new(Vec::new());
        for (path, contents) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(contents.len() as u64);
            header.set_mode(0o755);
            archive
                .append_data(&mut header, path, contents.as_bytes())
                .unwrap();
        }
        archive.into_inner().unwrap()
    }

    fn write(root: &Path, path: &str, contents: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn steam_copy(root: &Path) {
        for name in [
            "box64",
            ".box64.portal-stamp",
            "BOX64-LICENSE",
            "portal-box64",
        ] {
            write(root, &format!("{STEAM_TOOL_REL}/{name}"), "x");
        }
        for name in STEAM_LIBRARIES.iter().chain(&[".portal-stamp"]) {
            write(root, &format!("{STEAM_LIBRARIES_REL}/{name}"), "x");
        }
    }

    #[test]
    fn libraries_are_unpacked_and_ones_an_update_drops_go() {
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().join("box64");
        let first = archive(&[("./x86_64/liba.so.1", "a"), ("i386/libb.so.1", "b")]);
        unpack_libraries(&folder, &first).unwrap();
        assert_eq!(fs::read(folder.join("i386/libb.so.1")).unwrap(), b"b");
        write(&folder, "box64", "program");
        unpack_libraries(&folder, &archive(&[("x86_64/liba.so.1", "new")])).unwrap();
        assert_eq!(fs::read(folder.join("x86_64/liba.so.1")).unwrap(), b"new");
        assert!(!folder.join("i386").exists());
        assert!(folder.join("box64").exists());
    }

    #[test]
    fn an_archive_with_other_paths_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        for path in ["liba.so.1", "other/liba.so.1", "x86_64/deep/liba.so.1"] {
            assert!(unpack_libraries(directory.path(), &archive(&[(path, "a")])).is_err());
            assert!(!directory.path().join(path).exists(), "{path}");
        }
    }

    #[test]
    fn the_copy_that_came_with_steam_goes_and_steams_tool_stays() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        steam_copy(root);
        retire_steam_copy(root);
        let tool = root.join(STEAM_TOOL_REL);
        assert_eq!(fs::read_dir(&tool).unwrap().count(), 1);
        assert!(tool.join("portal-box64").exists());
        assert!(!root.join(STEAM_LIBRARIES_REL).exists());
        retire_steam_copy(root);
    }

    #[test]
    fn libraries_of_a_package_stay() {
        for list in [
            "var/lib/dpkg/info/box64.list",
            "var/lib/pacman/local/box64-0.4.4-1/files",
        ] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            steam_copy(root);
            let slash = if list.ends_with(".list") { "/" } else { "" };
            write(
                root,
                list,
                &format!("%FILES%\n{slash}{STEAM_LIBRARIES_REL}/libstdc++.so.6\n"),
            );
            retire_steam_copy(root);
            let left: Vec<_> = fs::read_dir(root.join(STEAM_LIBRARIES_REL))
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(left, ["libstdc++.so.6"], "{list}");
        }
        // Without the stamp none of them is Portal's.
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        steam_copy(root);
        fs::remove_file(root.join(STEAM_LIBRARIES_REL).join(".portal-stamp")).unwrap();
        retire_steam_copy(root);
        assert_eq!(
            fs::read_dir(root.join(STEAM_LIBRARIES_REL))
                .unwrap()
                .count(),
            STEAM_LIBRARIES.len()
        );
    }
}
