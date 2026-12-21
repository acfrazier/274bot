//! Game stream: Java TCP locally, WSS (`binary` subprotocol) on Prod.
//!
//! Local reads are blocking on the calling thread with a 30 s soTimeout;
//! writes go through a 5000-byte ring buffer drained by a dedicated writer
//! thread, as in Java. Prod wraps the same byte stream in a WebSocket. A peer
//! Close or TLS/WebSocket protocol failure is an IOException-equivalent
//! transport loss: an in-game standalone client enters `lostCon` immediately,
//! while a close during login reports the ordinary connection error. After
//! local `close` (`dummy`), reads report 0 / EOF and writes are no-ops.
//!
//! A login handshake can carry a deadline ([`ClientStream::connect_until`],
//! [`ClientStream::set_deadline`]): the connect, the TLS and WebSocket setup
//! and every read and write stop at it with `TimedOut`, however much
//! WebSocket control traffic keeps arriving and whatever data is already
//! buffered. While the deadline is set, TCP writes go straight to the socket
//! on the caller's thread, each armed with the time left, not through the
//! writer thread. A [`LoginCancel`] lets another thread shut the handshake's
//! socket, so a peer sees it close at once. While a cancel is attached, each
//! handshake read or write first waits for its socket with `poll`
//! (`WSAPoll` on Windows), in steps of at most 100 ms, and checks the cancel
//! between the steps. No socket timeout shorter than the deadline is set.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::io::{AsRawFd, RawFd};
#[cfg(windows)]
use std::os::windows::io::{AsRawSocket, RawSocket};

use crate::tls::TlsStream;

use crate::Transport;

mod api;
mod connection;
mod websocket;

#[cfg(test)]
pub(crate) use connection::connect_ws_plain;
use connection::{connect_socket_until, poll_socket, tcp_write, tcp_write_until};
pub(crate) use connection::{park_until_ready, PendingConnect};
#[cfg(test)]
use tungstenite::Message;
#[cfg(test)]
use websocket::WriteOnceWouldBlock;
#[cfg(test)]
use websocket::WsConn;
use websocket::{fill_ws_blocking, fill_ws_nonblocking, WsInner};

const BUF_SIZE: usize = 5000;
/// Socket read timeout: the original client's `setSoTimeout(30000)`
/// (`jagex2/io/ClientStream.java:47`).
pub const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum interval between checks for cancellation during handshake I/O.
const LOGIN_CANCEL_POLL: Duration = Duration::from_millis(100);
/// `available()` peek buffer; larger than any 274 `psize` (variable-size
/// packets read their length via `g2` and never exceed a few KiB).
const AVAILABLE_BUF: usize = 8192;

/// Lock one of the stream's mutexes. Only a thread that panicked while it
/// held the lock poisons it; the state behind the lock is then unknown, so
/// that panic carries on here.
#[track_caller]
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("client stream lock poisoned")
}

/// Transport-level session exit captured before `io::Error` erases protocol
/// details. The client takes this once when it classifies a disconnected
/// session for its embedding host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StreamExitReason {
    WebSocketClose { code: Option<u16>, reason: String },
    Tls(String),
    WebSocket(String),
}

struct WriterState {
    buf: Option<Box<[u8; BUF_SIZE]>>,
    tcycl: usize,
    tnum: usize,
    writer: bool,
    ioerror: bool,
    dummy: bool,
}

impl WriterState {
    fn new() -> Self {
        WriterState {
            buf: None,
            tcycl: 0,
            tnum: 0,
            writer: false,
            ioerror: false,
            dummy: false,
        }
    }

    fn buffer_mut(&mut self) -> &mut [u8; BUF_SIZE] {
        self.buf.get_or_insert_with(|| Box::new([0; BUF_SIZE]))
    }
}

