//! The first-run SoundFont fetch against a loopback HTTP server: what reaches
//! the cache directory, and what never does.
#[path = "../src/session/soundfont.rs"]
mod soundfont;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

use soundfont::{ensure_sound_font, preload_or_fetch_sound_font_async, Availability, Origin};

/// A well-formed SoundFont container: `RIFF`, its size, `sfbk`, then payload.
fn font(payload: usize) -> Vec<u8> {
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&((payload + 4) as u32).to_le_bytes());
    bytes.extend_from_slice(b"sfbk");
    bytes.extend((0..payload).map(|index| (index % 251) as u8));
    bytes
}

/// One scripted reply: the status line and the body that follows it.
struct Reply(&'static str, Vec<u8>);

/// Serve `replies` to the next `replies.len()` connections, in order, and
/// return the request paths received once the last reply is sent.
fn serve(replies: Vec<Reply>) -> (u16, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    let handle = std::thread::spawn(move || {
        let mut paths = Vec::new();
        for Reply(status, body) in replies {
            let (mut socket, _) = listener.accept().expect("accept");
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).expect("read request");
                head.push(byte[0]);
            }
            let request = String::from_utf8(head).expect("utf8 request");
            paths.push(request.split(' ').nth(1).expect("request path").to_string());
            write!(
                socket,
                "HTTP/1.0 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .expect("write head");
            socket.write_all(&body).expect("write body");
        }
        paths
    });
    (port, handle)
}

fn origin(port: u16) -> Origin {
    Origin {
        transport: client::Transport::Tcp,
        host: "127.0.0.1".into(),
        port,
    }
}

/// A fresh, empty cache directory path (not yet created) under the target dir.
fn cache_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("soundfont-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn entries(dir: &Path) -> Vec<String> {
    match std::fs::read_dir(dir) {
        Ok(read) => read
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("utf8 name")
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[test]
fn fetches_once_then_serves_from_the_cache() {
    let dir = cache_dir("fetch-once");
    let served = font(3 * 1024 * 1024);
    let (port, server) = serve(vec![Reply("200 OK", served.clone())]);

    assert_eq!(
        ensure_sound_font(&dir, Some(&origin(port))),
        Availability::Fetched
    );
    assert_eq!(
        std::fs::read(dir.join("SCC1_Florestan.sf2")).expect("test step"),
        served
    );
    assert_eq!(entries(&dir), ["SCC1_Florestan.sf2"]);

    assert_eq!(
        server.join().expect("test step"),
        ["/client/SCC1_Florestan.sf2"]
    );
    assert_eq!(
        ensure_sound_font(&dir, Some(&origin(port))),
        Availability::Cached
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn falls_back_to_bot_path_when_client_path_is_missing() {
    let dir = cache_dir("fallback");
    let served = font(70_000);
    let (port, server) = serve(vec![
        Reply("404 Not Found", b"<html>no such file</html>".to_vec()),
        Reply("200 OK", served.clone()),
    ]);

    assert_eq!(
        ensure_sound_font(&dir, Some(&origin(port))),
        Availability::Fetched
    );
    assert_eq!(
        server.join().expect("test step"),
        ["/client/SCC1_Florestan.sf2", "/bot/SCC1_Florestan.sf2"]
    );
    assert_eq!(
        std::fs::read(dir.join("SCC1_Florestan.sf2")).expect("test step"),
        served
    );
    assert_eq!(entries(&dir), ["SCC1_Florestan.sf2"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn never_caches_html_wrong_type_or_cut_off_bodies() {
    let dir = cache_dir("reject");
    let mut wrong_type = font(4096);
    wrong_type[8..12].copy_from_slice(b"WAVE");
    let mut cut_off = font(4096);
    cut_off.truncate(2048);
    let (port, server) = serve(vec![
        Reply("200 OK", b"<html>login required</html>".to_vec()),
        Reply("200 OK", wrong_type),
    ]);

    assert_eq!(
        ensure_sound_font(&dir, Some(&origin(port))),
        Availability::Missing
    );
    server.join().expect("test step");
    assert!(entries(&dir).is_empty());

    let (port, server) = serve(vec![
        Reply("200 OK", cut_off.clone()),
        Reply("200 OK", cut_off),
    ]);
    preload_or_fetch_sound_font_async(dir.to_str().expect("test step"), Some(origin(port)))
        .expect("test step")
        .join()
        .expect("test step");
    server.join().expect("test step");
    assert!(entries(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unreachable_origin_leaves_the_cache_empty() {
    let dir = cache_dir("offline");
    let closed = TcpListener::bind("127.0.0.1:0").expect("test step");
    let port = closed.local_addr().expect("test step").port();
    drop(closed);

    assert_eq!(
        ensure_sound_font(&dir, Some(&origin(port))),
        Availability::Missing
    );
    assert_eq!(ensure_sound_font(&dir, None), Availability::Missing);
    assert!(entries(&dir).is_empty());
}
