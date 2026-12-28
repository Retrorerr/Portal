//! Generation-safe desktop readiness state.
//!
//! A process existing is not evidence that a nested desktop is usable.  The
//! host must observe the Wayland client, surface/configure exchange, committed
//! buffer and a successfully presented Android frame before allowing the UI to
//! leave its starting state.  Events are accepted only in order and every new
//! `KWin` connection starts a new generation, so stale evidence cannot satisfy
//! a later session.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Android can advertise display timestamps but never return one. Give the
/// driver many refresh cycles to supply stronger evidence for a successful
/// swap, independently of whether the desktop has damage to draw again.
const TIMESTAMP_GRACE: Duration = Duration::from_secs(1);
const POLL_INTERVAL: Duration = Duration::from_millis(16);
const MAX_PENDING_FRAMES: usize = 8;

#[derive(Debug)]
struct PendingFrame {
    id: u64,
    swap_ns: i64,
    kwin_generation: Option<u64>,
}

#[derive(Debug)]
struct PresentationWait {
    generation: u64,
    deadline: Instant,
    next_poll: Instant,
}

/// One queue per EGL surface. Tag every eligible swap, so losing the first
/// frame cannot orphan readiness or attribute an unrelated swap to `KWin`.
#[derive(Debug, Default)]
pub struct FrameTimestamps {
    frames: VecDeque<PendingFrame>,
    waiting: Option<PresentationWait>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FrameTimestamp {
    Pending,
    Unavailable,
    Presented(i64),
}

#[derive(Debug, PartialEq, Eq)]
pub struct KwinPresentation {
    pub generation: u64,
    pub timestamp_ns: Option<i64>,
}

impl FrameTimestamps {
    /// Only a successfully swapped, rendered `KWin` output with Wayland
    /// feedback may supply a generation. Other frames are metrics only.
    pub fn submitted(
        &mut self,
        id: Option<u64>,
        swap_ns: i64,
        kwin_generation: Option<u64>,
        timestamps_supported: bool,
        now: Instant,
    ) {
        if let Some(id) = id {
            if self.frames.len() == MAX_PENDING_FRAMES {
                self.frames.pop_front();
            }
            self.frames.push_back(PendingFrame {
                id,
                swap_ns,
                kwin_generation,
            });
        }
        let Some(generation) = kwin_generation else {
            return;
        };
        if self
            .waiting
            .as_ref()
            .is_some_and(|wait| wait.generation == generation)
        {
            return; // Animation must never extend the original deadline.
        }
        let deadline = if timestamps_supported {
            now + TIMESTAMP_GRACE
        } else {
            now
        };
        self.waiting = Some(PresentationWait {
            generation,
            deadline,
            next_poll: deadline.min(now + POLL_INTERVAL),
        });
    }

    pub fn next_poll(&self) -> Option<Instant> {
        self.waiting.as_ref().map(|wait| wait.next_poll)
    }

    pub fn poll(
        &mut self,
        now: Instant,
        current_generation: Option<u64>,
        mut query: impl FnMut(u64) -> FrameTimestamp,
        mut note_latency: impl FnMut(u64),
    ) -> Option<KwinPresentation> {
        let mut timestamp_ns = None;
        self.frames.retain(|frame| {
            match query(frame.id) {
                FrameTimestamp::Pending => return true,
                FrameTimestamp::Unavailable => {}
                FrameTimestamp::Presented(ns) => {
                    note_latency(ns.saturating_sub(frame.swap_ns).max(0) as u64);
                    if frame.kwin_generation == current_generation {
                        timestamp_ns.get_or_insert(ns);
                    }
                }
            }
            false
        });
        let wait = self.waiting.as_mut()?;
        if Some(wait.generation) != current_generation {
            self.waiting = None;
            return None;
        }
        if timestamp_ns.is_none() && now < wait.deadline {
            wait.next_poll = wait.deadline.min(now + POLL_INTERVAL);
            return None;
        }
        let generation = wait.generation;
        self.waiting = None;
        Some(KwinPresentation {
            generation,
            timestamp_ns,
        })
    }
}

/// The title prefix emitted by `KWin`'s nested Wayland output backend.
///
/// `KWin` 6.7 creates the output xdg-toplevel with a title beginning with this
/// string.  A compositor cannot otherwise identify a peer from Wayland
/// protocol objects alone, so the Android backend uses this prefix together
/// with the owning client and surface object ids.  The trailing space avoids
/// accepting similarly named recovery applications.
pub const KWIN_WAYLAND_TITLE_PREFIX: &str = "KDE Wayland Compositor ";

/// Return whether an xdg-toplevel title identifies `KWin`'s nested output.
pub fn is_kwin_wayland_title(title: &str) -> bool {
    title.starts_with(KWIN_WAYLAND_TITLE_PREFIX)
}

/// What a session has shown so far, in the only order it can happen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    #[default]
    Waiting,
    KwinConnected,
    SurfaceCreated,
    /// xdg-shell requires the ack before a buffer commit can be accepted.
    ConfigureAcked,
    BufferCommitted,
    FramePresented,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StartupReadiness {
    stage: Stage,
    /// Monotonic attempt id.  It changes whenever a newly identified `KWin`
    /// client/surface is observed, so callbacks from an earlier connection
    /// cannot complete a later attempt.
    generation: u64,
}

impl StartupReadiness {
    pub const fn new() -> Self {
        Self {
            stage: Stage::Waiting,
            generation: 0,
        }
    }

