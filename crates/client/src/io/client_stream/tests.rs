use super::*;

use crate::client::client::{SessionExitReason, SERVER_TIMEOUT};
use crate::client::{Client, ClientConfig, ClientRevision};
use std::net::TcpListener;
use std::sync::mpsc;
use tungstenite::WebSocket as TungsteniteWs;

#[cfg(unix)]
fn wss_wait_handle(w: &WsInner) -> RawFd {
    w.fd
}

#[cfg(windows)]
fn wss_wait_handle(w: &WsInner) -> RawSocket {
    w.socket
}

#[cfg(unix)]
fn socket_readable_now(fd: RawFd) -> bool {
    poll_socket(fd, Readiness::Read, Duration::ZERO)
}

#[cfg(windows)]
fn socket_readable_now(socket: RawSocket) -> bool {
    poll_socket(socket, Readiness::Read, Duration::ZERO)
}
fn spawn_ws_server(
    on_ready: impl FnOnce(TungsteniteWs<TcpStream>) + Send + 'static,
) -> (std::net::SocketAddr, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let ws = tungstenite::accept(stream).unwrap();
        on_ready(ws);
    });
    (addr, handle)
}

fn connect_ws_plain_with_write_backpressure(
    host: &str,
    port: u16,
) -> (ClientStream, Arc<AtomicBool>, Arc<AtomicU64>) {
    use tungstenite::client::IntoClientRequest;

    let tcp = TcpStream::connect((host, port)).unwrap();
    tcp.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
    tcp.set_nodelay(true).unwrap();
    #[cfg(unix)]
    let fd = tcp.as_raw_fd();
    #[cfg(windows)]
    let socket = tcp.as_raw_socket();
    let block_next_write = Arc::new(AtomicBool::new(false));
    let blocked_writes = Arc::new(AtomicU64::new(0));
    let writer = WriteOnceWouldBlock {
        socket: tcp,
        block_next_write: Arc::clone(&block_next_write),
        blocked_writes: Arc::clone(&blocked_writes),
    };
    let req = format!("ws://{host}:{port}/")
        .into_client_request()
        .unwrap();
    let (ws, _) = tungstenite::client::client(req, writer).unwrap();
    let stream = ClientStream {
        inner: Inner::Ws(Box::new(WsInner {
            ws: Mutex::new(WsConn::BlockedWriter(Box::new(ws))),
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
    };
    (stream, block_next_write, blocked_writes)
}

#[test]
fn reader_handle_tracks_the_socket_and_wakes_on_data() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut stream = ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap();
    let (mut server, _) = listener.accept().unwrap();
    #[cfg(unix)]
    assert!(stream.fd() >= 0, "fd must be a valid socket descriptor");
    #[cfg(windows)]
    assert!(
        stream.raw_socket() != windows_sys::Win32::Networking::WinSock::INVALID_SOCKET as RawSocket,
        "raw_socket must be a valid SOCKET"
    );
    // Idle: nothing readable yet.
    assert_eq!(stream.available().unwrap(), 0);
    server.write_all(&[1, 2, 3]).unwrap();
    // The handle sits on the same socket `available` peeks; wait for the
    // bytes to land (loopback delivery is not synchronous with write).
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        if stream.available().unwrap() == 3 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "bytes never became readable on the socket"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    #[cfg(unix)]
    assert!(stream.fd() >= 0);
    #[cfg(windows)]
    assert!(
        stream.raw_socket() != windows_sys::Win32::Networking::WinSock::INVALID_SOCKET as RawSocket
    );
}

/// Coalesced WS binary frames with no further TCP traffic: `available`
/// must report the full application payload, not only the first frame
/// that a single `ws.read()` pulled (remainder may sit only in
/// tungstenite's buffer while the kernel fd is quiet).
#[test]
fn ws_available_drains_coalesced_frames_when_socket_quiet() {
    let (addr, server) = spawn_ws_server(|mut ws| {
        ws.send(Message::Binary(vec![1, 2, 3])).unwrap();
        ws.send(Message::Binary(vec![4, 5, 6])).unwrap();
        // Hold the connection open but send nothing else so the client
        // side goes quiet after the frames are absorbed above TCP.
        let _ = ws.read(); // wait for client close
    });
    let mut stream = connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap();

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut n = 0;
    while std::time::Instant::now() < deadline {
        n = stream.available().unwrap();
        if n == 6 {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        n, 6,
        "available must coalesce both binary frames without more TCP sends"
    );

    // After first fill, fd may be quiet; a second available must not drop
    // to a partial leftover-only view.
    assert_eq!(stream.available().unwrap(), 6);

    let mut buf = [0u8; 6];
    stream.read_bytes(&mut buf, 0, 6).unwrap();
    assert_eq!(&buf, &[1, 2, 3, 4, 5, 6]);
    assert_eq!(stream.available().unwrap(), 0);
    stream.close();
    let _ = server.join();
}

/// Split protocol payload across two WS frames: partial leftover must not
/// freeze available below the total buffered application bytes.
#[test]
fn ws_available_appends_while_partial_leftover_exists() {
    let (tx, rx) = mpsc::channel::<()>();
    let (addr, server) = spawn_ws_server(move |mut ws| {
        ws.send(Message::Binary(vec![0xaa])).unwrap();
        // Pause until the client has observed the first byte so leftover
        // is non-empty before the second frame is considered.
        let _ = rx.recv_timeout(Duration::from_secs(2));
        ws.send(Message::Binary(vec![0xbb, 0xcc])).unwrap();
        let _ = ws.read();
    });
    let mut stream = connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap();

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while stream.available().unwrap() < 1 {
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(stream.available().unwrap(), 1);
    tx.send(()).unwrap();

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut n = 1;
    while std::time::Instant::now() < deadline {
        n = stream.available().unwrap();
        if n == 3 {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(n, 3, "second frame must extend leftover, not stall at 1");

    let mut buf = [0u8; 3];
    stream.read_bytes(&mut buf, 0, 3).unwrap();
    assert_eq!(&buf, &[0xaa, 0xbb, 0xcc]);
    stream.close();
    let _ = server.join();
}

/// Control frames are not payload and must not surface as EOF on read.
#[test]
fn ws_read_skips_ping_and_continues_to_binary() {
    let (addr, server) = spawn_ws_server(|mut ws| {
        ws.send(Message::Ping(vec![9])).unwrap();
        ws.send(Message::Binary(vec![7, 8])).unwrap();
        // Consume the automatic pong if any, then wait for close.
        let _ = ws.read();
        let _ = ws.read();
    });
    let mut stream = connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap();
    assert_eq!(stream.read().unwrap(), 7);
    assert_eq!(stream.read().unwrap(), 8);
    stream.close();
    let _ = server.join();
}

#[test]
fn ws_available_retries_pong_after_would_block_in_order() {
    let (observed_tx, observed_rx) = mpsc::channel();
    let (addr, server) = spawn_ws_server(move |mut ws| {
        ws.send(Message::Ping(vec![9, 8, 7])).unwrap();
        loop {
            match ws.read() {
                Ok(Message::Close(_)) | Err(_) => break,
                Ok(message) => observed_tx.send(message).unwrap(),
            }
        }
    });
    let (mut stream, block_next_write, blocked_writes) =
        connect_ws_plain_with_write_backpressure(&addr.ip().to_string(), addr.port());
    block_next_write.store(true, Ordering::Relaxed);

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while blocked_writes.load(Ordering::Relaxed) == 0 {
        assert_eq!(
            stream
                .available()
                .expect("a backpressured Pong is temporary, not a read error"),
            0,
            "the control Pong is not inbound game data"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "the client did not attempt to send the Ping response"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(blocked_writes.load(Ordering::Relaxed), 1);
    assert_eq!(
        stream
            .available()
            .expect("the second availability probe must retry the queued Pong"),
        0
    );
    assert_eq!(
        observed_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("server did not observe the Pong after the second availability probe"),
        Message::Pong(vec![9, 8, 7]),
        "the Pong must reach the server before any client write"
    );

    stream.write(&[0x12, 0x34], 2).unwrap();
    assert_eq!(
        observed_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("server did not observe the following game frame"),
        Message::Binary(vec![0x12, 0x34]),
        "the game frame must follow the Pong"
    );
    stream.close();
    server.join().unwrap();
    assert!(
        observed_rx.try_recv().is_err(),
        "server observed an unexpected extra client message"
    );
}

#[test]
fn ws_close_preserves_code_and_reason_then_local_close_is_dummy() {
    let (addr, server) = spawn_ws_server(|mut ws| {
        ws.send(Message::Binary(vec![1])).unwrap();
        let _ = ws.close(Some(tungstenite::protocol::CloseFrame {
            code: tungstenite::protocol::frame::coding::CloseCode::Away,
            reason: std::borrow::Cow::Borrowed("maintenance"),
        }));
        let _ = ws.read();
    });
    let mut stream = connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while stream.available().unwrap() < 1 {
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(stream.read().unwrap(), 1);
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let reason = loop {
        let _ = stream.available();
        if let Some(reason) = stream.take_exit_reason() {
            break reason;
        }
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        reason,
        StreamExitReason::WebSocketClose {
            code: Some(1001),
            reason: "maintenance".into(),
        }
    );
    stream.close();
    assert_eq!(stream.read().unwrap(), 0);
    let _ = server.join();
}

/// Drive `tcp_in` until the client enters the `lostCon` reconnect path.
/// The fatal pass runs `login` synchronously against a dead port, so the
/// wait covers loopback delivery *and* the OS connect-refused latency;
/// bound it by the product's own dead-server horizon, not a tuned guess
/// (2 s flakes on Windows, where refused loopback connects are slower).
fn drive_to_reconnect(client: &mut Client) {
    let deadline = std::time::Instant::now() + SERVER_TIMEOUT;
    while client.last_login_reconnect != Some(true) {
        client.tcp_in();
        assert!(
            std::time::Instant::now() < deadline,
            "reconnect path not entered within SERVER_TIMEOUT"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn standalone_ws_close_enters_lost_con_reconnect_path() {
    let (addr, server) = spawn_ws_server(|mut ws| {
        let _ = ws.close(Some(tungstenite::protocol::CloseFrame {
            code: tungstenite::protocol::frame::coding::CloseCode::Away,
            reason: std::borrow::Cow::Borrowed("maintenance"),
        }));
        let _ = ws.read();
    });
    let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_addr = closed_listener.local_addr().unwrap();
    drop(closed_listener);
    let (mut client, _environment) = crate::client::test_support::isolated_client_with_game_server(
        ClientConfig {
            host: String::new(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: true,
        },
        ClientRevision::R289,
        Some(closed_addr),
    );
    client.stream = Some(connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap());
    client.ingame = true;
    client.ptype = -1;

    drive_to_reconnect(&mut client);

    assert!(!client.ingame);
    assert_eq!(
        client.take_session_exit_reason(),
        Some(SessionExitReason::WebSocketClose {
            code: Some(1001),
            reason: "maintenance".into(),
        })
    );
    let _ = server.join();
}

/// A non-I/O WebSocket failure is transport loss, not the client's T2
/// packet-decoder path: an in-game standalone client reconnects at once.
#[test]
fn standalone_ws_protocol_error_enters_lost_con_reconnect_path() {
    let (addr, server) = spawn_ws_server(|mut ws| {
        // FIN plus reserved opcode 3 is not a legal WebSocket frame.
        ws.get_mut().write_all(&[0x83, 0x00]).unwrap();
    });
    let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_addr = closed_listener.local_addr().unwrap();
    drop(closed_listener);
    let (mut client, _environment) = crate::client::test_support::isolated_client_with_game_server(
        ClientConfig {
            host: String::new(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: true,
        },
        ClientRevision::R289,
        Some(closed_addr),
    );
    client.stream = Some(connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap());
    client.ingame = true;
    client.ptype = -1;

    drive_to_reconnect(&mut client);

    assert!(!client.ingame);
    assert!(matches!(
        client.take_session_exit_reason(),
        Some(SessionExitReason::ReadError {
            kind: io::ErrorKind::Other,
            ..
        })
    ));
    let _ = server.join();
}

#[test]
fn ws_dummy_write_is_noop_and_available_zero() {
    let (addr, server) = spawn_ws_server(|ws| {
        let _ = ws;
    });
    let mut stream = connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap();
    stream.close();
    assert_eq!(stream.available().unwrap(), 0);
    assert_eq!(stream.read().unwrap(), 0);
    stream.write(&[1, 2, 3], 3).unwrap();
    assert_eq!(stream.bytes_out(), 0);
    let _ = server.join();
}

/// Quiet nonblocking readiness: after frames are fully absorbed above TCP,
/// available still reports leftover without requiring POLLIN.
#[test]
fn ws_available_with_leftover_when_fd_not_readable() {
    let (addr, server) = spawn_ws_server(|mut ws| {
        ws.send(Message::Binary(vec![10, 11, 12, 13])).unwrap();
        let _ = ws.read();
    });
    let mut stream = connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while stream.available().unwrap() < 4 {
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    // Drain one byte so leftover is partial, then ensure fd can go quiet.
    assert_eq!(stream.read().unwrap(), 10);
    // Spin until poll says not readable (data held only in leftover).
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let readable = match &stream.inner {
            Inner::Ws(w) => socket_readable_now(wss_wait_handle(w)),
            _ => unreachable!(),
        };
        if !readable {
            break;
        }
        // Nudge any residual kernel byte without consuming leftover via available.
        assert!(std::time::Instant::now() < deadline, "fd never went quiet");
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        stream.available().unwrap(),
        3,
        "leftover must remain visible when TCP poll is quiet"
    );
    let mut buf = [0u8; 3];
    stream.read_bytes(&mut buf, 0, 3).unwrap();
    assert_eq!(&buf, &[11, 12, 13]);
    stream.close();
    let _ = server.join();
}

/// The cold-fill wait parks on a quiet WebSocket, wakes when a frame
/// arrives (long before its limit), and keeps waiting while only part of
/// the needed bytes is buffered.
#[test]
fn ws_wait_available_wakes_on_arrival_and_waits_for_the_whole_need() {
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let (addr, server) = spawn_ws_server(move |mut ws| {
        release_rx.recv().unwrap();
        ws.send(Message::Binary(vec![1, 2, 3])).unwrap();
        release_rx.recv().unwrap();
        ws.send(Message::Binary(vec![4, 5, 6])).unwrap();
        let _ = ws.read();
    });
    let mut stream = connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap();

    let started = std::time::Instant::now();
    stream.wait_available(6, Duration::from_millis(80));
    let quiet = started.elapsed();
    assert!(quiet >= Duration::from_millis(80), "{quiet:?}");
    assert_eq!(stream.available().unwrap(), 0);

    let release = release_tx;
    let sender = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        release.send(()).unwrap();
        thread::sleep(Duration::from_millis(40));
        release.send(()).unwrap();
    });
    let started = std::time::Instant::now();
    stream.wait_available(3, Duration::from_secs(5));
    let first = started.elapsed();
    assert!(first < Duration::from_secs(1), "woke after {first:?}");
    assert_eq!(stream.available().unwrap(), 3);
    stream.wait_available(6, Duration::from_secs(5));
    let whole = started.elapsed();
    assert!(whole < Duration::from_secs(2), "woke after {whole:?}");
    assert_eq!(stream.available().unwrap(), 6);
    sender.join().unwrap();
    stream.close();
    let _ = server.join();
}

/// The same wait over plain TCP.
#[test]
fn tcp_wait_available_wakes_on_arrival() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        thread::sleep(Duration::from_millis(50));
        socket.write_all(&[7; 6]).unwrap();
        thread::sleep(Duration::from_millis(200));
    });
    let mut stream = ClientStream::connect("127.0.0.1", port).unwrap();
    let started = std::time::Instant::now();
    stream.wait_available(6, Duration::from_secs(5));
    let woke = started.elapsed();
    assert!(woke < Duration::from_secs(1), "woke after {woke:?}");
    assert_eq!(stream.available().unwrap(), 6);
    stream.close();
    server.join().unwrap();
}

/// A WebSocket peer that keeps sending control frames but never answers
/// the login still ends that login at its deadline: control frames are
/// not progress, and no read or Pong reply outlasts the deadline.
#[test]
fn login_deadline_ends_a_handshake_kept_alive_by_ws_control_frames() {
    let (addr, server) = spawn_ws_server(|mut ws| {
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < until && ws.send(Message::Ping(Vec::new())).is_ok() {
            thread::sleep(Duration::from_millis(20));
        }
    });
    let (mut client, _environment) = crate::client::test_support::isolated_client(
        ClientConfig {
            host: String::new(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: true,
        },
        crate::io::ClientRevision::R274,
    );
    client.stream = Some(connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap());
    client.baton = true;
    let started = std::time::Instant::now();
    client.set_login_deadline(started + Duration::from_millis(500));
    let error = client.login("alice", "secret", true).unwrap_err();
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(500) && took < Duration::from_millis(1000),
        "the login ended {took:?} after it started, not at its 500 ms deadline"
    );
    let receipt = error.transport.expect("deadline receipt");
    assert_eq!(
        receipt.stage,
        crate::client::login_error::LoginStage::ReadHello
    );
    assert_eq!(receipt.kind, io::ErrorKind::TimedOut);
    assert_eq!(receipt.detail, "login handshake deadline passed");
    drop(client);
    server.join().unwrap();
}

/// A server that accepts the connection and never reads: the handshake's
/// writes fill both socket buffers and then block, and the write that
/// blocks still returns at the deadline.
#[test]
fn login_deadline_ends_a_handshake_write_to_a_peer_that_never_reads() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let started = Instant::now();
    let deadline = started + Duration::from_millis(500);
    let mut stream = ClientStream::connect_until(
        Transport::Tcp,
        &addr.ip().to_string(),
        addr.port(),
        deadline,
        None,
    )
    .unwrap();
    let (_held, _) = listener.accept().unwrap();
    let chunk = vec![0u8; 64 * 1024];
    let error = loop {
        if let Err(error) = stream.write(&chunk, chunk.len()) {
            break error;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the writes never blocked"
        );
    };
    let took = started.elapsed();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(error.to_string(), "login handshake deadline passed");
    assert!(
        took >= Duration::from_millis(500) && took < Duration::from_millis(1000),
        "the blocked write returned {took:?} after the start, not at its 500 ms deadline"
    );
    assert!(
        stream.bytes_out() > 0,
        "the handshake wrote before it blocked"
    );
}

thread_local! {
    /// When this thread's last call through the transport wait hook
    /// went in and came out.
    static HOOKED: std::cell::Cell<Option<(Instant, Instant)>> =
        const { std::cell::Cell::new(None) };
}

fn record_transport_wait(wait: &mut dyn FnMut()) {
    let entered = Instant::now();
    wait();
    HOOKED.with(|span| span.set(Some((entered, Instant::now()))));
}

/// A host sees each socket call that blocks its thread through the
/// hook: the call is still waiting for the peer inside the hook. A game
/// send to a peer that stopped reading, a login handshake write, and a
/// read waiting for the peer's next byte.
#[test]
fn blocking_socket_calls_run_through_the_transport_wait_hook() {
    set_transport_wait_hook(record_transport_wait);
    let stall = Duration::from_millis(500);
    let blocked_inside = |peer_moved: Instant, what: &str| {
        let (entered, left) = HOOKED
            .with(std::cell::Cell::take)
            .unwrap_or_else(|| panic!("{what} never went through the hook"));
        assert!(
            entered <= peer_moved && peer_moved <= left,
            "{what} was not waiting for the peer inside the hook: in {:?} before, out {:?} after",
            peer_moved.saturating_duration_since(entered),
            left.saturating_duration_since(peer_moved),
        );
    };

    // Repeat bounded writes until one remains blocked on the peer.
    let (send_start_tx, send_start_rx) = mpsc::channel::<()>();
    let (send_done_tx, send_done_rx) = mpsc::channel::<()>();
    let (resumed_tx, resumed_rx) = mpsc::channel();
    let (addr, server) = spawn_ws_server(move |mut ws| loop {
        send_start_rx.recv().unwrap();
        if send_done_rx.recv_timeout(stall).is_ok()
            || send_done_rx.recv_timeout(Duration::from_millis(50)).is_ok()
        {
            continue;
        }
        resumed_tx.send(Instant::now()).unwrap();
        let _ = io::copy(ws.get_mut(), &mut io::sink());
        break;
    });
    let mut stream = connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap();
    let payload = vec![0u8; 1 << 20];
    let peer_moved = loop {
        send_start_tx.send(()).unwrap();
        stream.write(&payload, payload.len()).unwrap();
        send_done_tx.send(()).unwrap();
        if let Ok(peer_moved) = resumed_rx.try_recv() {
            break peer_moved;
        }
    };
    blocked_inside(peer_moved, "the WebSocket send");
    drop(stream);
    server.join().unwrap();

    // A login handshake write to a peer that never reads, which blocks
    // until its deadline.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let deadline = Instant::now() + stall;
    let mut stream = ClientStream::connect_until(
        Transport::Tcp,
        &addr.ip().to_string(),
        addr.port(),
        deadline,
        None,
    )
    .unwrap();
    let (_held, _) = listener.accept().unwrap();
    let chunk = vec![0u8; 64 * 1024];
    while stream.write(&chunk, chunk.len()).is_ok() {}
    blocked_inside(deadline, "the handshake write");

    // A read waiting for the peer's next byte.
    let mut stream = ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap();
    let (mut peer, _) = listener.accept().unwrap();
    let peer = thread::spawn(move || {
        thread::sleep(stall);
        let sent = Instant::now();
        peer.write_all(&[7]).unwrap();
        (peer, sent)
    });
    assert_eq!(stream.read().unwrap(), 7);
    let (_peer, sent) = peer.join().unwrap();
    blocked_inside(sent, "the read");
}

/// A cancel shuts the handshake's socket from another thread: the server
/// reads end of stream at once, and the read blocked on that socket
/// returns with the cancel. A handshake cancelled before it connects
/// fails its connect; a cancel after the handshake leaves the session.
#[test]
fn login_cancel_shuts_only_the_handshake_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let host = addr.ip().to_string();
    let far = || Instant::now() + Duration::from_secs(30);

    let cancel = LoginCancel::new();
    let mut stream =
        ClientStream::connect_until(Transport::Tcp, &host, addr.port(), far(), Some(&cancel))
            .unwrap();
    let (mut server, _) = listener.accept().unwrap();
    stream.write(&[14, 0], 2).unwrap();
    let mut hello = [0u8; 2];
    server.read_exact(&mut hello).unwrap();
    // The server says nothing more, so this read blocks until the cancel.
    let reader = thread::spawn(move || {
        let result = stream.read();
        (result, Instant::now())
    });
    thread::sleep(Duration::from_millis(100));
    let cancelled_at = Instant::now();
    cancel.cancel();
    server
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let mut byte = [0u8; 1];
    assert_eq!(
        server.read(&mut byte).unwrap(),
        0,
        "the server reads end of stream"
    );
    assert!(cancelled_at.elapsed() < Duration::from_secs(1));
    let (result, returned) = reader.join().unwrap();
    let error = result.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    assert_eq!(error.to_string(), "login cancelled by its host");
    assert!(returned.duration_since(cancelled_at) < Duration::from_secs(1));

    let error =
        ClientStream::connect_until(Transport::Tcp, &host, addr.port(), far(), Some(&cancel))
            .err()
            .expect("a cancelled handshake does not connect");
    assert_eq!(error.to_string(), "login cancelled by its host");
    let (mut refused, _) = listener.accept().unwrap();
    refused
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    assert_eq!(refused.read(&mut byte).unwrap(), 0);

    let cancel = LoginCancel::new();
    let mut stream =
        ClientStream::connect_until(Transport::Tcp, &host, addr.port(), far(), Some(&cancel))
            .unwrap();
    let (mut server, _) = listener.accept().unwrap();
    stream.set_deadline(None).unwrap();
    cancel.cancel();
    stream.write(&[7], 1).unwrap();
    server.read_exact(&mut byte).unwrap();
    assert_eq!(
        byte,
        [7],
        "the session outlives a cancel after its handshake"
    );
    stream.close();

    let (addr, server) = spawn_ws_server(|mut ws| {
        let _ = ws.read();
    });
    let mut stream = connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap();
    let cancel = LoginCancel::new();
    stream.attach_cancel(&cancel).unwrap();
    let reader = thread::spawn(move || {
        let result = stream.read();
        (result, Instant::now())
    });
    thread::sleep(Duration::from_millis(100));
    let cancelled_at = Instant::now();
    cancel.cancel();
    let (result, returned) = reader.join().unwrap();
    let error = result.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    assert_eq!(error.to_string(), "login cancelled by its host");
    assert!(returned.duration_since(cancelled_at) < Duration::from_secs(1));
    server.join().unwrap();
}

/// Payload already buffered from an earlier frame is not read past the
/// deadline either; clearing the deadline hands it to the session.
#[test]
fn ws_buffered_payload_is_not_read_past_the_deadline() {
    let (addr, server) = spawn_ws_server(|mut ws| {
        ws.send(Message::Binary(vec![1, 2])).unwrap();
        // Until the client's close.
        let _ = ws.read();
    });
    let mut stream = connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap();
    let deadline = Instant::now() + Duration::from_millis(300);
    stream.set_deadline(Some(deadline)).unwrap();
    assert_eq!(stream.read().unwrap(), 1);
    thread::sleep(deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(20));
    let error = stream.read().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(error.to_string(), "login handshake deadline passed");
    stream.set_deadline(None).unwrap();
    assert_eq!(stream.read().unwrap(), 2);
    stream.close();
    server.join().unwrap();
}

/// A cancellable connect to a server that takes the TCP connection but
/// never starts TLS ends at the cancel, not at the 30 s read timeout,
/// and the server sees the connection close.
#[test]
fn cancel_ends_a_stalled_tls_setup_of_a_cancellable_connect() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        // Read the ClientHello, never answer it, and wait for the close.
        let mut buf = [0u8; 4096];
        let started = Instant::now();
        while socket.read(&mut buf).is_ok_and(|n| n > 0) {}
        started.elapsed()
    });
    let cancel = LoginCancel::new();
    let canceller = {
        let cancel = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            cancel.cancel();
            Instant::now()
        })
    };
    let addrs = [SocketAddr::from(([127, 0, 0, 1], port))];
    let error =
        ClientStream::connect_cancellable(Transport::Wss, "127.0.0.1", port, &addrs, &cancel)
            .err()
            .expect("a cancelled setup fails");
    let ended = Instant::now();
    let cancelled_at = canceller.join().unwrap();
    let server_open = server.join().unwrap();
    assert_eq!(error.to_string(), "login cancelled by its host");
    let late = ended.saturating_duration_since(cancelled_at);
    assert!(
        late < Duration::from_millis(100),
        "returned {late:?} after the cancel"
    );
    assert!(
        server_open < Duration::from_secs(1),
        "server saw the close after {server_open:?}"
    );
}

/// A cancellable connect that completes is an ordinary stream: the
/// cancel shuts it during the handshake and leaves it alone once
/// `set_deadline(None)` has ended the handshake.
#[test]
fn a_cancellable_connect_is_released_when_its_handshake_ends() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut byte = [0u8; 1];
        socket.read_exact(&mut byte).unwrap();
        socket.write_all(&[byte[0] + 1]).unwrap();
        socket.read_exact(&mut byte).unwrap();
        socket.write_all(&[byte[0] + 1]).unwrap();
    });
    let cancel = LoginCancel::new();
    let addrs = [SocketAddr::from(([127, 0, 0, 1], port))];
    let mut stream =
        ClientStream::connect_cancellable(Transport::Tcp, "127.0.0.1", port, &addrs, &cancel)
            .unwrap();
    stream.write(&[15], 1).unwrap();
    assert_eq!(stream.read().unwrap(), 16);
    stream.set_deadline(None).unwrap();
    cancel.cancel();
    stream.write(&[20], 1).unwrap();
    assert_eq!(stream.read().unwrap(), 21);
    stream.close();
    server.join().unwrap();
}

