#[path = "common/isolation.rs"]
mod isolation;

use client::client::present::PresentTarget;
use client::render::backend::FrameOutput;
use client::render::Renderer;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use client::client::{Client, ClientConfig, ClientRevision};
use client::io::Packet;

/// Uncompressed empty jag (packed_size == unpacked_size, file_count 0).
/// ASCII dummy bodies (`title-seed`) parse as compressed and bunzip2 panics.
const EMPTY_JAG: &[u8] = &[0, 0, 6, 0, 0, 6, 0, 0];
/// Same shape, different CRC — for retry / fetch tests.
const EMPTY_JAG_B: &[u8] = &[0, 0, 7, 0, 0, 7, 0, 0];

/// Records every poll/present the headed driver issues during the load,
/// proving the progress callback pumped the window through `maininit`.
struct CountingTarget {
    polls: Arc<AtomicUsize>,
    presents: Arc<AtomicUsize>,
}

impl PresentTarget for CountingTarget {
    fn poll(&mut self, _shell: &mut client::client::GameShell) -> bool {
        self.polls.fetch_add(1, Ordering::Relaxed);
        true
    }
    fn present(&mut self, _frame: FrameOutput) {
        self.presents.fetch_add(1, Ordering::Relaxed);
    }
}

fn client_tmp() -> isolation::IsolatedClient {
    isolation::IsolatedClient::with_default_config(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: String::new(),
        members: true,
        lowmem: false,
    })
}
fn client_with_cache(config: ClientConfig) -> isolation::IsolatedClient {
    isolation::IsolatedClient::with_config_preserving_cache(config, ClientRevision::R274, None)
}

#[test]
fn draw_progress_headless_sets_fields_without_touching_pixels() {
    let mut r = Renderer::new(false);
    let mut c = client_tmp();
    assert!(!c.draw);
    let before = r.draw_area.pixels.clone();
    r.draw_progress(&mut c, "Unpacking media", 80);
    assert_eq!(c.last_progress_percent, 80);
    assert_eq!(c.last_progress_message, "Unpacking media");
    assert_eq!(r.draw_area.pixels, before);
}

#[test]
fn draw_progress_headed_paints_red_bar() {
    let mut r = Renderer::new(false);
    let mut c = client_tmp();
    c.set_draw(true);
    r.draw_progress(&mut c, "Loading...", 10);
    assert_eq!(c.last_progress_percent, 10);
    // TS GameShell: fillRect(width/2 - 150, midY+2, progress*3, 30, 0x8c1111)
    let w = r.draw_area.width;
    let h = r.draw_area.height;
    let mid_y = (h / 2) - 18;
    let x = (w / 2) - 150;
    let y = mid_y + 2;
    let idx = (x + y * w) as usize;
    assert_eq!(r.draw_area.pixels[idx], 0x8c1111);
}

/// Java `Client.messageBox` calls `prepareTitle()` then draws the stage
/// string with `b12`. Without that, headed maininit keeps the GameShell
/// fallback bar (no fonts) and the operator sees a mute red bar.
#[test]
fn draw_progress_headed_paints_stage_text_once_title_jag_exists() {
    let mut r = Renderer::new(false);
    let cache = client::cache_dir().display().to_string();
    if !std::path::Path::new(&format!("{cache}/title")).is_file() {
        eprintln!("SKIP draw_progress_headed_paints_stage_text_once_title_jag_exists: local title JAG is missing");
        return;
    }
    let mut c = client_with_cache(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: cache,
        members: true,
        lowmem: false,
    });
    c.set_draw(true);
    r.draw_progress(&mut c, "Loading models - 50%", 70);
    assert!(
        r.media.b12.is_some(),
        "messageBox prepareTitle loads b12 from title jag"
    );
    assert!(
        r.draw_area.pixels.contains(&0xffffff),
        "stage text must be plotted in white (Java b12.centreString)"
    );
}