struct TcpInner {
    reader: TcpStream,
    writer_sock: TcpStream,
    shared: Arc<Mutex<WriterState>>,
    condvar: Arc<Condvar>,
    writer_thread: Option<JoinHandle<()>>,
    /// Login handshake deadline. While it is set, reads and writes run on
    /// the caller's thread, each socket call armed with the time left
    /// ([`tcp_write_until`]).
    deadline: Option<Instant>,
    /// Read buffer filled by nonblocking `available()` drains so steady-state
    /// TCP polling avoids toggling `set_nonblocking` twice and re-reading via
    /// `peek` on every packet attempt.
    read_buf: VecDeque<u8>,
    read_eof: bool,
}

#[cfg(unix)]
fn recv_nonblocking(reader: &TcpStream, dst: &mut [u8]) -> io::Result<usize> {
    // SAFETY: `dst` is a valid writable buffer of `dst.len()` bytes for the
    // duration of the `recv` call; `MSG_DONTWAIT` performs a per-call
    // nonblocking read without altering the shared fd's `O_NONBLOCK` flag.
    let rc = unsafe {
        libc::recv(
            reader.as_raw_fd(),
            dst.as_mut_ptr().cast(),
            dst.len(),
            libc::MSG_DONTWAIT,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc as usize)
    }
}

#[cfg(windows)]
fn recv_nonblocking(reader: &TcpStream, dst: &mut [u8]) -> io::Result<usize> {
    if !park_until_ready(reader, Readiness::Read, Duration::ZERO) {
        return Err(io::Error::from(io::ErrorKind::WouldBlock));
    }
    (&*reader).read(dst)
}

impl TcpInner {
    fn drain_nonblocking(&mut self) -> io::Result<()> {
        if self.read_eof || self.read_buf.len() >= AVAILABLE_BUF {
            return Ok(());
        }
        let mut scratch = [0u8; AVAILABLE_BUF];
        while self.read_buf.len() < AVAILABLE_BUF {
            let cap = (AVAILABLE_BUF - self.read_buf.len()).min(scratch.len());
            match recv_nonblocking(&self.reader, &mut scratch[..cap]) {
                Ok(0) => {
                    self.read_eof = true;
                    break;
                }
                Ok(n) => {
                    self.read_buf.extend(&scratch[..n]);
                    if n < cap {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn drain_buffered(&mut self, dst: &mut [u8]) -> usize {
        let n = self.read_buf.len().min(dst.len());
        if n == 0 {
            return 0;
        }
        let (head, tail) = self.read_buf.as_slices();
        let first = head.len().min(n);
        dst[..first].copy_from_slice(&head[..first]);
        if first < n {
            dst[first..n].copy_from_slice(&tail[..n - first]);
        }
        self.read_buf.drain(..n);
        n
    }
}

/// Error for socket I/O attempted at or after a login deadline.
fn deadline_passed() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "login handshake deadline passed")
}

/// Socket timeout for the next call before `deadline`, never above one
/// read timeout; an error once the deadline has passed.
fn time_left(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(deadline_passed());
    }
    Ok(left.min(READ_TIMEOUT))
}

/// How the embedding host runs a socket call that can block its thread;
/// see [`set_transport_wait_hook`].
static TRANSPORT_WAIT: OnceLock<fn(&mut dyn FnMut())> = OnceLock::new();

/// Run every socket call that can block the calling thread for a long time
/// (a send waiting for the peer to take the bytes, a read waiting for them
/// to arrive, a close) through `hook`, which calls its argument once. A
/// host uses it to tell time its thread waited on the network from time
/// the OS kept it off the CPU. Set once per process; later calls do
/// nothing.
pub fn set_transport_wait_hook(hook: fn(&mut dyn FnMut())) {
    let _ = TRANSPORT_WAIT.set(hook);
}

/// `wait`, run through the [`set_transport_wait_hook`] hook if there is one.
fn transport_wait<R>(wait: impl FnOnce() -> R) -> R {
    let Some(hook) = TRANSPORT_WAIT.get() else {
        return wait();
    };
    let mut wait = Some(wait);
    let mut out = None;
    hook(&mut || {
        if let Some(wait) = wait.take() {
            out = Some(wait());
        }
    });
    match (out, wait) {
        (Some(out), _) => out,
        // The hook didn't call it: the call still has to happen.
        (None, Some(wait)) => wait(),
        (None, None) => unreachable!("the wait ran, so it returned"),
    }
}

/// A socket timeout that fired at the deadline reports the deadline
/// (Linux reports an expired `SO_RCVTIMEO` as `WouldBlock`).
fn timeout_at_deadline(deadline: Option<Instant>, error: io::Error) -> io::Error {
    let timed_out = matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    );
    match deadline {
        Some(deadline) if timed_out && Instant::now() >= deadline => deadline_passed(),
        _ => error,
    }
}

/// A TLS or WebSocket setup step that failed once the deadline had passed
/// failed because of it (the libraries flatten the socket error to text).
fn setup_error(deadline: Option<Instant>, error: io::Error) -> io::Error {
    match deadline {
        Some(deadline) if Instant::now() >= deadline => deadline_passed(),
        _ => error,
    }
}

/// Error for handshake I/O after its [`LoginCancel`] fired.
fn login_cancelled() -> io::Error {
    io::Error::new(
        io::ErrorKind::ConnectionAborted,
        "login cancelled by its host",
    )
}

/// Error for a cancellable handshake read that got no data for one whole
/// [`READ_TIMEOUT`] (Java's `SocketTimeoutException: Read timed out`).
fn read_timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "Read timed out")
}