/// A pair of connected loopback sockets: (client side, server side).
fn socket_pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    (client, server)
}

#[test]
fn poll_millis_rounds_up_and_saturates() {
    assert_eq!(poll_millis(Duration::ZERO), 0);
    assert_eq!(poll_millis(Duration::from_nanos(1)), 1);
    assert_eq!(poll_millis(Duration::from_micros(1_500)), 2);
    assert_eq!(poll_millis(LOGIN_CANCEL_POLL), 100);
    assert_eq!(poll_millis(Duration::from_secs(u64::MAX)), i32::MAX);
}

/// The invariants of the `poll` / `WSAPoll` call: it waits its bound on
/// a quiet socket, it reports readiness for the one socket it gets, it
/// takes no bytes from that socket, and it reports a hang-up as ready.
#[test]
fn poll_ready_waits_its_bound_and_takes_no_bytes() {
    let (client, mut peer) = socket_pair();
    let started = Instant::now();
    assert!(
        !poll_ready(&client, Readiness::Read, Duration::from_millis(150)).unwrap(),
        "a quiet socket is not readable"
    );
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(100),
        "the poll returned after {waited:?}, before its 150 ms bound"
    );
    assert!(
        poll_ready(&client, Readiness::Write, Duration::from_secs(5)).unwrap(),
        "a new socket can take bytes"
    );

    peer.write_all(&[1, 2, 3]).unwrap();
    assert!(poll_ready(&client, Readiness::Read, Duration::from_secs(5)).unwrap());
    let mut got = [0u8; 8];
    assert_eq!(
        (&client).read(&mut got).unwrap(),
        3,
        "the poll took no bytes"
    );
    assert_eq!(got[..3], [1, 2, 3]);

    drop(peer);
    assert!(
        poll_ready(&client, Readiness::Read, Duration::from_secs(5)).unwrap(),
        "a hang-up is ready, so the next read reports it"
    );
    assert_eq!((&client).read(&mut got).unwrap(), 0);
}