/// Loading-bar torch strips: blit the JPEG already in imageTitle0/1
/// (loadTitleBackground). Do not tick TitleFlames here — that ran on
/// Java's flame thread, not inside messageBox.
#[test]
fn draw_progress_headed_paints_torch_columns() {
    let mut r = Renderer::new(false);
    let cache = client::cache_dir().display().to_string();
    if !std::path::Path::new(&format!("{cache}/title")).is_file() {
        eprintln!("SKIP draw_progress_headed_paints_torch_columns: local title JAG is missing");
        return;
    }
    let mut c = client_with_cache(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: cache,
        members: true,
        lowmem: false,
    });
    c.set_draw(true);
    r.draw_progress(&mut c, "Loading models - 50%", 70);
    let w = r.draw_area.width;
    let any = (0..265).any(|y| (0..128).any(|x| r.draw_area.pixels[(y * w + x) as usize] != 0));
    assert!(
        any,
        "left torch column must not be black during the loading bar"
    );
}

/// Read the full HTTP request (headers) before responding: closing with
/// unread data in the receive buffer sends RST (not FIN) on macOS,
/// discarding the response the client is waiting for. Returns the raw
/// request text (for path logging).
fn drain_request(s: &mut std::net::TcpStream) -> String {
    let mut req = Vec::new();
    let mut buf = [0u8; 1024];
    while !req.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => req.extend_from_slice(&buf[..n]),
        }
    }
    String::from_utf8_lossy(&req).to_string()
}

fn respond(s: &mut std::net::TcpStream, body: &[u8]) {
    let resp = [
        b"HTTP/1.0 200 OK\r\nContent-Length: ".as_slice(),
        body.len().to_string().as_bytes(),
        b"\r\n\r\n",
        body,
    ]
    .concat();
    let _ = s.write_all(&resp);
}

/// One-shot HTTP/1.0 server: replies to a single connection and closes.
fn serve_once(body: Vec<u8>) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener binds");
    let port = listener
        .local_addr()
        .expect("bound listener has a local address")
        .port();
    let h = thread::spawn(move || {
        let (mut s, _) = listener
            .accept()
            .expect("client connects to the loopback listener");
        drain_request(&mut s);
        respond(&mut s, &body);
    });
    (port, h)
}

/// Accept one connection, bailing after `ms` so a client that makes fewer
/// requests than expected cannot hang the server thread.
fn accept_timeout(
    listener: &TcpListener,
    ms: u64,
) -> Option<(std::net::TcpStream, std::net::SocketAddr)> {
    listener.set_nonblocking(true).ok()?;
    let deadline = Instant::now() + Duration::from_millis(ms);
    loop {
        match listener.accept() {
            Ok(c) => {
                // Accepted sockets inherit O_NONBLOCK from the listener on macOS/BSD.
                let _ = c.0.set_nonblocking(false);
                return Some(c);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return None;
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return None,
        }
    }
}

/// Multi-shot HTTP/1.0 server: serves one request per connection, in
/// `bodies` order (used for `/crc` then the jag GETs). Returns the port,
/// the thread, and the request paths seen.
fn serve_in_order(bodies: Vec<Vec<u8>>) -> (u16, thread::JoinHandle<()>, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener binds");
    let port = listener
        .local_addr()
        .expect("bound listener has a local address")
        .port();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let t_seen = seen.clone();
    let h = thread::spawn(move || {
        for body in bodies {
            let Some((mut s, _)) = accept_timeout(&listener, 8000) else {
                break;
            };
            let req = drain_request(&mut s);
            if let Some(path) = req.split_whitespace().nth(1) {
                t_seen
                    .lock()
                    .expect("mutex is not poisoned")
                    .push(path.to_string());
            }
            respond(&mut s, &body);
        }
    });
    (port, h, seen)
}

/// The 9×g4 + hash body `get_jag_checksums` expects from `/crc`.
fn crc_body(checksums: &[i32; 9]) -> Vec<u8> {
    let mut body = client::io::Packet::alloc(0);
    for &c in checksums {
        body.p4(c);
    }
    let mut h = 1234i32;
    for &c in checksums {
        h = h.wrapping_shl(1).wrapping_add(c);
    }
    body.p4(h);
    body.data()[..body.pos].to_vec()
}

#[test]
fn maininit_is_oneshot_and_sets_progress_100_on_crc_hit() {
    // No `Renderer` is constructed anywhere: headless `maininit()` records
    // `last_progress_*` on the client (record sim-side, draw render-side).
    let dir = std::env::temp_dir().join("274-maininit");
    let _ = std::fs::create_dir_all(&dir);
    let mut checksums = [0i32; 9];
    let names = [
        "title",
        "config",
        "interface",
        "media",
        "versionlist",
        "textures",
        "wordenc",
        "sounds",
    ];
    for (i, name) in names.iter().enumerate() {
        let bytes = EMPTY_JAG.to_vec();
        std::fs::write(dir.join(name), &bytes).unwrap();
        checksums[i + 1] = Packet::getcrc(&bytes, 0, bytes.len());
    }
    let (port, th) = serve_once(crc_body(&checksums));

    let mut c = client_with_cache(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: dir.to_str().unwrap().into(),
        members: true,
        lowmem: false,
    });
    c.http_port = port;
    c.maininit();
    th.join().ok();
    assert!(c.already_started);
    assert_eq!(c.last_progress_percent, 100);
    assert_eq!(c.last_progress_message, "Preparing game engine");
    // dummy jags were all CRC hits: files unchanged, no HTTP after /crc
    for name in names.iter() {
        let bytes = std::fs::read(dir.join(name)).unwrap();
        assert_eq!(bytes, EMPTY_JAG);
    }
    c.maininit(); // oneshot
    assert_eq!(c.last_progress_percent, 100);
}

