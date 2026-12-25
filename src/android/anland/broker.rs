//! In-process Anland broker (absorbed daemon role).
//!
//! The reference design runs a separate `daemon` binary that brokers the
//! handshake between consumer and producer. Portal absorbs both the consumer
//! *and* the broker: this listener implements exactly the daemon's wire
//! behavior (first `screen_info` wins, `PICKUP_FDS` → `FDS_READY` + 5 fds)
//! without an extra process hop on the frame path. The daemon is off the hot
//! path by construction: after the handshake every frame travels over the
//! shared shm page, the `buf_ready` eventfd and the fence socketpair.
//!
//! Reference: `SuperTurtleDev/anland` `daemon/`, protocol §8.

use std::io;
use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use super::protocol::{
    ScreenInfo, CTRL_MSG_FDS_READY, CTRL_MSG_PICKUP_FDS, CTRL_MSG_PRODUCER_HELLO,
    CTRL_MSG_SCREEN_INFO, HELLO_FD_COUNT,
};
use super::sys;

/// Producer-end fds deposited for one generation. The broker keeps the
/// masters; every served `PICKUP_FDS` gets fresh `dup()`s (`SCM_RIGHTS` dups
/// again into the producer), so retries never reuse a closed number.
pub struct Deposit {
    pub generation: u64,
    /// Masters in hello slot order: { `buf_ready`, `fence_write`, `data_peer`,
    /// shm, `audio_peer` }. Shared fds (`buf_ready`, shm) are the consumer's own
    /// masters; socket ends are the producer's peers.
    pub fds: [OwnedFd; HELLO_FD_COUNT],
}

struct Slot {
    screen: ScreenInfo,
    deposit: Option<Deposit>,
    /// Fired (with the generation id) each time a deposit is handed over, so
    /// the consumer can follow up with `BUFS_READY` on the data channel.
    attach_notify: Vec<std::sync::mpsc::Sender<u64>>,
}

/// How long a producer's request for the generation it already holds waits
/// for a replacement before that generation is served again.
const SAME_GENERATION_HOLD: std::time::Duration = std::time::Duration::from_millis(300);

pub struct Broker {
    slot: Arc<Mutex<Slot>>,
    deposit_ready: Arc<Condvar>,
    socket_path: PathBuf,
}

impl Broker {
    pub fn new(screen: ScreenInfo, socket_path: PathBuf) -> Self {
        Self {
            slot: Arc::new(Mutex::new(Slot {
                screen,
                deposit: None,
                attach_notify: Vec::new(),
            })),
            deposit_ready: Arc::new(Condvar::new()),
            socket_path,
        }
    }

    pub fn set_screen(&self, screen: ScreenInfo) {
        if let Ok(mut slot) = self.slot.lock() {
            slot.screen = screen;
        }
    }

    /// Screen size currently served to new producer hellos. Updated on
    /// every rotation rebind (previously write-only dead code): any fresh
    /// producer connection observes the current geometry.
    pub fn screen(&self) -> ScreenInfo {
        self.slot.lock().map_or(
            ScreenInfo {
                width: 0,
                height: 0,
                format: 1,
                refresh: 0,
            },
            |s| s.screen,
        )
    }

    /// Install a fresh deposit for `generation`, replacing any previous one.
    pub fn deposit(&self, deposit: Deposit) {
        if let Ok(mut slot) = self.slot.lock() {
            slot.deposit = Some(deposit);
            self.deposit_ready.notify_all();
        }
    }

    /// Withdraw the deposit (fallback teardown). Producer retries will find
    /// nothing until the next deposit, exactly like the reference daemon
    /// after the consumer re-deposits.
    pub fn withdraw(&self) {
        if let Ok(mut slot) = self.slot.lock() {
            slot.deposit = None;
        }
    }

    /// Subscribe to producer-attach notifications (one per served pickup).
    pub fn subscribe_attach(&self) -> std::sync::mpsc::Receiver<u64> {
        let (tx, rx) = std::sync::mpsc::channel();
        if let Ok(mut slot) = self.slot.lock() {
            slot.attach_notify.push(tx);
        }
        rx
    }

    /// End `serve`'s wait for a producer, after its shutdown flag was set.
    pub fn wake(&self) {
        let _ = std::os::unix::net::UnixStream::connect(&self.socket_path);
        self.deposit_ready.notify_all();
    }

