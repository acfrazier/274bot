//! Task 18: OnDemand request worker.
//!
//! `new_unconnected` builds an OnDemand with no versionlist and no worker
//! thread; `request` queues into the client-side request list and
//! `remaining` counts it, exactly as Java/TS track `requests`. The socket
//! test drives the full worker pump against a mock engine ondemand socket.
use client::render::Renderer;
use std::io::Write;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use client::dash3d::Model;
use client::io::{JagFile, OnDemand};
#[path = "../src/test_support.rs"]
mod test_support;
use test_support::IsolatedEnvironment;

// Resetting and snapshot-loading models mutate the same process-wide stores.
// Match the isolation used by the interface-model integration fixtures.
static MODEL_STORE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_model_store() -> std::sync::MutexGuard<'static, ()> {
    MODEL_STORE_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn request_increments_remaining() {
    let _r = Renderer::new(false);
    let mut od = OnDemand::new_unconnected();
    assert_eq!(od.remaining(), 0);
    od.request(2, 0);
    assert_eq!(od.remaining(), 1);
}

#[test]
fn duplicate_request_is_deduplicated() {
    let _r = Renderer::new(false);
    let mut od = OnDemand::new_unconnected();
    od.request(2, 0);
    od.request(2, 0);
    assert_eq!(od.remaining(), 1);
}

#[test]
fn different_files_both_queue() {
    let _r = Renderer::new(false);
    let mut od = OnDemand::new_unconnected();
    od.request(2, 0);
    od.request(3, 100);
    assert_eq!(od.remaining(), 2);
}

fn tiny_versionlist() -> JagFile {
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("model_version", vec![0, 1]),
        ("anim_version", vec![0, 1]),
        ("midi_version", vec![0, 1]),
        ("map_version", vec![0, 1]),
        ("model_crc", vec![0, 0, 0, 0]),
        ("anim_crc", vec![0, 0, 0, 0]),
        ("midi_crc", vec![0, 0, 0, 0]),
        ("map_crc", vec![0, 0, 0, 0]),
    ];
    let entries: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (*n, d.as_slice())).collect();
    JagFile::new(jag(&entries))
}

fn new_ondemand(versionlist: &JagFile, cache_dir: &str, port: u16) -> OnDemand {
    OnDemand::new(
        versionlist,
        "127.0.0.1",
        port,
        cache_dir,
        Arc::new(AtomicBool::new(false)),
    )
    .expect("test versionlist has required OnDemand tables")
}

fn isolated_ondemand(
    environment: &IsolatedEnvironment,
    versionlist: &JagFile,
    port: u16,
) -> OnDemand {
    let cache_dir = environment.cache_dir();
    OnDemand::new(
        versionlist,
        environment.game_host(),
        port,
        &cache_dir,
        Arc::new(AtomicBool::new(false)),
    )
    .expect("test versionlist has required OnDemand tables")
}

#[test]
fn two_handles_share_one_worker_on_the_same_port() {
    let _r = Renderer::new(false);
    let versionlist = tiny_versionlist();
    let environment = IsolatedEnvironment::new(None);
    let port = environment.game_port();
    let host = environment.game_host();
    let od1 = isolated_ondemand(&environment, &versionlist, port);
    let od2 = isolated_ondemand(&environment, &versionlist, port);
    assert_eq!(OnDemand::live_workers_for(host, port), 1);
    drop(od1);
    assert_eq!(
        OnDemand::live_workers_for(host, port),
        1,
        "first drop must not Stop the hub"
    );
    drop(od2);
    assert_eq!(OnDemand::live_workers_for(host, port), 0);
}

