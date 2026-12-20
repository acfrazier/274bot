use super::*;

impl ClientStream {
    /// Connect an unbound standalone client over plain TCP.
    pub fn connect(host: &str, port: u16) -> io::Result<ClientStream> {
        Self::connect_tcp(host, port)
    }

    /// Connect using the explicit frozen session transport.
    pub fn connect_for(transport: Transport, host: &str, port: u16) -> io::Result<ClientStream> {
        if transport.uses_tls() {
            return Self::connect_wss(host, port);
        }
        Self::connect_tcp(host, port)
    }

    /// Connect for one login handshake that must stop at `deadline`: the
    /// TCP connect, and for WSS the TLS and WebSocket setup, are bounded by
    /// it, and so is every later read and write until [`Self::set_deadline`]
    /// clears it. Name resolution is the system resolver's and cannot be
    /// interrupted, but no connect starts after the deadline. `cancel`
    /// shuts the socket from another thread from the moment it connects
    /// until the deadline is cleared.
    pub fn connect_until(
        transport: Transport,
        host: &str,
        port: u16,
        deadline: Instant,
        cancel: Option<&LoginCancel>,
    ) -> io::Result<ClientStream> {
        let socket = connect_socket_until(host, port, deadline)?;
        Self::open_handshake(transport, socket, host, port, Some(deadline), cancel)
    }

    /// Connect to `addrs`, the addresses of `host` that the caller looked
    /// up, for a handshake that `cancel` can stop from another thread at
    /// every point until [`Self::set_deadline`]`(None)` ends it. This call
    /// never calls the resolver, which cannot be interrupted. The TCP
    /// connect waits in slices of at most 10 ms and stops between them once
    /// `cancel` fired. After the connect, `cancel` shuts the socket, which
    /// ends a blocked TLS or WebSocket setup or handshake read. There is no
    /// deadline: otherwise every wait is that of [`Self::connect_for`].
    /// `host` and `port` name the server for the TLS and WebSocket setup.
    pub fn connect_cancellable(
        transport: Transport,
        host: &str,
        port: u16,
        addrs: &[SocketAddr],
        cancel: &LoginCancel,
    ) -> io::Result<ClientStream> {
        const SLICE: Duration = Duration::from_millis(10);
        let mut connect = PendingConnect::start(addrs.to_vec());
        let socket = loop {
            if cancel.is_cancelled() {
                return Err(login_cancelled());
            }
            if let Some(socket) = connect.poll(Instant::now() + SLICE)? {
                break socket;
            }
        };
        Self::open_handshake(transport, socket, host, port, None, Some(cancel))
    }

    /// Set up the stream over a connected `socket`, with `cancel` attached
    /// from before the TLS or WebSocket setup until the handshake ends.
    fn open_handshake(
        transport: Transport,
        socket: TcpStream,
        host: &str,
        port: u16,
        deadline: Option<Instant>,
        cancel: Option<&LoginCancel>,
    ) -> io::Result<ClientStream> {
        if let Some(cancel) = cancel {
            cancel.attach(&socket)?;
        }
        let opened = if transport.uses_tls() {
            crate::tls::platform_client_config().and_then(|config| {
                Self::wss_over(&config, socket, host, port, deadline, cancel.cloned())
            })
        } else {
            Self::tcp_over(socket, deadline)
        };
        match (opened, cancel) {
            (Ok(mut stream), Some(cancel)) => {
                stream.cancel = Some(cancel.clone());
                Ok(stream)
            }
            (Ok(stream), None) => Ok(stream),
            (Err(error), Some(cancel)) => {
                cancel.detach();
                Err(if cancel.is_cancelled() {
                    login_cancelled()
                } else {
                    error
                })
            }
            (Err(error), None) => Err(error),
        }
    }

    /// Let `cancel` shut this stream's socket from another thread until the
    /// deadline is cleared (a login over an adopted stream).
    pub fn attach_cancel(&mut self, cancel: &LoginCancel) -> io::Result<()> {
        match &self.inner {
            Inner::Tcp(t) => cancel.attach(&t.reader)?,
            Inner::Ws(w) => {
                let mut ws = lock(&w.ws);
                cancel.attach(ws.socket())?;
                ws.set_cancel(Some(cancel.clone()));
            }
        }
        self.cancel = Some(cancel.clone());
        Ok(())
    }