    /// Serve the handshake until `shutdown` fires. Runs on its own thread.
    pub fn serve(self: Arc<Self>, shutdown: Arc<std::sync::atomic::AtomicBool>) -> io::Result<()> {
        let _ = std::fs::remove_file(&self.socket_path);
        let listener = UnixListener::bind(&self.socket_path)?;
        listener.set_nonblocking(true)?;
        let (sw0, sh0, sfmt0, sref0) = {
            let slot = self
                .slot
                .lock()
                .map_err(|_| io::Error::other("broker slot poisoned"))?;
            (
                slot.screen.width,
                slot.screen.height,
                slot.screen.format,
                slot.screen.refresh,
            )
        };
        log::info!(
            "anland.broker=listening socket={} screen={sw0}x{sh0} fmt={sfmt0} refresh_mhz={sref0}",
            self.socket_path.display(),
        );
        while !shutdown.load(std::sync::atomic::Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, _)) => {
                    #[cfg(target_arch = "aarch64")]
                    crate::android::utils::hibernate::spare(&stream);
                    let broker = self.clone();
                    let worker_shutdown = shutdown.clone();
                    std::thread::spawn(move || broker.serve_producer(stream, worker_shutdown));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let mut pfd = libc::pollfd {
                        fd: AsRawFd::as_raw_fd(&listener),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: one live pollfd. `wake` ends the wait; the
                    // timeout is for one that could not connect.
                    unsafe { libc::poll(&raw mut pfd, 1, 30_000) };
                }
                Err(e) => {
                    log::warn!("anland.broker accept error: {e}");
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            }
        }
        self.deposit_ready.notify_all();
        let _ = std::fs::remove_file(&self.socket_path);
        Ok(())
    }

    fn serve_producer(
        &self,
        stream: std::os::unix::net::UnixStream,
        shutdown: Arc<std::sync::atomic::AtomicBool>,
    ) {
        use std::os::unix::io::AsRawFd;
        let raw = stream.as_raw_fd();
        // Wrap without owning: the stream owns the fd. ManuallyDrop also
        // holds if the handshake panics, where a forget() after the call
        // would be skipped and unwinding would close the fd twice.
        // SAFETY: `stream` outlives the wrapper and keeps `raw` open.
        let fd = std::mem::ManuallyDrop::new(unsafe { OwnedFd::from_raw_fd(raw) });
        let result = self.handshake_loop(&fd, &shutdown);
        if let Err(e) = result {
            log::info!("anland.broker producer session ended: {e}");
        }
    }

    fn handshake_loop(
        &self,
        fd: &OwnedFd,
        shutdown: &std::sync::atomic::AtomicBool,
    ) -> io::Result<()> {
        // First message must be PRODUCER_HELLO (8 bytes, no fds).
        let mut hdr = [0u8; 8];
        sys::recv_all(fd, &mut hdr)?;
        let msg_type = u32::from_ne_bytes(hdr[0..4].try_into().unwrap());
        if msg_type != CTRL_MSG_PRODUCER_HELLO {
            log::warn!("anland.broker unexpected first message type={msg_type}");
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected PRODUCER_HELLO",
            ));
        }
        let screen = self.slot.lock().map_or(
            ScreenInfo {
                width: 0,
                height: 0,
                format: 1,
                refresh: 0,
            },
            |s| s.screen,
        );
        let mut out = [0u8; 8 + 16];
        out[0..4].copy_from_slice(&CTRL_MSG_SCREEN_INFO.to_ne_bytes());
        out[4..8].copy_from_slice(&16u32.to_ne_bytes());
        // Packed struct: copy fields to locals before use (no field borrows).
        let (sw, sh, sfmt, sref) = (screen.width, screen.height, screen.format, screen.refresh);
        out[8..12].copy_from_slice(&sw.to_ne_bytes());
        out[12..16].copy_from_slice(&sh.to_ne_bytes());
        out[16..20].copy_from_slice(&sfmt.to_ne_bytes());
        out[20..24].copy_from_slice(&sref.to_ne_bytes());
        sys::send_all(fd, &out)?;
        log::info!("anland.broker producer hello; screen={sw}x{sh} refresh_mhz={sref}");
        // Serve PICKUP_FDS until the producer goes away.
        let mut last_served_gen: Option<u64> = None;
        loop {
            let mut hdr = [0u8; 8];
            if sys::recv_all(fd, &mut hdr).is_err() {
                return Ok(());
            }
            let msg_type = u32::from_ne_bytes(hdr[0..4].try_into().unwrap());
            if msg_type != CTRL_MSG_PICKUP_FDS {
                continue;
            }
            self.serve_pickup(fd, shutdown, &mut last_served_gen)?;
        }
    }

    fn serve_pickup(
        &self,
        fd: &OwnedFd,
        shutdown: &std::sync::atomic::AtomicBool,
        last_served_gen: &mut Option<u64>,
    ) -> io::Result<()> {
        let requested = std::time::Instant::now();
        let (gen, duped, sw, sh) = loop {
            if shutdown.load(std::sync::atomic::Ordering::Acquire) {
                return Ok(());
            }
            let slot = self
                .slot
                .lock()
                .map_err(|_| io::Error::other("broker slot poisoned"))?;
            // A generation this producer already holds is served again only
            // once it has outlived a brief hold. A consumer tears down by
            // withdrawing first, so the hold covers a producer that noticed
            // the teardown before its replacement was deposited. A producer
            // that asks again while that consumer stays up (KWin 6.3.6 after
            // its 100 ms dma-buf read timed out) still gets its fds: the
            // consumer's BUFS_READY is queued on the shared data socket.
            let ready = slot.deposit.as_ref().filter(|d| {
                Some(d.generation) != *last_served_gen
                    || requested.elapsed() >= SAME_GENERATION_HOLD
            });
            if let Some(deposit) = ready {
                let mut duped = [-1 as libc::c_int; HELLO_FD_COUNT];
                for (i, master) in deposit.fds.iter().enumerate() {
                    // Close-on-exec: a guest process started right now must not
                    // inherit an end of these sockets.
                    let dup = unsafe { libc::fcntl(master.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
                    if dup < 0 {
                        for &earlier in &duped[..i] {
                            unsafe { libc::close(earlier) };
                        }
                        return Err(io::Error::last_os_error());
                    }
                    duped[i] = dup;
                }
                break (
                    deposit.generation,
                    duped,
                    slot.screen.width,
                    slot.screen.height,
                );
            }
            // Hold the pending PICKUP_FDS until a consumer generation is
            // deposited (matching the reference anland daemon): newer
            // libdisplay_producer clients (KWin 6.8+) send PICKUP_FDS once per
            // fallback episode and poll non-blockingly for FDS_READY, while
            // older clients (KWin 6.3.6) retry PICKUP_FDS after their read
            // timeout and are drained cleanly below.
            // Without a consumer (Portal in the background) only a producer
            // that left needs noticing.
            let recheck = if slot.deposit.is_some() { 100 } else { 5000 };
            let (slot, _) = self
                .deposit_ready
                .wait_timeout(slot, std::time::Duration::from_millis(recheck))
                .map_err(|_| io::Error::other("broker slot poisoned"))?;
            drop(slot);
            drain_pending_pickups(fd)?;
        };
        let hdr = {
            let mut h = [0u8; 8];
            h[0..4].copy_from_slice(&CTRL_MSG_FDS_READY.to_ne_bytes());
            h
        };
        // SAFETY: duped fds are owned here; send_fds dups them into the peer.
        let send = sys::send_fds(fd, &hdr, &duped);
        for dup in duped {
            unsafe { libc::close(dup) };
        }
        send?;
        *last_served_gen = Some(gen);
        log::info!("anland.broker FDS_READY generation={gen} screen={sw}x{sh}");
        if let Ok(mut slot) = self.slot.lock() {
            // Drop subscribers whose consumer went away (one per restart).
            slot.attach_notify.retain(|tx| tx.send(gen).is_ok());
        }
        Ok(())
    }
}

/// Non-blockingly detects peer disconnect and absorbs duplicate `PICKUP_FDS`
/// retries sent while the broker is waiting for the next consumer deposit.
fn drain_pending_pickups(fd: &OwnedFd) -> io::Result<()> {
    loop {
        let mut pfd = libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&raw mut pfd, 1, 0) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if rc == 0 {
            return Ok(());
        }
        if (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0
            && (pfd.revents & libc::POLLIN) == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "producer closed control socket",
            ));
        }
        let mut peek = [0u8; 8];
        let n = unsafe {
            libc::recv(
                fd.as_raw_fd(),
                peek.as_mut_ptr().cast::<libc::c_void>(),
                peek.len(),
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "producer closed control socket",
            ));
        }
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::WouldBlock || err.kind() == io::ErrorKind::Interrupted {
                return Ok(());
            }
            return Err(err);
        }
        if (n as usize) < peek.len() {
            return Ok(());
        }
        let mut drained = [0u8; 8];
        sys::recv_all(fd, &mut drained)?;
    }
}

impl Clone for Broker {
    fn clone(&self) -> Self {
        Self {
            slot: self.slot.clone(),
            deposit_ready: self.deposit_ready.clone(),
            socket_path: self.socket_path.clone(),
        }
    }
}
