//! Notices when Portal itself keeps dying while it opens a workspace.
//!
//! A desktop that fails is reported by its session, with other workspaces one
//! tap away. A crash of the whole app leaves nobody to report it, and the next
//! launch would open the same workspace and crash again. So each launch is
//! written down before the work starts and crossed off once the desktop shows,
//! its failure is on screen, or the user closes Portal.

use std::{fs, path::Path};

/// Next to the workspace registry. `SessionService.endProcess` also removes it.
const FILE: &str = "launch-attempts";

/// Launches in a row that may end unexplained before Portal stops trying.
const LIMIT: u32 = 2;

/// Records that `workspace` is being opened. True when the launches before
/// this one all died on it, so it should not be opened again unasked.
pub fn begin(app_files: &Path, workspace: &str) -> bool {
    let path = app_files.join(FILE);
    let died = fs::read_to_string(&path)
        .ok()
        .and_then(|text| {
            let (count, id) = text.trim().split_once(' ')?;
            (id == workspace).then(|| count.parse::<u32>().ok())?
        })
        .unwrap_or(0);
    if let Err(error) = fs::write(&path, format!("{} {workspace}\n", died.saturating_add(1))) {
        log::warn!("Could not record this launch: {error}");
    }
    died >= LIMIT
}

/// The launch got somewhere the user can act on.
pub fn settled(app_files: &Path) {
    let _ = fs::remove_file(app_files.join(FILE));
}
