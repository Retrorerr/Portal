//! Raw fd plumbing for the Anland consumer/broker (Android-only).
//!
//! Mirrors `third_party/anland/common/socket_utils.c` plus the
//! eventfd/memfd/shm setup from `display_consumer.c`. All fds are owned via
//! [`OwnedFd`]-style wrappers so fallback teardown cannot leak or double-close.

use std::io;
use std::mem;
use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};

/// Both queueBuffer and cancelBuffer consume the fd, even on failure.
pub fn transfer_fence(fence: Option<OwnedFd>, submit: impl FnOnce(i32) -> i32) -> i32 {
    use std::os::fd::IntoRawFd;
    submit(fence.map_or(-1, IntoRawFd::into_raw_fd))
}

/// KWin sends a one-byte datagram per repaint. Consume only what is ready
/// after the first, without waiting for a batch to fill. A bounded vector
/// keeps shutdown and the first wake responsive under a continuous flood.
pub fn recv_damage(socket: &std::os::unix::net::UnixDatagram) -> io::Result<u64> {
    // Bionic exports recvmmsg but the Android libc crate lacks the declaration.
    unsafe extern "C" {
        fn recvmmsg(
            fd: libc::c_int,
            msgs: *mut libc::mmsghdr,
            count: libc::c_uint,
            flags: libc::c_int,
            timeout: *const libc::timespec,
        ) -> libc::c_int;
    }
    // The payload is irrelevant, even on the existing socket. A null iov
    // with iovlen zero consumes the datagram and discards its contents.
    // SAFETY: both headers are C POD, null pointers pair with zero lengths.
    let mut messages: [libc::mmsghdr; 16] = unsafe { mem::zeroed() };
    // SAFETY: messages is writable and lives through this call. SO_RCVTIMEO
    // limits the first receive and WAITFORONE makes the rest non-blocking.
    let n = unsafe {
        recvmmsg(
            socket.as_raw_fd(),
            messages.as_mut_ptr(),
            messages.len() as _,
            libc::MSG_WAITFORONE,
            std::ptr::null(),
        )
    };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as u64)
    }
}

/// Return the backing size in bytes of a dma-buf fd via `lseek(SEEK_END)`.
pub fn dmabuf_size(fd: libc::c_int) -> Option<u64> {
    if fd < 0 {
        return None;
    }
    let size = unsafe { libc::lseek(fd, 0, libc::SEEK_END) };
    (size > 0).then_some(size as u64)
}

// ---------------------------------------------------------------------------
// byte-stream framing
// ---------------------------------------------------------------------------