#[test]
fn maininit_with_progress_notifies_callback_at_each_progress_point() {
    let dir = std::env::temp_dir().join("274-maininit-callback");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut checksums = [0i32; 9];
    let names = [
        "title",
        "config",
        "interface",
        "media",
        "versionlist",
        "textures",
        "wordenc",
        "sounds",
    ];
    for (i, name) in names.iter().enumerate() {
        let bytes = EMPTY_JAG.to_vec();
        std::fs::write(dir.join(name), &bytes).unwrap();
        checksums[i + 1] = Packet::getcrc(&bytes, 0, bytes.len());
    }
    let (port, th) = serve_once(crc_body(&checksums));

    let mut c = client_with_cache(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: dir.to_str().unwrap().into(),
        members: true,
        lowmem: false,
    });
    c.http_port = port;
    // The headed-driver path: an optional callback notified at every
    // progress point (here recorded, in `run`/client-play drawn), while
    // `last_progress_*` is still recorded on the client.
    let mut calls = Vec::<(String, i32)>::new();
    c.maininit_with_progress(Some(&mut |_cl, m, p| {
        calls.push((m.to_string(), p));
    }));
    th.join().ok();
    assert_eq!(calls.first().map(|(_, p)| *p), Some(0));
    assert_eq!(
        calls.last().map(|(m, p)| (m.as_str(), *p)),
        Some(("Preparing game engine", 100))
    );
    assert_eq!(c.last_progress_percent, 100);
    assert_eq!(c.last_progress_message, "Preparing game engine");
}