    /// Set or clear (`None`) the deadline for this stream's reads and
    /// writes. Clearing ends the handshake: it restores the plain 30 s read
    /// timeout and unblocked writes, and lets go of the [`LoginCancel`].
    pub fn set_deadline(&mut self, deadline: Option<Instant>) -> io::Result<()> {
        if deadline.is_none() {
            if let Some(cancel) = self.cancel.take() {
                cancel.detach();
                if let Inner::Ws(w) = &mut self.inner {
                    lock(&w.ws).set_cancel(None);
                }
            }
        }
        match &mut self.inner {
            Inner::Tcp(t) => {
                t.deadline = deadline;
                if deadline.is_none() {
                    t.reader.set_read_timeout(Some(READ_TIMEOUT))?;
                    t.reader.set_write_timeout(None)?;
                }
                Ok(())
            }
            Inner::Ws(w) => lock(&w.ws).set_deadline(deadline),
        }
    }

    fn connect_tcp(host: &str, port: u16) -> io::Result<ClientStream> {
        Self::tcp_over(TcpStream::connect((host, port))?, None)
    }

    fn tcp_over(socket: TcpStream, deadline: Option<Instant>) -> io::Result<ClientStream> {
        socket.set_read_timeout(Some(READ_TIMEOUT))?;
        socket.set_nodelay(true)?;
        let writer_sock = socket.try_clone()?;
        Ok(ClientStream {
            inner: Inner::Tcp(TcpInner {
                reader: socket,
                writer_sock,
                shared: Arc::new(Mutex::new(WriterState::new())),
                condvar: Arc::new(Condvar::new()),
                writer_thread: None,
                deadline,
                read_buf: VecDeque::new(),
                read_eof: false,
            }),
            bytes_in: AtomicU64::new(0),
            bytes_out: AtomicU64::new(0),
            cancel: None,
        })
    }

    fn connect_wss(host: &str, port: u16) -> io::Result<ClientStream> {
        let tcp = TcpStream::connect((host, port))?;
        let config = crate::tls::platform_client_config()?;
        Self::wss_over(&config, tcp, host, port, None, None)
    }

    pub(super) fn wss_over(
        config: &Arc<rustls::ClientConfig>,
        tcp: TcpStream,
        host: &str,
        port: u16,
        deadline: Option<Instant>,
        cancel: Option<LoginCancel>,
    ) -> io::Result<ClientStream> {
        websocket::open_wss(config, tcp, host, port, deadline, cancel)
    }

    /// Payload bytes read so far (headers excluded); wraps at `u64`.
    pub fn bytes_in(&self) -> u64 {
        self.bytes_in.load(Ordering::Relaxed)
    }

    /// Payload bytes queued for writing so far (headers excluded); wraps at
    /// `u64`.
    pub fn bytes_out(&self) -> u64 {
        self.bytes_out.load(Ordering::Relaxed)
    }

    pub(crate) fn take_exit_reason(&mut self) -> Option<StreamExitReason> {
        match &self.inner {
            Inner::Tcp(_) => None,
            Inner::Ws(w) => lock(&w.pending_exit).take(),
        }
    }

    /// The reader socket's raw fd, for `poll(2)` readability waits by the
    /// host's idle-slot scheduler. The writer thread runs on a clone of the
    /// socket, so polling this fd cannot race the writer; `close` shuts
    /// both ends down, which wakes a parked poll with EOF.
    #[cfg(unix)]
    pub fn fd(&self) -> RawFd {
        match &self.inner {
            Inner::Tcp(t) => t.reader.as_raw_fd(),
            Inner::Ws(w) => w.fd,
        }
    }

    /// Reader socket as a Windows `SOCKET` (pointer-width), for `WSAPoll`
    /// readability waits by the host's idle-slot scheduler. Same ownership
    /// notes as [`Self::fd`]: writer uses a clone; `close` wakes waiters.
    #[cfg(windows)]
    pub fn raw_socket(&self) -> RawSocket {
        match &self.inner {
            Inner::Tcp(t) => t.reader.as_raw_socket(),
            Inner::Ws(w) => w.socket,
        }
    }

    /// Read one byte: 0 after `close`, -1 at EOF, else the byte value.
    pub fn read(&mut self) -> io::Result<i32> {
        let mut b = [0u8; 1];
        match self.read_bytes_inner(&mut b)? {
            0 => Ok(0),
            n if n < 0 => Ok(-1),
            _ => Ok(b[0] as i32),
        }
    }