pub fn send_all(fd: &OwnedFd, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        let n = unsafe {
            libc::send(
                fd.as_raw_fd(),
                buf.as_ptr() as *const libc::c_void,
                buf.len(),
                libc::MSG_NOSIGNAL,
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        buf = &buf[n as usize..];
    }
    Ok(())
}

pub fn recv_all(fd: &OwnedFd, buf: &mut [u8]) -> io::Result<()> {
    let mut off = 0usize;
    while off < buf.len() {
        let n = unsafe {
            libc::recv(
                fd.as_raw_fd(),
                buf[off..].as_mut_ptr() as *mut libc::c_void,
                buf.len() - off,
                0,
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "peer closed"));
        }
        off += n as usize;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// fd passing (SCM_RIGHTS)
// ---------------------------------------------------------------------------

/// Most fds one SCM_RIGHTS message carries here (the broker's buffer set).
const MAX_PASSED_FDS: usize = 16;

/// Control-message buffer with `cmsghdr` alignment. A plain `[u8]` buffer
/// is only byte-aligned, which makes every `(*cmsg)` access undefined.
#[repr(C, align(8))]
struct CmsgBuf([u8; cmsg_space(MAX_PASSED_FDS)]);

const fn cmsg_space(fd_count: usize) -> usize {
    // CMSG_SPACE(sizeof(int) * n) for the Linux aarch64/x86_64 layout:
    // 16-byte header + payload aligned to 8. Matches CMSG_SPACE on Android.
    const ALIGN: usize = 8;
    16 + (mem::size_of::<libc::c_int>() * fd_count).div_ceil(ALIGN) * ALIGN
}

const fn cmsg_len(fd_count: usize) -> usize {
    16 + mem::size_of::<libc::c_int>() * fd_count
}

/// Send `data` plus `fds` as ancillary `SCM_RIGHTS` in one `sendmsg`.
/// Mirrors `send_fds()`.
pub fn send_fds(fd: &OwnedFd, data: &[u8], fds: &[i32]) -> io::Result<()> {
    if fds.len() > MAX_PASSED_FDS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many fds for one message",
        ));
    }
    let mut iov = libc::iovec {
        iov_base: data.as_ptr() as *mut libc::c_void,
        iov_len: data.len(),
    };
    let mut cmsg_buf = CmsgBuf([0; cmsg_space(MAX_PASSED_FDS)]);
    // SAFETY: msghdr is plain old data; all-zero is a valid empty header.
    let mut msg: libc::msghdr = unsafe { mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.0.as_mut_ptr() as *mut libc::c_void;
    msg.msg_controllen = cmsg_space(fds.len()) as _;
    // SAFETY: the control buffer is 8-byte aligned and holds CMSG_SPACE for
    // `fds.len()` ints, so the header and payload writes stay in bounds.
    let n = unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        if cmsg.is_null() {
            return Err(io::Error::other("CMSG_FIRSTHDR null"));
        }
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = cmsg_len(fds.len()) as _;
        std::ptr::copy_nonoverlapping(
            fds.as_ptr().cast::<u8>(),
            libc::CMSG_DATA(cmsg),
            mem::size_of_val(fds),
        );
        libc::sendmsg(fd.as_raw_fd(), &msg, libc::MSG_NOSIGNAL)
    };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    if n as usize != data.len() {
        return Err(io::Error::new(io::ErrorKind::WriteZero, "short sendmsg"));
    }
    Ok(())
}

/// Bytes and file descriptors one [`recv_fds`] call received.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Received {
    /// Bytes written to `data`; at least one (a closed peer is an error).
    pub bytes: usize,
    /// File descriptors written to the front of `fds`.
    pub fds: usize,
}

