use super::*;

pub(super) fn connect_socket_until(
    host: &str,
    port: u16,
    deadline: Instant,
) -> io::Result<TcpStream> {
    let mut last = None;
    for addr in (host, port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&addr, time_left(deadline)?) {
            Ok(socket) => return Ok(socket),
            Err(error) => last = Some(timeout_at_deadline(Some(deadline), error)),
        }
    }
    Err(last.unwrap_or_else(no_addresses))
}

pub(super) fn no_addresses() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "could not resolve to any addresses",
    )
}

/// A TCP connect in flight on a non-blocking socket, tried over each
/// address in turn as `TcpStream::connect` does. Its caller waits for it in
/// slices ([`Self::poll`]), so a peer that never answers the connect cannot
/// hold the caller past its own deadline or cancel check. Without a
/// deadline of its own the connect ends as a blocking one does: connected,
/// or with the system's error for every address.
pub(crate) struct PendingConnect {
    socket: Option<socket2::Socket>,
    addrs: std::vec::IntoIter<SocketAddr>,
    last: Option<io::Error>,
}

impl PendingConnect {
    pub(crate) fn start(addrs: Vec<SocketAddr>) -> Self {
        Self {
            socket: None,
            addrs: addrs.into_iter(),
            last: None,
        }
    }

    /// Wait for the connect until `until`. `Ok(Some)` is the connected
    /// stream, in blocking mode; `Ok(None)` means the connect is still in
    /// flight at `until`; `Err` is the last address's error once every
    /// address failed.
    pub(crate) fn poll(&mut self, until: Instant) -> io::Result<Option<TcpStream>> {
        loop {
            let Some(socket) = &self.socket else {
                let addr = self
                    .addrs
                    .next()
                    .ok_or_else(|| self.last.take().unwrap_or_else(no_addresses))?;
                match begin_connect(addr) {
                    Ok(socket) => self.socket = Some(socket),
                    Err(error) => self.last = Some(error),
                }
                continue;
            };
            let left = until.saturating_duration_since(Instant::now());
            if !park_until_ready(socket, Readiness::Write, left) {
                return Ok(None);
            }
            let socket = self.socket.take().expect("checked above");
            match socket.take_error() {
                Ok(None) => {}
                Ok(Some(error)) | Err(error) => {
                    self.last = Some(error);
                    continue;
                }
            }
            socket.set_nonblocking(false)?;
            return Ok(Some(socket.into()));
        }
    }
}

fn begin_connect(addr: SocketAddr) -> io::Result<socket2::Socket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    socket.set_nonblocking(true)?;
    match socket.connect(&addr.into()) {
        Ok(()) => Ok(socket),
        Err(error) if connect_in_progress(&error) => Ok(socket),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn connect_in_progress(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::EINPROGRESS)
}

#[cfg(not(unix))]
fn connect_in_progress(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock
}

#[cfg(unix)]
fn send_nonblocking(writer: &TcpStream, src: &[u8]) -> io::Result<usize> {
    #[cfg(target_os = "linux")]
    let flags = libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL;
    #[cfg(not(target_os = "linux"))]
    let flags = libc::MSG_DONTWAIT;
    // SAFETY: `src` is a valid readable slice of `src.len()` bytes for the
    // duration of the `send` call; `MSG_DONTWAIT` performs a per-call
    // nonblocking write without altering the shared fd's `O_NONBLOCK` flag.
    let rc = unsafe { libc::send(writer.as_raw_fd(), src.as_ptr().cast(), src.len(), flags) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc as usize)
    }
}

#[cfg(windows)]
fn send_nonblocking(writer: &TcpStream, src: &[u8]) -> io::Result<usize> {
    if !park_until_ready(writer, Readiness::Write, Duration::ZERO) {
        return Err(io::Error::from(io::ErrorKind::WouldBlock));
    }
    (&*writer).write(src)
}

enum DirectWrite {
    Complete,
    Pending(usize),
    Broken,
}

fn try_write_direct(writer: &TcpStream, buf: &[u8], bytes_out: &AtomicU64) -> DirectWrite {
    let mut offset = 0usize;
    while offset < buf.len() {
        match send_nonblocking(writer, &buf[offset..]) {
            Ok(0) => return DirectWrite::Broken,
            Ok(n) => {
                offset += n;
                bytes_out.fetch_add(n as u64, Ordering::Relaxed);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return DirectWrite::Pending(offset);
            }
            Err(_) => return DirectWrite::Broken,
        }
    }
    DirectWrite::Complete
}