/// A sibling that never requested the file must not see it on loop_request
/// (fan-out used to enqueue every Completed on every handle, including
/// archive-93 map prefetches).
#[test]
fn sibling_does_not_complete_a_file_it_did_not_request() {
    let _r = Renderer::new(false);
    use std::io::Read;
    use std::net::TcpListener;

    let versionlist = tiny_versionlist();
    let environment = IsolatedEnvironment::new(None);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let payload: &'static [u8] = b"midi bytes";
    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut b = [0u8; 1];
        sock.read_exact(&mut b).unwrap();
        sock.write_all(&[0; 8]).unwrap();
        let mut req = [0u8; 4];
        sock.read_exact(&mut req).unwrap();
        let mut body = gz(payload);
        body.extend_from_slice(&[0, 1]);
        let len = body.len() as u16;
        let mut chunk = vec![2, 0, 0, (len >> 8) as u8, len as u8, 0];
        chunk.extend_from_slice(&body);
        sock.write_all(&chunk).unwrap();
    });

    let mut asked = isolated_ondemand(&environment, &versionlist, port);
    let mut idle = isolated_ondemand(&environment, &versionlist, port);
    asked.request(2, 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got_asked = false;
    while Instant::now() < deadline {
        asked.run(false);
        idle.run(false);
        if asked.loop_request().is_some() {
            got_asked = true;
        }
        assert!(
            idle.loop_request().is_none(),
            "idle handle must not complete a file it never requested"
        );
        if got_asked {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    drop(asked);
    drop(idle);
    server.join().unwrap();
    assert!(got_asked, "the requesting handle must still complete");
}

/// `check_scene` waits on loc models via `Model::request_download` (the
/// process provider), not `OnDemand::request`. Completeds must still land
/// on the handle or scene_state stays 1.
#[test]
fn provider_model_request_completes_without_ondemand_request() {
    let _model_store = lock_model_store();
    let _r = Renderer::new(false);
    use std::io::Read;
    use std::net::TcpListener;

    Model::reset_for_tests();
    let versionlist = tiny_versionlist();
    let environment = IsolatedEnvironment::new(None);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let payload: &'static [u8] = b"model bytes";
    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut b = [0u8; 1];
        sock.read_exact(&mut b).unwrap();
        sock.write_all(&[0; 8]).unwrap();
        let mut req = [0u8; 4];
        sock.read_exact(&mut req).unwrap();
        assert_eq!(req[0], 0, "provider must request archive 0");
        let mut body = gz(payload);
        body.extend_from_slice(&[0, 1]);
        let len = body.len() as u16;
        let mut chunk = vec![0, 0, 0, (len >> 8) as u8, len as u8, 0];
        chunk.extend_from_slice(&body);
        sock.write_all(&chunk).unwrap();
    });

    let mut od = isolated_ondemand(&environment, &versionlist, port);
    Model::init(1, od.model_provider().expect("wired worker"));
    assert!(
        !Model::request_download(0),
        "missing model must queue through the provider"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got = false;
    while Instant::now() < deadline {
        od.run(false);
        if let Some(req) = od.loop_request() {
            assert_eq!(req.archive, 0);
            assert_eq!(req.file, 0);
            got = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    drop(od);
    server.join().unwrap();
    assert!(
        got,
        "Model::request_download Completeds must reach loop_request (scene-1 loc wait)"
    );
}

/// Title-screen and in-game slots share one worker flag: any in-game slot
/// keeps keepalive on. A trailing run(false) must not clear it.
#[test]
fn hub_ingame_is_or_of_live_handles() {
    let _r = Renderer::new(false);
    let versionlist = tiny_versionlist();
    let environment = IsolatedEnvironment::new(None);
    let port = environment.http_endpoint().0;
    let host = "127.0.0.1";
    let mut title = isolated_ondemand(&environment, &versionlist, port);
    let mut game = isolated_ondemand(&environment, &versionlist, port);
    title.run(false);
    game.run(true);
    assert!(
        OnDemand::hub_ingame_for(host, port),
        "one in-game handle must keep hub ingame"
    );
    title.run(false);
    assert!(
        OnDemand::hub_ingame_for(host, port),
        "a title-screen run(false) must not clear an in-game sibling"
    );
    game.run(false);
    assert!(
        !OnDemand::hub_ingame_for(host, port),
        "hub ingame clears when no handle is in game"
    );
    drop(title);
    drop(game);
}

/// Fifty slots requesting the same map must not open fifty update sockets.
#[test]
fn two_handles_dedupe_the_same_request_on_the_wire() {
    let _r = Renderer::new(false);
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    let versionlist = tiny_versionlist();
    let environment = IsolatedEnvironment::new(None);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepts = Arc::new(AtomicUsize::new(0));
    let accepts_t = Arc::clone(&accepts);
    let payload: &'static [u8] = b"midi bytes";
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut served = false;
        while Instant::now() < deadline {
            match listener.accept() {
                Ok((mut sock, _)) => {
                    accepts_t.fetch_add(1, AtomicOrdering::Relaxed);
                    sock.set_nonblocking(false).unwrap();
                    let mut b = [0u8; 1];
                    sock.read_exact(&mut b).unwrap();
                    assert_eq!(b[0], 15);
                    sock.write_all(&[0; 8]).unwrap();
                    let mut req = [0u8; 4];
                    sock.read_exact(&mut req).unwrap();
                    assert_eq!(req[0], 2);
                    let mut body = gz(payload);
                    body.extend_from_slice(&[0, 1]);
                    let len = body.len() as u16;
                    let mut chunk = vec![2, 0, 0, (len >> 8) as u8, len as u8, 0];
                    chunk.extend_from_slice(&body);
                    sock.write_all(&chunk).unwrap();
                    served = true;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("{e}"),
            }
        }
        assert!(served, "ondemand worker never connected");
    });

    let mut od1 = isolated_ondemand(&environment, &versionlist, port);
    let mut od2 = isolated_ondemand(&environment, &versionlist, port);
    od1.request(2, 0);
    od2.request(2, 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got1 = false;
    let mut got2 = false;
    while Instant::now() < deadline && !(got1 && got2) {
        od1.run(false);
        od2.run(false);
        if od1.loop_request().is_some() {
            got1 = true;
        }
        if od2.loop_request().is_some() {
            got2 = true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    drop(od1);
    drop(od2);
    server.join().unwrap();
    assert!(
        got1 && got2,
        "both handles must complete the shared download"
    );
    assert_eq!(
        accepts.load(AtomicOrdering::Relaxed),
        1,
        "one OnDemand socket for both handles"
    );
}

#[test]
fn drop_socket_on_one_handle_does_not_kill_the_hub() {
    let _r = Renderer::new(false);
    use std::io::Read;
    use std::net::TcpListener;

    let versionlist = tiny_versionlist();
    let environment = IsolatedEnvironment::new(None);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let payload: &'static [u8] = b"midi bytes";
    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut b = [0u8; 1];
        sock.read_exact(&mut b).unwrap();
        assert_eq!(b[0], 15);
        sock.write_all(&[0; 8]).unwrap();
        let mut req = [0u8; 4];
        sock.read_exact(&mut req).unwrap();
        let mut body = gz(payload);
        body.extend_from_slice(&[0, 1]);
        let len = body.len() as u16;
        let mut chunk = vec![2, 0, 0, (len >> 8) as u8, len as u8, 0];
        chunk.extend_from_slice(&body);
        sock.write_all(&chunk).unwrap();
        // A second accept would mean drop_socket tore the hub down.
        listener.set_nonblocking(true).unwrap();
        thread::sleep(Duration::from_millis(200));
        match listener.accept() {
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Ok(_) => panic!("drop_socket on one handle reopened the update socket"),
            Err(e) => panic!("{e}"),
        }
    });

    let od1 = isolated_ondemand(&environment, &versionlist, port);
    let mut od2 = isolated_ondemand(&environment, &versionlist, port);
    od1.drop_socket();
    od2.request(2, 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    let got = loop {
        od2.run(false);
        if let Some(req) = od2.loop_request() {
            break req.data;
        }
        if Instant::now() > deadline {
            panic!("hub request died after the other handle drop_socket");
        }
        thread::sleep(Duration::from_millis(10));
    };
    drop(od1);
    drop(od2);
    server.join().unwrap();
    assert_eq!(got.as_deref(), Some(payload));
}

/// The bot host prefetches every model on boot, not just the `model_use & 1`
/// "in-use" subset — so a random-event model (the Maze walls) is already
/// fetched when its loc is placed and `Model::load` never misses.
#[test]
fn request_all_models_requests_every_model() {
    let _r = Renderer::new(false);

    // 3 models; only model 0 carries the "in-use" bit.
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("model_version", vec![0, 1, 0, 1, 0, 1]),
        ("anim_version", vec![0, 1]),
        ("midi_version", vec![0, 1]),
        ("map_version", vec![0, 1]),
        ("model_crc", vec![0; 12]),
        ("anim_crc", vec![0, 0, 0, 0]),
        ("midi_crc", vec![0, 0, 0, 0]),
        ("map_crc", vec![0, 0, 0, 0]),
        ("model_index", vec![1, 0, 0]),
    ];
    let entries: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (*n, d.as_slice())).collect();
    let versionlist = JagFile::new(jag(&entries));

    let environment = IsolatedEnvironment::new(None);
    let port = environment.http_endpoint().0;

    // This test checks request selection, not the wire protocol. Stop the
    // worker before queuing requests so scheduling cannot start a handshake.
    let mut in_use = isolated_ondemand(&environment, &versionlist, port);
    let mut all = isolated_ondemand(&environment, &versionlist, port);
    in_use.stop();
    all.stop();

    in_use.request_in_use_models();
    assert_eq!(
        in_use.remaining(),
        1,
        "in-use prefetch requests only the flagged model"
    );

    all.request_all_models();
    assert_eq!(all.remaining(), 3, "boot prefetch must request every model");
}

/// The bot host reads the whole model store from the local cache (idx1) at
/// boot, no server round-trip — a random-event model (the Maze wall 783) is
/// loadable without any OnDemand request.
#[test]
fn unpack_models_from_cache_makes_a_random_event_model_loadable() {
    let _model_store = lock_model_store();
    let _r = Renderer::new(false);
    let environment = IsolatedEnvironment::new(None);
    let cache = client::cache_dir().display().to_string();
    if !std::path::Path::new(&format!("{cache}/versionlist")).is_file() {
        eprintln!("SKIP unpack_models_from_cache_makes_a_random_event_model_loadable: local engine versionlist is missing");
        return;
    }
    let versionlist = JagFile::new(std::fs::read(format!("{cache}/versionlist")).unwrap());
    let od = new_ondemand(&versionlist, &cache, environment.http_endpoint().0);

    let unpacked = od.unpack_models_from_cache(&cache);
    assert!(unpacked > 0, "the local cache must hold models");

    // 783 is loc 1489's (the Maze wall) shape-table model — the one that used
    // to be missing because its OnDemand fetch never landed before placement.
    assert!(
        client::dash3d::Model::load(783).is_some(),
        "model 783 must decode straight from the unpacked cache data"
    );
}

/// End-to-end worker pump against a mock engine ondemand socket: byte-15
/// handshake, 4-byte request (archive 2 / file 0 / urgent), and one chunk of
/// gzip + 2-byte version trailer, which the client gunzips on `loop_request`.
#[test]
fn worker_downloads_and_gunzips_from_ondemand_socket() {
    let _r = Renderer::new(false);
    use std::io::Read;
    use std::net::TcpListener;

    let files: Vec<(&str, Vec<u8>)> = vec![
        ("model_version", vec![0, 1]),
        ("anim_version", vec![0, 1]),
        ("midi_version", vec![0, 1]),
        ("map_version", vec![0, 1]),
        ("model_crc", vec![0, 0, 0, 0]),
        ("anim_crc", vec![0, 0, 0, 0]),
        ("midi_crc", vec![0, 0, 0, 0]),
        ("map_crc", vec![0, 0, 0, 0]),
    ];
    let entries: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (*n, d.as_slice())).collect();
    let versionlist = JagFile::new(jag(&entries));
    let environment = IsolatedEnvironment::new(None);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let payload: &'static [u8] = b"midi bytes";
    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut b = [0u8; 1];
        sock.read_exact(&mut b).unwrap();
        assert_eq!(b[0], 15, "ondemand handshake byte");
        sock.write_all(&[0; 8]).unwrap();
        let mut req = [0u8; 4];
        sock.read_exact(&mut req).unwrap();
        assert_eq!(req[0], 2, "archive");
        assert_eq!(u16::from_be_bytes([req[1], req[2]]), 0, "file");
        assert_eq!(req[3], 2, "urgent priority");
        // gzip(payload) + 2-byte version trailer, served as one part
        let mut body = gz(payload);
        body.extend_from_slice(&[0, 1]);
        let len = body.len() as u16;
        let mut chunk = vec![2, 0, 0, (len >> 8) as u8, len as u8, 0];
        chunk.extend_from_slice(&body);
        sock.write_all(&chunk).unwrap();
    });

    let mut od = isolated_ondemand(&environment, &versionlist, port);
    od.request(2, 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    let got = loop {
        od.run(false);
        if let Some(req) = od.loop_request() {
            break req.data;
        }
        if Instant::now() > deadline {
            panic!("ondemand worker did not complete the request");
        }
        thread::sleep(Duration::from_millis(10));
    };
    server.join().unwrap();
    assert_eq!(got.as_deref(), Some(payload));
}