#[test]
fn maininit_empty_cache_fetches_all_eight_jags_over_http() {
    let dir = std::env::temp_dir().join("274-maininit-empty");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // maininit's GET order (JAG_FETCH), with the checksum slot per pack.
    let fetch = [
        ("title", 1usize),
        ("config", 2),
        ("interface", 3),
        ("media", 4),
        ("textures", 6),
        ("wordenc", 7),
        ("sounds", 8),
        ("versionlist", 5),
    ];
    let mut checksums = [0i32; 9];
    let mut bodies = Vec::new();
    for (name, slot) in fetch {
        // config must be a valid (empty) jag so `load_cache` succeeds and
        // `errorLoading` stays clear; the rest are dummy bytes that the
        // catch_unwind'd unpack paths tolerate.
        let bytes: Vec<u8> = if name == "config" {
            EMPTY_JAG.to_vec()
        } else {
            EMPTY_JAG_B.to_vec()
        };
        checksums[slot] = Packet::getcrc(&bytes, 0, bytes.len());
        bodies.push(bytes);
    }
    // /crc, then one GET per jag: an empty cache misses everything.
    let mut responses = vec![crc_body(&checksums)];
    responses.extend(bodies.clone());
    let (port, th, seen) = serve_in_order(responses);

    let mut c = client_with_cache(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: dir.to_str().unwrap().into(),
        members: true,
        lowmem: false,
    });
    c.http_port = port;
    c.fetch_retry_wait = Duration::from_millis(1);
    c.maininit();
    th.join().ok();
    assert!(c.already_started);
    assert!(!c.error_loading);
    assert_eq!(c.last_progress_percent, 100);
    // every jag landed on disk with the served bytes
    for (name, slot) in fetch {
        let bytes = std::fs::read(dir.join(name)).unwrap();
        assert_eq!(
            Packet::getcrc(&bytes, 0, bytes.len()),
            checksums[slot],
            "{name} was persisted with the fetched bytes"
        );
    }
    // /crc plus exactly one GET per jag, all over HTTP
    let paths = seen.lock().unwrap().clone();
    assert_eq!(paths.len(), 9);
    assert_eq!(paths[0], "/crc");
    for (name, _) in fetch {
        assert!(
            paths.iter().any(|p| p.starts_with(&format!("/{name}"))),
            "missing HTTP GET for {name}"
        );
    }
}

#[test]
fn maininit_retries_jag_get_after_crc_mismatch() {
    let dir = std::env::temp_dir().join("274-maininit-retry");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // title's on-disk bytes are stale, so its served checksum (for `fresh`)
    // forces an HTTP fetch; every other jag is a CRC hit.
    let fresh = EMPTY_JAG_B.to_vec();
    let mut checksums = [0i32; 9];
    let names = [
        "title",
        "config",
        "interface",
        "media",
        "versionlist",
        "textures",
        "wordenc",
        "sounds",
    ];
    for (i, name) in names.iter().enumerate() {
        let bytes = EMPTY_JAG.to_vec();
        std::fs::write(dir.join(name), &bytes).unwrap();
        checksums[i + 1] = if *name == "title" {
            Packet::getcrc(&fresh, 0, fresh.len())
        } else {
            Packet::getcrc(&bytes, 0, bytes.len())
        };
    }
    // /crc, then two title GETs: a wrong-CRC body first (the client must
    // discard the bytes and retry), then the correct ones.
    let (port, th, seen) = serve_in_order(vec![
        crc_body(&checksums),
        EMPTY_JAG.to_vec(),
        fresh.clone(),
    ]);

    let mut c = client_with_cache(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: dir.to_str().unwrap().into(),
        members: true,
        lowmem: false,
    });
    c.http_port = port;
    c.fetch_retry_wait = Duration::from_millis(1);
    c.maininit();
    th.join().ok();
    let title_gets = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|p| p.starts_with("/title"))
        .count();
    assert_eq!(
        title_gets, 2,
        "CRC mismatch must discard and retry the fetch"
    );
    assert!(c.already_started);
    assert_eq!(c.last_progress_percent, 100);
    // the retried fetch persisted the fresh title
    assert_eq!(std::fs::read(dir.join("title")).unwrap(), fresh);
}

/// A local web origin that accepts each connection and closes it without an
/// answer, so every fetch from it fails at once on every platform. An unused
/// port is not that: Windows retries a refused localhost connect for about
/// two seconds before it fails, which made the bounded-time checks below
/// measure the TCP stack instead of the retry budget.
fn dead_web_origin() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener binds");
    let port = listener
        .local_addr()
        .expect("bound listener has a local address")
        .port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            drop(stream);
        }
    });
    port
}