/// `peer` sends one byte of priority (out-of-band) data.
fn send_priority_byte(peer: &TcpStream) {
    let byte = [0x55u8];
    // SAFETY: `byte` is live for the whole call, and the call gives its
    // exact length. The descriptor belongs to `peer`, which this
    // function borrows for the whole call.
    #[cfg(unix)]
    let sent = unsafe {
        libc::send(
            peer.as_raw_fd(),
            byte.as_ptr().cast(),
            byte.len(),
            libc::MSG_OOB,
        )
    } as i64;
    // SAFETY: as for Unix, with the socket handle of `peer`.
    #[cfg(windows)]
    let sent = unsafe {
        use windows_sys::Win32::Networking::WinSock::{send, MSG_OOB, SOCKET};
        send(
            peer.as_raw_socket() as SOCKET,
            byte.as_ptr(),
            byte.len() as i32,
            MSG_OOB,
        )
    } as i64;
    assert_eq!(sent, 1, "send MSG_OOB: {}", io::Error::last_os_error());
}

/// Priority (out-of-band) data alone does not make a read ready: an
/// ordinary read does not return it. Winsock's `POLLIN` includes
/// priority data, so the Windows read wait asks for `POLLRDNORM`.
#[test]
fn priority_data_alone_does_not_make_a_read_ready() {
    let (client, mut peer) = socket_pair();
    send_priority_byte(&peer);
    // The byte arrives during this wait.
    assert!(
        !poll_ready(&client, Readiness::Read, Duration::from_millis(500)).unwrap(),
        "priority data alone made the socket ready for an ordinary read"
    );
    peer.write_all(&[7]).unwrap();
    assert!(poll_ready(&client, Readiness::Read, Duration::from_secs(5)).unwrap());
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut got = [0u8; 4];
    assert_eq!((&client).read(&mut got).unwrap(), 1);
    assert_eq!(got[0], 7, "the ordinary read gets the normal byte only");
}

