//! Task 4: `Client::from_shared` + socket-adopt (opcode 18). A `Client`
//! hands its live `ClientStream`/ISAAC cursor to another `Client`, and
//! `login(..., reconnect = true)` sends wrapper opcode **18** (server
//! response **15** keeps state) so a channel-head tune swaps net+sim
//! without a TCP drop. `from_shared` constructs over a shared `Arc<Cache>`
//! and iface template without an unpack or `/crc` probe. Ordinary clients in
//! these tests use a private empty cache and closed HTTP port; login cases
//! connect only to their explicit local test listeners.
#[path = "common/isolation.rs"]
mod isolation;

use isolation::IsolatedClient;

use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use client::client::{CheatAdmission, Client, ClientAdoptionError, ClientConfig, ClientRevision};
use client::config::{Cache, IfType, IfTypeMut};
use client::io::{ClientStream, Packet};

fn cfg() -> ClientConfig {
    ClientConfig {
        host: "127.0.0.1".into(),
        port: 0,
        cache_dir: String::new(),
        members: true,
        lowmem: false,
    }
}

/// One 274 login handshake over `s`: probe 14 + login-server byte, 8 probe
/// bytes, response 0, 8-byte seed, then assert the wrapper opcode (`16`
/// cold / `18` reconnect) and grant with `grant` (response 2 + staff +
/// mouse, or response 15 alone).
fn serve_login(s: &mut std::net::TcpStream, opcode: u8, grant: &[u8]) {
    let mut hdr = [0u8; 2];
    s.read_exact(&mut hdr)
        .expect("stream yields the expected bytes");
    assert_eq!(hdr[0], 14, "login server probe");
    for _ in 0..8 {
        let _ = s.write_all(&[0]);
    }
    s.write_all(&[0]).expect("stream write succeeds"); // response 0 → send seed
    s.write_all(&[0, 0, 0, 0, 0, 0, 0, 1])
        .expect("stream write succeeds");
    let mut buf = [0u8; 512];
    let n = s.read(&mut buf).expect("stream read succeeds");
    assert!(n > 0);
    assert_eq!(buf[0], opcode, "login wrapper opcode");
    s.write_all(grant).expect("stream write succeeds");
}

/// Host construct: one `Arc<Cache>`, the shared iface decode `Arc` and a
/// per-client mut-overlay template for every client — no `load_cache`
/// unpack, no `/crc` probe, `error_loading` false.
#[test]
fn from_shared_reuses_one_arc_without_unpack() {
    let tables = Arc::new(Cache::default());
    let template = Arc::new(vec![None, Some(Box::new(IfType::default()))]);
    let mut_template = vec![None, Some(Arc::new(IfTypeMut::default()))];
    let mut a = Client::from_shared(
        cfg(),
        Arc::clone(&tables),
        Arc::clone(&template),
        mut_template.clone(),
    );
    let b = Client::from_shared(
        cfg(),
        Arc::clone(&tables),
        Arc::clone(&template),
        mut_template,
    );
    assert!(Arc::ptr_eq(&a.cache, &b.cache));
    assert!(Arc::ptr_eq(&a.cache, &tables));
    // One decode table for every client: both clients point at the same
    // `Arc`, and the template Arc is the only strong owner of the decode.
    assert!(Arc::ptr_eq(&a.ifaces, &b.ifaces));
    assert!(Arc::ptr_eq(&a.ifaces, &template));
    assert!(!a.error_loading);
    assert!(!b.error_loading);
    assert!(!a.draw, "host construct starts unheaded");
    assert!(
        !a.world.as_deref().unwrap().overlay_mesh,
        "unheaded construct must not default overlay_mesh on (World::new does for unit tests)"
    );
    // hide stays per-client: a's write goes to a's dense `IfTypeMut`
    // overlay, so b's slot 1 must not reflect it (the shared decode and
    // the overlay template are both untouched).
    a.iface_mut(1).unwrap().hide = true;
    assert!(a.if_(1).unwrap().hide);
    assert!(!b.if_(1).unwrap().hide);
}

