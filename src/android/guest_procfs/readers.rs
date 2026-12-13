//! Reader interest in the two generated files that use per-thread CPU
//! estimates. An inotify failure always restores the full sampling cadence.
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) struct Readers {
    events: File,
    active_until: Instant,
    last_walk: Instant,
}

impl Readers {
    pub(super) fn watch(dir: &Path) -> io::Result<Self> {
        // SAFETY: on success inotify_init1 transfers one new descriptor.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let events = unsafe { File::from_raw_fd(fd) };
        for name in ["stat", "uptime"] {
            let path = CString::new(dir.join(name).as_os_str().as_bytes())?;
            // IN_ACCESS covers reads from an existing open fd. Our own
            // in-place writes do not count as demand.
            let flags = libc::IN_ACCESS | libc::IN_MOVE_SELF | libc::IN_DELETE_SELF;
            if unsafe { libc::inotify_add_watch(events.as_raw_fd(), path.as_ptr(), flags) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let now = Instant::now();
        Ok(Self {
            events,
            active_until: now + Duration::from_secs(6),
            last_walk: now,
        })
    }

    pub(super) fn due(&mut self, now: Instant) -> io::Result<bool> {
        // File watches carry no name. Drain once per process scan, never
        // wake the monitor on a read. Any invalidation or overflow fails open.
        let mut buf = [0u8; 4096];
        match self.events.read(&mut buf) {
            Ok(n) => {
                let mut offset = 0;
                while offset < n {
                    let size = std::mem::size_of::<libc::inotify_event>();
                    if n - offset < size {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    // SAFETY: the fixed-size header is in bounds; the byte
                    // buffer need not be aligned to the event type.
                    let event = unsafe {
                        buf.as_ptr()
                            .add(offset)
                            .cast::<libc::inotify_event>()
                            .read_unaligned()
                    };
                    if event.mask != libc::IN_ACCESS || event.len != 0 {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    offset += size;
                }
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                self.active_until = now + Duration::from_secs(6);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        // Bound the gap even on an unread desktop. CPU residency itself
        // continues to be sampled every 500 ms.
        if now <= self.active_until || now.duration_since(self.last_walk) >= Duration::from_secs(10)
        {
            self.last_walk = now;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_place_writes_stay_quiet_and_retained_reader_reactivates() {
        let dir = std::env::temp_dir().join(format!("portal-readers-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let stat = dir.join("stat");
        let uptime = dir.join("uptime");
        std::fs::write(&stat, b"old").unwrap();
        std::fs::write(&uptime, b"0").unwrap();
        let mut reader = File::open(&stat).unwrap();
        let mut monitor = Readers::watch(&dir).unwrap();
        let now = Instant::now();
        assert!(monitor.due(now).unwrap());
        let later = |secs| now + Duration::from_secs(secs);
        std::fs::write(&stat, b"new").unwrap();
        assert!(!monitor.due(later(8)).unwrap());
        assert!(monitor.due(later(10)).unwrap());
        assert!(!monitor.due(later(12)).unwrap());
        reader.read_exact(&mut [0u8; 3]).unwrap();
        assert!(monitor.due(later(14)).unwrap());
        assert!(monitor.due(later(18)).unwrap());
        assert!(!monitor.due(later(22)).unwrap());
        std::fs::read(&uptime).unwrap();
        assert!(monitor.due(later(23)).unwrap());
        drop(reader);
        std::fs::rename(&stat, dir.join("moved")).unwrap();
        assert!(monitor.due(later(25)).is_err());
        std::fs::remove_file(dir.join("moved")).unwrap();
        std::fs::remove_file(uptime).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
