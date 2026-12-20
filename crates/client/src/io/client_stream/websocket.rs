use super::*;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use tungstenite::protocol::WebSocket;
use tungstenite::Message;

#[cfg(test)]
pub(super) struct WriteOnceWouldBlock {
    pub(super) socket: TcpStream,
    pub(super) block_next_write: Arc<AtomicBool>,
    pub(super) blocked_writes: Arc<AtomicU64>,
}

#[cfg(test)]
impl Read for WriteOnceWouldBlock {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.socket.read(buf)
    }
}

#[cfg(test)]
impl Write for WriteOnceWouldBlock {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.block_next_write.swap(false, Ordering::Relaxed) {
            self.blocked_writes.fetch_add(1, Ordering::Relaxed);
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.socket.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

/// Underlying WS transport. Production is TLS; plain TCP is test-only loopback
/// so regressions do not need a production TLS trust bypass. Each variant
/// boxes its WebSocket, one allocation per connection: Windows' TLS stream
/// is far larger than the plain one.
pub(super) enum WsConn {
    Tls(Box<WebSocket<TlsStream<DeadlineSocket>>>),
    #[cfg(test)]
    BlockedWriter(Box<WebSocket<WriteOnceWouldBlock>>),
    /// Loopback plain WS used by unit tests only (no TLS trust bypass).
    #[cfg(test)]
    Plain(Box<WebSocket<DeadlineSocket>>),
}

/// A failed WebSocket call. The socket's own error stays unboxed: the
/// `WouldBlock` that ends every non-blocking drain ([`fill_ws_nonblocking`])
/// must not allocate. Any other tungstenite error ends the session
/// ([`map_ws_err`], [`record_ws_close`]), so boxing it (tungstenite's error
/// can carry a whole HTTP response) allocates only as a connection ends.
pub(super) enum WsError {
    Io(io::Error),
    Ended(Box<tungstenite::Error>),
}

impl From<tungstenite::Error> for WsError {
    fn from(error: tungstenite::Error) -> Self {
        match error {
            tungstenite::Error::Io(error) => WsError::Io(error),
            error => WsError::Ended(Box::new(error)),
        }
    }
}

impl WsError {
    fn would_block(&self) -> bool {
        matches!(self, WsError::Io(error) if error.kind() == io::ErrorKind::WouldBlock)
    }

    /// The peer closed the connection, or it was closed already.
    fn closed(&self) -> bool {
        matches!(
            self,
            WsError::Ended(error) if matches!(
                **error,
                tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed
            )
        )
    }
}

impl WsConn {
    pub(super) fn read_message(&mut self) -> Result<Message, WsError> {
        let read = match self {
            WsConn::Tls(ws) => ws.read(),
            #[cfg(test)]
            WsConn::Plain(ws) => ws.read(),
            #[cfg(test)]
            WsConn::BlockedWriter(ws) => ws.read(),
        };
        read.map_err(WsError::from)
    }

    pub(super) fn send_message(&mut self, msg: Message) -> Result<(), WsError> {
        let sent = match self {
            WsConn::Tls(ws) => ws.send(msg),
            #[cfg(test)]
            WsConn::Plain(ws) => ws.send(msg),
            #[cfg(test)]
            WsConn::BlockedWriter(ws) => ws.send(msg),
        };
        sent.map_err(WsError::from)
    }

    pub(super) fn flush(&mut self) -> Result<(), WsError> {
        let flushed = match self {
            WsConn::Tls(ws) => ws.flush(),
            #[cfg(test)]
            WsConn::Plain(ws) => ws.flush(),
            #[cfg(test)]
            WsConn::BlockedWriter(ws) => ws.flush(),
        };
        flushed.map_err(WsError::from)
    }

    /// Start the WebSocket close handshake. The stream is done either way,
    /// so a failure here has no one to report to.
    pub(super) fn close(&mut self) {
        let _ = match self {
            WsConn::Tls(ws) => ws.close(None),
            #[cfg(test)]
            WsConn::Plain(ws) => ws.close(None),
            #[cfg(test)]
            WsConn::BlockedWriter(ws) => ws.close(None),
        };
    }

    pub(super) fn set_nonblocking(&mut self, nonblocking: bool) -> io::Result<()> {
        match self {
            WsConn::Tls(ws) => ws.get_mut().get_mut().set_nonblocking(nonblocking),
            #[cfg(test)]
            WsConn::Plain(ws) => ws.get_mut().set_nonblocking(nonblocking),
            #[cfg(test)]
            WsConn::BlockedWriter(ws) => ws.get_ref().socket.set_nonblocking(nonblocking),
        }
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        match self {
            WsConn::Tls(ws) => ws.get_ref().get_ref().deadline,
            #[cfg(test)]
            WsConn::Plain(ws) => ws.get_ref().deadline,
            #[cfg(test)]
            WsConn::BlockedWriter(_) => None,
        }
    }