/// Receive up to `data.len()` bytes plus up to `fds.len()` file descriptors,
/// close-on-exec. Fds beyond `fds.len()` are closed instead of leaked.
/// `flags` adds e.g. `MSG_DONTWAIT`. Mirrors `recv_fds()`.
pub fn recv_fds(
    fd: &OwnedFd,
    data: &mut [u8],
    fds: &mut [i32],
    flags: libc::c_int,
) -> io::Result<Received> {
    let mut iov = libc::iovec {
        iov_base: data.as_mut_ptr() as *mut libc::c_void,
        iov_len: data.len(),
    };
    let mut cmsg_buf = CmsgBuf([0; cmsg_space(MAX_PASSED_FDS)]);
    // SAFETY: msghdr is plain old data; all-zero is a valid empty header.
    let mut msg: libc::msghdr = unsafe { mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.0.as_mut_ptr() as *mut libc::c_void;
    msg.msg_controllen = mem::size_of::<CmsgBuf>() as _;
    // SAFETY: iov and control point at live buffers of the stated lengths.
    let n = unsafe { libc::recvmsg(fd.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC | flags) };
    if n <= 0 {
        return Err(if n == 0 {
            io::Error::new(io::ErrorKind::UnexpectedEof, "peer closed")
        } else {
            io::Error::last_os_error()
        });
    }
    let mut received = 0usize;
    // SAFETY: the kernel filled `msg_controllen` bytes of the aligned control
    // buffer with well-formed headers; CMSG_* walk only within it.
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let bytes = ((*cmsg).cmsg_len as usize).saturating_sub(cmsg_len(0));
                let data_ptr = libc::CMSG_DATA(cmsg).cast_const();
                for i in 0..bytes / mem::size_of::<libc::c_int>() {
                    let mut raw = [0u8; mem::size_of::<libc::c_int>()];
                    std::ptr::copy_nonoverlapping(
                        data_ptr.add(i * raw.len()),
                        raw.as_mut_ptr(),
                        raw.len(),
                    );
                    let passed = libc::c_int::from_ne_bytes(raw);
                    if received < fds.len() {
                        fds[received] = passed;
                        received += 1;
                    } else {
                        libc::close(passed);
                    }
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }
    Ok(Received {
        bytes: n as usize,
        fds: received,
    })
}

// ---------------------------------------------------------------------------
// primitives: socketpair / eventfd / memfd / poll
// ---------------------------------------------------------------------------

pub fn socketpair(stream: bool) -> io::Result<(OwnedFd, OwnedFd)> {
    let mut sv = [0 as libc::c_int; 2];
    let typ = if stream {
        libc::SOCK_STREAM
    } else {
        libc::SOCK_SEQPACKET
    };
    let r =
        unsafe { libc::socketpair(libc::AF_UNIX, typ | libc::SOCK_CLOEXEC, 0, sv.as_mut_ptr()) };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    unsafe { Ok((OwnedFd::from_raw_fd(sv[0]), OwnedFd::from_raw_fd(sv[1]))) }
}

/// Give up on a send that a peer which stopped reading keeps waiting.
pub fn set_send_timeout(fd: &OwnedFd, limit: std::time::Duration) -> io::Result<()> {
    let limit = libc::timeval {
        tv_sec: limit.as_secs() as _,
        tv_usec: limit.subsec_micros() as _,
    };
    // SAFETY: the option takes one timeval, which `limit` is.
    let result = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_SNDTIMEO,
            (&raw const limit).cast(),
            mem::size_of_val(&limit) as libc::socklen_t,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn make_eventfd() -> io::Result<OwnedFd> {
    let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    unsafe { Ok(OwnedFd::from_raw_fd(fd)) }
}

/// Signal an eventfd counter (+1). Uses write(2): eventfds are not sockets,
/// so send(2) fails (this exact bug looped fallback during bring-up).
pub fn eventfd_write(fd: &OwnedFd, value: u64) -> io::Result<()> {
    let bytes = value.to_ne_bytes();
    let mut off = 0;
    while off < bytes.len() {
        let n = unsafe {
            libc::write(
                fd.as_raw_fd(),
                bytes[off..].as_ptr() as *const libc::c_void,
                bytes.len() - off,
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        off += n as usize;
    }
    Ok(())
}

pub fn eventfd_read(fd: &OwnedFd) -> io::Result<u64> {
    let mut bytes = [0u8; 8];
    // Non-blocking drain: the producer may have signalled several frames.
    let n = unsafe {
        libc::read(
            fd.as_raw_fd(),
            bytes.as_mut_ptr() as *mut libc::c_void,
            bytes.len(),
        )
    };
    // Temporarily non-blocking via fcntl is overkill here; the caller only
    // drains after select wakeups. A short blocking read is acceptable, but
    // all current call sites drain a just-signalled fd, so require 8 bytes.
    if n != 8 {
        return Err(if n < 0 {
            io::Error::last_os_error()
        } else {
            io::Error::new(io::ErrorKind::UnexpectedEof, "short eventfd read")
        });
    }
    Ok(u64::from_ne_bytes(bytes))
}

fn memfd(name: &std::ffi::CStr, size: libc::off_t) -> io::Result<OwnedFd> {
    // By number: an import of memfd_create would keep the library from loading
    // before Android 11.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_memfd_create,
            name.as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a new descriptor nobody else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) };
    if unsafe { libc::ftruncate(fd.as_raw_fd(), size) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

/// 4-byte shared selected-buffer index. Returns (fd, *mut u32 mapping).
/// The mapping must be munmap'ed by the caller before dropping the fd.
pub fn make_shm_index() -> io::Result<(OwnedFd, *mut u32)> {
    // Android 11's libc is the first with memfd_create, and earlier app seccomp
    // filters may kill the process for the system call.
    let fd = if crate::android::utils::ndk::api_level() >= 30 {
        memfd(c"buf_select", 4)?
    } else {
        crate::android::utils::ndk::shared_memory(c"buf_select", 4)?
    };
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            4,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    unsafe { *(ptr as *mut u32) = 0 };
    Ok((fd, ptr as *mut u32))
}

pub fn munmap_index(ptr: *mut u32) {
    if !ptr.is_null() {
        unsafe {
            libc::munmap(ptr as *mut libc::c_void, 4);
        }
    }
}

/// Poll two fds for readability with a millisecond timeout.
/// Returns `(a_ready, b_ready)`; timeout yields `(false, false)`.
pub fn poll_two(a: &OwnedFd, b: &OwnedFd, timeout_ms: i32) -> io::Result<(bool, bool)> {
    use std::os::unix::io::AsRawFd;
    let mut pfds = [
        libc::pollfd {
            fd: a.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: b.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    let r = unsafe { libc::poll(pfds.as_mut_ptr(), 2, timeout_ms as libc::c_int) };
    if r < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok((false, false));
        }
        return Err(err);
    }
    if r == 0 {
        return Ok((false, false));
    }
    for p in pfds.iter() {
        if p.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            return Err(io::Error::new(io::ErrorKind::ConnectionReset, "hup/err"));
        }
    }
    Ok((
        pfds[0].revents & libc::POLLIN != 0,
        pfds[1].revents & libc::POLLIN != 0,
    ))
}

/// Monotonic clock in nanoseconds (pacing math must be wall-clock immune).
pub fn now_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    (ts.tv_sec.max(0) as u64)
        .wrapping_mul(1_000_000_000)
        .wrapping_add(ts.tv_nsec.max(0) as u64)
}

/// [`poll_readable`] with a nanosecond timeout, for sub-millisecond waits.
pub fn poll_readable_ns(fd: &OwnedFd, timeout_ns: u64) -> io::Result<bool> {
    let mut pfd = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let ts = libc::timespec {
        tv_sec: (timeout_ns / 1_000_000_000) as libc::time_t,
        tv_nsec: (timeout_ns % 1_000_000_000) as libc::c_long,
    };
    let r = unsafe { libc::ppoll(&mut pfd, 1, &ts, std::ptr::null()) };
    if r < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(err);
    }
    Ok(r > 0 && pfd.revents & libc::POLLIN != 0)
}

/// Poll `fd` for readability with a millisecond timeout.
/// Returns Ok(true) when readable, Ok(false) on timeout.
pub fn poll_readable(fd: &OwnedFd, timeout_ms: i32) -> io::Result<bool> {
    let mut pfd = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let r = unsafe { libc::poll(&mut pfd, 1, timeout_ms as libc::c_int) };
    if r < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(err);
    }
    if r == 0 {
        return Ok(false);
    }
    if pfd.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
        return Err(io::Error::new(io::ErrorKind::ConnectionReset, "hup/err"));
    }
    Ok(pfd.revents & libc::POLLIN != 0)
}