/// Java `getJagChecksums` (deob 11211-11268): `/crc` unreachable retries
/// with a per-second countdown and, past 10 failed attempts, shows
/// "Game updated - please reload page" forever. The port gives up at that
/// point with `error_loading` — a bounded failure, not the old ~7 min
/// silent block — and the Java message is what the loading bar shows.
#[test]
fn crc_unreachable_sets_error_loading_in_bounded_time() {
    let dir = std::env::temp_dir().join("274-crc-unreachable");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Every fetch attempt fails at once (see `dead_web_origin`), so the
    // whole 10-attempt retry budget is the countdown (small
    // `fetch_retry_wait` below).
    let dead = dead_web_origin();
    let mut c = client_with_cache(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: dir.to_str().unwrap().into(),
        members: true,
        lowmem: false,
    });
    c.http_port = dead;
    c.fetch_retry_wait = Duration::from_millis(1);
    let start = Instant::now();
    c.maininit();
    assert!(c.already_started);
    assert!(c.error_loading, "/crc unreachable must fail the load");
    assert_eq!(
        c.last_progress_message, "Game updated - please reload page",
        "the Java error path must be shown, not a silent retry"
    );
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "the /crc retry must be bounded (took {:?})",
        start.elapsed()
    );
}

/// The per-second countdown messages (TS 729-737) reach the progress
/// callback — that callback is the pump that keeps the headed window and
/// audio alive through the retry wait: `"{error} - Will retry in N secs."`
/// each second, then `"Game updated - please reload page"` at the cap.
#[test]
fn crc_retry_countdown_reports_java_messages() {
    let dir = std::env::temp_dir().join("274-crc-countdown");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dead = dead_web_origin();
    let mut c = client_with_cache(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: dir.to_str().unwrap().into(),
        members: true,
        lowmem: false,
    });
    c.http_port = dead;
    c.fetch_retry_wait = Duration::from_millis(1);
    let mut messages = Vec::new();
    c.maininit_with_progress(Some(&mut |_cl, m, _p| messages.push(m.to_string())));
    assert!(c.error_loading);
    assert!(
        messages
            .iter()
            .any(|m| m.starts_with("connection problem - Will retry in ")),
        "countdown messages must reach the progress callback: {messages:?}"
    );
    assert_eq!(
        messages.last().map(String::as_str),
        Some("Game updated - please reload page")
    );
}

#[test]
fn stop_during_crc_retry_countdown_aborts_before_the_next_retry() {
    let dir = std::env::temp_dir().join(format!(
        "274-crc-stop-{}-{:?}",
        std::process::id(),
        thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cleanup = dir.clone();
    let dead = dead_web_origin();
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(0);
    let (stop_tx, stop_rx) = std::sync::mpsc::sync_channel(0);
    let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);

    let worker = thread::spawn(move || {
        // The constructor's own `/crc` probe goes to the dead origin too,
        // so building the client is as fast as the countdown it waits for.
        let mut client = Client::new_with_revision_and_http_port(
            ClientConfig {
                host: "127.0.0.1".into(),
                port: 43594,
                cache_dir: dir.to_str().unwrap().into(),
                members: true,
                lowmem: false,
            },
            ClientRevision::R274,
            dead,
        );
        let mut entered = false;
        client.maininit_with_progress(Some(&mut |client, message, _| {
            if !entered && message.starts_with("connection problem - Will retry in ") {
                entered = true;
                entered_tx.send(()).unwrap();
                stop_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("stop signal after countdown handshake");
                client.shell.stop();
            }
        }));
        done_tx
            .send((client.shell.state, client.error_loading))
            .unwrap();
    });

    entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("client never entered the CRC retry countdown");
    stop_tx.send(()).unwrap();
    let (state, error_loading) = done_rx
        .recv_timeout(Duration::from_millis(1_500))
        .expect("stopped countdown waited for the five-second retry tick");
    assert_eq!(state, -2, "the callback stop owns the shell shutdown");
    assert!(
        !error_loading,
        "an operator stop is not an asset-loading failure"
    );
    worker.join().unwrap();
    std::fs::remove_dir_all(cleanup).unwrap();
}

/// The headed-load pump (item 1): the progress callback drives
/// `Renderer::draw_progress`, which polls and presents the window on every
/// progress point — including each `/crc` retry countdown tick. A windowed
/// `client-play` therefore stays responsive through a dead-server wait
/// instead of beachballing (and starving the cpal buffer).
#[test]
fn crc_retry_pumps_present_target() {
    let mut r = Renderer::new(false);
    let dir = std::env::temp_dir().join("274-crc-pump");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dead = dead_web_origin();
    let mut c = client_with_cache(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: dir.to_str().unwrap().into(),
        members: true,
        lowmem: false,
    });
    c.http_port = dead;
    c.fetch_retry_wait = Duration::from_millis(1);
    c.draw = true;
    let polls = Arc::new(AtomicUsize::new(0));
    let presents = Arc::new(AtomicUsize::new(0));
    let target = CountingTarget {
        polls: polls.clone(),
        presents: presents.clone(),
    };
    c.present = Some(Box::new(target));
    c.maininit_with_progress(Some(&mut |cl, m, p| r.draw_progress(cl, m, p)));
    assert!(c.error_loading);
    assert!(
        polls.load(Ordering::Relaxed) > 0 && presents.load(Ordering::Relaxed) > 0,
        "the load must pump the window: {} polls, {} presents",
        polls.load(Ordering::Relaxed),
        presents.load(Ordering::Relaxed)
    );
}