    /// The TCP socket under the WebSocket.
    pub(super) fn socket(&self) -> &TcpStream {
        match self {
            WsConn::Tls(ws) => &ws.get_ref().get_ref().sock,
            #[cfg(test)]
            WsConn::Plain(ws) => &ws.get_ref().sock,
            #[cfg(test)]
            WsConn::BlockedWriter(ws) => &ws.get_ref().socket,
        }
    }

    pub(super) fn set_deadline(&mut self, deadline: Option<Instant>) -> io::Result<()> {
        match self {
            WsConn::Tls(ws) => ws.get_mut().get_mut().set_deadline(deadline),
            #[cfg(test)]
            WsConn::Plain(ws) => ws.get_mut().set_deadline(deadline),
            #[cfg(test)]
            WsConn::BlockedWriter(_) => Ok(()),
        }
    }

    pub(super) fn set_cancel(&mut self, cancel: Option<LoginCancel>) {
        match self {
            WsConn::Tls(ws) => ws.get_mut().get_mut().set_cancel(cancel),
            #[cfg(test)]
            WsConn::Plain(ws) => ws.get_mut().set_cancel(cancel),
            #[cfg(test)]
            WsConn::BlockedWriter(_) => {}
        }
    }
}

pub(super) struct WsInner {
    pub(super) ws: Mutex<WsConn>,
    pub(super) leftover: Mutex<VecDeque<u8>>,
    pub(super) dummy: Mutex<bool>,
    pub(super) pending_exit: Mutex<Option<StreamExitReason>>,
    /// Underlying TCP handle for zero-time readability probes (WSS).
    #[cfg(unix)]
    pub(super) fd: RawFd,
    #[cfg(windows)]
    pub(super) socket: RawSocket,
}

fn wss_request(host: &str, port: u16) -> io::Result<tungstenite::handshake::client::Request> {
    use tungstenite::client::IntoClientRequest;
    let authority = if port == 443 {
        host.to_string()
    } else {
        format!("{host}:{port}")
    };
    let mut request = format!("wss://{authority}/")
        .into_client_request()
        .map_err(io_other)?;
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        tungstenite::http::HeaderValue::from_static("binary"),
    );
    Ok(request)
}

pub(super) fn open_wss(
    config: &Arc<rustls::ClientConfig>,
    tcp: TcpStream,
    host: &str,
    port: u16,
    deadline: Option<Instant>,
    cancel: Option<LoginCancel>,
) -> io::Result<ClientStream> {
    tcp.set_read_timeout(Some(READ_TIMEOUT))?;
    tcp.set_nodelay(true)?;
    #[cfg(unix)]
    let fd = tcp.as_raw_fd();
    #[cfg(windows)]
    let socket = tcp.as_raw_socket();
    let tcp = DeadlineSocket::new(tcp, deadline, cancel);
    let tls = crate::tls::connect_with(Arc::clone(config), host, tcp)
        .map_err(|error| setup_error(deadline, error))?;
    let request = wss_request(host, port)?;
    let (ws, _) = tungstenite::client::client(request, tls)
        .map_err(|error| setup_error(deadline, io_other(error)))?;
    Ok(ClientStream {
        inner: super::Inner::Ws(Box::new(WsInner {
            ws: Mutex::new(WsConn::Tls(Box::new(ws))),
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

fn send_ws_message(w: &WsInner, payload: Vec<u8>) -> io::Result<()> {
    lock(&w.ws)
        .send_message(Message::Binary(payload))
        .map_err(|error| map_ws_err(w, error))
}

pub(super) fn send_ws_payload(w: &WsInner, payload: Vec<u8>) -> io::Result<()> {
    transport_wait(|| send_ws_message(w, payload))
}

pub(super) fn fill_ws_blocking(w: &WsInner) -> io::Result<()> {
    if !lock(&w.leftover).is_empty() {
        return Ok(());
    }
    let mut ws = lock(&w.ws);
    loop {
        match ws.read_message() {
            Ok(Message::Binary(b)) => {
                if !b.is_empty() {
                    lock(&w.leftover).extend(b);
                }
                // Empty binary is a no-op frame; keep waiting for payload/close.
                if !lock(&w.leftover).is_empty() {
                    return Ok(());
                }
            }
            Ok(Message::Ping(p)) => {
                ws.send_message(Message::Pong(p))
                    .map_err(|error| map_ws_err(w, error))?;
            }
            Ok(Message::Pong(_)) | Ok(Message::Frame(_)) | Ok(Message::Text(_)) => {}
            Ok(Message::Close(frame)) => return Err(record_ws_close(w, frame)),
            Err(error) if error.closed() => return Err(record_ws_close(w, None)),
            Err(e) => return Err(map_ws_err(w, e)),
        }
    }
}

/// Non-blocking drain used by `available`: pull every ready binary frame into
/// leftover (capped), including frames already held in tungstenite/TLS when
/// the TCP socket is quiet.
enum Drain {
    Continue,
    Stop,
}

fn flush_ws_nonblocking(w: &WsInner, ws: &mut WsConn) -> io::Result<Drain> {
    match ws.flush() {
        Ok(()) => Ok(Drain::Continue),
        Err(error) if error.would_block() => Ok(Drain::Stop),
        Err(error) => Err(map_ws_err(w, error)),
    }
}

fn drain_ws_binary(w: &WsInner, bytes: Vec<u8>) -> Drain {
    if !bytes.is_empty() {
        lock(&w.leftover).extend(bytes);
    }
    Drain::Continue
}

fn drain_ws_ping(w: &WsInner, ws: &mut WsConn, payload: Vec<u8>) -> io::Result<Drain> {
    match ws.send_message(Message::Pong(payload)) {
        Ok(()) => Ok(Drain::Continue),
        Err(error) if error.would_block() => Ok(Drain::Stop),
        Err(error) => Err(map_ws_err(w, error)),
    }
}

fn drain_ws_message(
    w: &WsInner,
    ws: &mut WsConn,
    message: Result<Message, WsError>,
) -> io::Result<Drain> {
    match message {
        Ok(Message::Binary(bytes)) => Ok(drain_ws_binary(w, bytes)),
        Ok(Message::Ping(payload)) => drain_ws_ping(w, ws, payload),
        Ok(Message::Pong(_)) | Ok(Message::Frame(_)) | Ok(Message::Text(_)) => Ok(Drain::Continue),
        Ok(Message::Close(frame)) => Err(record_ws_close(w, frame)),
        Err(error) if error.closed() => Err(record_ws_close(w, None)),
        Err(error) if error.would_block() => Ok(Drain::Stop),
        Err(error) => Err(map_ws_err(w, error)),
    }
}

fn drain_ws_nonblocking(w: &WsInner, ws: &mut WsConn) -> io::Result<()> {
    if matches!(flush_ws_nonblocking(w, ws)?, Drain::Stop) {
        return Ok(());
    }
    while lock(&w.leftover).len() < AVAILABLE_BUF {
        let message = ws.read_message();
        if matches!(drain_ws_message(w, ws, message)?, Drain::Stop) {
            break;
        }
    }
    Ok(())
}

pub(super) fn fill_ws_nonblocking(w: &WsInner) -> io::Result<()> {
    let mut ws = lock(&w.ws);
    ws.set_nonblocking(true)?;
    let result = drain_ws_nonblocking(w, &mut ws);
    let restore = ws.set_nonblocking(false);
    match (result, restore) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(e), _) => Err(e),
        (Ok(()), Err(e)) => Err(e),
    }
}

pub(super) fn record_ws_close(
    w: &WsInner,
    frame: Option<tungstenite::protocol::CloseFrame<'static>>,
) -> io::Error {
    let (code, reason) = frame.map_or((None, String::new()), |frame| {
        (Some(frame.code.into()), frame.reason.into_owned())
    });
    let mut pending = lock(&w.pending_exit);
    if pending.is_none() {
        *pending = Some(StreamExitReason::WebSocketClose { code, reason });
    }
    io::Error::new(io::ErrorKind::UnexpectedEof, "websocket closed")
}

pub(super) fn map_ws_err(w: &WsInner, err: WsError) -> io::Error {
    let err = match err {
        WsError::Io(error) => return error,
        WsError::Ended(err) => *err,
    };
    match err {
        tungstenite::Error::Io(error) => error,
        tungstenite::Error::Tls(error) => {
            let message = error.to_string();
            let mut pending = lock(&w.pending_exit);
            if pending.is_none() {
                *pending = Some(StreamExitReason::Tls(message.clone()));
            }
            io::Error::other(message)
        }
        other => {
            let message = other.to_string();
            let mut pending = lock(&w.pending_exit);
            if pending.is_none() {
                *pending = Some(StreamExitReason::WebSocket(message.clone()));
            }
            io::Error::other(message)
        }
    }
}
