use std::io::{Read, Write};
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use std::sync::Weak;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::io::{AsRawFd, RawFd};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::os::unix::net::UnixStream as WakeStream;

#[cfg(windows)]
use std::net::TcpStream;
#[cfg(windows)]
use std::net::TcpStream as WakeStream;
#[cfg(windows)]
use std::os::windows::io::{AsRawSocket, RawSocket};

use super::{wait_readable, WaitHandle};

/// Cumulative slot-wake delivery counters used for real calibration captures.
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotWakeSnapshot {
    successful_writes: u64,
    drained_bytes: u64,
}

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
impl SlotWakeSnapshot {
    pub const fn successful_writes(self) -> u64 {
        self.successful_writes
    }

    pub const fn drained_bytes(self) -> u64 {
        self.drained_bytes
    }
}

struct WakeState {
    tx: WakeStream,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    successful_writes: AtomicU64,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    drained_bytes: AtomicU64,
}

impl WakeState {
    fn new(tx: WakeStream) -> Self {
        Self {
            tx,
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            successful_writes: AtomicU64::new(0),
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            drained_bytes: AtomicU64::new(0),
        }
    }
}

/// Per-slot control wake: the panel/host-play side holds [`SlotWake`] ends
/// and `wake()`s a parked slot thread (focus/draw/stop/spawn); the slot
/// thread hands the [`SlotPark`] end to [`Host::run_client`], which polls
/// its wait handle next to the client socket inside the idle park. Unix
/// uses a socketpair; Windows uses an owned nonblocking loopback TCP pair
/// with peer identity checked. The payload is an empty kick — the parker
/// re-reads shared state after waking.
#[derive(Clone)]
pub struct SlotWake {
    state: Arc<WakeState>,
}

/// The slot-thread end of the control channel. Not shared: one per parked
/// thread, polled by [`Host::run_client`].
pub struct SlotPark {
    rx: WakeStream,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    wake: Weak<WakeState>,
}

/// Create a control-wake channel pair. A [`SlotWake::wake`] writes a byte
/// that fires a readability wait on [`SlotPark`].
pub fn wake_channel() -> (SlotWake, SlotPark) {
    #[cfg(unix)]
    {
        let (tx, rx) = UnixStream::pair().expect("socketpair for slot wake");
        let _ = tx.set_nonblocking(true);
        let _ = rx.set_nonblocking(true);
        wake_pair(tx, rx)
    }
    #[cfg(windows)]
    {
        let (tx, rx) = loopback_tcp_pair().expect("loopback TCP pair for slot wake");
        wake_pair(tx, rx)
    }
}

fn wake_pair(tx: WakeStream, rx: WakeStream) -> (SlotWake, SlotPark) {
    let state = Arc::new(WakeState::new(tx));
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    let wake = Arc::downgrade(&state);
    (
        SlotWake { state },
        SlotPark {
            rx,
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            wake,
        },
    )
}

/// Owned nonblocking loopback TCP pair. The accepted peer address must
/// match the connector's local address so a stray connection cannot own
/// the park end. Both ends are nonblocking + TCP_NODELAY (Nagle off) so
/// kick latency is not delayed-ACK bound.
#[cfg(windows)]
fn loopback_tcp_pair() -> std::io::Result<(TcpStream, TcpStream)> {
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let client = TcpStream::connect(addr)?;
    let client_local = client.local_addr()?;
    let (server, peer) = listener.accept()?;
    if peer != client_local {
        return Err(std::io::Error::other(format!(
            "wake pair peer mismatch: accepted {peer}, expected {client_local}"
        )));
    }
    if server.peer_addr()? != client_local {
        return Err(std::io::Error::other("wake pair server peer_addr mismatch"));
    }
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    client.set_nonblocking(true)?;
    server.set_nonblocking(true)?;
    Ok((client, server))
}

impl SlotWake {
    /// Wake a parked slot thread: one byte on the control stream. Nonblocking
    /// and best-effort — a full wake buffer (only possible if the parker
    /// stopped draining) or a dead slot just drops the kick.
    pub fn wake(&self) {
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        if matches!((&self.state.tx).write(&[1]), Ok(1)) {
            self.state.successful_writes.fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(not(any(feature = "render-diagnostics", feature = "render-test-hooks")))]
        let _ = (&self.state.tx).write(&[1]);
    }

    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub fn snapshot(&self) -> SlotWakeSnapshot {
        SlotWakeSnapshot {
            successful_writes: self.state.successful_writes.load(Ordering::Relaxed),
            drained_bytes: self.state.drained_bytes.load(Ordering::Relaxed),
        }
    }
}

impl api::identity::Notifier for SlotWake {
    fn notify(&self, _: api::identity::Notice) {
        self.wake();
    }
}

impl SlotPark {
    /// The wake end's fd, for the slot thread's `poll(2)`.
    #[cfg(unix)]
    pub fn fd(&self) -> RawFd {
        self.rx.as_raw_fd()
    }

    /// The wake end as a Windows `SOCKET` for `WSAPoll`.
    #[cfg(windows)]
    pub fn raw_socket(&self) -> RawSocket {
        self.rx.as_raw_socket()
    }

    /// Handle used by the host idle park.
    pub(crate) fn wait_handle(&self) -> WaitHandle {
        #[cfg(unix)]
        {
            self.fd()
        }
        #[cfg(windows)]
        {
            self.raw_socket()
        }
    }

    /// Block until a wake byte is readable or `timeout` elapses.
    /// Returns true when the control end is readable (including hangup).
    /// Wraps one stack wait entry — no heap.
    pub fn wait_readable(&self, timeout: Duration) -> bool {
        wait_readable(&[self.wait_handle()], timeout)[0]
    }

    /// Drain any queued wake bytes so a burst of kicks cannot fill the
    /// control-stream buffer.
    pub fn drain(&self) {
        let mut b = [0u8; 64];
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        let mut drained = 0u64;
        while let Ok(n) = (&self.rx).read(&mut b) {
            if n == 0 {
                break;
            }
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            {
                drained = drained.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
            }
        }
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        if let Some(wake) = self.wake.upgrade() {
            wake.drained_bytes.fetch_add(drained, Ordering::Relaxed);
        }
    }
}