/// One read budget: [`READ_TIMEOUT`] from the start of the wait, or the
/// deadline if it comes first, each with its own error.
#[test]
fn a_read_budget_ends_at_the_read_timeout_or_an_earlier_deadline() {
    let before = Instant::now();
    let end = WaitEnd::read(None);
    assert!(end.at >= before + READ_TIMEOUT && end.at <= Instant::now() + READ_TIMEOUT);
    assert_eq!((end.error)().to_string(), "Read timed out");

    let far = before + READ_TIMEOUT * 2;
    let end = WaitEnd::read(Some(far));
    assert!(end.at < far);
    assert_eq!((end.error)().to_string(), "Read timed out");

    let near = before + Duration::from_secs(1);
    let end = WaitEnd::read(Some(near));
    assert_eq!(end.at, near);
    assert_eq!((end.error)().to_string(), "login handshake deadline passed");
}

/// A false readiness report does not let a read outlast its budget. The
/// fake readiness keeps the socket quiet for half the budget. Then it
/// reports ready at every call, and no data comes. The read is armed
/// with the time left, so it ends at the budget with the budget's error,
/// not after the socket's own 30 s read timeout.
#[test]
fn a_false_readiness_report_keeps_the_read_within_its_budget() {
    let budget = Duration::from_millis(1_200);
    let (client, peer) = socket_pair();
    client.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    let started = Instant::now();
    thread::spawn(move || {
        let end = WaitEnd {
            at: started + budget,
            error: read_timed_out,
        };
        let quiet_until = started + budget / 2;
        let false_readiness = |_: &TcpStream, _: Readiness, wait: Duration| {
            if Instant::now() < quiet_until {
                thread::sleep(wait);
                return Ok(false);
            }
            Ok(true)
        };
        let mut buf = [0u8; 8];
        let result = read_within(&client, &mut buf, end, &LoginCancel::new(), false_readiness);
        let _ = done_tx.send((result, started.elapsed()));
    });
    let (result, took) = done_rx
        .recv_timeout(budget + Duration::from_secs(5))
        .expect("the read did not end within 5 s after its budget");
    let error = result.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(error.to_string(), "Read timed out");
    let early = budget
        .checked_sub(Duration::from_millis(50))
        .expect("the budget is longer than 50 ms");
    assert!(
        took >= early && took < budget + Duration::from_millis(500),
        "the read ended after {took:?}, not at its {budget:?} budget"
    );
    drop(peer);
}

