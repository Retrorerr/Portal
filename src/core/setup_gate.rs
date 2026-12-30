//! Pausing and cancelling first setup. The worker passes the gate between its
//! steps, and long work looks at it as it goes, so nothing is ever stopped in
//! the middle of a write that a later run couldn't pick up again.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The user gave up the setup. Everything unwinds on it, and nothing retries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SetupCancelled;

impl std::fmt::Display for SetupCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Setup was cancelled")
    }
}

impl std::error::Error for SetupCancelled {}

#[derive(Clone, Copy, Debug, Default)]
struct State {
    paused: bool,
    cancelled: bool,
}

#[derive(Debug, Default)]
pub struct SetupGate {
    state: Mutex<State>,
    changed: Condvar,
}

impl SetupGate {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                paused: false,
                cancelled: false,
            }),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.lock());
        self.changed.notify_all();
    }

    pub fn pause(&self) {
        self.change(|state| state.paused = true);
    }

    pub fn resume(&self) {
        self.change(|state| state.paused = false);
    }

    /// Also lets a paused worker through, so that it can unwind.
    pub fn cancel(&self) {
        self.change(|state| state.cancelled = true);
    }

    /// Open again, for the next setup.
    pub fn reset(&self) {
        self.change(|state| *state = State::default());
    }

    pub fn is_paused(&self) -> bool {
        let state = self.lock();
        state.paused && !state.cancelled
    }

    pub fn is_cancelled(&self) -> bool {
        self.lock().cancelled
    }

    /// Whether running work should stop where it is.
    pub fn is_closed(&self) -> bool {
        let state = self.lock();
        state.paused || state.cancelled
    }

    /// Waits here for as long as setup is paused.
    pub fn pass(&self) -> Result<(), SetupCancelled> {
        let state = self
            .changed
            .wait_while(self.lock(), |state| state.paused && !state.cancelled)
            .unwrap_or_else(PoisonError::into_inner);
        if state.cancelled {
            Err(SetupCancelled)
        } else {
            Ok(())
        }
    }

    /// A pause between two tries, which a pause or cancel by the user ends.
    pub fn sleep(&self, time: Duration) {
        let end = Instant::now() + time;
        let mut state = self.lock();
        while !state.paused && !state.cancelled {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Waits for the next change, or for `time`.
    pub fn wait_change(&self, time: Duration) {
        let state = self.lock();
        drop(self.changed.wait_timeout(state, time));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_paused_worker_waits_and_goes_on() {
        let gate = Arc::new(SetupGate::new());
        assert_eq!(gate.pass(), Ok(()));
        gate.pause();
        let worker = std::thread::spawn({
            let gate = gate.clone();
            move || gate.pass()
        });
        std::thread::sleep(Duration::from_millis(30));
        assert!(!worker.is_finished());
        gate.resume();
        assert_eq!(worker.join().unwrap(), Ok(()));
    }

    #[test]
    fn cancelling_lets_a_paused_worker_out() {
        let gate = Arc::new(SetupGate::new());
        gate.pause();
        let worker = std::thread::spawn({
            let gate = gate.clone();
            move || gate.pass()
        });
        gate.cancel();
        assert_eq!(worker.join().unwrap(), Err(SetupCancelled));
        assert!(!gate.is_paused());
        gate.reset();
        assert_eq!(gate.pass(), Ok(()));
    }

    #[test]
    fn a_wait_between_tries_ends_with_the_pause() {
        let gate = Arc::new(SetupGate::new());
        let started = Instant::now();
        let waiting = std::thread::spawn({
            let gate = gate.clone();
            move || gate.sleep(Duration::from_secs(20))
        });
        std::thread::sleep(Duration::from_millis(20));
        gate.pause();
        waiting.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        gate.resume();
        gate.sleep(Duration::from_millis(10));
    }
}
