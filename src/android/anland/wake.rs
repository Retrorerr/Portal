//! Waking the render thread: once per batch of input, and once when an idle
//! desktop has something to show again.

use std::io;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicU64, Ordering};

use super::sys::{eventfd_write, now_ns};

/// Single render waiter, multiple input producers. Publish the wait mode
/// before rechecking the flush timestamp. A notification is not a token
/// for a future frame. The timestamp remains the authoritative predicate.
#[derive(Default)]
pub struct BatchWake(std::sync::atomic::AtomicU32);

impl BatchWake {
    pub fn arm(&self, futex: bool) {
        self.0.store(if futex { 1 } else { 2 }, Ordering::SeqCst);
    }

    pub fn clear(&self) {
        self.0.store(0, Ordering::SeqCst);
    }

    pub fn notify(&self, fallback: &OwnedFd) {
        match self.0.swap(0, Ordering::SeqCst) {
            1 => {
                // SAFETY: the aligned atomic is alive for the syscall.
                unsafe {
                    libc::syscall(
                        libc::SYS_futex,
                        self.0.as_ptr(),
                        libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG,
                        1,
                    );
                }
            }
            2 => {
                let _ = eventfd_write(fallback, 1);
            }
            _ => {}
        }
    }

    /// Absolute `CLOCK_MONOTONIC` deadline, including time preempted between
    /// the last predicate check and sleeping. EAGAIN means notify won.
    pub fn wait_until(&self, deadline: u64) -> io::Result<()> {
        let timeout = libc::timespec {
            tv_sec: (deadline / 1_000_000_000) as _,
            tv_nsec: (deadline % 1_000_000_000) as _,
        };
        // SAFETY: both pointers live through the call. The kernel compares
        // the aligned atomic with 1 before blocking, and never modifies it.
        let result = unsafe {
            libc::syscall(
                libc::SYS_futex,
                self.0.as_ptr(),
                libc::FUTEX_WAIT_BITSET | libc::FUTEX_PRIVATE_FLAG,
                1,
                &timeout,
                std::ptr::null::<u32>(),
                u32::MAX,
            )
        };
        if result < 0 {
            let error = io::Error::last_os_error();
            if !matches!(error.raw_os_error(), Some(libc::EAGAIN | libc::EINTR)) {
                return Err(error);
            }
        }
        Ok(())
    }
}

/// Extend demand without submitting another off-vsync frame for every input
/// sample. Only an idle-to-active transition needs to wake the render loop;
/// an active loop already receives display ticks. Read the clock after the
/// atomic update so a concurrent disarm cannot lose the wake.
pub fn extend_demand_until(deadline: &AtomicU64, until: u64) -> bool {
    deadline.fetch_max(until, Ordering::AcqRel) <= now_ns()
}

#[cfg(test)]
mod tests {
    use super::super::sys::{eventfd_read, make_eventfd, poll_readable};
    use super::*;
    use std::sync::Arc;

    #[test]
    fn batch_wake_coalesces_and_handles_both_sides_of_wait() {
        let fd = make_eventfd().unwrap();
        let wake = BatchWake::default();
        wake.notify(&fd);
        assert!(!poll_readable(&fd, 0).unwrap());
        wake.arm(true);
        wake.notify(&fd);
        wake.wait_until(now_ns() + 100_000_000).unwrap();
        wake.arm(true);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(2));
                wake.notify(&fd);
            });
            wake.wait_until(now_ns() + 500_000_000).unwrap();
        });
        wake.arm(true);
        assert_eq!(
            wake.wait_until(now_ns() + 500_000)
                .unwrap_err()
                .raw_os_error(),
            Some(libc::ETIMEDOUT)
        );
        wake.clear();
        wake.notify(&fd);
        assert!(!poll_readable(&fd, 0).unwrap());
        wake.arm(false);
        wake.notify(&fd);
        wake.notify(&fd);
        assert_eq!(eventfd_read(&fd).unwrap(), 1);
    }

    #[test]
    fn continuous_input_wakes_once_and_never_shortens_an_animation() {
        let demand = AtomicU64::new(0);
        let until = now_ns() + 60_000_000_000;
        assert!(extend_demand_until(&demand, until));
        // A high-rate pointer stream grants demand; display ticks, not these
        // samples, drive the subsequent frames.
        for _ in 0..1000 {
            assert!(!extend_demand_until(&demand, until - 1));
        }
        assert_eq!(demand.load(Ordering::Acquire), until);
        // Input after an idle/disarmed period must wake immediately again.
        demand.store(now_ns() - 1, Ordering::Release);
        assert!(extend_demand_until(&demand, until));
    }

    #[test]
    fn concurrent_input_and_damage_have_one_idle_wake() {
        let demand = Arc::new(AtomicU64::new(0));
        let start = Arc::new(std::sync::Barrier::new(8));
        let until = now_ns() + 60_000_000_000;
        #[expect(clippy::needless_collect, reason = "starts every thread at once")]
        let workers: Vec<_> = (0..8)
            .map(|i| {
                let demand = demand.clone();
                let start = start.clone();
                std::thread::spawn(move || {
                    start.wait();
                    usize::from(extend_demand_until(&demand, until + i))
                })
            })
            .collect();
        assert_eq!(
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .sum::<usize>(),
            1
        );
        assert_eq!(demand.load(Ordering::Acquire), until + 7);
    }
}
