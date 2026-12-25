//! Replacing a file in a Linux system whole or not at all. Android can end
//! Portal, and a disk can fill up, at any point of a write.

use std::{
    fs, io,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
};

/// Put what `write` produces at `path`, creating its directory. Programs that
/// have the old file open keep it, and a failure leaves it as it was.
pub fn replace(
    path: &Path,
    mode: u32,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".portal-asset-")
        .tempfile_in(parent)?;
    write(temporary.as_file_mut())?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    // On storage before the old file goes: a reboot must not leave it hollow.
    temporary.as_file().sync_all()?;
    // Closed first: a program can't be started while it is open for writing.
    temporary
        .into_temp_path()
        .persist(path)
        .map_err(|error| error.error)?;
    clear_fake_root_record(path);
    Ok(())
}

/// [`replace`] unless `path` already is a file with these contents and this
/// mode. Returns whether it wrote.
pub fn replace_if_changed(path: &Path, contents: &[u8], mode: u32) -> io::Result<bool> {
    if fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.is_file()
            && metadata.len() == contents.len() as u64
            && metadata.permissions().mode() & 0o7777 == mode
    }) && fs::read(path).is_ok_and(|current| current == contents)
    {
        clear_fake_root_record(path);
        return Ok(false);
    }
    replace(path, mode, |file| io::Write::write_all(file, contents))?;
    Ok(true)
}

/// Make `link` a symbolic link to `target`, without a moment in which it is
/// missing.
pub fn replace_link(link: &Path, target: &Path) -> io::Result<()> {
    if fs::read_link(link).is_ok_and(|current| current == target) {
        return Ok(());
    }
    let parent = link.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let temporary = tempfile::Builder::new()
        .prefix(".portal-asset-")
        .make_in(parent, |path| symlink(target, path))?;
    temporary
        .into_temp_path()
        .persist(link)
        .map_err(|error| error.error)
}

/// Forget the mode a system made under `PRoot` recorded for a file, which would
/// outrank the mode it was just given: a script could stay unusable.
pub fn clear_fake_root_record(path: &Path) {
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        let _ = fs::remove_file(
            parent.join(format!(".proot-meta-file.{}.meta", name.to_string_lossy())),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn files(directory: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_changed_file_is_replaced_and_a_current_one_left_alone() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("bin/tool");
        assert!(replace_if_changed(&path, b"one", 0o755).unwrap());
        let mut running = fs::File::open(&path).unwrap();
        assert!(!replace_if_changed(&path, b"one", 0o755).unwrap());
        assert!(replace_if_changed(&path, b"two", 0o755).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(io::read_to_string(&mut running).unwrap(), "one");
        // The same contents with another mode count as changed.
        assert!(replace_if_changed(&path, b"two", 0o644).unwrap());
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o644);
        assert_eq!(files(&directory.path().join("bin")), ["tool"]);
    }

    #[test]
    fn a_failed_write_leaves_the_old_file_and_nothing_else() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("library.so");
        fs::write(&path, "old").unwrap();
        let error = replace(&path, 0o644, |file| {
            file.write_all(b"half of the new")?;
            Err(io::ErrorKind::StorageFull.into())
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(files(directory.path()), ["library.so"]);
        // A directory where the file belongs is the user's; it stays.
        let taken = directory.path().join("taken");
        fs::create_dir(&taken).unwrap();
        fs::write(taken.join("mine"), "").unwrap();
        assert!(replace_if_changed(&taken, b"x", 0o644).is_err());
        assert_eq!(files(directory.path()), ["library.so", "taken"]);
    }

    #[test]
    fn a_recorded_mode_goes_even_when_the_file_is_current() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tool");
        let record = directory.path().join(".proot-meta-file.tool.meta");
        replace_if_changed(&path, b"x", 0o755).unwrap();
        fs::write(&record, "0644").unwrap();
        assert!(!replace_if_changed(&path, b"x", 0o755).unwrap());
        assert!(!record.exists());
    }

    #[test]
    fn links_are_replaced_even_when_dangling() {
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("libx.so.6");
        for target in ["gone", "libx.so.6.1", "libx.so.6.1"] {
            replace_link(&link, Path::new(target)).unwrap();
            assert_eq!(fs::read_link(&link).unwrap(), Path::new(target));
        }
        assert_eq!(files(directory.path()), ["libx.so.6"]);
    }
}