/// The socket state that a handshake read or write waits for. The cold-fill
/// HTTP fetch also parks on it ([`park_until_ready`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Readiness {
    Read,
    Write,
}

/// The shortest socket read timeout that a cancellable read arms. A
/// budget with less time left fails as timed out, and the read does not run.
const MIN_READ_TIMEOUT: Duration = Duration::from_millis(1);

/// The end of the time that one cancellable read or write can use, and the
/// error at that end.
#[derive(Debug, Clone, Copy)]
struct WaitEnd {
    at: Instant,
    error: fn() -> io::Error,
}

impl WaitEnd {
    /// The budget of one read, for its readiness wait and the read together:
    /// [`READ_TIMEOUT`] from now (Java's `SO_TIMEOUT`, "Read timed out"), or
    /// the deadline if it comes first.
    fn read(deadline: Option<Instant>) -> Self {
        let timeout = Instant::now() + READ_TIMEOUT;
        match deadline {
            Some(deadline) if deadline <= timeout => WaitEnd {
                at: deadline,
                error: deadline_passed,
            },
            _ => WaitEnd {
                at: timeout,
                error: read_timed_out,
            },
        }
    }

    /// A write has only the deadline: Java sets no write timeout.
    fn write(deadline: Option<Instant>) -> Option<Self> {
        deadline.map(|at| WaitEnd {
            at,
            error: deadline_passed,
        })
    }

    fn left(self) -> Duration {
        self.at.saturating_duration_since(Instant::now())
    }
}

/// Wait until `poll` reports `socket` ready for `readiness`, in steps of at
/// most [`LOGIN_CANCEL_POLL`], and check `cancel` before and after each
/// step. The wait stops with the error of `end` at its time.
///
/// Readiness is not a promise that the next call does not block: a read
/// can block after a spurious readiness report. A cancellable read
/// therefore arms the time left in its budget ([`read_within`]). After a
/// write wait, the socket can take at least some bytes, but the write
/// blocks while the rest does not fit in the send buffer. That write has
/// the time left to the deadline, or no timeout without a deadline. While
/// it blocks, only the `shutdown` of [`LoginCancel::cancel`] can end it.
/// Linux wakes a blocked send on `shutdown`. No test shows that Windows
/// does, so a cancel has no time bound for a write that already blocks.
/// Handshake writes are small (login packets and TLS records), so this
/// case is not expected.
fn wait_ready(
    socket: &TcpStream,
    readiness: Readiness,
    end: Option<WaitEnd>,
    cancel: &LoginCancel,
    mut poll: impl FnMut(&TcpStream, Readiness, Duration) -> io::Result<bool>,
) -> io::Result<()> {
    loop {
        if cancel.is_cancelled() {
            return Err(login_cancelled());
        }
        let mut step = LOGIN_CANCEL_POLL;
        if let Some(end) = end {
            let left = end.left();
            if left.is_zero() {
                return Err((end.error)());
            }
            step = step.min(left);
        }
        if poll(socket, readiness, step)? {
            if cancel.is_cancelled() {
                return Err(login_cancelled());
            }
            return Ok(());
        }
    }
}