    /// Return the current attempt id, or zero before an attempt starts.
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Start a new attempt and invalidate all evidence from the previous one.
    ///
    /// A zero generation is reserved for the uninitialized state.  Wrapping
    /// is handled explicitly so a very long-lived process never reuses zero.
    pub fn begin_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.stage = Stage::Waiting;
        self.generation
    }

    /// Invalidate the current attempt while retaining its id for diagnostics.
    /// A later identified client must call [`Self::begin_generation`] before
    /// any stage can advance again.
    pub fn invalidate(&mut self) {
        self.stage = Stage::Waiting;
    }

    /// The window that showed the frame is gone. The same client goes on, so
    /// only its next frame has to be proven again, on the new window.
    pub fn window_lost(&mut self) {
        if self.stage == Stage::FramePresented {
            self.stage = Stage::BufferCommitted;
        }
    }

    /// Record evidence from attempt `generation`. Anything stale or out of
    /// order is ignored; true when it moved the attempt on.
    pub fn advance(&mut self, generation: u64, to: Stage) -> bool {
        let next = match self.stage {
            Stage::Waiting => Stage::KwinConnected,
            Stage::KwinConnected => Stage::SurfaceCreated,
            Stage::SurfaceCreated => Stage::ConfigureAcked,
            Stage::ConfigureAcked => Stage::BufferCommitted,
            Stage::BufferCommitted => Stage::FramePresented,
            Stage::FramePresented => return false,
        };
        let accepted = generation != 0 && generation == self.generation && to == next;
        if accepted {
            self.stage = to;
        }
        accepted
    }

    pub const fn stage(&self) -> Stage {
        self.stage
    }
}

#[cfg(test)]
mod tests {
    use super::{is_kwin_wayland_title, Stage, StartupReadiness};

    const ORDER: [Stage; 5] = [
        Stage::KwinConnected,
        Stage::SurfaceCreated,
        Stage::ConfigureAcked,
        Stage::BufferCommitted,
        Stage::FramePresented,
    ];

    fn ready() -> StartupReadiness {
        let mut readiness = StartupReadiness::new();
        let generation = readiness.begin_generation();
        for stage in ORDER {
            assert!(readiness.advance(generation, stage));
        }
        readiness
    }

    #[test]
    fn a_new_window_needs_a_new_frame_from_the_same_client() {
        let mut readiness = ready();
        let generation = readiness.generation();
        readiness.window_lost();
        assert_eq!(readiness.generation(), generation);
        assert!(readiness.advance(generation, Stage::FramePresented));
        // One that had not been shown yet keeps its place.
        let generation = readiness.begin_generation();
        assert!(readiness.advance(generation, Stage::KwinConnected));
        readiness.window_lost();
        assert_eq!(readiness.stage(), Stage::KwinConnected);
    }

    #[test]
    fn every_stage_is_accepted_only_after_the_one_before_it() {
        let mut readiness = StartupReadiness::new();
        // Before any attempt, not even the initial generation counts.
        assert!(!readiness.advance(readiness.generation(), Stage::KwinConnected));
        let generation = readiness.begin_generation();
        for (done, next) in ORDER.into_iter().enumerate() {
            assert_ne!(readiness.stage(), Stage::FramePresented);
            for (index, stage) in ORDER.into_iter().enumerate() {
                if index != done {
                    assert!(
                        !readiness.advance(generation, stage),
                        "{stage:?} before {next:?}"
                    );
                }
            }
            assert!(readiness.advance(generation, next));
            assert_eq!(readiness.stage(), next);
        }
        assert_eq!(readiness.stage(), Stage::FramePresented);
    }

    #[test]
    fn a_new_attempt_discards_the_previous_ones_evidence() {
        let mut readiness = ready();
        let first = readiness.generation();
        let second = readiness.begin_generation();
        assert_ne!(first, second);
        assert_ne!(readiness.stage(), Stage::FramePresented);
        assert!(!readiness.advance(first, Stage::KwinConnected));
        assert!(readiness.advance(second, Stage::KwinConnected));
        assert!(!readiness.advance(first, Stage::SurfaceCreated));
    }

    #[test]
    fn a_lost_connection_is_not_ready() {
        let mut readiness = ready();
        let generation = readiness.generation();
        readiness.invalidate();
        assert_ne!(readiness.stage(), Stage::FramePresented);
        assert_eq!(readiness.generation(), generation);
    }

    #[test]
    fn only_kwin_nested_title_is_an_identity_match() {
        assert!(is_kwin_wayland_title("KDE Wayland Compositor Portal"));
        assert!(is_kwin_wayland_title(
            "KDE Wayland Compositor Portal - Output disabled"
        ));
        assert!(!is_kwin_wayland_title("labwc"));
        assert!(!is_kwin_wayland_title("Konsole"));
        assert!(!is_kwin_wayland_title("KDE Wayland Compositorist"));
    }
}
