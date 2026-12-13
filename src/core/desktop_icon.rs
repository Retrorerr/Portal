use std::{fs, io, path::Path};

/// Install the shortcut once. Legacy Stuff filenames cannot establish that
/// their contents are still Portal's, so leave that tree entirely alone.
pub fn place_once(
    root: &Path,
    home: &Path,
    link: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let state = root.join("var/lib/localdesktop");
    let marker = state.join("portal-desktop-icon");
    let desktop = home.join("Desktop");
    if marker.try_exists()? || !desktop.is_dir() {
        return Ok(());
    }
    // Creating the link directly also preserves dangling links and races
    // with users creating their own launcher.
    if let Err(error) = link(&desktop.join("Portal.desktop")) {
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
    fs::create_dir_all(state)?;
    fs::write(marker, b"placed\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_edited_and_recreated_stuff() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let home = root.join("home/test");
        let desktop = home.join("Desktop");
        let stuff = desktop.join("Stuff");
        let note = stuff.join("Thanks for trying Portal.txt");
        fs::create_dir_all(&stuff)?;
        fs::write(&note, b"edited")?;
        place_once(root, &home, |icon| fs::write(icon, b"shortcut"))?;
        assert_eq!(fs::read(&note)?, b"edited");
        fs::remove_file(desktop.join("Portal.desktop"))?;
        fs::rename(&stuff, desktop.join("backup"))?;
        fs::create_dir(&stuff)?;
        fs::write(&note, b"recreated")?;
        place_once(root, &home, |_| panic!("shortcut was already placed"))?;
        assert_eq!(fs::read(note)?, b"recreated");
        Ok(())
    }
}