pub(super) fn tcp_write(
    t: &mut TcpInner,
    buf: &[u8],
    len: usize,
    bytes_out: &AtomicU64,
) -> io::Result<()> {
    let shared = t.shared.clone();
    let mut st = lock(&shared);
    if st.dummy {
        return Ok(());
    }
    if st.ioerror {
        st.ioerror = false;
        return Err(io::Error::other("Error in writer thread"));
    }
    let mut offset = 0usize;
    if st.tnum == st.tcycl {
        match try_write_direct(&t.writer_sock, &buf[..len], bytes_out) {
            DirectWrite::Complete => return Ok(()),
            DirectWrite::Broken => {
                st.ioerror = true;
                return Ok(());
            }
            DirectWrite::Pending(written) => offset = written,
        }
    }
    queue_writer_bytes(t, &mut st, &buf[offset..len], bytes_out)
}

fn queue_writer_bytes(
    t: &mut TcpInner,
    st: &mut WriterState,
    rest: &[u8],
    bytes_out: &AtomicU64,
) -> io::Result<()> {
    let mut queued = 0u64;
    for &b in rest {
        let tnum = st.tnum;
        st.buffer_mut()[tnum] = b;
        st.tnum = (st.tnum + 1) % BUF_SIZE;
        queued += 1;
        if st.tnum == (st.tcycl + BUF_SIZE - 100) % BUF_SIZE {
            bytes_out.fetch_add(queued, Ordering::Relaxed);
            return Err(io::Error::other("buffer overflow"));
        }
    }
    bytes_out.fetch_add(queued, Ordering::Relaxed);
    if !st.writer {
        let sock = t.writer_sock.try_clone()?;
        let shared = t.shared.clone();
        let condvar = t.condvar.clone();
        st.writer = true;
        t.writer_thread = Some(thread::spawn(move || writer_loop(shared, condvar, sock)));
    }
    t.condvar.notify_one();
    Ok(())
}

/// A login handshake write: the bytes go to the socket before this returns,
/// on the caller's thread, with each socket write armed with the time left
/// before `deadline`. A peer that stops reading therefore cannot hold the
/// handshake past it. Game bytes the writer thread still holds (an adopted
/// stream) are sent first, so the order on the wire is kept. With a
/// `cancel`, each socket write first waits for the socket ([`wait_ready`]).
pub(super) fn tcp_write_until(
    t: &mut TcpInner,
    buf: &[u8],
    deadline: Instant,
    cancel: Option<&LoginCancel>,
    bytes_out: &AtomicU64,
) -> io::Result<()> {
    loop {
        if cancel.is_some_and(LoginCancel::is_cancelled) {
            return Err(login_cancelled());
        }
        {
            let mut st = lock(&t.shared);
            if st.dummy {
                return Ok(());
            }
            if st.ioerror {
                st.ioerror = false;
                return Err(io::Error::other("Error in writer thread"));
            }
            if st.tnum == st.tcycl {
                break;
            }
        }
        time_left(deadline)?;
        thread::sleep(Duration::from_millis(1));
    }
    let mut rest = buf;
    while !rest.is_empty() {
        if let Some(cancel) = cancel {
            let end = WaitEnd::write(Some(deadline));
            wait_ready(&t.reader, Readiness::Write, end, cancel, poll_ready)?;
        }
        t.reader.set_write_timeout(Some(time_left(deadline)?))?;
        match (&t.reader).write(rest) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                rest = &rest[n..];
                bytes_out.fetch_add(n as u64, Ordering::Relaxed);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            // A send timeout that fired a little early: go on with the time left.
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {}
            Err(error) => return Err(timeout_at_deadline(Some(deadline), error)),
        }
    }
    Ok(())
}