/// One cancellable read of `socket`, within one budget ([`WaitEnd::read`]).
fn cancellable_read(
    socket: &TcpStream,
    buf: &mut [u8],
    deadline: Option<Instant>,
    cancel: &LoginCancel,
) -> io::Result<usize> {
    read_within(socket, buf, WaitEnd::read(deadline), cancel, poll_ready)
}

/// Wait for normal data ([`wait_ready`]), then read, and stop both at
/// `end`. The read arms the socket read timeout with the time left to
/// `end`, never a short poll timeout. After a false readiness report, the
/// read blocks at most until `end`, and its timeout gives the error of
/// `end`. The connection then ends, as after Java's `SO_TIMEOUT`. A
/// budget with less than [`MIN_READ_TIMEOUT`] left fails without a read.
/// The socket keeps that read timeout until the next read arms its own,
/// or until [`ClientStream::set_deadline`] (`None`) restores 30 s and
/// releases the cancel.
fn read_within(
    socket: &TcpStream,
    buf: &mut [u8],
    end: WaitEnd,
    cancel: &LoginCancel,
    poll: impl FnMut(&TcpStream, Readiness, Duration) -> io::Result<bool>,
) -> io::Result<usize> {
    wait_ready(socket, Readiness::Read, Some(end), cancel, poll)?;
    let left = end.left();
    if left < MIN_READ_TIMEOUT {
        return Err((end.error)());
    }
    socket.set_read_timeout(Some(left))?;
    let mut socket = socket;
    match socket.read(buf) {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            Err((end.error)())
        }
        read => read,
    }
}

/// `wait` in whole milliseconds for `poll` or `WSAPoll`, rounded up: a wait
/// shorter than 1 ms must not become a zero-time poll that spins.
fn poll_millis(wait: Duration) -> i32 {
    i32::try_from(wait.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX)
}

/// Wait at most `wait` for `socket` to become ready for `readiness`.
/// `true`: the socket has normal data to read, or it can take bytes, or it
/// has an error or a hang-up that the next read or write reports. `false`:
/// the wait ended first. A read asks for normal data only (`POLLIN`, which
/// POSIX defines without priority data).
#[cfg(unix)]
fn poll_ready(socket: &TcpStream, readiness: Readiness, wait: Duration) -> io::Result<bool> {
    let events = match readiness {
        Readiness::Read => libc::POLLIN,
        Readiness::Write => libc::POLLOUT,
    };
    let mut fds = [libc::pollfd {
        fd: socket.as_raw_fd(),
        events,
        revents: 0,
    }];
    // SAFETY: `fds` is a live, writable array of exactly one `pollfd`, and
    // the call gives its length as `nfds`, so `poll` reads and writes only
    // inside it. `poll` keeps no pointer after it returns. The descriptor
    // belongs to `socket`, which this function borrows for the whole call,
    // so nothing closes the descriptor or reuses its number during the wait
    // (`LoginCancel` holds a separate clone, and it only shuts it).
    let rc = unsafe {
        libc::poll(
            fds.as_mut_ptr(),
            fds.len() as libc::nfds_t,
            poll_millis(wait),
        )
    };
    if rc < 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(error);
    }
    let accepted = events | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL;
    Ok(rc > 0 && fds[0].revents & accepted != 0)
}