/// When a sync-file fence signalled (`CLOCK_MONOTONIC` ns), or `None` while
/// it is pending or when the kernel does not say. Does not take ownership.
pub fn fence_signal_ns(fence_fd: libc::c_int) -> Option<u64> {
    #[repr(C)]
    struct SyncFenceInfo {
        obj_name: [u8; 32],
        driver_name: [u8; 32],
        status: i32,
        flags: u32,
        timestamp_ns: u64,
    }
    #[repr(C)]
    struct SyncFileInfo {
        name: [u8; 32],
        status: i32,
        flags: u32,
        num_fences: u32,
        pad: u32,
        sync_fence_info: u64,
    }
    // _IOWR('>', 4, struct sync_file_info)
    const SYNC_IOC_FILE_INFO: u32 = 0xC038_3E04;
    const MAX_FENCES: usize = 4;
    let mut fences: [SyncFenceInfo; MAX_FENCES] = unsafe { std::mem::zeroed() };
    let mut info: SyncFileInfo = unsafe { std::mem::zeroed() };
    info.num_fences = MAX_FENCES as u32;
    info.sync_fence_info = fences.as_mut_ptr() as u64;
    let r = unsafe { libc::ioctl(fence_fd, SYNC_IOC_FILE_INFO as _, &mut info) };
    if r != 0 || info.status != 1 || info.num_fences as usize > MAX_FENCES {
        return None;
    }
    fences[..info.num_fences as usize]
        .iter()
        .map(|f| f.timestamp_ns)
        .max()
        .filter(|&t| t != 0)
}

