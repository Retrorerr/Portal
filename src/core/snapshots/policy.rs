//! Which snapshots to keep, and which one a desktop that stopped starting goes
//! back to. Decisions only: nothing here touches a file.

use super::{
    restore::Scope,
    store::{Reason, Snapshot},
    tree::Hash,
};
use serde::{Deserialize, Serialize};

const DAY: u64 = 24 * 60 * 60;
/// One snapshot is kept for each of these ages.
const AGES: [std::ops::Range<u64>; 2] = [DAY..7 * DAY, 7 * DAY..30 * DAY];
/// How long going back can be undone.
const UNDO: u64 = 7 * DAY;

/// Portal took it, and may delete it.
fn is_automatic(snapshot: &Snapshot) -> bool {
    matches!(snapshot.reason, Reason::Working | Reason::BeforeUpdate)
}

/// The snapshots, oldest first, that are not worth their storage any more. One
/// the user made always is.
pub fn expired(snapshots: &[Snapshot], now: u64, short_of_storage: bool) -> Vec<u64> {
    let age = |snapshot: &Snapshot| now.saturating_sub(snapshot.created);
    let automatic = || snapshots.iter().filter(|snapshot| is_automatic(snapshot));
    let newest = automatic().next_back();
    let works = automatic().rfind(|snapshot| snapshot.works).or(newest);
    let mut keep = vec![works];
    if !short_of_storage {
        keep.push(newest);
        // What the system was before it last changed.
        keep.push(
            newest
                .and_then(|newest| automatic().rfind(|snapshot| snapshot.system != newest.system)),
        );
        // The oldest of an age is the one that will be of the next.
        keep.extend(AGES.map(|ages| automatic().find(|snapshot| ages.contains(&age(snapshot)))));
        keep.push(
            snapshots
                .iter()
                .rfind(|snapshot| snapshot.reason == Reason::BeforeRestore && age(snapshot) < UNDO),
        );
    }
    let keep: Vec<u64> = keep
        .into_iter()
        .flatten()
        .map(|snapshot| snapshot.id)
        .collect();
    snapshots
        .iter()
        .filter(|snapshot| snapshot.reason != Reason::Manual && !keep.contains(&snapshot.id))
        .map(|snapshot| snapshot.id)
        .collect()
}

/// Going back to a snapshot because the desktop did not start.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Fallback {
    pub snapshot: u64,
    pub scope: Scope,
}

/// What to try after `tried` tries for a desktop that does not start with the
/// system `broken`: first undo the last change to the system, then go back to
/// when the desktop surely worked, settings included. None when that did not
/// help either, or when the system did not change, so it is not the cause.
pub fn fallback(snapshots: &[Snapshot], broken: Hash, tried: usize) -> Option<Fallback> {
    let mut other = snapshots
        .iter()
        .rev()
        .filter(|snapshot| snapshot.system != broken && snapshot.reason != Reason::BeforeRestore);
    match tried {
        0 => other.next().map(|snapshot| Fallback {
            snapshot: snapshot.id,
            scope: Scope::System,
        }),
        1 => other
            .find(|snapshot| snapshot.works)
            .map(|snapshot| Fallback {
                snapshot: snapshot.id,
                scope: Scope::SystemAndSettings,
            }),
        _ => None,
    }
}