/// Wait at most `wait` for `socket` to become ready for `readiness`.
/// `true`: the socket has normal data to read, or it can take bytes, or it
/// has an error or a hang-up that the next read or write reports. `false`:
/// the wait ended first. A read asks for `POLLRDNORM` only. Winsock's
/// `POLLIN` also includes `POLLRDBAND` (out-of-band data), which an
/// ordinary `recv` does not read.
#[cfg(windows)]
fn poll_ready(socket: &TcpStream, readiness: Readiness, wait: Duration) -> io::Result<bool> {
    use windows_sys::Win32::Networking::WinSock::{
        WSAPoll, POLLERR, POLLHUP, POLLNVAL, POLLRDNORM, POLLWRNORM, SOCKET, SOCKET_ERROR,
        WSAPOLLFD,
    };
    let events = match readiness {
        Readiness::Read => POLLRDNORM,
        Readiness::Write => POLLWRNORM,
    };
    let mut fds = [WSAPOLLFD {
        fd: socket.as_raw_socket() as SOCKET,
        events,
        revents: 0,
    }];
    // SAFETY: `fds` is a live, writable array of exactly one `WSAPOLLFD`,
    // and the call gives its length as `fds`, so `WSAPoll` reads and writes
    // only inside it. `WSAPoll` keeps no pointer after it returns. The
    // handle belongs to `socket`, which this function borrows for the whole
    // call, so nothing closes the handle or reuses its value during the wait
    // (`LoginCancel` holds a separate clone, and it only shuts it).
    let rc = unsafe { WSAPoll(fds.as_mut_ptr(), fds.len() as u32, poll_millis(wait)) };
    if rc == SOCKET_ERROR {
        // Winsock keeps its last error in the thread's last-error value.
        return Err(io::Error::last_os_error());
    }
    let accepted = events | POLLHUP | POLLERR | POLLNVAL;
    Ok(rc > 0 && fds[0].revents & accepted != 0)
}

/// Stops one login handshake's transport from another thread. An embedding
/// host that admits one handshake at a time cancels an attempt whose turn
/// ran out, so a hung attempt cannot keep a connection to the server open
/// once the next login starts. The stream holds the handle only during its
/// handshake: a session that completed its login is never touched. The
/// bot-host cold-fill OnDemand worker uses it the same way for its update
/// server handshake ([`ClientStream::connect_cancellable`]).
#[derive(Debug, Clone, Default)]
pub struct LoginCancel(Arc<Mutex<CancelState>>);

#[derive(Debug, Default)]
struct CancelState {
    cancelled: bool,
    /// A second handle on the handshake's socket, while the handshake runs.
    socket: Option<TcpStream>,
}

impl LoginCancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Shut the handshake's socket in both directions now: the server reads
    /// end of stream. A socket the handshake connects later is shut as it
    /// connects. The handshake's I/O then fails with "login cancelled by
    /// its host". A cancellable read or write waits for its socket in steps
    /// of at most 100 ms and checks the cancellation flag between the
    /// steps. A read or write that already blocks after its wait returns
    /// when the shutdown wakes it (Linux), or else when its socket timeout
    /// ends: the read budget, or the deadline. A write without a deadline
    /// has no timeout. No test shows that Windows wakes a blocked call on
    /// `shutdown` (see [`wait_ready`]).
    pub fn cancel(&self) {
        let mut state = self.state();
        state.cancelled = true;
        if let Some(socket) = state.socket.take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.state().cancelled
    }

    fn state(&self) -> std::sync::MutexGuard<'_, CancelState> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Hold a handle on `socket` until [`Self::detach`]; an already
    /// cancelled handshake shuts it and fails.
    fn attach(&self, socket: &TcpStream) -> io::Result<()> {
        let mut state = self.state();
        if state.cancelled {
            let _ = socket.shutdown(Shutdown::Both);
            return Err(login_cancelled());
        }
        state.socket = Some(socket.try_clone()?);
        Ok(())
    }

    /// The handshake is over: a later cancel must not touch its socket.
    fn detach(&self) {
        self.state().socket = None;
    }
}