/// Wait (up to `timeout_ms`) for a sync-file fence fd to signal.
/// A sync file signals POLLIN when the GPU work completes.
pub fn wait_fence(fence_fd: &OwnedFd, timeout_ms: i32) -> io::Result<()> {
    let readable = poll_readable(fence_fd, timeout_ms)?;
    if !readable {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "fence wait timed out",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damage_drains_a_burst_without_waiting_for_another_hint() {
        let (tx, rx) = std::os::unix::net::UnixDatagram::pair().unwrap();
        rx.set_read_timeout(Some(std::time::Duration::from_millis(100)))
            .unwrap();
        tx.send(&[1]).unwrap();
        assert_eq!(recv_damage(&rx).unwrap(), 1);
        for _ in 0..8 {
            tx.send(&[1]).unwrap();
        }
        assert_eq!(recv_damage(&rx).unwrap(), 8);
        rx.set_nonblocking(true).unwrap();
        assert_eq!(
            recv_damage(&rx).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        tx.send(&[1]).unwrap();
        assert_eq!(recv_damage(&rx).unwrap(), 1);
    }

    #[test]
    fn failed_submission_does_not_close_reused_fd() {
        use std::os::fd::FromRawFd;
        let fence = make_eventfd().unwrap();
        let mut reused = None;
        assert_eq!(
            transfer_fence(Some(fence), |fd| {
                // Simulate a platform queue error after it consumed the fd.
                // dup2 atomically recycles the number without a test-thread race.
                let other = make_eventfd().unwrap();
                assert_eq!(unsafe { libc::dup2(other.as_raw_fd(), fd) }, fd);
                reused = Some(unsafe { OwnedFd::from_raw_fd(fd) });
                -22
            }),
            -22
        );
        eventfd_write(&reused.unwrap(), 1).unwrap();
        assert_eq!(transfer_fence(None, |fd| fd), -1);
    }

    #[test]
    fn a_message_without_fds_still_reports_its_bytes() {
        let mut pair = [0; 2];
        // SAFETY: `pair` holds the two descriptors socketpair writes.
        assert_eq!(
            unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, pair.as_mut_ptr()) },
            0
        );
        // SAFETY: socketpair returned two new descriptors owned here.
        let (tx, rx) = unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) };
        // A skipped frame's render-done message is one byte and no fence.
        // SAFETY: writes one byte from a live buffer.
        assert_eq!(
            unsafe { libc::write(tx.as_raw_fd(), [1u8].as_ptr().cast(), 1) },
            1
        );
        let mut byte = [0u8; 1];
        let mut fds = [-1i32; 1];
        let got = recv_fds(&rx, &mut byte, &mut fds, libc::MSG_DONTWAIT).unwrap();
        assert_eq!(got, Received { bytes: 1, fds: 0 });
        assert_eq!((byte[0], fds[0]), (1, -1));
        // A rendered frame's message carries its fence.
        send_fds(&tx, &[0u8], &[rx.as_raw_fd()]).unwrap();
        let got = recv_fds(&rx, &mut byte, &mut fds, libc::MSG_DONTWAIT).unwrap();
        assert_eq!(got, Received { bytes: 1, fds: 1 });
        assert!(fds[0] >= 0);
        // SAFETY: the received descriptor is new and owned here.
        drop(unsafe { OwnedFd::from_raw_fd(fds[0]) });
    }
}
