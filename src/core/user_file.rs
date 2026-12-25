//! Edits to text files in the guest that its user or its programs also write,
//! such as KDE's settings files.
//!
//! An edit starts from what the file holds. A file that cannot be read is left
//! alone: taking it for an empty one would replace every setting in it with
//! the one Portal wants to change.

use std::{
    fs,
    io::{self, Write},
    path::Path,
};

/// Replace `path` with what `change` makes of its text, or leave it when that
/// is `None` or the same. A missing file reads as empty. Returns whether the
/// file was written.
pub fn edit(path: &Path, change: impl FnOnce(&str) -> Option<String>) -> io::Result<bool> {
    let (target, current, mode) = match fs::read(path) {
        Ok(bytes) => {
            // Write through a link, as an editor would.
            let target = fs::canonicalize(path)?;
            let mode = fs::metadata(&target)?.permissions();
            (target, bytes, Some(mode))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // A link the host can't follow, because its target is a path of
            // the guest's, isn't a missing file.
            if fs::symlink_metadata(path).is_ok() {
                return Err(error);
            }
            (path.to_path_buf(), Vec::new(), None)
        }
        Err(error) => return Err(error),
    };
    let current = String::from_utf8(current)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.utf8_error()))?;
    let Some(updated) = change(&current).filter(|updated| *updated != current) else {
        return Ok(false);
    };
    let parent = target
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent directory"))?;
    fs::create_dir_all(parent)?;
    // Portal can be killed at any moment; the file is the old one or the new.
    let mut temporary = tempfile::Builder::new()
        .prefix(".portal-edit-")
        .tempfile_in(parent)?;
    temporary.write_all(updated.as_bytes())?;
    if let Some(mode) = mode {
        temporary.as_file().set_permissions(mode)?;
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            temporary
                .as_file()
                .set_permissions(fs::Permissions::from_mode(0o644))?;
        }
    }
    temporary.as_file().sync_all()?;
    temporary.into_temp_path().persist(&target)?;
    Ok(true)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[expect(clippy::unnecessary_wraps, reason = "the callback `edit` takes")]
    fn append(text: &str) -> Option<String> {
        Some(format!("{text}key=1\n"))
    }

    #[test]
    fn edits_and_creates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config/kwinrc");
        assert!(edit(&path, append).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), "key=1\n");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(edit(&path, append).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), "key=1\nkey=1\n");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!edit(&path, |text| Some(text.to_owned())).unwrap());
        assert!(!edit(&path, |_| None).unwrap());
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_file_that_cannot_be_read_keeps_its_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kdeglobals");
        let text = b"[Icons]\nTheme=mine\nName=caf\xe9\n";
        fs::write(&path, text).unwrap();
        assert!(edit(&path, append).is_err());
        assert_eq!(fs::read(&path).unwrap(), text);
    }

    #[test]
    fn links_are_written_through_or_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles/kwinrc");
        fs::create_dir(dir.path().join("dotfiles")).unwrap();
        fs::write(&real, "a=1\n").unwrap();
        let link = dir.path().join("kwinrc");
        symlink("dotfiles/kwinrc", &link).unwrap();
        assert!(edit(&link, append).unwrap());
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "a=1\nkey=1\n");

        // How a link made inside the guest looks from Android.
        let guest = dir.path().join("ksplashrc");
        symlink("/home/desktop/dotfiles/ksplashrc", &guest).unwrap();
        assert!(edit(&guest, append).is_err());
        assert!(fs::symlink_metadata(&guest)
            .unwrap()
            .file_type()
            .is_symlink());
    }
}