#[test]
fn shared_constructors_preserve_revision_and_arc_identity() {
    let cache = Arc::new(Cache::default());
    let ifaces = Arc::new(vec![None]);
    let ifaces_mut = Arc::new(vec![None]);
    let default_274 = Client::from_shared(
        cfg(),
        Arc::clone(&cache),
        Arc::clone(&ifaces),
        Arc::clone(&ifaces_mut),
    );
    let explicit_274 = Client::from_shared_with_revision(
        cfg(),
        Arc::clone(&cache),
        Arc::clone(&ifaces),
        Arc::clone(&ifaces_mut),
        ClientRevision::R274,
    );
    let explicit_289 = Client::from_shared_with_revision(
        cfg(),
        Arc::clone(&cache),
        Arc::clone(&ifaces),
        Arc::clone(&ifaces_mut),
        ClientRevision::R289,
    );

    assert_eq!(default_274.revision(), ClientRevision::R274);
    assert_eq!(explicit_274.revision(), ClientRevision::R274);
    assert_eq!(explicit_289.revision(), ClientRevision::R289);
    for client in [&default_274, &explicit_274, &explicit_289] {
        assert!(client.cache_from_shared);
        assert!(Arc::ptr_eq(&client.cache, &cache));
        assert!(Arc::ptr_eq(&client.ifaces, &ifaces));
        assert!(Arc::ptr_eq(client.ifaces_mut.base(), &ifaces_mut));
    }
}

/// Fifty slots share one IfTypeMut template Arc; a write copies only the
/// written slot into the writer's overrides and never detaches the template.
#[test]
fn mut_overlay_template_is_arc_until_first_write() {
    let tables = Arc::new(Cache::default());
    let template = Arc::new(vec![None, Some(Box::new(IfType::default()))]);
    let mut_template = Arc::new(vec![None, Some(Arc::new(IfTypeMut::default()))]);
    let mut a = Client::from_shared(
        cfg(),
        Arc::clone(&tables),
        Arc::clone(&template),
        Arc::clone(&mut_template),
    );
    let b = Client::from_shared(
        cfg(),
        Arc::clone(&tables),
        Arc::clone(&template),
        Arc::clone(&mut_template),
    );
    assert!(
        Arc::ptr_eq(a.ifaces_mut.base(), &mut_template),
        "from_shared must clone the Arc, not the vec"
    );
    assert!(Arc::ptr_eq(a.ifaces_mut.base(), b.ifaces_mut.base()));
    a.iface_mut(1).unwrap().hide = true;
    assert!(
        Arc::ptr_eq(a.ifaces_mut.base(), &mut_template),
        "a write must not detach A from the template"
    );
    assert_eq!(a.ifaces_mut.override_count(), 1);
    assert_eq!(b.ifaces_mut.override_count(), 0);
    assert!(a.if_(1).unwrap().hide);
    assert!(!b.if_(1).unwrap().hide);
}

/// A slot write must clone only the written overlay slot, not the whole
/// template: after A's first write, A's unwritten overlay slots still
/// alias the template's `IfTypeMut` allocations (per-slot COW), and B
/// still sees the template defaults.
#[test]
fn slot_write_cows_only_the_written_overlay_slot() {
    let tables = Arc::new(Cache::default());
    let template = Arc::new(vec![None, Some(Box::new(IfType::default()))]);
    let mut_template = Arc::new(vec![
        None,
        Some(Arc::new(IfTypeMut::default())),
        Some(Arc::new(IfTypeMut::default())),
    ]);
    let mut a = Client::from_shared(
        cfg(),
        Arc::clone(&tables),
        Arc::clone(&template),
        Arc::clone(&mut_template),
    );
    let b = Client::from_shared(
        cfg(),
        Arc::clone(&tables),
        Arc::clone(&template),
        Arc::clone(&mut_template),
    );
    a.iface_mut(1).unwrap().hide = true;
    // The write must not deep-clone the unwritten slot 2: A's overlay
    // still aliases the template's allocation there.
    assert!(
        std::ptr::eq(
            a.ifaces_mut.get(2).unwrap(),
            mut_template[2].as_deref().unwrap(),
        ),
        "unwritten overlay slots must stay shared after a COW"
    );
    // The written slot is per-client now; its template sibling is a
    // different allocation.
    assert!(!std::ptr::eq(
        a.ifaces_mut.get(1).unwrap(),
        mut_template[1].as_deref().unwrap(),
    ));
    assert!(a.if_(1).unwrap().hide);
    assert!(!b.if_(1).unwrap().hide);
}