/// A budget with less than 1 ms left after the wait fails as timed out,
/// and the read does not run: the byte on the socket stays there.
#[test]
fn a_read_with_under_1_ms_of_budget_left_does_not_read() {
    let (client, mut peer) = socket_pair();
    peer.write_all(&[9]).unwrap();
    let end = WaitEnd {
        at: Instant::now() + Duration::from_millis(50),
        error: read_timed_out,
    };
    let late_readiness = |_: &TcpStream, _: Readiness, _: Duration| {
        let left = end.at.saturating_duration_since(Instant::now());
        thread::sleep(left.saturating_sub(Duration::from_micros(500)));
        Ok(true)
    };
    let mut got = [0u8; 1];
    let error = read_within(&client, &mut got, end, &LoginCancel::new(), late_readiness)
        .expect_err("a read with under 1 ms left ran");
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(error.to_string(), "Read timed out");
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!((&client).read(&mut got).unwrap(), 1);
    assert_eq!(got, [9], "the byte stayed on the socket");
}

/// A cancellable handshake read or write waits for its socket. It never
/// arms a 100 ms socket timeout, so no blocking call times out and then
/// runs again on the same socket. The peer answers after three poll
/// steps, and each socket keeps its normal timeouts after that.
#[test]
fn cancellable_handshake_calls_keep_the_normal_socket_timeouts() {
    let normal = |timeout: Option<Duration>| timeout.is_some_and(|t| t > Duration::from_secs(1));

    // TCP, with a deadline: each call is armed with the time left.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let cancel = LoginCancel::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut stream = ClientStream::connect_until(
        Transport::Tcp,
        &addr.ip().to_string(),
        addr.port(),
        deadline,
        Some(&cancel),
    )
    .unwrap();
    let (mut server, _) = listener.accept().unwrap();
    let peer = thread::spawn(move || {
        let mut hello = [0u8; 1];
        server.read_exact(&mut hello).unwrap();
        thread::sleep(LOGIN_CANCEL_POLL * 3);
        server.write_all(&[hello[0] + 1]).unwrap();
        server
    });
    stream.write(&[41], 1).unwrap();
    assert_eq!(stream.read().unwrap(), 42);
    let _server = peer.join().unwrap();
    let Inner::Tcp(t) = &stream.inner else {
        unreachable!("a TCP stream")
    };
    let (read, write) = (
        t.reader.read_timeout().unwrap(),
        t.reader.write_timeout().unwrap(),
    );
    assert!(normal(read), "TCP read timeout {read:?}");
    assert!(normal(write), "TCP write timeout {write:?}");
    stream.close();

    // WebSocket, without a deadline: the read is armed with the time
    // left in its 30 s budget, and there is no write timeout. The end
    // of the handshake restores the plain 30 s read timeout.
    let (addr, server) = spawn_ws_server(|mut ws| {
        let Message::Binary(hello) = ws.read().unwrap() else {
            panic!("a binary hello")
        };
        thread::sleep(LOGIN_CANCEL_POLL * 3);
        ws.send(Message::Binary(vec![hello[0] + 1])).unwrap();
        // Until the client's close.
        let _ = ws.read();
    });
    let mut stream = connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap();
    let cancel = LoginCancel::new();
    stream.attach_cancel(&cancel).unwrap();
    stream.write(&[41], 1).unwrap();
    assert_eq!(stream.read().unwrap(), 42);
    let timeouts = |stream: &ClientStream| {
        let Inner::Ws(w) = &stream.inner else {
            unreachable!("a WebSocket stream")
        };
        let ws = lock(&w.ws);
        (
            ws.socket().read_timeout().unwrap(),
            ws.socket().write_timeout().unwrap(),
        )
    };
    let (read, write) = timeouts(&stream);
    assert!(
        normal(read) && read <= Some(READ_TIMEOUT),
        "WebSocket read timeout {read:?}"
    );
    assert_eq!(write, None, "WebSocket write timeout");
    stream.set_deadline(None).unwrap();
    assert_eq!(
        timeouts(&stream),
        (Some(READ_TIMEOUT), None),
        "the timeouts after the handshake"
    );
    stream.close();
    server.join().unwrap();
}

