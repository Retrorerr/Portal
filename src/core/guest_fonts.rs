//! Android's Chinese, Japanese and Korean font for desktops without one.
//!
//! The Arch images leave these fonts out: they take more room than the rest of
//! the fonts together. Without one that text shows as boxes. Every Android
//! device has Noto Sans CJK, so the guest gets a link to Android's copy.

use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::Path;

/// Android's fonts, and where every guest command sees them.
pub const ANDROID_FONTS: &str = "/system/fonts";
pub const GUEST_FONTS: &str = "/usr/local/lib/portal/android-fonts";

const FONT: &str = "NotoSansCJK-Regular.ttc";
/// Searched by fontconfig in every distribution.
const LINK_DIR: &str = "usr/local/share/fonts/android";
/// The same characters are drawn differently in each language, and the font
/// holds a face for each. fontconfig on its own takes any of them.
const RULES: &str = "etc/fonts/conf.d/70-portal-cjk.conf";
const FACES: &[(&str, &str)] = &[
    ("ja", "JP"),
    ("ko", "KR"),
    ("zh-cn", "SC"),
    ("zh-sg", "SC"),
    ("zh-tw", "TC"),
    ("zh-hk", "HK"),
    ("zh-mo", "HK"),
];
/// A pattern that asks for any monospace font in one of these languages would
/// get Android's proportional one, as fontconfig puts the language first.
const MONOSPACE: &[&str] = &["Noto Sans Mono", "DejaVu Sans Mono", "Liberation Mono"];
/// Where Debian's and Arch's packages put theirs.
const PACKAGED: &[&str] = &[
    "usr/share/fonts/opentype/noto",
    "usr/share/fonts/noto-cjk",
    "usr/share/fonts/adobe-source-han-sans",
];

fn has_packaged(rootfs: &Path) -> bool {
    PACKAGED.iter().any(|directory| {
        fs::read_dir(rootfs.join(directory)).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.contains("CJK") || name.contains("SourceHanSans")
            })
        })
    })
}

fn rules() -> String {
    let mut rules = String::from(
        "<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\">\n<fontconfig>\n",
    );
    // One edit for all of a pattern's families: separate ones end up in reverse.
    let append = |families: &[&str]| {
        let families: String = families
            .iter()
            .flat_map(|family| ["<string>", family, "</string>"])
            .collect();
        format!("<edit name=\"family\" mode=\"append\" binding=\"strong\">{families}</edit>\n")
    };
    for (language, face) in FACES {
        rules.push_str(&format!(
            "  <match target=\"pattern\">\n    \
             <test name=\"lang\"><string>{language}</string></test>\n    \
             <test name=\"family\"><string>monospace</string></test>\n    \
             {}  </match>\n  \
             <match target=\"pattern\">\n    \
             <test name=\"lang\"><string>{language}</string></test>\n    \
             {}  </match>\n",
            append(MONOSPACE),
            append(&[&format!("Noto Sans CJK {face}")])
        ));
    }
    rules + "</fontconfig>\n"
}

/// Links Android's font into the guest, or takes the link away once the
/// desktop has a font of its own.
pub fn sync(rootfs: &Path, android_fonts: &Path) -> io::Result<()> {
    let directory = rootfs.join(LINK_DIR);
    let link = directory.join(FONT);
    let rules_file = rootfs.join(RULES);
    let linked = link.symlink_metadata().is_ok();
    let wanted = android_fonts.join(FONT).is_file() && !has_packaged(rootfs);
    if wanted {
        let rules = rules();
        if rules_file.parent().is_some_and(Path::is_dir)
            && !fs::read_to_string(&rules_file).is_ok_and(|current| current == rules)
        {
            fs::write(&rules_file, rules)?;
        }
    }
    if wanted == linked {
        return Ok(());
    }
    if wanted {
        fs::create_dir_all(&directory)?;
        symlink(Path::new(GUEST_FONTS).join(FONT), &link)
    } else {
        fs::remove_file(&link)?;
        let _ = fs::remove_file(&rules_file);
        // Only when nothing else was put there.
        let _ = fs::remove_dir(&directory);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lends_the_font_until_the_desktop_has_its_own() {
        let temp = tempfile::tempdir().unwrap();
        let (rootfs, android) = (temp.path().join("root"), temp.path().join("fonts"));
        fs::create_dir_all(rootfs.join("etc/fonts/conf.d")).unwrap();
        fs::create_dir_all(&android).unwrap();
        let link = rootfs.join(LINK_DIR).join(FONT);

        sync(&rootfs, &android).unwrap();
        assert!(link.symlink_metadata().is_err(), "Android has no such font");

        fs::write(android.join(FONT), "font").unwrap();
        sync(&rootfs, &android).unwrap();
        sync(&rootfs, &android).unwrap();
        assert_eq!(
            fs::read_link(&link).unwrap(),
            Path::new(GUEST_FONTS).join(FONT)
        );

        let rules = fs::read_to_string(rootfs.join(RULES)).unwrap();
        assert!(rules.contains("<string>ja</string>") && rules.contains("Noto Sans CJK JP"));
        fs::write(rootfs.join(RULES), "from an older Portal").unwrap();
        sync(&rootfs, &android).unwrap();
        assert_eq!(fs::read_to_string(rootfs.join(RULES)).unwrap(), rules);

        let packaged = rootfs.join("usr/share/fonts/noto-cjk");
        fs::create_dir_all(&packaged).unwrap();
        fs::write(packaged.join("NotoSansCJK-Bold.ttc"), "font").unwrap();
        sync(&rootfs, &android).unwrap();
        assert!(link.symlink_metadata().is_err());
        assert!(!rootfs.join(LINK_DIR).exists());
        assert!(!rootfs.join(RULES).exists());
    }
}