/// The per-client mut overlay is a small dense struct, not a decode copy:
/// writing hide and an inv slot must never clone the decode's scripts/
/// children/strings onto the overlay (the `Arc` stays the same object and
/// `IfTypeMut` has no room for them).
#[test]
fn mut_overlay_is_small_and_decode_stays_ptr_eq_after_writes() {
    use std::sync::Arc;
    assert!(
        std::mem::size_of::<IfTypeMut>() * 3 < std::mem::size_of::<IfType>(),
        "the mut overlay must stay far smaller than the decode"
    );
    let tables = Arc::new(Cache::default());
    let template = Arc::new(vec![
        None,
        Some(Box::new(IfType {
            id: 1,
            r#type: 0,
            scripts: Some(vec![vec![1, 2, 3]]),
            children: Some(vec![2]),
            ..IfType::default()
        })),
    ]);
    let mut_template = vec![None, Some(Arc::new(IfTypeMut::default()))];
    let mut a = Client::from_shared(
        cfg(),
        Arc::clone(&tables),
        Arc::clone(&template),
        mut_template.clone(),
    );
    let b = Client::from_shared(
        cfg(),
        Arc::clone(&tables),
        Arc::clone(&template),
        mut_template,
    );
    // mutate hide + one inv slot
    {
        let m = a.iface_mut(1).unwrap();
        m.hide = true;
        m.link_obj_type = Some(vec![1, 0]);
        m.link_obj_number = Some(vec![7, 0]);
    }
    // the shared decode is untouched: same Arc, same component, and b sees
    // the decoded hide/scripts (not a's writes).
    assert!(Arc::ptr_eq(&a.ifaces, &b.ifaces));
    assert!(Arc::ptr_eq(&a.ifaces, &template));
    assert_eq!(
        a.if_(1).unwrap().scripts.as_ref().unwrap()[0],
        vec![1, 2, 3]
    );
    assert!(a.if_(1).unwrap().hide);
    assert!(!b.if_(1).unwrap().hide);
    assert_eq!(b.if_(1).unwrap().link_obj_type, &None);
}

/// The channel-head tune: `head` logs in cold, hands its live socket +
/// ISAAC cursors to a second `Client` built `from_shared`, and that client
/// reconnects wrapper opcode **18** over the **same** TCP (response **15**
/// keeps state). The server sees exactly one connection.
#[test]
fn adopt_reconnects_opcode_18_without_tcp_drop() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let server = {
        let accepted = Arc::clone(&accepted);
        thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            accepted.fetch_add(1, Ordering::SeqCst);
            // cold login (wrapper 16 → response 2)
            serve_login(&mut s, 16, &[2, 0, 0]);
            // the reconnect must ride the SAME socket (wrapper 18 →
            // response 15); a fresh TCP instead of the adopted socket
            // would land in the backlog watch below.
            serve_login(&mut s, 18, &[15]);
            listener.set_nonblocking(true).unwrap();
            for _ in 0..200 {
                match listener.accept() {
                    Ok(_) => {
                        accepted.fetch_add(1, Ordering::SeqCst);
                        return;
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => return,
                }
            }
        })
    };

    let mut head = IsolatedClient::new(ClientRevision::R274, None);
    head.config.host = addr.ip().to_string();
    head.config.port = addr.port();
    head.login("bob", "pw", false).unwrap();
    assert!(head.ingame);
    assert!(head.stream.is_some());

    // the tune: a fresh sim `Client` over the shared cache adopts the
    // live stream + ISAAC cursors; the source must not touch the socket.
    let mut sim = Client::from_shared(cfg(), Arc::new(Cache::default()), Arc::new(vec![]), vec![]);
    sim.config.host = addr.ip().to_string();
    sim.config.port = addr.port();
    assert!(sim.adopt_from(&mut head).is_ok());
    assert!(head.stream.is_none(), "handoff must detach the source");
    assert!(head.random_in.is_none());
    assert!(sim.stream.is_some(), "adopted socket must be live");
    assert!(sim.random_in.is_some(), "inbound ISAAC cursor must move");
    assert!(sim.out.random.is_some(), "outbound ISAAC cursor must move");
    assert!(sim.baton, "adopt arms the in-place opcode-18 reconnect");

    // response 15 keeps state: the marker must survive the reconnect (a
    // response-2 cold login would wipe it).
    sim.player_count = 7;
    sim.login("bob", "pw", true).unwrap();
    assert!(sim.ingame);
    assert_eq!(sim.last_login_reconnect, Some(true));
    assert!(sim.stream.is_some());
    assert_eq!(sim.player_count, 7, "response 15 must keep client state");
    assert!(!sim.baton, "baton is consumed by the login it arms");
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        1,
        "the reconnect must reuse the adopted TCP, not open a fresh one"
    );
    server.join().unwrap();
}