/// A cancel with no deadline keeps the Java stream: TCP writes go
/// through the writer thread, and a read with no data ends after the
/// 30 s read timeout.
#[test]
fn a_cancel_without_a_deadline_keeps_the_java_timeout_and_writer() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut stream = ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap();
    let (mut server, _) = listener.accept().unwrap();
    let cancel = LoginCancel::new();
    stream.attach_cancel(&cancel).unwrap();
    stream.write(&[7], 1).unwrap();
    let Inner::Tcp(t) = &stream.inner else {
        unreachable!("a TCP stream")
    };
    assert!(
        t.writer_thread.is_some(),
        "the writer thread sends the bytes, as in Java"
    );
    let mut byte = [0u8; 1];
    server.read_exact(&mut byte).unwrap();
    assert_eq!(byte, [7]);

    let (done_tx, done_rx) = mpsc::channel();
    let started = Instant::now();
    thread::spawn(move || {
        let result = stream.read();
        let _ = done_tx.send((result, started.elapsed()));
    });
    let (result, took) = done_rx
        .recv_timeout(READ_TIMEOUT + Duration::from_secs(10))
        .expect("the read did not end at the 30 s read timeout");
    let error = result.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(error.to_string(), "Read timed out");
    assert!(
        took >= READ_TIMEOUT && took < READ_TIMEOUT + Duration::from_secs(2),
        "the read ended after {took:?}, not at the 30 s read timeout"
    );
    drop(server);
}