/// Task 10: after `drop_socket` the worker must reopen the ondemand socket
/// immediately — no 4 s `socket_open_time` gate and no 750-cycle dead-socket
/// wait. The server accepts two connections on the same listener: the first
/// is served and left to the worker's `drop_socket` to close; the second
/// (a reconnect) is served right after.
#[test]
fn worker_reopens_socket_immediately_after_drop_socket() {
    let _r = Renderer::new(false);
    use std::io::Read;
    use std::net::TcpListener;

    let files: Vec<(&str, Vec<u8>)> = vec![
        ("model_version", vec![0, 1]),
        ("anim_version", vec![0, 1]),
        ("midi_version", vec![0, 1]),
        ("map_version", vec![0, 1]),
        ("model_crc", vec![0, 0, 0, 0]),
        ("anim_crc", vec![0, 0, 0, 0]),
        ("midi_crc", vec![0, 0, 0, 0]),
        ("map_crc", vec![0, 0, 0, 0]),
    ];
    let entries: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (*n, d.as_slice())).collect();
    let versionlist = JagFile::new(jag(&entries));
    let environment = IsolatedEnvironment::new(None);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let payload: &'static [u8] = b"midi bytes";
    let server = thread::spawn(move || {
        for round in 0..2 {
            let (mut sock, _) = listener.accept().unwrap();
            let mut b = [0u8; 1];
            sock.read_exact(&mut b).unwrap();
            assert_eq!(b[0], 15, "ondemand handshake byte (round {round})");
            sock.write_all(&[0; 8]).unwrap();
            let mut req = [0u8; 4];
            sock.read_exact(&mut req).unwrap();
            assert_eq!(req[0], 2, "archive");
            assert_eq!(u16::from_be_bytes([req[1], req[2]]), 0, "file");
            assert_eq!(req[3], 2, "urgent priority");
            let mut body = gz(payload);
            body.extend_from_slice(&[0, 1]);
            let len = body.len() as u16;
            let mut chunk = vec![2, 0, 0, (len >> 8) as u8, len as u8, 0];
            chunk.extend_from_slice(&body);
            sock.write_all(&chunk).unwrap();
        }
    });

    let mut od = isolated_ondemand(&environment, &versionlist, port);

    // One full download cycle, polling the OnDemand pump like the client
    // main loop; `None` when the deadline passes without a completion.
    let fetch = |od: &mut OnDemand, deadline: Duration| -> Option<Vec<u8>> {
        od.request(2, 0);
        let deadline = Instant::now() + deadline;
        loop {
            od.run(false);
            if let Some(req) = od.loop_request() {
                return req.data;
            }
            if Instant::now() > deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(10));
        }
    };

    let first = fetch(&mut od, Duration::from_secs(5));
    assert_eq!(first.as_deref(), Some(payload));

    // Logout drops the engine update connection; the worker must drop its
    // stream and reopen on the next request without the 4 s gate.
    od.drop_socket();
    let second = fetch(&mut od, Duration::from_millis(1500));
    assert_eq!(second.as_deref(), Some(payload));

    server.join().unwrap();
}

