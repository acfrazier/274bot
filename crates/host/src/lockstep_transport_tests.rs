use std::net::TcpListener;

use super::*;

fn spawn_tcp_engine() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    thread::spawn(move || {
        let Ok((socket, _)) = listener.accept() else {
            return;
        };
        let Ok(mut writer) = socket.try_clone() else {
            return;
        };
        let mut tick = 0u64;
        let mut line = String::new();
        let mut reader = BufReader::new(socket);
        while reader.read_line(&mut line).is_ok_and(|read| read > 0) {
            let reply = if line.trim() == "{\"cmd\":\"step\",\"n\":1}" {
                tick += 1;
                format!("{{\"ok\":true,\"tick\":{tick},\"outBytes\":{{}}}}\n")
            } else {
                "{\"ok\":false}\n".to_owned()
            };
            line.clear();
            if writer.write_all(reply.as_bytes()).is_err() {
                return;
            }
        }
    });
    format!("{TCP_SCHEME}{addr}")
}

#[test]
fn tcp_loopback_step_round_trip() {
    let spec = spawn_tcp_engine();
    let (writer, reader) = connect(&spec).expect("connect over tcp");
    let link = Link::new(writer, reader, 1, Duration::ZERO);
    let mut conn = link.conn();
    for expected_tick in 1..=2 {
        link.step(&mut conn, None).expect("step over tcp");
        assert_eq!(conn.tick, expected_tick);
        assert!(conn.latest.is_empty());
    }
    assert!(!link.closed.load(Ordering::Acquire));
}

#[test]
fn invalid_tcp_address_is_an_error() {
    assert!(connect("tcp://not an address").is_err());
    assert!(connect("tcp://127.0.0.1").is_err(), "a port is required");
}

#[test]
fn refused_tcp_connection_is_an_error() {
    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .expect("reserve a port");
    assert!(connect(&format!("{TCP_SCHEME}127.0.0.1:{port}")).is_err());
}