/// A WebSocket drain for `available` puts the socket in non-blocking
/// mode. With a cancel attached, its read reports `WouldBlock` at once:
/// it does not wait for the socket.
#[test]
fn a_cancellable_nonblocking_drain_does_not_wait() {
    let (addr, server) = spawn_ws_server(|mut ws| {
        // Until the client's close.
        let _ = ws.read();
    });
    let mut stream = connect_ws_plain(&addr.ip().to_string(), addr.port()).unwrap();
    let cancel = LoginCancel::new();
    stream.attach_cancel(&cancel).unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    thread::spawn(move || {
        let started = Instant::now();
        let available = stream.available();
        let _ = done_tx.send((available, started.elapsed(), stream));
    });
    let (available, took, mut stream) = done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the drain of a quiet socket did not return");
    assert_eq!(available.unwrap(), 0);
    assert!(
        took < LOGIN_CANCEL_POLL,
        "the drain took {took:?}: it waited for the socket"
    );
    stream.close();
    server.join().unwrap();
}

/// A cancel during the TLS handshake: the server takes the ClientHello
/// and never answers it. The handshake returns "login cancelled by its
/// host" soon after the cancel, and the server reads end of stream.
#[test]
fn login_cancel_stops_a_tls_handshake_the_server_never_answers() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (hello_tx, hello_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut record = [0u8; 5];
        socket.read_exact(&mut record).unwrap();
        hello_tx.send(record[0]).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut rest = Vec::new();
        socket.read_to_end(&mut rest).is_ok()
    });
    let cancel = LoginCancel::new();
    let (done_tx, done_rx) = mpsc::channel();
    {
        let cancel = cancel.clone();
        thread::spawn(move || {
            let result = ClientStream::connect_until(
                Transport::Wss,
                &addr.ip().to_string(),
                addr.port(),
                Instant::now() + Duration::from_secs(30),
                Some(&cancel),
            );
            let _ = done_tx.send((result.map(drop), Instant::now()));
        });
    }
    let record_type = hello_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(record_type, 0x16, "the client sent a TLS handshake record");
    // The client now waits for the ServerHello.
    thread::sleep(LOGIN_CANCEL_POLL * 3);
    let cancelled_at = Instant::now();
    cancel.cancel();
    let (result, returned) = done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the TLS handshake did not return within 5 s of the cancel");
    let error = result.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    assert_eq!(error.to_string(), "login cancelled by its host");
    let took = returned.duration_since(cancelled_at);
    assert!(
        took < Duration::from_secs(1),
        "the handshake returned {took:?} after the cancel"
    );
    assert!(
        server.join().unwrap(),
        "the server reads end of stream after the cancel"
    );
}

