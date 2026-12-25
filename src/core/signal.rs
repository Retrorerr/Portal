//! A flag that wakes whoever waits for it, so nothing has to wake up on a
//! timer to look at one.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How often waiters look at a signal that has no descriptor to wake them,
/// which only happens when the process has run out of descriptors.
const WITHOUT_EVENT: Duration = Duration::from_millis(50);

#[derive(Debug)]
pub struct Signal {
    raised: AtomicBool,
    /// Readable from the raise until it is cleared.
    event: Option<OwnedFd>,
}

impl Default for Signal {
    fn default() -> Self {
        Self::new()
    }
}

impl Signal {
    pub fn new() -> Self {
        // SAFETY: no pointers are passed.
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        Self {
            raised: AtomicBool::new(false),
            // SAFETY: a fresh descriptor this struct alone owns.
            event: (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) }),
        }
    }

    pub fn raise(&self) {
        self.raised.store(true, Ordering::Release);
        if let Some(event) = &self.event {
            let one = 1u64.to_ne_bytes();
            // SAFETY: `one` is a readable buffer of the length given.
            unsafe { libc::write(event.as_raw_fd(), one.as_ptr().cast(), one.len()) };
        }
    }

    pub fn is_raised(&self) -> bool {
        self.raised.load(Ordering::Acquire)
    }

    /// Lower the signal and report whether it was raised. Whatever it stands
    /// for is looked at after this, so a raise meanwhile is never lost.
    pub fn take(&self) -> bool {
        if let Some(event) = &self.event {
            let mut count = [0u8; 8];
            // SAFETY: `count` is a writable buffer of the length given.
            unsafe { libc::read(event.as_raw_fd(), count.as_mut_ptr().cast(), count.len()) };
        }
        self.raised.swap(false, Ordering::AcqRel)
    }
}

/// Block until a signal is raised, a descriptor has data or hangs up, or the
/// time is over (`None`: wait without end). Returns early now and then, so
/// callers look at what they wait for in a loop.
pub fn wait(signals: &[&Signal], descriptors: &[RawFd], timeout: Option<Duration>) {
    if signals.iter().any(|signal| signal.is_raised()) {
        return;
    }
    let mut timeout = timeout;
    let mut polled = Vec::with_capacity(signals.len() + descriptors.len());
    let mut watch = |fd| {
        polled.push(libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
    };
    for signal in signals {
        match &signal.event {
            Some(event) => watch(event.as_raw_fd()),
            None => timeout = Some(timeout.map_or(WITHOUT_EVENT, |time| time.min(WITHOUT_EVENT))),
        }
    }
    for &fd in descriptors {
        watch(fd);
    }
    // Rounded up: a wait that ends just short of its time would run again.
    let milliseconds = timeout.map_or(-1, |time| {
        i32::try_from(time.as_micros().div_ceil(1000)).unwrap_or(i32::MAX)
    });
    // SAFETY: `polled` is a valid array of the length given.
    unsafe {
        libc::poll(
            polled.as_mut_ptr(),
            polled.len() as libc::nfds_t,
            milliseconds,
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Instant;

    const LONG: Duration = Duration::from_secs(20);

    #[test]
    fn raising_wakes_a_waiter_at_once() {
        let signal = Arc::new(Signal::new());
        let raiser = signal.clone();
        let started = Instant::now();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            raiser.raise();
        });
        while !signal.is_raised() {
            wait(&[&signal], &[], Some(LONG));
        }
        assert!(started.elapsed() < LONG / 2);
        thread.join().unwrap();
        // It stays raised for everyone else.
        wait(&[&signal], &[], None);
    }

    #[test]
    fn a_taken_signal_waits_again() {
        let signal = Signal::new();
        assert!(!signal.take());
        signal.raise();
        signal.raise();
        assert!(signal.take());
        let started = Instant::now();
        wait(&[&signal], &[], Some(Duration::from_millis(30)));
        assert!(started.elapsed() >= Duration::from_millis(30));
        signal.raise();
        wait(&[&signal], &[], None);
    }

    #[test]
    fn a_descriptor_ends_the_wait() {
        use std::io::Write;
        let (reader, mut writer) = std::os::unix::net::UnixStream::pair().unwrap();
        let signal = Signal::new();
        writer.write_all(b"x").unwrap();
        wait(&[&signal], &[reader.as_raw_fd()], None);
        assert!(!signal.is_raised());
    }

    #[test]
    fn without_an_event_a_raise_is_still_seen() {
        let signal = Signal {
            raised: AtomicBool::new(false),
            event: None,
        };
        let started = Instant::now();
        wait(&[&signal], &[], None);
        assert!(started.elapsed() < LONG / 2);
        signal.raise();
        wait(&[&signal], &[], None);
        assert!(signal.take());
    }
}