    /// Read into `dst`. A handshake whose [`LoginCancel`] fired reports
    /// that instead of the end of stream or error its shut socket gives.
    fn read_bytes_inner(&mut self, dst: &mut [u8]) -> io::Result<i32> {
        let cancelled = |stream: &Self| {
            stream
                .cancel
                .as_ref()
                .is_some_and(LoginCancel::is_cancelled)
        };
        if cancelled(self) {
            return Err(login_cancelled());
        }
        let result = self.read_socket(dst);
        match result {
            Ok(n) if n > 0 => Ok(n),
            _ if cancelled(self) => Err(login_cancelled()),
            other => other,
        }
    }

    fn read_tcp(
        t: &mut TcpInner,
        dst: &mut [u8],
        bytes_in: &AtomicU64,
        cancel: Option<&LoginCancel>,
    ) -> io::Result<i32> {
        if lock(&t.shared).dummy {
            return Ok(0);
        }
        if !t.read_buf.is_empty() {
            if let Some(deadline) = t.deadline {
                time_left(deadline)?;
            }
            let n = t.drain_buffered(dst);
            bytes_in.fetch_add(n as u64, Ordering::Relaxed);
            return Ok(n as i32);
        }
        if t.read_eof {
            return Ok(-1);
        }
        let deadline = t.deadline;
        let reader = &t.reader;
        let read = transport_wait(|| {
            if let Some(cancel) = cancel {
                return cancellable_read(reader, dst, deadline, cancel);
            }
            if let Some(deadline) = deadline {
                reader.set_read_timeout(Some(time_left(deadline)?))?;
            }
            (&*reader).read(dst)
        });
        match read {
            Ok(0) => Ok(-1),
            Ok(n) => {
                bytes_in.fetch_add(n as u64, Ordering::Relaxed);
                Ok(n as i32)
            }
            Err(error) => Err(timeout_at_deadline(deadline, error)),
        }
    }