/// A real TLS and WebSocket handshake against a local TLS server, with
/// no cancel and with a cancel that does not fire. The client adds the
/// test CA in `tests/fixtures/tls` to its trusted roots. Each server
/// socket call has a 10 s timeout, and the test waits at most 20 s for
/// the server to finish, so a hung fixture fails the test.
#[test]
fn a_tls_handshake_reaches_a_local_tls_server() {
    use tungstenite::handshake::server::{Callback, ErrorResponse, Request, Response};

    /// The client asks for the `binary` subprotocol. Answer it, as a
    /// production server does. tungstenite fixes the callback's large
    /// error type; a trait impl is the form that may return it.
    struct AnswerBinarySubprotocol;

    impl Callback for AnswerBinarySubprotocol {
        fn on_request(
            self,
            _: &Request,
            mut response: Response,
        ) -> Result<Response, ErrorResponse> {
            response.headers_mut().insert(
                "Sec-WebSocket-Protocol",
                tungstenite::http::HeaderValue::from_static("binary"),
            );
            Ok(response)
        }
    }

    let server_config = crate::tls::test_tls::fixture_server_config();
    let client_config = crate::tls::test_tls::fixture_client_config();
    for cancel in [None, Some(LoginCancel::new())] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_config = Arc::clone(&server_config);
        let (done_tx, done_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let tls = crate::tls::test_tls::accept(&server_config, socket).unwrap();
            let mut ws = tungstenite::accept_hdr(tls, AnswerBinarySubprotocol).unwrap();
            let hello = ws.read().unwrap();
            ws.send(Message::Binary(vec![4, 5, 6])).unwrap();
            // The client's close, or else the 10 s read timeout.
            let closed = matches!(ws.read(), Ok(Message::Close(_)));
            let _ = done_tx.send((hello, closed));
        });
        let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut stream = ClientStream::wss_over(
            &client_config,
            tcp,
            "localhost",
            addr.port(),
            Some(deadline),
            cancel.clone(),
        )
        .unwrap_or_else(|error| panic!("TLS handshake with cancel {cancel:?}: {error}"));
        stream.cancel = cancel.clone();
        stream.write(&[1, 2, 3], 3).unwrap();
        let mut reply = [0u8; 3];
        stream.read_bytes(&mut reply, 0, 3).unwrap();
        assert_eq!(reply, [4, 5, 6]);
        stream.set_deadline(None).unwrap();
        stream.close();
        let (hello, closed) = done_rx
            .recv_timeout(Duration::from_secs(20))
            .expect("the TLS server did not finish within 20 s");
        assert_eq!(hello, Message::Binary(vec![1, 2, 3]));
        assert!(closed, "the server got the client's WebSocket close");
        server.join().unwrap();
    }
}
