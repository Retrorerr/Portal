//! Whether anything in the guest reads the generated CPU files. An inotify
//! failure always restores the full sampling cadence.
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long one read keeps the files live. Longer than the walk interval of
/// an unread desktop, so two reads further apart than this still see an
/// update between them.
const ACTIVE_FOR: Duration = Duration::from_secs(6);

pub(super) struct Readers {
    events: File,
    active_until: Instant,
}

impl Readers {
    pub(super) fn watch(dir: &Path) -> io::Result<Self> {
        // SAFETY: on success inotify_init1 transfers one new descriptor.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let events = unsafe { File::from_raw_fd(fd) };
        for name in ["stat", "uptime", "loadavg"] {
            let path = CString::new(dir.join(name).as_os_str().as_bytes())?;
            // IN_ACCESS covers reads from an existing open fd. Our own
            // in-place writes do not count as demand.
            let flags = libc::IN_ACCESS | libc::IN_MOVE_SELF | libc::IN_DELETE_SELF;
            if unsafe { libc::inotify_add_watch(events.as_raw_fd(), path.as_ptr(), flags) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(Self {
            events,
            active_until: Instant::now() + ACTIVE_FOR,
        })
    }

    /// Readable once something reads the files.
    pub(super) fn descriptor(&self) -> RawFd {
        self.events.as_raw_fd()
    }

    pub(super) fn active(&mut self, now: Instant) -> io::Result<bool> {
        // File watches carry no name. Any invalidation or overflow fails open.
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
                self.active_until = now + ACTIVE_FOR;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        Ok(now <= self.active_until)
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
        std::fs::write(dir.join("loadavg"), b"0").unwrap();
        let mut reader = File::open(&stat).unwrap();
        let mut monitor = Readers::watch(&dir).unwrap();
        let now = Instant::now();
        assert!(monitor.active(now).unwrap());
        let later = |secs| now + Duration::from_secs(secs);
        std::fs::write(&stat, b"new").unwrap();
        assert!(!monitor.active(later(8)).unwrap());
        reader.read_exact(&mut [0u8; 3]).unwrap();
        assert!(monitor.active(later(14)).unwrap());
        assert!(monitor.active(later(18)).unwrap());
        assert!(!monitor.active(later(22)).unwrap());
        std::fs::read(&uptime).unwrap();
        assert!(monitor.active(later(23)).unwrap());
        drop(reader);
        std::fs::rename(&stat, dir.join("moved")).unwrap();
        assert!(monitor.active(later(25)).is_err());
        std::fs::remove_file(dir.join("moved")).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
