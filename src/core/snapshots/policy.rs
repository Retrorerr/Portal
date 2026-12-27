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
/// when the desktop surely worked, settings included. That comes first if it
/// had this very system then, since only a setting can be the cause. None when
/// nothing is left to try.
pub fn fallback(snapshots: &[Snapshot], broken: Hash, tried: usize) -> Option<Fallback> {
    let mut newest_first = snapshots
        .iter()
        .rev()
        .filter(|snapshot| snapshot.reason != Reason::BeforeRestore);
    let same = |snapshot: &&Snapshot| snapshot.system == broken;
    if let Some(proof) = newest_first.clone().find(|it| same(it) && it.works) {
        return (tried == 0).then_some(Fallback {
            snapshot: proof.id,
            scope: Scope::SystemAndSettings,
        });
    }
    match tried {
        0 => newest_first.find(|it| !same(it)).map(|snapshot| Fallback {
            snapshot: snapshot.id,
            scope: Scope::System,
        }),
        1 => newest_first
            .find(|it| !same(it) && it.works)
            .map(|snapshot| Fallback {
                snapshot: snapshot.id,
                scope: Scope::SystemAndSettings,
            }),
        _ => None,
    }
}

/// How far Portal is with a desktop that did not start. Kept beside the
/// snapshots, so it carries on where it was after Portal is closed.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Recovery {
    /// Why the desktop did not start.
    pub reason: String,
    pub stage: Stage,
    /// The workspace as it was then.
    pub broken: Option<u64>,
    /// When the snapshot was made that it went back to last, in seconds since
    /// 1970.
    pub went_back_to: Option<u64>,
    /// When it was started again, in seconds since 1970.
    pub started_again_at: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    /// It has not started once.
    #[default]
    Failed,
    /// It was started again as it was. A desktop can fail for reasons that are
    /// gone the next time, and then nothing has to be given up.
    StartedAgain,
    /// It went back to a snapshot, for the first or the second time.
    WentBack(usize),
    /// The desktop runs since it went back. Kept until the user has seen it.
    Recovered,
    /// Going back does not help, or the user does not want it: Portal does
    /// nothing by itself until the desktop runs again.
    LeftToUser,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    StartAgain,
    /// Keep the workspace as it is in a snapshot, then ask [`fallback`], with
    /// how often it went back already.
    GoBack(usize),
    /// Show the user what is wrong.
    AskUser,
}

impl Recovery {
    /// What to do about a desktop that did not start because of `reason`.
    /// `previous` is what the last failure left, if it is not over. After a
    /// start long ago, this one has nothing to do with it.
    pub fn after(previous: Option<Self>, reason: &str, now: u64) -> Self {
        const SOON: u64 = 15 * 60;
        let is_over = |previous: &Self| match previous.stage {
            Stage::Recovered => true,
            Stage::StartedAgain => now.saturating_sub(previous.started_again_at) > SOON,
            _ => false,
        };
        previous
            .filter(|previous| !is_over(previous))
            .unwrap_or_else(|| Self {
                reason: reason.to_owned(),
                ..Self::default()
            })
    }

    pub const fn next(&self) -> Step {
        match self.stage {
            Stage::Failed | Stage::Recovered => Step::StartAgain,
            Stage::StartedAgain => Step::GoBack(0),
            Stage::WentBack(times) => Step::GoBack(times),
            Stage::LeftToUser => Step::AskUser,
        }
    }

    /// What is left of this once the desktop runs: what to tell the user, if
    /// it went back.
    pub fn over(self) -> Option<Self> {
        matches!(self.stage, Stage::WentBack(_) | Stage::Recovered).then_some(Self {
            stage: Stage::Recovered,
            ..self
        })
    }
}