/// The TCP socket under a WebSocket. With a deadline, each read and write
/// is armed with the time left, so no single call, and no run of
/// WebSocket control frames, outlasts it. With a [`LoginCancel`], each
/// read is a [`cancellable_read`], and each write first waits for the
/// socket ([`wait_ready`]).
#[derive(Debug)]
struct DeadlineSocket {
    sock: TcpStream,
    deadline: Option<Instant>,
    cancel: Option<LoginCancel>,
    /// The socket is in non-blocking mode (a WebSocket drain for
    /// `available`). A call then reports `WouldBlock` at once: it does not
    /// wait for the socket.
    nonblocking: bool,
}

impl DeadlineSocket {
    fn new(sock: TcpStream, deadline: Option<Instant>, cancel: Option<LoginCancel>) -> Self {
        DeadlineSocket {
            sock,
            deadline,
            cancel,
            nonblocking: false,
        }
    }

    fn set_deadline(&mut self, deadline: Option<Instant>) -> io::Result<()> {
        self.deadline = deadline;
        if deadline.is_none() {
            self.sock.set_read_timeout(Some(READ_TIMEOUT))?;
            self.sock.set_write_timeout(None)?;
        }
        Ok(())
    }

    fn set_cancel(&mut self, cancel: Option<LoginCancel>) {
        self.cancel = cancel;
    }

    fn set_nonblocking(&mut self, nonblocking: bool) -> io::Result<()> {
        self.sock.set_nonblocking(nonblocking)?;
        self.nonblocking = nonblocking;
        Ok(())
    }

    /// The [`LoginCancel`] that the next blocking call waits on. In
    /// non-blocking mode, a call does not wait: it fails only if the cancel
    /// fired.
    fn waiting_cancel(&self) -> io::Result<Option<&LoginCancel>> {
        let Some(cancel) = &self.cancel else {
            return Ok(None);
        };
        if !self.nonblocking {
            return Ok(Some(cancel));
        }
        if cancel.is_cancelled() {
            return Err(login_cancelled());
        }
        Ok(None)
    }
}

impl Read for DeadlineSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(cancel) = self.waiting_cancel()? {
            return cancellable_read(&self.sock, buf, self.deadline, cancel);
        }
        if let Some(deadline) = self.deadline {
            self.sock.set_read_timeout(Some(time_left(deadline)?))?;
        }
        self.sock
            .read(buf)
            .map_err(|error| timeout_at_deadline(self.deadline, error))
    }
}

impl Write for DeadlineSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(cancel) = self.waiting_cancel()? {
            let end = WaitEnd::write(self.deadline);
            wait_ready(&self.sock, Readiness::Write, end, cancel, poll_ready)?;
        }
        if let Some(deadline) = self.deadline {
            self.sock.set_write_timeout(Some(time_left(deadline)?))?;
        }
        self.sock
            .write(buf)
            .map_err(|error| timeout_at_deadline(self.deadline, error))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sock.flush()
    }
}

enum Inner {
    Tcp(TcpInner),
    Ws(Box<WsInner>),
}

pub struct ClientStream {
    inner: Inner,
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
    /// The handshake's [`LoginCancel`], until the handshake ends.
    cancel: Option<LoginCancel>,
}

fn io_other(err: impl std::fmt::Display) -> io::Error {
    io::Error::other(err.to_string())
}

#[cfg(test)]
impl ClientStream {
    pub(super) fn fail_next_tcp_write_for_test(&mut self) {
        let Inner::Tcp(t) = &self.inner else {
            panic!("TCP writer failure requires a TCP stream");
        };
        lock(&t.shared).ioerror = true;
    }
}

#[cfg(test)]
#[path = "client_stream/tests.rs"]
mod tests;