/// Adopting a `Client` with no live stream is refused without arming `baton`.
#[test]
fn adopt_without_live_stream_returns_typed_refusal() {
    let mut a = IsolatedClient::new(ClientRevision::R274, None);
    let mut b = IsolatedClient::new(ClientRevision::R274, None);
    assert_eq!(b.adopt_from(&mut a), Err(ClientAdoptionError::NoLiveStream));
    assert!(!b.baton);
    assert!(b.stream.is_none());
}

#[test]
fn adoption_rejects_general_output_packets_without_state_loss() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    for replace_target in [false, true] {
        for mut output in [Packet::new(vec![0; 100]), Packet::alloc(0)] {
            let mut target = IsolatedClient::new(ClientRevision::R274, None);
            target.ptype = 41;
            target.psize = 3;
            target.out.p1(0x5a);
            let mut source = IsolatedClient::new(ClientRevision::R274, None);
            source.stream =
                Some(ClientStream::connect(&address.ip().to_string(), address.port()).unwrap());
            let (server, _) = listener.accept().unwrap();
            source.ptype = 47;
            source.psize = 5;
            source.out.p1(0xa5);
            output.p1(0x7e);
            let refusal = if replace_target {
                target.out = output;
                ClientAdoptionError::TargetPacketNotOutbound
            } else {
                source.out = output;
                ClientAdoptionError::SourcePacketNotOutbound
            };
            let source_output = source.out.data()[..source.out.pos].to_vec();
            let target_output = target.out.data()[..target.out.pos].to_vec();
            let source_revision = source.revision();
            let target_revision = target.revision();

            assert_eq!(target.adopt_from(&mut source), Err(refusal));
            assert!(
                source.stream.is_some(),
                "the refused stream stays with source"
            );
            assert!(target.stream.is_none(), "the receiver stays disconnected");
            assert_eq!(source.revision(), source_revision);
            assert_eq!(target.revision(), target_revision);
            assert_eq!((source.ptype, source.psize), (47, 5));
            assert_eq!((target.ptype, target.psize), (41, 3));
            assert_eq!(&source.out.data()[..source.out.pos], source_output);
            assert_eq!(&target.out.data()[..target.out.pos], target_output);
            assert!(!target.baton);
            drop(server);
        }
    }
}

#[test]
fn unbound_adoption_requires_matching_transport_and_admission() {
    fn connected_client() -> (IsolatedClient, std::net::TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let mut client = IsolatedClient::new(ClientRevision::R274, None);
        client.stream =
            Some(ClientStream::connect(&address.ip().to_string(), address.port()).unwrap());
        let (server, _) = listener.accept().unwrap();
        (client, server)
    }

    let (mut source, source_server) = connected_client();
    let (mut target, target_server) = connected_client();
    source.set_transport(client::Transport::Wss);
    assert_eq!(
        target.adopt_from(&mut source),
        Err(ClientAdoptionError::ProfileMismatch)
    );
    assert!(source.stream.is_some());
    assert!(target.stream.is_some());
    drop(source_server);
    drop(target_server);

    let (mut source, source_server) = connected_client();
    let (mut target, target_server) = connected_client();
    source.set_cheat_admission(CheatAdmission::Granted);
    assert_eq!(
        target.adopt_from(&mut source),
        Err(ClientAdoptionError::ProfileMismatch)
    );
    assert!(source.stream.is_some());
    assert!(target.stream.is_some());
    drop(source_server);
    drop(target_server);
}
