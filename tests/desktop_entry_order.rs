//! Desktop entries Portal writes into the guest start with `Name=`, never
//! `Type=Application`.
//!
//! `ClamAV`'s `Unix.Trojan.Ekoms-1` matches any ELF holding, in order,
//! "mozilla/firef", "[Desktop Entry]\nType=Application\nNam", "Terminal=f" and
//! "http://". `liblocaldesktop.so` embeds Firefox policy paths, guest desktop
//! entries and SVGs, so an entry in that key order made every Portal build a
//! false positive on `VirusTotal`. Key order inside a group means nothing to the
//! Desktop Entry spec.

use std::{fs, path::Path};

fn first_key_after_group(tail: &str) -> Option<String> {
    // Covers real newlines, "\n" escapes inside Rust strings and concat!
    // pieces split over several lines.
    let unescaped = tail.replace("\\n", "\n");
    unescaped
        .lines()
        .map(|line| {
            line.trim()
                .trim_matches(|c| c == '"' || c == ',' || c == '(' || c == ')')
                .trim()
        })
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

fn visit(dir: &Path, offenders: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            visit(&path, offenders);
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        const GROUP: &str = "[Desktop Entry]";
        for (at, _) in text.match_indices(GROUP) {
            let start = at + GROUP.len();
            let end = text.len().min(start + 160);
            let end = (end..=text.len())
                .find(|&i| text.is_char_boundary(i))
                .unwrap_or(text.len());
            if let Some(key) = first_key_after_group(&text[start..end]) {
                if key == "Type=Application" {
                    offenders.push(format!("{} (byte {at}): {key}", path.display()));
                }
            }
        }
    }
}

#[test]
fn desktop_entries_do_not_open_with_type_application() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut offenders = Vec::new();
    for dir in ["src", "assets"] {
        visit(&root.join(dir), &mut offenders);
    }
    assert!(
        offenders.is_empty(),
        "put Name= before Type=Application in these desktop entries (see this test's header):\n{}",
        offenders.join("\n")
    );
}

#[test]
fn first_key_reads_all_source_forms() {
    assert_eq!(
        first_key_after_group("\nType=Application\nName=A\n").as_deref(),
        Some("Type=Application")
    );
    assert_eq!(
        first_key_after_group("\\nName=A\\nType=Application\\n\",").as_deref(),
        Some("Name=A")
    );
    assert_eq!(
        first_key_after_group("\\n\",\r\n    \"Type=Application\\n\",\r\n").as_deref(),
        Some("Type=Application")
    );
}