/// Task 12 fix: a prefetched (non-urgent) archive-0 model must still be
/// posted to `completed` so `Client::on_demand_loop` can `Model::unpack` it.
/// Java persists every completed file to its local cache and re-reads it on
/// the next `handleQueue`; this port never writes the cache, so dropping
/// non-urgent completions would discard every prefetched model and first-
/// login `get_temp_model` would still network-fetch.
#[test]
fn prefetched_archive0_model_posts_to_completed() {
    let _r = Renderer::new(false);
    use std::io::Read;
    use std::net::TcpListener;

    let files: Vec<(&str, Vec<u8>)> = vec![
        // g2 table, two entries: file 0 version 0, file 1 version 1.
        ("model_version", vec![0, 0, 0, 1]),
        ("anim_version", vec![0, 1]),
        ("midi_version", vec![0, 1]),
        ("map_version", vec![0, 1]),
        // g4 table, two entries so `validate` can index file 1.
        ("model_crc", vec![0, 0, 0, 0, 0, 0, 0, 0]),
        ("anim_crc", vec![0, 0, 0, 0]),
        ("midi_crc", vec![0, 0, 0, 0]),
        ("map_crc", vec![0, 0, 0, 0]),
    ];
    let entries: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (*n, d.as_slice())).collect();
    let versionlist = JagFile::new(jag(&entries));
    let environment = IsolatedEnvironment::new(None);

    // `prefetch_priority` only engages when a local cache exists.
    let cache_dir = std::path::PathBuf::from(environment.cache_dir());
    std::fs::write(cache_dir.join("main_file_cache.dat"), b"").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let payload: &'static [u8] = b"model bytes";
    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut b = [0u8; 1];
        sock.read_exact(&mut b).unwrap();
        assert_eq!(b[0], 15, "ondemand handshake byte");
        sock.write_all(&[0; 8]).unwrap();
        let mut req = [0u8; 4];
        sock.read_exact(&mut req).unwrap();
        assert_eq!(req[0], 0, "archive 0");
        assert_eq!(u16::from_be_bytes([req[1], req[2]]), 1, "file 1");
        assert_eq!(req[3], 1, "prefetch, not urgent, not ingame");
        // gzip(payload) + 2-byte version trailer, served as one part
        let mut body = gz(payload);
        body.extend_from_slice(&[0, 1]);
        let len = body.len() as u16;
        let mut chunk = vec![0, 0, 1, (len >> 8) as u8, len as u8, 0];
        chunk.extend_from_slice(&body);
        sock.write_all(&chunk).unwrap();
    });

    let mut od = isolated_ondemand(&environment, &versionlist, port);
    od.prefetch_priority(0, 1, 5);
    let deadline = Instant::now() + Duration::from_secs(5);
    let got = loop {
        od.run(false);
        if let Some(req) = od.loop_request() {
            break req.data;
        }
        if Instant::now() > deadline {
            panic!("prefetched model never posted to completed");
        }
        thread::sleep(Duration::from_millis(10));
    };
    server.join().unwrap();
    assert_eq!(got.as_deref(), Some(payload));
}

