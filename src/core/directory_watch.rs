//! Notices files appearing in a directory without looking at it on a timer.

use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub struct DirectoryWatch {
    events: File,
}

impl DirectoryWatch {
    /// Report files finished in, or moved into, `directory`.
    pub fn new(directory: &Path) -> io::Result<Self> {
        let path = CString::new(directory.as_os_str().as_bytes())?;
        // SAFETY: on success this returns one new descriptor, owned below.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a fresh descriptor nothing else owns.
        let events = unsafe { File::from_raw_fd(fd) };
        let flags = libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_ONLYDIR;
        // SAFETY: `path` is a valid C string for the call.
        if unsafe { libc::inotify_add_watch(events.as_raw_fd(), path.as_ptr(), flags) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { events })
    }

    /// Forget what was reported, so the descriptor only wakes for news.
    pub fn drain(&mut self) {
        let mut buffer = [0u8; 4096];
        while self.events.read(&mut buffer).is_ok_and(|count| count > 0) {}
    }
}

impl AsRawFd for DirectoryWatch {
    fn as_raw_fd(&self) -> RawFd {
        self.events.as_raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::signal;
    use std::time::{Duration, Instant};

    #[test]
    fn a_new_file_ends_the_wait_once() {
        let directory = tempfile::tempdir().unwrap();
        let mut watch = DirectoryWatch::new(directory.path()).unwrap();
        std::fs::write(directory.path().join("plasma-failed"), b"reason").unwrap();
        signal::wait(&[], &[watch.as_raw_fd()], None);
        watch.drain();
        let started = Instant::now();
        signal::wait(&[], &[watch.as_raw_fd()], Some(Duration::from_millis(30)));
        assert!(started.elapsed() >= Duration::from_millis(30));
        assert!(DirectoryWatch::new(&directory.path().join("missing")).is_err());
    }
}