#[test]
fn maininit_clears_error_loading_from_new_unpack() {
    let dir = std::env::temp_dir().join("274-maininit-recover");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // A jag container with zero files parses as a valid (empty) config.
    let valid_config = vec![0u8, 0, 6, 0, 0, 6, 0, 0];
    let mut checksums = [0i32; 9];
    let names = [
        "title",
        "config",
        "interface",
        "media",
        "versionlist",
        "textures",
        "wordenc",
        "sounds",
    ];
    for (i, name) in names.iter().enumerate() {
        let bytes = if *name == "config" {
            b"garbage-config".to_vec()
        } else {
            EMPTY_JAG.to_vec()
        };
        std::fs::write(dir.join(name), &bytes).unwrap();
        checksums[i + 1] = if *name == "config" {
            Packet::getcrc(&valid_config, 0, valid_config.len())
        } else {
            Packet::getcrc(&bytes, 0, bytes.len())
        };
    }
    let mut c = client_with_cache(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: dir.to_str().unwrap().into(),
        members: true,
        lowmem: false,
    });
    assert!(
        c.error_loading,
        "invalid config on disk sets errorLoading in new"
    );
    // /crc, then /config{crc}: the only HTTP fetch, all other jags are hits.
    let (port, th, _seen) = serve_in_order(vec![crc_body(&checksums), valid_config.clone()]);
    c.http_port = port;
    c.fetch_retry_wait = Duration::from_millis(1);
    c.maininit();
    th.join().ok();
    assert!(
        !c.error_loading,
        "maininit repairing config must clear errorLoading"
    );
    assert!(c.already_started);
    assert_eq!(c.last_progress_percent, 100);
    assert_eq!(std::fs::read(dir.join("config")).unwrap(), valid_config);
}

#[test]
fn get_jag_file_crc_hit_skips_http() {
    let _r = Renderer::new(false);
    let dir = std::env::temp_dir().join("274-jag-hit");
    let _ = std::fs::create_dir_all(&dir);
    let bytes = b"not-a-real-jag-but-stable".to_vec();
    std::fs::write(dir.join("title"), &bytes).unwrap();
    let crc = Packet::getcrc(&bytes, 0, bytes.len());
    let mut checksums = [0i32; 9];
    checksums[1] = crc;
    // port 1 will fail if HTTP is attempted
    let got = Client::get_jag_file(
        dir.to_str().unwrap(),
        "127.0.0.1",
        1,
        "title",
        1,
        &checksums,
    );
    assert_eq!(got.as_deref(), Some(bytes.as_slice()));
}

#[test]
fn get_jag_file_http_persists() {
    let _r = Renderer::new(false);
    let dir = std::env::temp_dir().join("274-jag-http");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bytes = b"fetched-jag-bytes".to_vec();
    let crc = Packet::getcrc(&bytes, 0, bytes.len());
    let (port, h) = serve_once(bytes.clone());
    let mut checksums = [0i32; 9];
    checksums[1] = crc;
    let got = Client::get_jag_file(
        dir.to_str().unwrap(),
        "127.0.0.1",
        port,
        "title",
        1,
        &checksums,
    );
    h.join().unwrap();
    assert_eq!(got.as_deref(), Some(bytes.as_slice()));
    assert_eq!(std::fs::read(dir.join("title")).unwrap(), bytes);
}