/// Java `Client.maininit` 5206-5210 urgent-`request`s only `getModelUse & 1`.
/// Prefetchable models (`model_use_priority != 0`) outnumber that set, so the
/// red bar must not `request` the rest. Extra files go through
/// `prefetchPriority` and do not count in `remaining()`.
#[test]
fn bar_urgent_models_are_in_use_bit_only() {
    let _r = Renderer::new(false);
    let environment = IsolatedEnvironment::new(None);
    let cache = client::cache_dir().display().to_string();
    let path = format!("{cache}/versionlist");
    if !std::path::Path::new(&path).is_file() {
        eprintln!(
            "SKIP bar_urgent_models_are_in_use_bit_only: local engine versionlist is missing"
        );
        return;
    }
    let versionlist = JagFile::new(std::fs::read(&path).unwrap());
    let mut od = new_ondemand(&versionlist, &cache, environment.http_endpoint().0);
    od.request_in_use_models();
    let bar = od.remaining();
    let prefetchable = (0..od.get_file_count(0))
        .filter(|&i| OnDemand::model_use_priority(od.get_model_use(i)) != 0)
        .count();
    assert!(
        bar < prefetchable,
        "Java waits remaining()==0 only for getModelUse&1 ({bar}); other use bits ({prefetchable}) prefetch after title"
    );
    od.prefetch_extra_files(true, false);
    assert_eq!(
        od.remaining(),
        bar,
        "prefetchPriority must not count in remaining(); extra files download on the title"
    );
}