    fn read_ws(w: &WsInner, dst: &mut [u8], bytes_in: &AtomicU64) -> io::Result<i32> {
        if *lock(&w.dummy) {
            return Ok(0);
        }
        let deadline = lock(&w.ws).deadline();
        if let Some(deadline) = deadline {
            time_left(deadline)?;
        }
        transport_wait(|| fill_ws_blocking(w))?;
        let mut leftover = lock(&w.leftover);
        if leftover.is_empty() {
            return Ok(-1);
        }
        let n = leftover.len().min(dst.len());
        for (i, b) in leftover.drain(..n).enumerate() {
            dst[i] = b;
        }
        bytes_in.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n as i32)
    }

    fn read_socket(&mut self, dst: &mut [u8]) -> io::Result<i32> {
        let cancel = self.cancel.as_ref();
        match &mut self.inner {
            Inner::Tcp(t) => Self::read_tcp(t, dst, &self.bytes_in, cancel),
            Inner::Ws(w) => Self::read_ws(w, dst, &self.bytes_in),
        }
    }

    /// Read exactly `len` bytes into `buf[off..off + len]`; error on EOF.
    /// After `close`, returns without touching the buffer (as Java).
    pub fn read_bytes(&mut self, buf: &mut [u8], off: usize, len: usize) -> io::Result<()> {
        if self.is_dummy() {
            return Ok(());
        }
        let dst = &mut buf[off..off + len];
        let mut filled = 0;
        while filled < dst.len() {
            let n = self.read_bytes_inner(&mut dst[filled..])?;
            if n <= 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF"));
            }
            filled += n as usize;
        }
        Ok(())
    }

    fn is_dummy(&self) -> bool {
        match &self.inner {
            Inner::Tcp(t) => lock(&t.shared).dummy,
            Inner::Ws(w) => *lock(&w.dummy),
        }
    }

    /// Bytes readable without blocking — the kernel receive-buffer count,
    /// capped at `AVAILABLE_BUF` (Java `SocketInputStream.available`
    /// estimate). `Client::tcp_in` (Task 16) relies on the exact count for its
    /// `available < psize` back-pressure check, so this is a full peek, not a
    /// 0/1 probe.
    ///
    /// For WSS this also drains binary frames already held in tungstenite/TLS
    /// buffers even when the TCP socket is quiet (`poll` would return 0).
    pub fn available(&mut self) -> io::Result<i32> {
        match &mut self.inner {
            Inner::Tcp(t) => {
                if lock(&t.shared).dummy {
                    return Ok(0);
                }
                if let Err(e) = t.drain_nonblocking() {
                    if t.read_buf.is_empty() {
                        return Err(e);
                    }
                }
                if t.read_buf.is_empty() && t.read_eof {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF"));
                }
                Ok(t.read_buf.len().min(AVAILABLE_BUF) as i32)
            }

            Inner::Ws(w) => {
                if *lock(&w.dummy) {
                    return Ok(0);
                }
                // Always attempt a non-blocking drain: leftover alone is not
                // the full picture (further frames may already sit in
                // tungstenite/TLS), and a quiet TCP fd does not mean no app
                // data remains buffered above the kernel.
                match fill_ws_nonblocking(w) {
                    Ok(()) => {}
                    Err(e) => {
                        let n = lock(&w.leftover).len();
                        if n == 0 {
                            return Err(e);
                        }
                        // Prefer already-buffered payload over losing it to a
                        // transient drain error; next call can surface the err.
                    }
                }
                let n = lock(&w.leftover).len().min(AVAILABLE_BUF);
                Ok(n as i32)
            }
        }
    }

    /// Wait until [`Self::available`] reports at least `need` bytes, a read
    /// error is pending, or `limit` passes. A quiet socket parks in `poll`
    /// (`WSAPoll` on Windows), so the caller wakes as soon as the first byte
    /// arrives. Bytes that are already buffered but short of `need` are
    /// re-checked every millisecond: a readable socket would not park.
    pub(crate) fn wait_available(&mut self, need: i32, limit: Duration) {
        let deadline = Instant::now() + limit;
        loop {
            let available = match self.available() {
                Ok(available) => available,
                Err(_) => return,
            };
            if available >= need || self.is_dummy() {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return;
            }
            if available > 0 {
                thread::sleep(remaining.min(Duration::from_millis(1)));
            } else {
                self.park_readable(remaining);
            }
        }
    }

    #[cfg(unix)]
    fn park_readable(&self, limit: Duration) {
        poll_socket(self.fd(), Readiness::Read, limit);
    }

    #[cfg(windows)]
    fn park_readable(&self, limit: Duration) {
        poll_socket(self.raw_socket(), Readiness::Read, limit);
    }

    #[cfg(not(any(unix, windows)))]
    fn park_readable(&self, limit: Duration) {
        thread::sleep(limit.min(Duration::from_millis(1)));
    }

    /// Queue `len` bytes for the writer thread (Java `write(count, data, off)`).
    /// During a TCP login handshake (a deadline is set) the bytes are written
    /// before this returns, bounded by the deadline.
    fn write_tcp_handshake(
        t: &mut TcpInner,
        buf: &[u8],
        deadline: Instant,
        cancel: Option<&LoginCancel>,
        bytes_out: &AtomicU64,
    ) -> io::Result<()> {
        let written = transport_wait(|| tcp_write_until(t, buf, deadline, cancel, bytes_out));
        match (cancel, written) {
            (Some(cancel), Err(_)) if cancel.is_cancelled() => Err(login_cancelled()),
            (_, written) => written,
        }
    }

    fn write_ws(w: &WsInner, payload: Vec<u8>, bytes_out: &AtomicU64) -> io::Result<()> {
        let len = payload.len();
        if *lock(&w.dummy) {
            return Ok(());
        }
        websocket::send_ws_payload(w, payload)?;
        bytes_out.fetch_add(len as u64, Ordering::Relaxed);
        Ok(())
    }

    pub fn write(&mut self, buf: &[u8], len: usize) -> io::Result<()> {
        let len = len.min(buf.len());
        if self.cancel.as_ref().is_some_and(LoginCancel::is_cancelled) {
            return Err(login_cancelled());
        }
        let cancel = self.cancel.as_ref();
        match &mut self.inner {
            Inner::Tcp(t) => match t.deadline {
                Some(deadline) => {
                    Self::write_tcp_handshake(t, &buf[..len], deadline, cancel, &self.bytes_out)
                }
                None => tcp_write(t, buf, len, &self.bytes_out),
            },
            Inner::Ws(w) => Self::write_ws(w, buf[..len].to_vec(), &self.bytes_out),
        }
    }

    /// Java `close`: mark dummy, shut the socket, stop the writer thread.
    pub fn close(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.detach();
        }
        match &mut self.inner {
            Inner::Tcp(t) => {
                {
                    let mut st = lock(&t.shared);
                    if st.dummy {
                        return;
                    }
                    st.dummy = true;
                    st.writer = false;
                }
                t.condvar.notify_all();
                let _ = t.reader.shutdown(Shutdown::Both);
                let _ = t.writer_sock.shutdown(Shutdown::Both);
                if let Some(handle) = t.writer_thread.take() {
                    let _ = transport_wait(|| handle.join());
                }
            }
            Inner::Ws(w) => {
                *lock(&w.dummy) = true;
                transport_wait(|| lock(&w.ws).close());
            }
        }
    }
}