pub(super) fn writer_loop(
    shared: Arc<Mutex<WriterState>>,
    condvar: Arc<Condvar>,
    mut sock: TcpStream,
) {
    loop {
        let (tcycl, var3) = {
            let mut st = lock(&shared);
            while st.tnum == st.tcycl && st.writer {
                st = condvar.wait(st).expect("client stream lock poisoned");
            }
            if !st.writer {
                return;
            }
            let tcycl = st.tcycl;
            let var3 = if st.tnum >= tcycl {
                st.tnum - tcycl
            } else {
                BUF_SIZE - tcycl
            };
            (tcycl, var3)
        };
        if var3 == 0 {
            continue;
        }
        let mut chunk = vec![0u8; var3];
        {
            let st = lock(&shared);
            if let Some(ring) = st.buf.as_deref() {
                let mut idx = tcycl;
                for b in chunk.iter_mut() {
                    *b = ring[idx];
                    idx = (idx + 1) % BUF_SIZE;
                }
            }
        }
        let wr = sock.write_all(&chunk);
        let mut st = lock(&shared);
        st.tcycl = (st.tcycl + var3) % BUF_SIZE;
        if wr.is_err() {
            st.ioerror = true;
        }
        if st.tnum == st.tcycl && sock.flush().is_err() {
            st.ioerror = true;
        }
    }
}

/// Park until `socket` is ready for `ready` (or reports an error or
/// hang-up) or `limit` passes, rounded up to whole milliseconds. True when
/// it became ready. It has no cancel: compare [`wait_ready`].
#[cfg(unix)]
pub(crate) fn park_until_ready(socket: &impl AsRawFd, ready: Readiness, limit: Duration) -> bool {
    poll_socket(socket.as_raw_fd(), ready, limit)
}

#[cfg(windows)]
pub(crate) fn park_until_ready(
    socket: &impl AsRawSocket,
    ready: Readiness,
    limit: Duration,
) -> bool {
    poll_socket(socket.as_raw_socket(), ready, limit)
}

/// [`park_until_ready`] on a raw fd.
#[cfg(unix)]
pub(super) fn poll_socket(fd: RawFd, ready: Readiness, limit: Duration) -> bool {
    let events = match ready {
        Readiness::Read => libc::POLLIN,
        Readiness::Write => libc::POLLOUT,
    };
    let mut fds = [libc::pollfd {
        fd,
        events,
        revents: 0,
    }];
    let timeout = limit.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
    // SAFETY: `fds` is a live one-element array for the whole call and its
    // length is passed as 1; poll only writes `revents` inside it.
    let rc = unsafe { libc::poll(fds.as_mut_ptr(), 1, timeout) };
    rc > 0
}

/// [`park_until_ready`] on a raw `SOCKET`.
#[cfg(windows)]
pub(super) fn poll_socket(socket: RawSocket, ready: Readiness, limit: Duration) -> bool {
    use windows_sys::Win32::Networking::WinSock::{WSAPoll, POLLIN, POLLOUT, SOCKET, WSAPOLLFD};
    let events = match ready {
        Readiness::Read => POLLIN,
        Readiness::Write => POLLOUT,
    };
    let mut fds = [WSAPOLLFD {
        fd: socket as SOCKET,
        events,
        revents: 0,
    }];
    let timeout = limit.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
    // SAFETY: `fds` is a live one-element array for the whole call and its
    // length is passed as 1; WSAPoll only writes `revents` inside it.
    let rc = unsafe { WSAPoll(fds.as_mut_ptr(), 1, timeout) };
    rc > 0
}

/// Plain loopback WebSocket connector for host transport regressions. This
/// cannot bypass TLS trust in product builds.
#[cfg(test)]
pub fn connect_ws_plain(host: &str, port: u16) -> io::Result<ClientStream> {
    use tungstenite::client::IntoClientRequest;
    let tcp = TcpStream::connect((host, port))?;
    tcp.set_read_timeout(Some(READ_TIMEOUT))?;
    tcp.set_nodelay(true)?;
    #[cfg(unix)]
    let fd = tcp.as_raw_fd();
    #[cfg(windows)]
    let socket = tcp.as_raw_socket();
    let req = format!("ws://{host}:{port}/")
        .into_client_request()
        .map_err(io_other)?;
    let tcp = DeadlineSocket::new(tcp, None, None);
    let (ws, _) = tungstenite::client::client(req, tcp).map_err(io_other)?;
    Ok(ClientStream {
        inner: Inner::Ws(Box::new(WsInner {
            ws: Mutex::new(WsConn::Plain(Box::new(ws))),
            leftover: Mutex::new(VecDeque::new()),
            dummy: Mutex::new(false),
            pending_exit: Mutex::new(None),
            #[cfg(unix)]
            fd,
            #[cfg(windows)]
            socket,
        })),
        bytes_in: AtomicU64::new(0),
        bytes_out: AtomicU64::new(0),
        cancel: None,
    })
}