/// Java `prefetchPriority` skips a CRC-valid FileStream copy (no extra-files
/// bar). This port never writes idx, so `Model::unpack` only happens on
/// `Completed`. A cache-hit extra model (not `getModelUse & 1`) must still
/// post archive-0 data so first login can `Model::load` it. The engine pack
/// keeps `main_file_cache.dat` in `pack/`, one directory above `--cache`
/// `pack/client`.
#[test]
fn prefetch_cache_hit_posts_extra_model_for_unpack() {
    let _r = Renderer::new(false);
    let environment = IsolatedEnvironment::new(None);
    let cache = client::cache_dir().display().to_string();
    let path = format!("{cache}/versionlist");
    if !std::path::Path::new(&path).is_file() {
        eprintln!("SKIP prefetch_cache_hit_posts_extra_model_for_unpack: local engine versionlist is missing");
        return;
    }
    let versionlist = JagFile::new(std::fs::read(&path).unwrap());
    let mut od = new_ondemand(&versionlist, &cache, environment.http_endpoint().0);
    let extra = (0..od.get_file_count(0)).find(|&i| {
        let bits = od.get_model_use(i);
        bits & 1 == 0 && OnDemand::model_use_priority(bits) != 0
    });
    let Some(extra) = extra else {
        return;
    };
    od.prefetch_extra_files(true, false);
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut got = false;
    while Instant::now() < deadline {
        od.run(false);
        while let Some(req) = od.loop_request() {
            if req.archive == 0
                && req.file == extra
                && req.data.as_ref().is_some_and(|d| !d.is_empty())
            {
                got = true;
            }
        }
        if got {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        got,
        "prefetch cache-hit of extra model {extra} must complete with bytes for Model::unpack"
    );
}

/// Versionlist jag in the engine pack layout (bzip2 per file, like the
/// `jag` helper in tests/graphics.rs).
fn jag(files: &[(&str, &[u8])]) -> Vec<u8> {
    let packed: Vec<Vec<u8>> = files.iter().map(|(_, d)| bz2(d)).collect();
    let data_len: usize = packed.iter().map(|d| d.len()).sum();
    let total = (8 + 10 * files.len() + data_len) as i32;
    let mut out = Vec::new();
    g3(&mut out, total);
    g3(&mut out, total);
    out.push((files.len() >> 8) as u8);
    out.push(files.len() as u8);
    for ((name, data), packed_data) in files.iter().zip(packed.iter()) {
        out.extend_from_slice(&JagFile::gen_hash(name).to_be_bytes());
        g3(&mut out, data.len() as i32);
        g3(&mut out, packed_data.len() as i32);
    }
    for d in &packed {
        out.extend_from_slice(d);
    }
    out
}

fn bz2(data: &[u8]) -> Vec<u8> {
    let mut enc = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
    enc.write_all(data).expect("gzip encoder accepts input");
    let out = enc.finish().expect("gzip encoder finishes");
    assert!(out.starts_with(b"BZh"));
    out[4..].to_vec()
}

fn g3(out: &mut Vec<u8>, value: i32) {
    out.push((value >> 16) as u8);
    out.push((value >> 8) as u8);
    out.push(value as u8);
}

fn gz(data: &[u8]) -> Vec<u8> {
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(data).expect("gzip encoder accepts input");
    enc.finish().expect("gzip encoder finishes")
}
