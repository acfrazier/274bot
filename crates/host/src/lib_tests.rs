use super::*;
use api::identity::SlotKeyMinter;
use api::interact::RUN_ORB_IFACE;
use client::dash3d::TerrainOverlayShape;
use client::io::ClientProt;
use client::render::Renderer;
use std::sync::{OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Instant;

/// Force the wgpu backend's process-wide init to fail so every
/// renderer this test process constructs lands on `CpuBackend` (the
/// client's documented `R274_TEST_FORCE_NO_GPU` test hook): the host's
/// GPU-first default must not open a real device inside
/// `cargo test -p host`. Once set, the client caches the failure, so
/// the first renderer construction wins — call before any test
/// constructs one.
static FORCE_CPU_BACKEND: OnceLock<()> = OnceLock::new();

/// `BOT_CPU` is a process-wide override, and `client_frame` reads it every
/// tick: a drawing slot whose answer changes between two ticks rebuilds its
/// head and repaints at once (a backend flip). So the two tests that set or
/// clear it hold the write side while every other test that runs frames
/// holds the read side (through [`force_cpu_backend`]); otherwise a test's
/// watch-rate paint counts moved whenever one of them ran beside it.
static BOT_CPU_ENV: RwLock<()> = RwLock::new(());

fn bot_cpu_env_write() -> RwLockWriteGuard<'static, ()> {
    BOT_CPU_ENV.write().unwrap_or_else(PoisonError::into_inner)
}

fn init_cpu_backend() {
    FORCE_CPU_BACKEND.get_or_init(|| {
        std::env::set_var("R274_TEST_FORCE_NO_GPU", "1");
        Renderer::set_prefer_gpu(true);
    });
}

/// [`init_cpu_backend`] plus the shared side of the `BOT_CPU` lock: keep
/// the returned guard for the whole test (`let _cpu = ...`).
fn force_cpu_backend() -> RwLockReadGuard<'static, ()> {
    init_cpu_backend();
    BOT_CPU_ENV.read().unwrap_or_else(PoisonError::into_inner)
}

fn cfg() -> ClientConfig {
    ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: "/tmp".into(),
        members: true,
        lowmem: true,
    }
}

/// The render envelope a spawned slot gets: a fresh `SlotKey` and its
/// output mailbox. A drawing slot attaches its head to the process render
/// service through it; one key per envelope, as Play mints one per worker.
fn slot_render(buf: &Arc<FrameBuf>) -> SlotRender {
    static SLOTS: SlotKeyMinter = SlotKeyMinter::new();
    let (wake, _park) = wake_channel();
    SlotRender::new(
        SLOTS.mint().expect("test slot key"),
        Arc::clone(buf),
        Arc::new(wake),
    )
}

#[test]
fn prepare_client_shares_arc_and_clears_error_loading() {
    let cache = Arc::new(Cache::default());
    let a = prepare_client(cfg(), 1, Arc::clone(&cache), Arc::new(vec![]), Vec::new());
    let b = prepare_client(cfg(), 2, Arc::clone(&cache), Arc::new(vec![]), Vec::new());
    assert!(Arc::ptr_eq(&a.cache, &b.cache));
    assert!(Arc::ptr_eq(&a.cache, &cache));
    assert!(!a.error_loading);
    assert!(!b.error_loading);
    assert_eq!(a.login_uid, 1);
    assert_eq!(b.login_uid, 2);
}

#[test]
fn slot_rebuilds_from_drain_dirty_not_post_drain_pump_dirty() {
    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let mut slot = SlotLoop::new();
    client.gens.npc = 1;
    let result = slot.after_drain(&mut client);
    assert!(result.dirty.npc);
    assert_eq!(slot.snapshot.gens().npc, 1);
    assert_eq!(slot.pump.dirty(client.gens), DirtyFamilies::default());
}

/// The drain's dirty flags must feed `publish_snapshot` for the four new
/// families too, or `snapshot.gens().{iface,camera,map_flag,world}`
/// stay permanently 0 (the snapshot views rely on this path).
#[test]
fn drain_rebuilds_the_four_new_families() {
    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let mut slot = SlotLoop::new();

    client.gens.iface = 1;
    let result = slot.after_drain(&mut client);
    assert!(result.dirty.iface);
    assert_eq!(
        slot.snapshot.gens().iface,
        1,
        "drain must rebuild the iface family"
    );

    client.gens.camera = 1;
    let result = slot.after_drain(&mut client);
    assert!(result.dirty.camera);
    assert_eq!(
        slot.snapshot.gens().camera,
        1,
        "drain must rebuild the camera family"
    );

    client.gens.map_flag = 1;
    let result = slot.after_drain(&mut client);
    assert!(result.dirty.map_flag);
    assert_eq!(
        slot.snapshot.gens().map_flag,
        1,
        "drain must rebuild the map_flag family"
    );

    client.gens.world = 1;
    let result = slot.after_drain(&mut client);
    assert!(result.dirty.world);
    assert_eq!(
        slot.snapshot.gens().world,
        1,
        "drain must rebuild the world family"
    );
}

/// The drain's iface/inv flags must rebuild the iface-derived
/// snapshot families too, or the host path (as opposed to the scenario
/// runner's `GameSnapshot::rebuild`) would keep their views
/// permanently empty.
#[test]
fn drain_rebuilds_the_iface_derived_families() {
    use client::config::if_type::ComponentType;

    let mut ifaces = vec![None; 1000];
    ifaces[500] = Some(Box::new(IfType {
        id: 500,
        r#type: ComponentType::TYPE_INV,
        obj_ops: true,
        ..IfType::default()
    }));
    let mut ifaces_mut = vec![None; 1000];
    ifaces_mut[500] = Some(Arc::new(IfTypeMut {
        link_obj_type: Some(vec![4, 5, 0]),
        link_obj_number: Some(vec![1, 100, 0]),
        ..IfTypeMut::default()
    }));
    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(ifaces),
        ifaces_mut,
    );
    client.side_icon[3] = 500;
    client.ingame = true;
    let mut slot = SlotLoop::new();

    client.gens.iface = 1;
    client.gens.inv = 1;
    let result = slot.after_drain(&mut client);
    assert!(result.dirty.iface);
    assert!(result.dirty.inv);
    assert_eq!(
        slot.snapshot.inventory().len(),
        2,
        "an iface/inv drain must rebuild the inventory family"
    );
    assert_eq!(slot.snapshot.inventory_size(), 3);

    // A quiet drain leaves the snapshot gens alone: unchanged gens do not
    // re-mark anything dirty.
    let result = slot.after_drain(&mut client);
    assert!(!result.dirty.any());
}

#[test]
fn logout_drain_resets_snapshot_instead_of_republishing_retained_client_state() {
    use client::client::{ClientNpc, ClientPlayer};

    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    client.ingame = true;
    client.scene_state = 2;
    client.local_player = Some(ClientPlayer::at(5, 6));
    client.npc[7] = Some(Box::new(ClientNpc::default()));
    client.npc_ids[0] = 7;
    client.npc_count = 1;
    client.bump_gens(client::io::ServerProt::REBUILD_NORMAL);

    let mut slot = SlotLoop::new();
    slot.after_drain(&mut client);
    assert_eq!(slot.snapshot.npcs().len(), 1);
    assert!(slot.snapshot.local_player().is_some());
    assert!(slot.snapshot.ingame());

    client.logout();
    let reset_gens = client.gens;
    assert!(
        client.npc[7].is_some(),
        "logout retains the client actor table"
    );
    let result = slot.after_drain(&mut client);

    assert!(result.dirty.npc && result.dirty.player && result.dirty.inv);
    assert_eq!(slot.snapshot.gens().npc, reset_gens.npc);
    assert_eq!(slot.snapshot.gens().player, reset_gens.player);
    assert!(slot.snapshot.npcs().is_empty());
    assert!(slot.snapshot.local_player().is_none());
    assert!(slot.snapshot.players().is_empty());
    assert!(slot.snapshot.inv().is_empty());
    assert_eq!(slot.snapshot.tick(), 0);
    assert!(!slot.snapshot.ingame());
    assert!(!slot.snapshot.attached());

    // A reconnect grant alone does not republish retained tables. Only a
    // packet beyond the reset watermark may make its family current.
    client.ingame = true;
    client.scene_state = 2;
    let quiet = slot.after_drain(&mut client);
    assert!(!quiet.dirty.any());
    assert!(slot.snapshot.npcs().is_empty());
    assert!(slot.snapshot.local_player().is_none());

    let mut player = client::io::Packet::new(vec![0xe0, 0x50, 0xc0, 0]);
    client.psize = 4;
    client.handle_packet(client::io::ServerProt::PLAYER_INFO, &mut player);
    let fresh = slot.after_drain(&mut client);
    assert_eq!(fresh.packet_delta, 1);
    assert!(slot.snapshot.local_player().is_some());
    assert!(slot.snapshot.npcs().is_empty());
    assert_eq!(slot.snapshot.tick(), 1);
}

/// Drive the real handshake so the client records its grant watermark.
fn reconnect_grant(client: &mut Client) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    client.config.port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut header = [0; 2];
        stream.read_exact(&mut header).unwrap();
        assert_eq!(header[0], 14);
        stream.write_all(&[0; 17]).unwrap();
        stream.read_exact(&mut header).unwrap();
        assert_eq!(header[0], 18);
        let mut login = vec![0; header[1] as usize];
        stream.read_exact(&mut login).unwrap();
        stream.write_all(&[15]).unwrap();
    });
    client.login("snapshot", "test", true).unwrap();
    server.join().unwrap();
}

#[test]
fn successful_reconnect_generation_resets_snapshot_while_ingame_stays_true() {
    use client::client::{ClientNpc, ClientPlayer};
    use client::io::ServerProt;

    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    client.ingame = true;
    client.scene_state = 2;
    client.local_player = Some(ClientPlayer::at(5, 6));
    client.npc[7] = Some(Box::new(ClientNpc::default()));
    client.npc_ids[0] = 7;
    client.npc_count = 1;
    client.map_build_base_x = 3200;
    client.map_build_base_z = 3201;
    client.minusedlevel = 1;
    client.collision[1].add_wall(5, 6, 0, 0, false);
    install_revision_snapshot_ifaces(&mut client);
    dispatch_packet(
        &mut client,
        ServerProt::UPDATE_INV_FULL,
        vec![0, 3, 1, 0, 1, 2],
    );
    client.bump_gens(ServerProt::REBUILD_NORMAL);

    let mut pump = Pump::new();
    let mut snapshot = GameSnapshot::new();
    publish_snapshot(&mut snapshot, &client, pump.drain_client(&client));
    assert_eq!(snapshot.npcs().len(), 1);
    assert!(snapshot.local_player().is_some());
    assert_eq!(snapshot.inv_count(0), 2);
    assert!(snapshot.scene().available);

    // A response-15 reconnect does not set ingame false or clear actor
    // tables. The successful-session generation is the only reliable
    // boundary available to the host.
    let scene_gen = client.gens.scene;
    reconnect_grant(&mut client);
    let result = pump.drain_client(&client);
    publish_snapshot(&mut snapshot, &client, result);

    assert!(result.session_changed);
    assert_eq!(
        client.gens.scene, scene_gen,
        "grant must not invent a scene gen"
    );
    assert!(snapshot.npcs().is_empty());
    assert!(snapshot.local_player().is_none());
    assert!(snapshot.inv().is_empty());
    assert_eq!(snapshot.tick(), 0);
    assert!(snapshot.ingame());
    assert_eq!(snapshot.gens().session, client.gens.session);

    let scene = snapshot.scene();
    assert!(
        scene.available,
        "the retained current collision map is usable"
    );
    assert_eq!((scene.base_x, scene.base_z, scene.level), (3200, 3201, 1));
    assert_eq!(
        scene.collision_flags,
        client.collision[1]
            .flags
            .iter()
            .flatten()
            .copied()
            .collect::<Vec<_>>()
    );
}

#[test]
fn npc_info_publication_advances_across_drains_and_resets_at_reconnect() {
    use client::client::{ClientNpc, ClientPlayer};
    use client::io::ServerProt;

    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    client.ingame = true;
    client.scene_state = 2;
    client.local_player = Some(ClientPlayer::at(5, 6));
    client.npc[7] = Some(Box::new(ClientNpc::at(8, 6)));
    client.npc_ids[0] = 7;
    client.npc_count = 1;
    let mut pump = Pump::new();
    let mut snapshot = GameSnapshot::new();

    // One retained NPC, no movement or mask. Even unchanged rows get a new
    // packet generation and invalidate references captured before this packet.
    for generation in 1..=2 {
        dispatch_packet(&mut client, ServerProt::NPC_INFO, vec![1, 0]);
        publish_snapshot(&mut snapshot, &client, pump.drain_client(&client));
        assert_eq!(client.gens.npc_info, generation);
        assert_eq!(snapshot.gens().npc_info, generation);
        assert_eq!(snapshot.npcs().len(), 1);
        assert_eq!(snapshot.tick(), 0, "NPC_INFO is not a game tick");
    }
    publish_snapshot(&mut snapshot, &client, pump.drain_client(&client));
    assert_eq!(snapshot.gens().npc_info, 2, "a quiet drain adds no packet");

    reconnect_grant(&mut client);
    let start = client.session_start_gens();
    let drain = pump.drain_client(&client);
    assert!(drain.session_changed);
    publish_snapshot(&mut snapshot, &client, drain);
    assert_eq!(snapshot.gens().npc_info, start.npc_info);
    assert_eq!(snapshot.gens().session, start.session);
    assert!(snapshot.npcs().is_empty(), "retained rows stay unavailable");

    dispatch_packet(&mut client, ServerProt::NPC_INFO, vec![1, 0]);
    publish_snapshot(&mut snapshot, &client, pump.drain_client(&client));
    assert_eq!(snapshot.gens().npc_info, start.npc_info + 1);
    assert_eq!(snapshot.npcs().len(), 1);

    // Packets after the next grant can also arrive before its first drain.
    reconnect_grant(&mut client);
    let start = client.session_start_gens();
    dispatch_packet(&mut client, ServerProt::NPC_INFO, vec![1, 0]);
    let drain = pump.drain_client(&client);
    assert!(drain.session_changed);
    publish_snapshot(&mut snapshot, &client, drain);
    assert_eq!(snapshot.gens().npc_info, start.npc_info + 1);
    assert_eq!(snapshot.gens().session, start.session);
    assert_eq!(snapshot.npcs().len(), 1);
}

#[test]
fn rebuild_invalidation_refreshes_player_view_without_inventing_tick() {
    use client::client::ClientPlayer;
    use client::io::{Packet, ServerProt};

    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    client.ingame = true;
    client.local_player = Some(ClientPlayer::at(10, 10));
    let mut rebuild = Packet::new(vec![0, 50, 0, 50]);
    client.psize = 4;
    client.handle_packet(ServerProt::REBUILD_NORMAL, &mut rebuild);

    let mut slot = SlotLoop::new();
    let result = slot.after_drain(&mut client);

    assert!(result.dirty.player && result.dirty.scene);
    assert_eq!(result.packet_delta, 0);
    assert_eq!(slot.snapshot.base(), Some((352, 352)));
    assert_eq!(slot.snapshot.tick(), 0);
}

fn bit_packet(fields: &[(usize, u32)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut position = 0;
    for &(width, value) in fields {
        assert!(value < (1 << width));
        for shift in (0..width).rev() {
            if position % 8 == 0 {
                bytes.push(0);
            }
            *bytes.last_mut().unwrap() |= (((value >> shift) & 1) as u8) << (7 - position % 8);
            position += 1;
        }
    }
    bytes
}

fn dispatch_packet(client: &mut Client, opcode: i32, bytes: Vec<u8>) {
    use client::io::Packet;

    client.psize = bytes.len() as i32;
    let mut packet = Packet::new(bytes);
    packet.set_frame_end(client.psize as usize);
    client.handle_packet(opcode, &mut packet);
    assert_eq!(packet.pos, client.psize as usize);
    assert!(client.ingame, "fixture packet must not T2/logout");
}

fn install_revision_snapshot_ifaces(client: &mut Client) {
    use client::config::if_type::ComponentType;

    client.set_iface(
        3,
        IfType {
            id: 3,
            r#type: ComponentType::TYPE_INV,
            obj_ops: true,
            ..IfType::default()
        },
    );
    client.set_iface_mut(
        3,
        IfTypeMut {
            link_obj_type: Some(vec![0; 260]),
            link_obj_number: Some(vec![0; 260]),
            ..IfTypeMut::default()
        },
    );
    client.side_icon[3] = 3;
    client.set_iface(
        11,
        IfType {
            id: 11,
            layer_id: 11,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![13]),
            ..IfType::default()
        },
    );
    client.set_iface(12, IfType::default());
    client.set_iface(
        13,
        IfType {
            id: 13,
            layer_id: 11,
            r#type: ComponentType::TYPE_INV,
            iop: [Some("Withdraw 1".into()), None, None, None, None],
            ..IfType::default()
        },
    );
    client.set_iface_mut(
        13,
        IfTypeMut {
            link_obj_type: Some(vec![0; 4]),
            link_obj_number: Some(vec![0; 4]),
            ..IfTypeMut::default()
        },
    );
}

fn qualify_decoder_to_host_snapshot(revision: client::client::ClientRevision) {
    use client::client::{ClientNpc, ClientPlayer};
    use client::io::{ServerProt, ServerProt289};

    let mut client = Client::new_with_revision(cfg(), revision);
    client.ingame = true;
    client.scene_state = 2;
    client.self_slot = 5;
    client.local_player = Some(ClientPlayer::at(10, 10));
    client.players[2047] = Some(Box::new(ClientPlayer::at(10, 10)));
    install_revision_snapshot_ifaces(&mut client);
    let mut slot = SlotLoop::new();

    let (inv_full, inv_partial, inv_full_opcode, inv_partial_opcode) = if revision.is_289() {
        (
            vec![0, 3, 0, 2, 0, 1, 2, 0, 3, 3],
            vec![0, 3, 0x80, 0x80, 0, 5, 9],
            ServerProt289::UPDATE_INV_FULL,
            ServerProt289::UPDATE_INV_PARTIAL,
        )
    } else {
        (
            vec![0, 3, 2, 0, 1, 2, 0, 3, 3],
            vec![0, 3, 1, 0, 5, 9],
            ServerProt::UPDATE_INV_FULL,
            ServerProt::UPDATE_INV_PARTIAL,
        )
    };
    dispatch_packet(&mut client, inv_full_opcode, inv_full);
    slot.after_drain(&mut client);
    assert_eq!(slot.snapshot.inv_count(0), 2);
    assert_eq!(slot.snapshot.inv_count(2), 3);

    dispatch_packet(&mut client, inv_partial_opcode, inv_partial);
    slot.after_drain(&mut client);
    assert_eq!(slot.snapshot.inv_count(4), 9);
    if revision.is_289() {
        assert_eq!(slot.snapshot.inventory()[2].slot, 128);
    } else {
        assert_eq!(slot.snapshot.inventory()[1].slot, 1);
    }

    let (open_opcode, bank_full_opcode, bank_full) = if revision.is_289() {
        (
            ServerProt289::IF_OPENMAIN_SIDE,
            ServerProt289::UPDATE_INV_FULL,
            vec![0, 13, 0, 1, 0, 6, 20],
        )
    } else {
        (
            ServerProt::IF_OPENMAIN_SIDE,
            ServerProt::UPDATE_INV_FULL,
            vec![0, 13, 1, 0, 6, 20],
        )
    };
    dispatch_packet(&mut client, open_opcode, vec![0, 11, 0, 12]);
    dispatch_packet(&mut client, bank_full_opcode, bank_full);
    slot.after_drain(&mut client);
    assert_eq!((client.main_modal_id, client.side_modal_id), (11, 12));
    assert_eq!(slot.snapshot.modals().main, 11);
    assert_eq!(slot.snapshot.bank_component_id(), 13);
    assert_eq!(slot.snapshot.bank()[0].def.id, 5);
    assert_eq!(slot.snapshot.bank()[0].count, 20);

    let rebuild_opcode = if revision.is_289() {
        ServerProt289::REBUILD_NORMAL
    } else {
        ServerProt::REBUILD_NORMAL
    };
    let rebuild = if revision.is_289() {
        vec![0, 16, 0, 32]
    } else {
        vec![0, 50, 0, 50]
    };
    dispatch_packet(&mut client, rebuild_opcode, rebuild);
    let rebuild_result = slot.after_drain(&mut client);
    assert_eq!(rebuild_result.packet_delta, 0);
    assert!(rebuild_result.dirty.scene && rebuild_result.dirty.player);
    assert_eq!(
        slot.snapshot.base(),
        Some(if revision.is_289() {
            (80, 208)
        } else {
            (352, 352)
        })
    );
    assert_eq!(slot.snapshot.tick(), 0);

    client.npc[3] = Some(Box::new(ClientNpc::default()));
    client.npc_ids[0] = 3;
    client.npc_count = 1;
    let npc_opcode = if revision.is_289() {
        ServerProt289::NPC_INFO
    } else {
        ServerProt::NPC_INFO
    };
    dispatch_packet(&mut client, npc_opcode, bit_packet(&[(8, 1), (1, 0)]));
    slot.after_drain(&mut client);
    assert_eq!(slot.snapshot.npcs()[0].index, 3);

    let (player_opcode, player_frame, expected_tile) = if revision.is_289() {
        (
            ServerProt289::PLAYER_INFO,
            bit_packet(&[
                (1, 1),
                (2, 3),
                (2, 2),
                (7, 80),
                (7, 81),
                (1, 1),
                (1, 0),
                (8, 0),
            ]),
            (160, 289, 2),
        )
    } else {
        (
            ServerProt::PLAYER_INFO,
            vec![0xe0, 0x50, 0xc0, 0],
            (357, 358, 0),
        )
    };
    dispatch_packet(&mut client, player_opcode, player_frame);
    let tick_result = slot.after_drain(&mut client);
    assert_eq!(tick_result.packet_delta, 1);
    assert!(should_emit_tick(tick_result.packet_delta));
    assert_eq!(slot.snapshot.tick(), 1);
    assert_eq!(slot.snapshot.tile(), Some(expected_tile));
    assert_eq!(
        slot.snapshot.local_player().map(|p| p.player.index),
        Some(5)
    );
}

#[test]
fn revision_274_decoder_packets_publish_host_snapshot() {
    qualify_decoder_to_host_snapshot(client::client::ClientRevision::R274);
}

#[test]
fn revision_289_decoder_packets_publish_host_snapshot() {
    qualify_decoder_to_host_snapshot(client::client::ClientRevision::R289);
}

#[test]
fn session_change_same_drain_publishes_fresh_packet_families() {
    use client::client::ClientPlayer;
    use client::io::ServerProt;

    let mut client = Client::new(cfg());
    client.ingame = true;
    client.scene_state = 2;
    client.self_slot = 5;
    client.local_player = Some(ClientPlayer::at(10, 10));
    client.players[2047] = Some(Box::new(ClientPlayer::at(10, 10)));
    install_revision_snapshot_ifaces(&mut client);

    let mut pump = Pump::new();
    pump.drain_client(&client);
    let mut snapshot = GameSnapshot::new();

    reconnect_grant(&mut client);
    dispatch_packet(
        &mut client,
        ServerProt::UPDATE_INV_FULL,
        vec![0, 3, 2, 0, 1, 2, 0, 3, 3],
    );
    dispatch_packet(
        &mut client,
        ServerProt::IF_OPENMAIN_SIDE,
        vec![0, 11, 0, 12],
    );
    dispatch_packet(
        &mut client,
        ServerProt::PLAYER_INFO,
        vec![0xe0, 0x50, 0xc0, 0],
    );

    let result = pump.drain_client(&client);
    assert!(result.session_changed && result.packet_delta == 1);
    publish_snapshot(&mut snapshot, &client, result);

    assert_eq!(snapshot.tick(), 1);
    assert!(snapshot.local_player().is_some());
    assert_eq!(snapshot.inv_count(0), 2);
    assert_eq!(snapshot.inventory()[0].count, 2);
    assert_eq!(snapshot.modals().main, 11);
}

#[test]
fn reconnect_drain_discards_old_packets_and_invalidation_but_keeps_fresh_families() {
    use client::client::{ClientNpc, ClientPlayer, ClientRevision};
    use client::io::{ServerProt, ServerProt289};
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let mut client = Client::new_with_revision(cfg(), revision);
        client.ingame = true;
        client.scene_state = 2;
        client.local_player = Some(ClientPlayer::at(10, 10));
        client.players[2047] = Some(Box::new(ClientPlayer::at(10, 10)));
        client.npc[7] = Some(Box::new(ClientNpc::default()));
        client.npc_ids[0] = 7;
        client.npc_count = 1;
        install_revision_snapshot_ifaces(&mut client);
        let mut pump = Pump::new();
        pump.drain_client(&client);
        let mut snapshot = GameSnapshot::new();
        let (inv, player, rebuild, iface, inv_body, player_body) = if revision.is_289() {
            (
                ServerProt289::UPDATE_INV_FULL,
                ServerProt289::PLAYER_INFO,
                ServerProt289::REBUILD_NORMAL,
                ServerProt289::IF_OPENMAIN_SIDE,
                vec![0, 3, 0, 2, 0, 1, 2, 0, 3, 3],
                bit_packet(&[
                    (1, 1),
                    (2, 3),
                    (2, 0),
                    (7, 10),
                    (7, 12),
                    (1, 1),
                    (1, 0),
                    (8, 0),
                ]),
            )
        } else {
            (
                ServerProt::UPDATE_INV_FULL,
                ServerProt::PLAYER_INFO,
                ServerProt::REBUILD_NORMAL,
                ServerProt::IF_OPENMAIN_SIDE,
                vec![0, 3, 2, 0, 1, 2, 0, 3, 3],
                vec![0xe0, 0x50, 0xc0, 0],
            )
        };
        // The observer has not drained these previous-session packets.
        dispatch_packet(&mut client, inv, inv_body.clone());
        dispatch_packet(&mut client, player, player_body.clone());
        reconnect_grant(&mut client);
        // A real new-session scene invalidation must not revive inventory
        // or actors retained by response 15.
        dispatch_packet(&mut client, rebuild, vec![0, 50, 0, 50]);
        let drain = pump.drain_client(&client);
        assert_eq!(drain.packet_delta, 0);
        publish_snapshot(&mut snapshot, &client, drain);
        assert!(snapshot.local_player().is_none());
        assert!(snapshot.npcs().is_empty());
        assert!(snapshot.inv().is_empty());
        dispatch_packet(&mut client, player, player_body);
        dispatch_packet(&mut client, iface, vec![0, 11, 0, 12]);
        publish_snapshot(&mut snapshot, &client, pump.drain_client(&client));
        assert_eq!(snapshot.tick(), 1);
        assert!(snapshot.local_player().is_some());
        assert!(snapshot.npcs().is_empty());
        assert!(snapshot.inventory().is_empty());
        dispatch_packet(&mut client, inv, inv_body);
        publish_snapshot(&mut snapshot, &client, pump.drain_client(&client));
        assert_eq!(snapshot.inv_count(0), 2);
        assert_eq!(snapshot.inventory()[0].count, 2);
    }
}

#[test]
fn quiet_drain_refreshes_scene_ready_scalar_without_grid_rebuild() {
    let mut client = Client::new(cfg());
    client.ingame = true;
    client.scene_state = 1;
    client.gens.scene = 1;
    let mut pump = Pump::new();
    let mut snapshot = GameSnapshot::new();
    publish_snapshot(&mut snapshot, &client, pump.drain_client(&client));
    assert_eq!(snapshot.scene_state(), 1);
    assert!(
        !snapshot.scene().available,
        "scene_state 1 must not publish a collision grid"
    );

    // check_scene performs this transition locally without moving a
    // packet-family generation. The host copies the scalar every quiet
    // drain; an unavailable grid is materialized once when the client
    // becomes scene-ready (retained collision after a session reset).
    client.scene_state = 2;
    let quiet = pump.drain_client(&client);
    assert!(!quiet.dirty.any());
    publish_snapshot(&mut snapshot, &client, quiet);

    assert_eq!(snapshot.scene_state(), 2);
    assert!(
        snapshot.scene().available,
        "scene-ready must materialize the missing host collision view once"
    );
    let flags_before = snapshot.scene().collision_flags.clone();
    client.collision[0].flags[0][0] ^= 1;
    let quiet_again = pump.drain_client(&client);
    assert!(!quiet_again.dirty.any());
    publish_snapshot(&mut snapshot, &client, quiet_again);
    assert_eq!(
        snapshot.scene().collision_flags,
        flags_before,
        "a later quiet drain must not copy the grid without a scene gen or identity change"
    );
}

fn ingame_scene2(client: &mut Client) {
    client.ingame = true;
    client.scene_state = 2;
    client.local_player = Some(client::client::ClientPlayer::at(10, 10));
    client.gens.player += 1;
    client.gens.player_info += 1;
}

#[test]
fn auto_run_does_not_send_on_the_title() {
    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let mut slot = SlotLoop::new();
    client.runenergy = 100;
    client.gens.stat = 1;
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert_eq!(
        slot.run_sends, 0,
        "title IF_BUTTON is ignored; sending here sticks run_on"
    );
    assert!(!slot.run_on);

    ingame_scene2(&mut client);
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 1);
    assert!(slot.run_on);
}

#[test]
fn auto_run_20_0_20_sends_twice() {
    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let mut slot = SlotLoop::new();
    ingame_scene2(&mut client);
    client.runenergy = 20;
    client.gens.stat = 1;
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 1);
    assert_eq!(client.out.data()[0], ClientProt::IF_BUTTON.id as u8);
    let iface = u16::from_be_bytes([client.out.data()[1], client.out.data()[2]]);
    assert_eq!(iface, RUN_ORB_IFACE as u16);

    client.out.pos = 0;
    client.runenergy = 0;
    client.gens.stat = 2;
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert!(!slot.run_on);
    assert_eq!(slot.run_sends, 1);

    client.runenergy = 20;
    client.gens.stat = 3;
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 2);
    assert!(slot.run_on);
}

#[test]
fn auto_run_yields_to_script_action_and_recurs_after_energy_and_session_changes() {
    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let mut slot = SlotLoop::new();
    ingame_scene2(&mut client);
    client.runenergy = 20;
    client.gens.stat = 1;
    slot.after_drain(&mut client);

    let action_tick = slot.snapshot.tick();
    // The script sent an interaction and waits for its page.
    slot.run_policy.observe_script_wait(Some(wait(1, 100)), 0);
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 0, "the host yields during the script tick");
    assert_eq!(client.out.pos, 0, "the host sends no competing run press");

    client.main_modal_id = 5292;
    client.gens.player_info += 1;
    client.gens.player += 1;
    slot.after_drain(&mut client);
    // The script observed its page: its wait ends, and the modal holds the press.
    slot.run_policy.observe_script_wait(None, 1);
    assert_eq!(slot.snapshot.tick(), action_tick + 1);
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 0, "the observed modal keeps the host idle");
    assert_eq!(client.out.pos, 0);

    client.main_modal_id = -1;
    client.gens.player_info += 1;
    client.gens.player += 1;
    slot.after_drain(&mut client);
    assert_eq!(slot.snapshot.tick(), action_tick + 2);
    slot.apply_auto_run(&mut client);
    assert_eq!(
        slot.run_sends, 1,
        "the host acts after the modal is observed closed"
    );

    client.out.pos = 0;
    client.runenergy = 0;
    client.gens.stat += 1;
    client.gens.player_info += 1;
    client.gens.player += 1;
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert!(!slot.run_on);
    assert_eq!(slot.run_sends, 1);

    client.runenergy = 20;
    client.gens.stat += 1;
    client.gens.player_info += 1;
    client.gens.player += 1;
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 2, "energy recovery permits the next press");

    client.out.pos = 0;
    slot.run_policy.observe_script_wait(Some(wait(2, 100)), 4);
    client.ingame = false;
    slot.after_drain(&mut client);
    ingame_scene2(&mut client);
    client.gens.session = client.gens.session.wrapping_add(1);
    client.runenergy = 20;
    slot.after_drain(&mut client);
    slot.run_policy.observe_script_wait(Some(wait(2, 100)), 5);
    slot.apply_auto_run(&mut client);
    assert_eq!(
        slot.run_sends, 3,
        "a new session ends the old hold, even if the old key is still reported"
    );
}

fn wait(key: u64, deadline_tick: u64) -> ScriptWait {
    ScriptWait { key, deadline_tick }
}

/// A drain of `packets` packets. The hold reads no packet and no count.
fn observe_drain(slot: &mut SlotLoop, client: &mut Client, packets: u32) {
    client.gens.player_info += u64::from(packets);
    client.gens.player += 1;
    slot.after_drain(client);
}

/// One frame: a drain, the script's sample at `tick`, the press decision.
fn frame(slot: &mut SlotLoop, client: &mut Client, wait: Option<ScriptWait>, tick: u64) {
    observe_drain(slot, client, 1);
    slot.run_policy.observe_script_wait(wait, tick);
    slot.apply_auto_run(client);
}

fn held_slot(client: &mut Client, held: ScriptWait) -> SlotLoop {
    let mut slot = SlotLoop::new();
    ingame_scene2(client);
    client.runenergy = 20;
    client.gens.stat = 1;
    slot.after_drain(client);
    slot.run_policy.observe_script_wait(Some(held), 0);
    slot
}

fn test_client() -> Client {
    prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    )
}

/// The hold follows the script's wait, not packets: queued updates, a modal
/// in a later drain than its PLAYER_INFO, and full multi-packet drains do not
/// end it. Only the script ends it.
#[test]
fn script_wait_holds_the_press_through_any_packet_order_until_the_script_ends_it() {
    let mut client = test_client();
    let held = wait(9, 12);
    let mut slot = held_slot(&mut client, held);
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 0, "held on the interaction's own frame");
    for tick in 1..=4 {
        frame(&mut slot, &mut client, Some(held), tick);
    }
    assert_eq!(slot.run_sends, 0, "queued updates without the page");
    for tick in 5..=6 {
        observe_drain(&mut slot, &mut client, 5);
        slot.run_policy.observe_script_wait(Some(held), tick);
        slot.apply_auto_run(&mut client);
    }
    assert_eq!(
        slot.run_sends, 0,
        "full five-packet drains without the page"
    );
    client.gens.player += 1;
    slot.after_drain(&mut client);
    slot.run_policy.observe_script_wait(Some(held), 6);
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 0, "a drain with no PLAYER_INFO");
    assert_eq!(client.out.pos, 0, "no press was written");
    slot.run_policy.observe_script_wait(None, 6);
    slot.apply_auto_run(&mut client);
    assert_eq!(
        slot.run_sends, 1,
        "the script ended its wait: the press goes out"
    );
}

/// R4S-1: an authored quiet end gap of 30 ticks (`MAX_GAP_TICKS`,
/// `script/src/quester/families/mod.rs:1312`) is a valid wait. Its lease
/// reports the gap's own deadline, and the host holds the press to that
/// deadline. A fixed limit shorter than the gap (the old 25 ticks) fails here.
#[test]
fn a_thirty_tick_quiet_end_gap_keeps_the_hold_to_its_deadline() {
    let mut client = test_client();
    // The gap starts at tick 0; the dialogue completes on tick 30
    // (`dialogue.rs:574,590`: `obs.tick >= self.due_tick`).
    let gap = wait(9, 30);
    let mut slot = held_slot(&mut client, gap);
    for tick in 1..=30 {
        frame(&mut slot, &mut client, Some(gap), tick);
        assert_eq!(
            slot.run_sends, 0,
            "a quiet gap is a valid wait: held on tick {tick}"
        );
    }
    assert_eq!(client.out.pos, 0, "no press was written during the gap");
    // Tick 30 is the gap's deadline: the dialogue ends its wait.
    frame(&mut slot, &mut client, None, 30);
    assert_eq!(slot.run_sends, 1, "the gap ended: the press goes out");
}

/// A lease whose owner stops ticking (paused, frozen, or hung) is released
/// after its own deadline plus the margin, with the failure record that the
/// host logs. That key holds no more; a new wait holds again.
#[test]
fn a_hung_owner_is_released_after_its_deadline_plus_the_margin_and_logged() {
    let mut client = test_client();
    let hung = wait(9, 10);
    let mut slot = held_slot(&mut client, hung);
    for tick in 1..10 + SCRIPT_WAIT_MARGIN_TICKS {
        observe_drain(&mut slot, &mut client, 1);
        assert_eq!(slot.run_policy.observe_script_wait(Some(hung), tick), None);
        slot.apply_auto_run(&mut client);
    }
    assert_eq!(
        slot.run_sends, 0,
        "held through the deadline and its margin"
    );
    observe_drain(&mut slot, &mut client, 1);
    let tick = 10 + SCRIPT_WAIT_MARGIN_TICKS;
    assert_eq!(
        slot.run_policy.observe_script_wait(Some(hung), tick),
        Some(ScriptWaitExpired {
            key: 9,
            deadline_tick: 10,
            tick,
        }),
        "the terminal release is the logged failure"
    );
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 1, "the hung wait no longer holds the press");
    assert_eq!(
        slot.run_policy.observe_script_wait(Some(hung), tick + 1),
        None,
        "one failure per wait"
    );
    assert!(
        !slot.run_policy.should_defer_auto_run(),
        "that key holds no more"
    );
    slot.run_policy
        .observe_script_wait(Some(wait(10, tick + 5)), tick + 1);
    assert!(
        slot.run_policy.should_defer_auto_run(),
        "a new wait holds again"
    );
}

/// A renewed wait carries its new deadline: under the same key (a journal
/// read's next window) and under a new key (a new send, a re-armed gap).
#[test]
fn a_renewed_wait_moves_its_deadline() {
    let mut client = test_client();
    let mut slot = held_slot(&mut client, wait(9, 5));
    for tick in 1..=4 {
        frame(&mut slot, &mut client, Some(wait(9, 5)), tick);
    }
    // The owner renews its window before the old deadline.
    for tick in 5..=12 {
        frame(&mut slot, &mut client, Some(wait(9, 12)), tick);
    }
    assert_eq!(
        slot.run_sends, 0,
        "the old deadline (5) does not end the renewed wait"
    );
    // A new send takes a new key with its own deadline.
    for tick in 13..=20 {
        frame(&mut slot, &mut client, Some(wait(10, 20)), tick);
    }
    assert_eq!(
        slot.run_sends, 0,
        "the first key's deadline does not end the new key"
    );
    observe_drain(&mut slot, &mut client, 1);
    assert_eq!(
        slot.run_policy
            .observe_script_wait(Some(wait(10, 20)), 20 + SCRIPT_WAIT_MARGIN_TICKS)
            .map(|expired| expired.deadline_tick),
        Some(20),
        "the new deadline is the one that counts"
    );
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 1);
}

/// HOLD-MODEL-AB, defect F1 = D1. The dialogue renews one lease from its
/// acknowledgement bound to its end gap (`dialogue.rs:361-381`), so the host
/// sees the same key with a later deadline. A hold that the host ended as the
/// terminal failure (the owner was paused or held past the bound) holds again
/// for the renewed wait: the press must not go out during the end gap.
#[test]
fn a_renewed_wait_after_the_terminal_release_gets_a_hold_of_its_own() {
    let mut client = test_client();
    let mut slot = held_slot(&mut client, wait(9, 1));
    frame(&mut slot, &mut client, Some(wait(9, 1)), 1);
    assert_eq!(slot.run_sends, 0, "held on tick 1");
    // The acknowledgement page is up while the owner does not poll (paused),
    // so its deadline passes: the terminal release, and the modal check holds
    // the press.
    client.main_modal_id = 8134;
    observe_drain(&mut slot, &mut client, 1);
    assert!(slot
        .run_policy
        .observe_script_wait(Some(wait(9, 1)), 2)
        .is_some());
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 0, "the modal check holds the press");
    // The page closed. The owner resumes and renews the same key to its end gap.
    client.main_modal_id = -1;
    observe_drain(&mut slot, &mut client, 1);
    assert_eq!(
        slot.run_policy.observe_script_wait(Some(wait(9, 5)), 3),
        None
    );
    assert!(
        slot.run_policy.should_defer_auto_run(),
        "the renewed wait holds again"
    );
    slot.apply_auto_run(&mut client);
    assert_eq!(
        slot.run_sends, 0,
        "the press waits while the renewed wait is live until tick 5"
    );
    for tick in 4..=5 {
        frame(&mut slot, &mut client, Some(wait(9, 5)), tick);
        assert_eq!(slot.run_sends, 0, "held on tick {tick}");
    }
    // The renewed wait has its own terminal release, at its own deadline.
    observe_drain(&mut slot, &mut client, 1);
    assert_eq!(
        slot.run_policy
            .observe_script_wait(Some(wait(9, 5)), 5 + SCRIPT_WAIT_MARGIN_TICKS)
            .map(|expired| expired.deadline_tick),
        Some(5),
        "the renewed deadline is the one that counts"
    );
    slot.apply_auto_run(&mut client);
    assert_eq!(
        slot.run_sends, 1,
        "the renewed wait ended: the press goes out"
    );
}

/// The terminal release ends one wait. A sample of the same key with the same
/// deadline, or with an earlier one, is not a renewal and holds no more.
#[test]
fn a_repeat_of_the_deadline_after_the_terminal_release_stays_released() {
    for repeat_deadline in [4, 3] {
        let mut client = test_client();
        let mut slot = held_slot(&mut client, wait(9, 4));
        client.main_modal_id = 8134;
        observe_drain(&mut slot, &mut client, 1);
        let expired = slot
            .run_policy
            .observe_script_wait(Some(wait(9, 4)), 4 + SCRIPT_WAIT_MARGIN_TICKS);
        assert_eq!(expired.map(|expired| expired.deadline_tick), Some(4));
        slot.apply_auto_run(&mut client);
        assert_eq!(slot.run_sends, 0, "the modal check holds the press");
        client.main_modal_id = -1;
        for tick in 6..=7 {
            observe_drain(&mut slot, &mut client, 1);
            assert_eq!(
                slot.run_policy
                    .observe_script_wait(Some(wait(9, repeat_deadline)), tick),
                None,
                "one failure per wait"
            );
            assert!(
                !slot.run_policy.should_defer_auto_run(),
                "deadline {repeat_deadline} is no renewal: the key holds no more"
            );
        }
        slot.apply_auto_run(&mut client);
        assert_eq!(slot.run_sends, 1, "the press goes out");
    }
}

/// A new key after the terminal release is a new wait: it gets a fresh hold.
#[test]
fn a_new_key_after_the_terminal_release_gets_a_fresh_hold() {
    let mut client = test_client();
    let mut slot = held_slot(&mut client, wait(9, 4));
    client.main_modal_id = 8134;
    observe_drain(&mut slot, &mut client, 1);
    assert!(slot
        .run_policy
        .observe_script_wait(Some(wait(9, 4)), 4 + SCRIPT_WAIT_MARGIN_TICKS)
        .is_some());
    assert!(!slot.run_policy.should_defer_auto_run());
    client.main_modal_id = -1;
    observe_drain(&mut slot, &mut client, 1);
    slot.run_policy
        .observe_script_wait(Some(wait(10, 9)), 4 + SCRIPT_WAIT_MARGIN_TICKS);
    assert!(slot.run_policy.should_defer_auto_run(), "a new key holds");
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 0, "the new wait holds the press");
}

/// A session boundary is never undone by a renewal: the old session's page
/// cannot arrive, so the same key holds again only as a new key.
#[test]
fn a_renewal_after_a_session_boundary_stays_released() {
    let mut client = test_client();
    let mut slot = held_slot(&mut client, wait(5, 100));
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 0);
    client.ingame = false;
    slot.after_drain(&mut client);
    ingame_scene2(&mut client);
    client.gens.session = client.gens.session.wrapping_add(1);
    client.runenergy = 20;
    slot.after_drain(&mut client);
    slot.run_policy.observe_script_wait(Some(wait(5, 200)), 1);
    assert!(
        !slot.run_policy.should_defer_auto_run(),
        "a renewal does not undo the boundary release"
    );
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 1);
}

#[test]
fn a_session_change_releases_the_script_wait() {
    let mut client = test_client();
    let mut slot = held_slot(&mut client, wait(5, 100));
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 0);
    // The relog sequence of `auto_run_yields_to_script_action_and_recurs_after_energy_and_session_changes`.
    client.ingame = false;
    slot.after_drain(&mut client);
    ingame_scene2(&mut client);
    client.gens.session = client.gens.session.wrapping_add(1);
    client.runenergy = 20;
    slot.after_drain(&mut client);
    slot.run_policy.observe_script_wait(Some(wait(5, 100)), 1);
    slot.apply_auto_run(&mut client);
    assert_eq!(
        slot.run_sends, 1,
        "no page of the old session can arrive: the hold ends at the boundary"
    );
    slot.run_policy.observe_script_wait(None, 2);
    slot.run_policy.observe_script_wait(Some(wait(5, 100)), 2);
    assert!(
        slot.run_policy.should_defer_auto_run(),
        "a wait seen again after it ended is a new hold"
    );
}

#[test]
fn a_stopped_runtime_releases_the_script_wait() {
    let mut client = test_client();
    let mut slot = held_slot(&mut client, wait(5, 100));
    slot.run_policy.sync_runtime(Some(3));
    slot.run_policy.observe_script_wait(Some(wait(5, 100)), 1);
    assert!(slot.run_policy.should_defer_auto_run());
    slot.run_policy.sync_runtime(None);
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 1, "Stop clears the hold at once");
}

#[test]
fn script_run_policy_stays_within_per_slot_size_budget() {
    assert!(std::mem::size_of::<ScriptRunPolicy>() <= 48);
    // The hold keeps its key, the deadline of its latest sample and its phase
    // in the 16 bytes that the key and a flag took before.
    assert_eq!(std::mem::size_of::<Option<ScriptWaitHold>>(), 16);
}

/// HOTFIX-0.2.1: energy crossing the threshold while the bank is open must
/// not press the run orb — the engine's run-on script `if_close`s the bank
/// under the deposit (`player_controls.rs2:34-35`, `bank.rs2:16`). The press
/// is deferred, not dropped: the first modal-free frame sends it.
#[test]
fn auto_run_waits_for_the_open_bank_to_close() {
    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let mut slot = SlotLoop::new();
    ingame_scene2(&mut client);
    client.runenergy = 0;
    client.gens.stat = 1;
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 0);
    assert!(!slot.run_on);

    // The bank opens (main + side roots), then energy recovers past 20.
    client.main_modal_id = 5292;
    client.side_modal_id = 2005;
    client.runenergy = 20;
    client.gens.stat = 2;
    for frame in 0..3 {
        slot.after_drain(&mut client);
        slot.apply_auto_run(&mut client);
        assert_eq!(
            slot.run_sends, 0,
            "frame {frame}: no orb press under an open bank"
        );
        assert!(!slot.run_on);
        assert_eq!(client.out.pos, 0, "frame {frame}: nothing written");
    }

    // A chat dialogue alone holds it too (the same `if_close`).
    client.main_modal_id = -1;
    client.side_modal_id = -1;
    client.chat_modal_id = 2459;
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 0);

    client.chat_modal_id = -1;
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert_eq!(
        slot.run_sends, 1,
        "the deferred press goes out once no modal is open"
    );
    assert!(slot.run_on);
    assert_eq!(client.out.data()[0], ClientProt::IF_BUTTON.id as u8);
    let iface = u16::from_be_bytes([client.out.data()[1], client.out.data()[2]]);
    assert_eq!(iface, RUN_ORB_IFACE as u16);
}

#[test]
fn script_run_override_applies_until_host_receives_a_clear() {
    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let mut slot = SlotLoop::new();
    ingame_scene2(&mut client);
    client.runenergy = 20;
    client.gens.stat = 1;

    slot.run_policy.sync_runtime(Some(7));
    slot.run_policy.apply_override(
        7,
        Some(api::run_policy::RunPolicyOverride {
            run_auto: None,
            energy_min: Some(api::run_policy::RunEnergyMin::Floor(80)),
        }),
    );
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert_eq!(
        slot.run_sends, 0,
        "session threshold overrides host default 20"
    );

    slot.run_policy.apply_override(7, None);
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert_eq!(
        slot.run_sends, 1,
        "clear falls back to unchanged host default 20"
    );
}

#[test]
fn script_run_override_clears_on_runtime_change_and_survives_relog() {
    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let mut slot = SlotLoop::new();
    ingame_scene2(&mut client);

    let override_policy = api::run_policy::RunPolicyOverride {
        run_auto: Some(false),
        energy_min: None,
    };
    slot.run_policy.sync_runtime(Some(3));
    slot.run_policy.apply_override(3, Some(override_policy));
    slot.run_policy.sync_runtime(Some(4));
    assert_eq!(slot.run_policy.policy_override, None);
    slot.run_policy.apply_override(3, Some(override_policy));
    assert_eq!(
        slot.run_policy.policy_override, None,
        "a stale runtime cannot repopulate the cleared host overlay"
    );

    slot.run_policy.apply_override(4, Some(override_policy));
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    client.gens.session = client.gens.session.wrapping_add(1);
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert_eq!(
        slot.run_policy.policy_override,
        Some(override_policy),
        "a connection generation change preserves the active script run's overlay"
    );
}

#[test]
fn already_running_echo_does_not_send() {
    let mut ifaces = vec![None; 154];
    ifaces[152] = Some(Box::new(IfType::default()));
    ifaces[153] = Some(Box::new(IfType::default()));
    let mut ifaces_mut = vec![None; 154];
    ifaces_mut[152] = Some(Arc::new(IfTypeMut {
        hide: false,
        ..IfTypeMut::default()
    }));
    ifaces_mut[153] = Some(Arc::new(IfTypeMut {
        hide: true,
        ..IfTypeMut::default()
    }));
    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(ifaces),
        ifaces_mut,
    );
    client.runenergy = 20;
    client.gens.stat = 1;
    ingame_scene2(&mut client);
    let mut slot = SlotLoop::new();
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 0, "already on → no extra send");
    assert!(slot.run_on);
}

#[test]
fn unpacked_ifaces_both_visible_still_sends() {
    let mut ifaces = vec![None; 154];
    ifaces[152] = Some(Box::new(IfType::default()));
    ifaces[153] = Some(Box::new(IfType::default()));
    let mut client = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(ifaces),
        Vec::new(),
    );
    client.runenergy = 20;
    client.gens.stat = 1;
    ingame_scene2(&mut client);
    let mut slot = SlotLoop::new();
    slot.after_drain(&mut client);
    slot.apply_auto_run(&mut client);
    assert_eq!(slot.run_sends, 1);
}

#[test]
fn client_frame_releases_held_keys_when_capture_disabled() {
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let inp = SlotInput::new();
    let (tx, rx) = std::sync::mpsc::channel();
    inp.connect_rx(rx);
    inp.set_enabled(true);
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    tx.send(InputEv::Key { down: true, ch: 1 }).unwrap();
    Host::client_frame(&mut c, &mut slot, "t", Some(&inp), None, &mut sends, None);
    assert_eq!(c.shell.key_held[1], 1);

    inp.set_enabled(false);
    tx.send(InputEv::Key { down: false, ch: 1 }).unwrap();
    tx.send(InputEv::Key { down: true, ch: 2 }).unwrap();
    Host::client_frame(&mut c, &mut slot, "t", Some(&inp), None, &mut sends, None);
    assert_eq!(c.shell.key_held[1], 0);
    assert_eq!(c.shell.key_held[2], 0);
    inp.set_enabled(true);
    Host::client_frame(&mut c, &mut slot, "t", Some(&inp), None, &mut sends, None);
    assert_eq!(c.shell.key_held[2], 0, "disabled key-down must not replay");
}

#[test]
fn native_key_disconnect_and_relog_release_before_the_next_session_frame() {
    use api::native_input::{GestureKey, KeyGesture, KeyPhase};
    for exit in ["disconnect", "relog"] {
        let mut client = test_client();
        let input = SlotInput::new();
        let lease = input
            .authority()
            .key_gesture(KeyGesture::new(GestureKey::ArrowLeft, 1000).unwrap())
            .unwrap();
        input.consume_native_frame(&mut client.shell);
        assert_eq!(
            client.shell.key_held[GestureKey::ArrowLeft.shell_char() as usize],
            1
        );
        if exit == "relog" {
            client.gens.session = client.gens.session.wrapping_add(1);
        }
        client.ingame = false;
        let mut slot = SlotLoop::new();
        let mut sends = 0;
        Host::client_frame(
            &mut client,
            &mut slot,
            "key-exit",
            Some(&input),
            None,
            &mut sends,
            None,
        );
        assert_eq!(
            lease.progress().unwrap().phase,
            KeyPhase::Cancelled,
            "{exit}"
        );
        assert_eq!(
            client.shell.key_held[GestureKey::ArrowLeft.shell_char() as usize],
            0,
            "{exit}"
        );
        client.ingame = true;
        input.consume_native_frame(&mut client.shell);
        assert_eq!(
            client.shell.key_held[GestureKey::ArrowLeft.shell_char() as usize],
            0,
            "{exit} must not replay"
        );
    }
}

#[test]
fn native_key_probe_return_releases_a_held_script_key() {
    use api::native_input::{GestureKey, KeyGesture, KeyPhase};
    let mut client = test_client();
    client.ingame = true;
    let input = SlotInput::new();
    let authority = input.authority();
    let identity = authority.publish_live();
    let ticket = authority
        .script_key_gesture(
            identity,
            KeyGesture::new(GestureKey::ArrowLeft, 10_000).unwrap(),
        )
        .unwrap();
    input.consume_native_frame(&mut client.shell);
    let ch = GestureKey::ArrowLeft.shell_char();
    assert_eq!(
        authority.key_progress(ticket).unwrap().phase,
        KeyPhase::Held
    );
    assert_eq!(client.shell.key_held[ch as usize], 1);
    let mut probed = false;
    Host::run_client(
        &mut client,
        "alice",
        ProfileSettings::default(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(super::lock_order::Mutex::new("strength".to_string())),
        Some(Arc::clone(&input)),
        None,
        None,
        ScriptRunPolicy::default(),
        |_, _, _, _, _| panic!("the exit probe must return before another client frame"),
        |client| {
            probed = true;
            assert_eq!(client.shell.key_held[ch as usize], 1);
            true
        },
        |_: &DetectedRandom| RandomClaim::Host,
    );
    assert!(probed);
    assert_eq!(
        authority.key_progress(ticket).unwrap().phase,
        KeyPhase::Cancelled
    );
    assert_eq!(client.shell.key_held[ch as usize], 0);
    assert_eq!(input.key_owner(ch), crate::slot_io::KeyOwner::None);
    assert!(!input.key_input_active());
}

#[test]
fn native_key_action_pumps_the_headless_host_camera_without_a_render_head() {
    use api::native_input::{GestureKey, KeyGesture, KeyPhase};
    use client::client::ClientPlayer;
    let mut client = test_client();
    client.error_loading = false;
    client.ingame = true;
    client.scene_state = 2;
    client.local_player = Some(ClientPlayer::at(50, 50));
    client.set_draw(false);
    let input = SlotInput::new();
    assert!(!frame_cadence(&client, Some(&input)));
    let lease = input
        .authority()
        .key_gesture(KeyGesture::new(GestureKey::ArrowLeft, 1000).unwrap())
        .unwrap();
    assert!(frame_cadence(&client, Some(&input)));
    let before = client.orbit_camera_yaw;
    let mut slot = SlotLoop::new();
    let mut sends = 0;
    Host::client_frame(
        &mut client,
        &mut slot,
        "headless-key",
        Some(&input),
        None,
        &mut sends,
        None,
    );
    assert_ne!(client.orbit_camera_yaw, before);
    assert!(!client.draw);
    assert!(slot.head.is_none());
    assert_eq!(lease.progress().unwrap().phase, KeyPhase::Held);
    drop(lease);
    Host::client_frame(
        &mut client,
        &mut slot,
        "headless-key",
        Some(&input),
        None,
        &mut sends,
        None,
    );
    assert_eq!(
        client.shell.key_held[GestureKey::ArrowLeft.shell_char() as usize],
        0
    );
}

#[test]
fn client_frame_preserves_pre_mainloop_menu_intent_and_human_minimap_packet() {
    use client::client::{ClientNpc, MiniMenuAction};
    for (x, y, action, expected, event_packet) in [
        (
            30,
            51,
            MiniMenuAction::OP_NPC2,
            Some(ManualMoveIntent::WorldMenu),
            [20, 255, 240, 152, 133],
        ),
        (
            30,
            51,
            MiniMenuAction::CANCEL,
            None,
            [20, 255, 240, 152, 133],
        ),
        (
            30,
            20,
            MiniMenuAction::CANCEL,
            None,
            [20, 255, 240, 59, 226],
        ),
        (
            648,
            83,
            MiniMenuAction::CANCEL,
            Some(ManualMoveIntent::Minimap),
            [20, 255, 240, 250, 143],
        ),
    ] {
        let mut c = Client::new(cfg());
        ingame_scene2(&mut c);
        c.is_menu_open = true;
        c.menu_area = 0;
        c.menu_x = 20;
        c.menu_y = 20;
        c.menu_width = 100;
        c.menu_num_entries = 1;
        c.menu_action[0] = action;
        c.menu_param_a[0] = 42;
        c.npc[42] = Some(Box::new(ClientNpc::at(10, 10)));
        let input = SlotInput::new();
        input.set_enabled(true);
        let (tx, rx) = std::sync::mpsc::channel();
        input.connect_rx(rx);
        tx.send(InputEv::Down { button: 1, x, y }).unwrap();
        tx.send(InputEv::Up).unwrap();
        let mut slot = SlotLoop::new();
        let mut sends = 0;
        Host::client_frame_observed(
            &mut c,
            &mut slot,
            "alice",
            Some(&input),
            None,
            &mut sends,
            None,
            &mut |client, _, _, _, _| {
                assert!(
                    !client.is_menu_open,
                    "mainloop must have consumed the actual click"
                );
                assert_eq!(input.take_manual_move_intent(), expected, "click ({x},{y})");
                assert_eq!(input.take_manual_move_intent(), None);
                assert_eq!(client.shell.mouse_button, 0, "Down+Up remains released");
                assert_eq!(
                    &client.out.data()[..5],
                    &event_packet,
                    "retain the Java click event for ({x},{y})"
                );
                if expected == Some(ManualMoveIntent::Minimap) {
                    assert_eq!(client.out.data()[5], ClientProt::MOVE_MINIMAPCLICK.id as u8);
                    assert_eq!(
                        client.out.pos, 26,
                        "retain the click event and real minimap packet and extras"
                    );
                } else if expected == Some(ManualMoveIntent::WorldMenu) {
                    assert_eq!(
                        &client.out.data()[..15],
                        &[20, 255, 240, 152, 133, 138, 5, 0, 0, 10, 0, 10, 233, 0, 42,],
                        "retain the event, human NPC action and its zero-step approach"
                    );
                    assert_eq!(client.out.pos, 15);
                } else {
                    assert_eq!(client.out.pos, 5, "menu Cancel sends only the click event");
                }
                false
            },
        );
    }
}

#[test]
fn host_owned_session_does_not_emit_automatic_idle_request() {
    for revision in [
        client::client::ClientRevision::R274,
        client::client::ClientRevision::R289,
    ] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client = Client::new_with_revision(cfg(), revision);
        client.stream =
            Some(client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap());
        let (_server, _) = listener.accept().unwrap();
        client.ingame = true;
        client.error_loading = false;
        client.ptype = -1;
        client.last_response = Some(Instant::now());
        client.shell.idle_cycles = 4500;
        let mut slot = SlotLoop::new();
        let mut sends = 0;

        Host::client_frame(&mut client, &mut slot, "t", None, None, &mut sends, None);

        assert_eq!(
            client.stream.as_ref().unwrap().bytes_out(),
            0,
            "the production host tick must not emit an automatic idle request for {revision:?}"
        );
        assert!(client.ingame);
    }
}

#[test]
fn client_frame_consumes_script_mouse_with_capture_off() {
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let inp = SlotInput::new();
    inp.authority().publish_live();
    inp.set_enabled(false);
    inp.enqueue_script_mouse(true, 382.5, 251.5, 0);
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    Host::client_frame(&mut c, &mut slot, "t", Some(&inp), None, &mut sends, None);
    assert_eq!(
        (
            c.shell.mouse_click_button,
            c.shell.mouse_click_x,
            c.shell.mouse_click_y,
            c.shell.mouse_button
        ),
        (1, 382, 251, 1)
    );
}

#[test]
fn client_frame_skips_frame_store_when_draw_off() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let buf = FrameBuf::new();
    let render = slot_render(&buf);
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    // Renderer off: no frame is rendered and nothing is stored.
    c.set_draw(false);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert!(buf.snapshot().is_empty(), "draw off must not store pixels");
    // Renderer on: the first (rising-edge) tick paints a full applet
    // into the buffer (with no title assets in this test the paint is
    // empty, but the frame still packs a full applet; the non-zero
    // paint is proven live by the panel_view e2e).
    c.set_draw(true);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(
        buf.snapshot().len(),
        (client::client::APPLET_W * client::client::APPLET_H) as usize
    );
}

#[test]
fn headless_slot_constructs_no_renderer_and_never_draws() {
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    // `client.draw` defaults false: a headless slot never paints. The
    // check is slot-local (not the global `Renderer::constructed()`
    // counter, which other tests' renderers bump concurrently).
    for _ in 0..3 {
        Host::client_frame(&mut c, &mut slot, "t", None, None, &mut sends, None);
    }
    assert!(slot.head.is_none(), "draw off must not attach a head");
    assert_eq!(slot.skip_n, 3);
    assert_eq!(slot.paint_n, 0);
    assert!(slot.loop_ns > 0, "mainloop still ran");
}

#[test]
fn draw_off_logout_edge_constructs_no_renderer_and_publishes_no_frame() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut client = Client::new_with_revision(cfg(), client::client::ClientRevision::R289);
    client.stream =
        Some(client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap());
    let (_server, _) = listener.accept().unwrap();
    client.ingame = true;
    client.scene_state = 2;
    client.last_response = Some(Instant::now() - Duration::from_secs(16));
    client.set_draw(false);
    let mailbox = FrameBuf::new();
    let render = slot_render(&mailbox);
    let mut slot = SlotLoop::new();
    let mut sends = 0;

    Host::client_frame(
        &mut client,
        &mut slot,
        "headless",
        None,
        Some(&render),
        &mut sends,
        None,
    );

    assert!(!client.ingame, "the watchdog must cross onto the title");
    assert!(
        slot.head.is_none(),
        "a draw-off logout edge must not attach a head"
    );
    assert_eq!(slot.paint_n, 0);
    assert_eq!(mailbox.generation(), 0);
}

#[test]
fn draw_off_drops_renderer_draw_on_reattaches() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let render = slot_render(&FrameBuf::new());
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    c.set_draw(true);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    let first = slot
        .head
        .as_ref()
        .expect("draw on attaches a head")
        .identity();
    assert_eq!(first.slot(), render.slot());
    c.set_draw(false);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert!(slot.head.is_none(), "unheaded must drop headed data");
    assert_eq!(
        render.output().head(),
        None,
        "the retired head no longer publishes"
    );
    c.set_draw(true);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    let second = slot.head.as_ref().expect("attach at any time").identity();
    assert_eq!(second.slot(), first.slot());
    assert_ne!(
        second.generation(),
        first.generation(),
        "reattach is a new head generation"
    );
    assert_eq!(render.output().head(), Some(second));
}

/// Draw-off (only-render-selected, 49 heads dropping) must drain the
/// mailbox so a `FrameOutput::Texture` cannot outlive `frame_texture`.
#[test]
fn draw_off_drains_the_frame_mailbox_before_dropping_the_head() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let buf = FrameBuf::new();
    let render = slot_render(&buf);
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    c.set_draw(true);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert!(buf.take().is_some(), "a paint tick stores a frame");
    c.set_draw(true);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert!(slot.head.is_some());
    c.set_draw(false);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert!(slot.head.is_none());
    assert!(
        buf.take().is_none(),
        "draw-off must take the mailbox before dropping the renderer"
    );
}

/// Final-review fix: a draw-off detach must dematerialize the headed
/// overlay meshes (`Square.ground`/`quick_ground`) from the sim — keep
/// the compact `overlay_stamp` typecodes and re-arm the attach
/// materialize — so an unheaded slot never holds headed data, and the
/// next attach restores the mesh without a rebuild.
#[test]
fn draw_off_dematerializes_overlay_draw_on_restores_mesh() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let render = slot_render(&FrameBuf::new());
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    // A headed overlay mesh, planted on the sim directly (no full
    // map_build needed to exercise the hook).
    c.world.fill_base_level(0);
    c.set_draw(true);
    c.world.set_ground(
        0,
        2,
        2,
        TerrainOverlayShape::TRAPEZIUM,
        1,
        7,
        1000,
        1004,
        1010,
        1006,
        0x111111,
        0x222222,
        0x333333,
        0x444444,
        0x555555,
        0x666666,
        0x777777,
        0x888888,
        0x99,
        0xaa,
    );
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert!(
        c.world
            .square(0, 2, 2)
            .and_then(|s| s.ground.as_ref())
            .is_some(),
        "headed draw must build the overlay mesh"
    );

    // Draw off drops the head and the headed mesh; the stamp survives
    // and the next attach is re-armed.
    c.set_draw(false);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert!(slot.head.is_none());
    let sq = c.world.square(0, 2, 2).expect("stamped tile");
    assert!(sq.ground.is_none(), "draw off must drop the overlay mesh");
    assert!(sq.quick_ground.is_none());
    assert!(
        sq.overlay_stamp.is_some(),
        "the stamp must survive a detach"
    );
    assert!(
        c.world.overlay_pending,
        "a detach must re-arm the attach materialize"
    );
    assert!(
        c.world.share_light_pending,
        "a detach must re-arm share_light: loc models died with the head"
    );
    assert_eq!(
        c.minimap_level, -1,
        "a detach must dirty the minimap so the next head recomposes it"
    );

    // Draw on: the reattached head's first paint consumes the pending
    // flag and restores the mesh from the stamp — no map_build.
    c.ingame = true;
    c.scene_state = 2;
    c.set_draw(true);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert!(slot.head.is_some());
    assert!(
        c.world
            .square(0, 2, 2)
            .and_then(|s| s.ground.as_ref())
            .is_some(),
        "attach must rematerialize the overlay mesh"
    );
    assert!(
        !c.world.overlay_pending,
        "the first paint must consume the attach materialize"
    );
}

#[test]
fn backend_flip_rearms_share_light_without_dropping_overlay() {
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    c.world.share_light_pending = false;
    c.world.overlay_pending = false;
    c.minimap_level = 0;
    rearm_after_head_drop(&mut c, false, true);
    assert!(
        c.world.share_light_pending,
        "GPU↔CPU / mem flip must re-arm share_light; loc models died with the head"
    );
    assert!(
        !c.world.overlay_pending,
        "a backend flip must not dematerialize overlay meshes still on the sim"
    );
    assert_eq!(c.minimap_level, -1);
}

#[test]
fn prefer_cpu_rebuilds_renderer_not_client() {
    let _env_lock = bot_cpu_env_write();
    init_cpu_backend();
    // The per-slot toggle must not inherit a process-wide `BOT_CPU` (a
    // `BOT_CPU=1` env would force CPU on the first paint, so the flip
    // could never rebuild): clear it for the toggle, then restore.
    let prev = std::env::var("BOT_CPU").ok();
    std::env::remove_var("BOT_CPU");
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let inp = SlotInput::new();
    inp.set_prefer_cpu(false);
    let render = slot_render(&FrameBuf::new());
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    c.set_draw(true);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        Some(&inp),
        Some(&render),
        &mut sends,
        None,
    );
    let gpu_request = slot.head.as_ref().expect("first paint attaches").identity();
    let uid = c.login_uid;
    inp.set_prefer_cpu(true);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        Some(&inp),
        Some(&render),
        &mut sends,
        None,
    );
    match prev {
        Some(v) => std::env::set_var("BOT_CPU", v),
        None => std::env::remove_var("BOT_CPU"),
    }
    assert_eq!(c.login_uid, uid);
    let head = slot.head.as_ref().expect("the flip reattaches a head");
    // Under `force_cpu_backend` both preferences land on
    // `BackendKind::Cpu`, so the kind alone cannot prove a rebuild:
    // the head must carry the *new* `prefer_cpu` request, and the flip
    // tick must have repainted with it.
    assert!(
        head.prefer_cpu(),
        "the flip must rebuild the head for the new prefer_cpu"
    );
    assert_ne!(
        head.identity().generation(),
        gpu_request.generation(),
        "a backend flip retires the head and attaches a new generation"
    );
    assert_eq!(slot.paint_n, 2, "the flip tick must repaint the new head");
    assert_eq!(
        head.backend_kind(),
        client::render::backend::BackendKind::Cpu
    );
}

#[test]
fn bot_cpu_env_forces_cpu_even_when_slot_input_prefers_gpu() {
    let _env_lock = bot_cpu_env_write();
    init_cpu_backend();
    let prev = std::env::var("BOT_CPU").ok();
    std::env::set_var("BOT_CPU", "1");
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let inp = SlotInput::new();
    inp.set_prefer_cpu(false);
    let render = slot_render(&FrameBuf::new());
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    c.set_draw(true);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        Some(&inp),
        Some(&render),
        &mut sends,
        None,
    );
    match prev {
        Some(v) => std::env::set_var("BOT_CPU", v),
        None => std::env::remove_var("BOT_CPU"),
    }
    assert_eq!(
        slot.head.as_ref().map(|head| head.prefer_cpu()),
        Some(true),
        "BOT_CPU=1 must force CpuPix3D even when SlotInput.prefer_cpu is false"
    );
}

#[test]
fn next_login_memory_mode_rebuilds_the_renderer() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let render = slot_render(&FrameBuf::new());
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    c.set_draw(true);
    assert!(c.config.lowmem, "cfg() spawns lowmem");
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(slot.head.as_ref().map(|head| head.lowmem()), Some(true));
    let uid = c.login_uid;
    c.configure_login_memory(false);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(c.login_uid, uid);
    assert!(slot.head.is_some());
    assert_eq!(
        slot.head.as_ref().map(|head| head.lowmem()),
        Some(false),
        "the next login's mode must rebuild the head before its first paint"
    );
}

#[test]
fn client_frame_keeps_loop_counters_slot_local() {
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    c.set_draw(false);
    Host::client_frame(&mut c, &mut slot, "t", None, None, &mut sends, None);
    assert_eq!(slot.skip_n, 1);
    assert_eq!(slot.paint_n, 0);
    assert!(slot.loop_ns > 0);
}

#[test]
fn production_clock_counts_packet_batches() {
    let mut client = Client::new(cfg());
    client.ingame = true;
    client.set_draw(false);
    let mut slot = SlotLoop::new();
    let mut sends = 0;
    for (packets, expected_tick) in [(5, 5), (0, 5), (3, 8)] {
        for _ in 0..packets {
            dispatch_packet(
                &mut client,
                client::io::ServerProt::PLAYER_INFO,
                vec![0xe0, 0x50, 0xc0, 0],
            );
        }
        // Run the real service path, including its private tick_n update.
        Host::client_frame(
            &mut client,
            &mut slot,
            "alice",
            None,
            None,
            &mut sends,
            None,
        );
        assert_eq!(slot.tick_n, expected_tick);
        assert_eq!(slot.snapshot.tick_health().packet_delta, packets);
        assert_eq!(slot.snapshot.tick_health().server_ticks, expected_tick);
    }
}

#[test]
fn client_frame_draw_on_paints_this_tick() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let render = slot_render(&FrameBuf::new());
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    c.set_draw(true);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(slot.paint_n, 1);
    assert_eq!(slot.skip_n, 0);
}

#[test]
fn mainredraw_runs_check_minimap_on_a_paint_tick() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let buf = FrameBuf::new();
    let render = slot_render(&buf);
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    c.set_draw(true);
    c.ingame = true;
    c.scene_state = 2;
    // A fresh client starts with `minimap_level = -1` (reset by login)
    // while `minusedlevel` is 0. Only `Renderer::mainredraw`'s
    // `check_minimap` render half brings `minimap_level` up to
    // `minusedlevel`; the raw `game_draw` stage does not, so this
    // pins the render dispatch to `mainredraw`.
    assert_eq!(c.minimap_level, -1);
    assert_ne!(c.minimap_level, c.minusedlevel);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(
        c.minimap_level, c.minusedlevel,
        "mainredraw must run the check_minimap render half"
    );
    assert_eq!(slot.paint_n, 1);
    assert_eq!(
        buf.snapshot().len(),
        (client::client::APPLET_W * client::client::APPLET_H) as usize
    );
}

#[test]
fn observe_sees_packets_applied_in_the_same_frame() {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    c.stream =
        Some(client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap());
    let (mut server, _) = listener.accept().unwrap();
    c.ingame = true;
    c.ptype = -1;
    server.write_all(&[89, 0, 10]).unwrap();
    let handle = stream_wait_handle(c.stream.as_ref().unwrap());
    assert!(slot_io::wait_readable(&[handle], Duration::from_secs(2))[0]);
    let observed = AtomicBool::new(false);
    let mut reboot = 0;
    Host::run_client(
        &mut c,
        "alice",
        ProfileSettings::default(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(super::lock_order::Mutex::new("strength".to_string())),
        None,
        None,
        None,
        ScriptRunPolicy::default(),
        |client, _, _, _, _| {
            reboot = client.reboot_timer;
            observed.store(true, Ordering::Relaxed);
            false
        },
        |_| observed.load(Ordering::Relaxed),
        |_: &DetectedRandom| RandomClaim::Host,
    );
    assert!(
        reboot > 0,
        "the first observer must see the arriving packet"
    );
}

/// Replay the same remote-player update at the focused and parked cadences.
/// The clock is explicit, so machine load cannot change the animation oracle.
fn remote_animation_at_focus(period_ms: u64) -> Vec<i32> {
    use client::client::{ClientNpc, ClientPlayer, ClientRevision};
    use client::config::{SeqType, SpotType};
    use client::io::ServerProt289;
    use std::io::Write;

    let sequence = || SeqType {
        num_frames: 3,
        frames: Some(vec![-1; 3]),
        delay: Some(vec![4, 6, 5]),
        loops: 3,
        maxloops: 99,
        ..Default::default()
    };
    let cache = Arc::new(Cache {
        seqs: vec![sequence(), sequence()],
        spots: vec![SpotType {
            seq: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    });
    let mut c = Client::new_with_revision(cfg(), ClientRevision::R289);
    c.cache = cache;
    c.error_loading = false;
    c.ingame = true;
    c.scene_state = 2;
    c.local_player = Some(ClientPlayer::at(50, 50));
    c.local_player
        .as_mut()
        .unwrap()
        .teleport(&c.cache, true, 50, 50);
    let mut remote = ClientPlayer::at(51, 50);
    remote.teleport(&c.cache, true, 51, 50);
    remote.readyanim = 0;
    remote.walkanim = 0;
    remote.chat_timer = 20;
    remote.chat_message = Some("old chat".into());
    let mut npc = ClientNpc::at(52, 50);
    npc.entity = remote.entity.clone();
    npc.move_code(&c.cache, false, 4);
    c.npc[7] = Some(Box::new(npc));
    c.npc_count = 1;
    c.npc_ids[0] = 7;
    let local = c.local_player.as_mut().unwrap();
    local.readyanim = 0;
    local.walkanim = 0;
    local.move_code(&c.cache, false, 4);
    local.chat_timer = 20;
    local.chat_message = Some("old chat".into());
    c.players[3] = Some(Box::new(remote));
    c.player_count = 1;
    c.player_ids[0] = 3;
    // No local movement, retained remote with ANIM and delayed SPOTANIM.
    let mut initial = bit_packet(&[(1, 0), (8, 1), (1, 1), (2, 0), (11, 2047)]);
    initial.extend([0x82, 1, 0, 0, 2, 0, 0, 0, 0, 0, 5]);
    dispatch_packet(&mut c, ServerProt289::PLAYER_INFO, initial);
    assert!(c.ingame);

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    c.stream =
        Some(client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap());
    let (mut server, _) = listener.accept().unwrap();
    c.ptype = -1;
    let t0 = Instant::now();
    let mut slot = SlotLoop::new();
    let mut sends = 0;
    for elapsed in (0..=1200).step_by(period_ms as usize) {
        if elapsed != 0 && elapsed % 600 == 0 {
            let update = if elapsed == 600 {
                // A new walk, primary sequence and delayed effect arrive
                // after the old state must finish its missed cycles.
                let mut packet =
                    bit_packet(&[(1, 0), (8, 1), (1, 1), (2, 1), (3, 4), (1, 1), (11, 2047)]);
                packet.extend([0x82, 1, 0, 1, 2, 0, 0, 0, 0, 0, 5]);
                packet
            } else {
                bit_packet(&[(1, 0), (8, 1), (1, 0)])
            };
            let mut wire = vec![ServerProt289::PLAYER_INFO as u8, 0, update.len() as u8];
            wire.extend(update);
            server.write_all(&wire).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            while c.stream.as_mut().unwrap().available().unwrap() < wire.len() as i32 {
                assert!(Instant::now() < deadline, "fixture packet did not arrive");
                thread::yield_now();
            }
        }
        slot.pacing_now = Some(t0 + Duration::from_millis(elapsed));
        Host::client_frame(
            &mut c,
            &mut slot,
            "focus-animation",
            None,
            None,
            &mut sends,
            None,
        );
    }
    let mut state = Vec::new();
    for e in [
        &c.players[3].as_ref().unwrap().entity,
        &c.local_player.as_ref().unwrap().entity,
        &c.npc[7].as_ref().unwrap().entity,
    ] {
        state.extend([
            e.x,
            e.z,
            e.route_length,
            e.secondary_anim,
            e.secondary_anim_frame,
            e.secondary_anim_cycle,
            e.primary_anim,
            e.primary_anim_frame,
            e.primary_anim_cycle,
            e.primary_anim_delay,
            e.primary_anim_loop,
            e.spotanim_id,
            e.spotanim_frame,
            e.spotanim_cycle,
            e.chat_timer,
            i32::from(e.chat_message.is_some()),
        ]);
    }
    state
}

#[test]
fn parked_remote_animation_matches_twenty_ms_at_focus() {
    let focused = remote_animation_at_focus(20);
    let parked = remote_animation_at_focus(600);
    assert_eq!(
        parked, focused,
        "remote secondary/primary/spot animation state must not depend on focus"
    );
}

/// MAP_ANIM and projectiles use the same state as the zone decoder. Compare
/// their state before first focus against a client that draws every 20 ms.
fn scene_effects_at_focus(period_ms: u64, draw_each_frame: bool) -> Vec<u64> {
    use client::config::{SeqType, SpotType};
    use client::dash3d::{ClientProj, MapSpotAnim};

    let mut c = Client::new(cfg());
    c.cache = Arc::new(Cache {
        seqs: [12, 120]
            .into_iter()
            .map(|num_frames| SeqType {
                num_frames,
                frames: Some(vec![-1; num_frames as usize]),
                delay: Some(vec![4; num_frames as usize]),
                ..Default::default()
            })
            .collect(),
        spots: (0..2)
            .map(|seq| SpotType {
                seq: Some(seq),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    });
    c.error_loading = false;
    c.ingame = true;
    c.scene_state = 2;
    c.set_draw(draw_each_frame);
    let mut renderer = Renderer::new(false);
    let mut slot = SlotLoop::new();
    let t0 = Instant::now();
    let mut sends = 0;
    // The first effect models the twelve-frame smokepuff. The second
    // remains active at focus and has a delayed start.
    c.spotanims
        .push(MapSpotAnim::new(0, 0, 6464, 6464, 0, 0, 0));
    c.spotanims
        .push(MapSpotAnim::new(1, 0, 6592, 6464, 0, 0, 15));
    let mut projectile = ClientProj::new(1, 0, 6464, 0, 6464, 10, 100, 15, 0, 0, 0);
    projectile.bind_seq(&c.cache);
    projectile.set_target(6848.0, 0.0, 6464.0, 10);
    c.projectiles.push(projectile);
    for elapsed in (0..=1200).step_by(period_ms as usize) {
        slot.pacing_now = Some(t0 + Duration::from_millis(elapsed));
        Host::client_frame(
            &mut c,
            &mut slot,
            "scene-clock",
            None,
            None,
            &mut sends,
            None,
        );
        if draw_each_frame {
            renderer.mainredraw(&mut c);
        }
    }
    let mut state = Vec::new();
    c.spotanims.for_each(|spot| {
        assert_ne!(
            spot.spotanim, 0,
            "the old map smoke must finish before focus"
        );
        state.extend([spot.anim_frame as u64, spot.anim_cycle as u64]);
    });
    assert_eq!(
        state.len(),
        2,
        "the delayed long effect must still be active"
    );
    c.projectiles.for_each(|projectile| {
        state.extend([
            projectile.x.to_bits(),
            projectile.y.to_bits(),
            projectile.z.to_bits(),
            projectile.anim_frame as u64,
            projectile.anim_cycle as u64,
        ]);
    });
    assert_eq!(state.len(), 7, "the in-flight projectile must remain");
    // First draw must only present the recovered state, not age it twice.
    c.set_draw(true);
    renderer.mainredraw(&mut c);
    let spot = c.spotanims.head().unwrap();
    assert_eq!([spot.anim_frame as u64, spot.anim_cycle as u64], state[..2]);
    let projectile = c.projectiles.head().unwrap();
    assert_eq!(projectile.x.to_bits(), state[2]);
    state
}

#[test]
fn parked_map_smoke_and_projectile_match_twenty_ms_at_first_draw() {
    let _cpu = force_cpu_backend();
    assert_eq!(
        scene_effects_at_focus(600, false),
        scene_effects_at_focus(20, true),
        "map effects and projectile flight must not depend on drawing"
    );
}

/// Compare cutscene camera easing after a parked interval with the state from
/// a client that ran and drew every 20 ms.
fn cutscene_camera_at_focus(period_ms: u64, draw_each_frame: bool) -> [i32; 5] {
    let mut c = Client::new(cfg());
    c.error_loading = false;
    c.ingame = true;
    c.scene_state = 2;
    c.set_draw(draw_each_frame);
    c.cinema_cam = true;
    c.cam_move_to_lx = 8;
    c.cam_move_to_lz = 9;
    c.cam_move_to_hei = 0;
    c.cam_move_to_rate = 5;
    c.cam_move_to_rate2 = 0;
    c.cam_look_at_lx = 2;
    c.cam_look_at_lz = 3;
    c.cam_look_at_hei = 0;
    c.cam_look_at_rate = 2;
    c.cam_look_at_rate2 = 0;

    let mut renderer = Renderer::new(false);
    let mut slot = SlotLoop::new();
    let t0 = Instant::now();
    let mut sends = 0;
    for elapsed in (0..=1200).step_by(period_ms as usize) {
        slot.pacing_now = Some(t0 + Duration::from_millis(elapsed));
        Host::client_frame(
            &mut c,
            &mut slot,
            "cutscene-camera",
            None,
            None,
            &mut sends,
            None,
        );
        if draw_each_frame {
            renderer.mainredraw(&mut c);
        }
    }

    let before_first_draw = [c.cam_x, c.cam_y, c.cam_z, c.cam_pitch, c.cam_yaw];
    c.set_draw(true);
    renderer.mainredraw(&mut c);
    let first_draw = [c.cam_x, c.cam_y, c.cam_z, c.cam_pitch, c.cam_yaw];
    assert_eq!(
        first_draw, before_first_draw,
        "the first draw must only present the recovered camera state"
    );
    first_draw
}

#[test]
fn parked_cutscene_camera_matches_twenty_ms_at_first_draw() {
    let _cpu = force_cpu_backend();
    let focused = cutscene_camera_at_focus(20, true);
    let parked = cutscene_camera_at_focus(600, false);
    assert_eq!(
        parked, focused,
        "cutscene camera state must not depend on drawing"
    );
}

#[test]
fn late_twenty_ms_frames_recover_elapsed_entity_cycles() {
    let mut c = Client::new(cfg());
    c.error_loading = false;
    c.ingame = true;
    let mut slot = SlotLoop::new();
    let t0 = Instant::now();
    let mut sends = 0;
    for frame in 0..=100 {
        slot.pacing_now = Some(t0 + Duration::from_millis(frame * 22));
        Host::client_frame(
            &mut c,
            &mut slot,
            "late-frame",
            None,
            None,
            &mut sends,
            None,
        );
    }
    assert_eq!(c.loop_cycle, 111, "busy slots recover late frames too");
}

#[test]
fn entity_catchup_retains_fractional_time_and_counts_early_wakes_once() {
    let mut c = Client::new(cfg());
    c.error_loading = false;
    c.ingame = true;
    let mut slot = SlotLoop::new();
    let t0 = Instant::now();
    let mut sends = 0;
    for (elapsed, expected_cycle) in [
        (0, 1),
        (10, 2),
        (20, 3),
        (35, 4),
        (600, 31),
        (611, 32),
        (1200, 61),
    ] {
        slot.pacing_now = Some(t0 + Duration::from_millis(elapsed));
        Host::client_frame(&mut c, &mut slot, "clock", None, None, &mut sends, None);
        assert_eq!(c.loop_cycle, expected_cycle, "elapsed={elapsed}");
    }
}

#[test]
fn entity_catchup_discards_long_stall_debt_and_resets_at_session_boundaries() {
    let mut c = Client::new(cfg());
    c.error_loading = false;
    c.ingame = true;
    let mut slot = SlotLoop::new();
    let t0 = Instant::now();
    let mut sends = 0;
    for (elapsed, expected_cycle) in [(0, 1), (10_000, 52), (10_020, 53)] {
        slot.pacing_now = Some(t0 + Duration::from_millis(elapsed));
        Host::client_frame(&mut c, &mut slot, "clock", None, None, &mut sends, None);
        assert_eq!(c.loop_cycle, expected_cycle);
    }
    c.gens.session = c.gens.session.wrapping_add(1);
    slot.pacing_now = Some(t0 + Duration::from_secs(20));
    Host::client_frame(&mut c, &mut slot, "clock", None, None, &mut sends, None);
    assert_eq!(
        c.loop_cycle, 54,
        "a new session must not inherit old elapsed time"
    );
    c.ingame = false;
    slot.pacing_now = Some(t0 + Duration::from_secs(30));
    Host::client_frame(&mut c, &mut slot, "clock", None, None, &mut sends, None);
    c.ingame = true;
    slot.pacing_now = Some(t0 + Duration::from_secs(40));
    Host::client_frame(&mut c, &mut slot, "clock", None, None, &mut sends, None);
    assert_eq!(c.loop_cycle, 56, "title time must not age the next game");
}

#[test]
fn entity_catchup_does_not_read_packets_write_wire_or_replay_nonentity_timers() {
    use std::io::Write;
    let mut c = Client::new(cfg());
    c.error_loading = false;
    c.ingame = true;
    c.reboot_timer = 300;
    c.logout_timer = 200;
    c.shell.idle_cycles = 100;
    c.out.p1(42);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    c.stream =
        Some(client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap());
    let (mut server, _) = listener.accept().unwrap();
    server.write_all(&[89, 0, 10]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while c.stream.as_mut().unwrap().available().unwrap() < 3 {
        assert!(Instant::now() < deadline, "fixture packet did not arrive");
        thread::yield_now();
    }
    let mut slot = SlotLoop::new();
    let t0 = Instant::now();
    slot.recover_entity_cycles(&mut c, t0);
    slot.recover_entity_cycles(&mut c, t0 + Duration::from_millis(600));
    assert_eq!(c.loop_cycle, 29);
    assert_eq!(
        (c.reboot_timer, c.logout_timer, c.shell.idle_cycles),
        (300, 200, 100)
    );
    assert_eq!(c.out.pos, 1);
    assert_eq!(c.stream.as_mut().unwrap().available().unwrap(), 3);
    server.set_nonblocking(true).unwrap();
    let mut byte = [0];
    assert_eq!(
        std::io::Read::read(&mut server, &mut byte)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::WouldBlock,
        "catch-up must not flush the queued outbound byte"
    );
}

#[test]
fn idle_observe_wire_reaches_socket_on_the_next_frame_without_parking() {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    c.stream =
        Some(client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap());
    let (mut server, _) = listener.accept().unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    c.ingame = true;
    c.ptype = -1;
    let mut slot = SlotLoop::new();
    let mut sends = 0;
    let (busy, _) = Host::client_tick(
        &mut c,
        &mut slot,
        "alice",
        None,
        None,
        &mut sends,
        &mut |client, _, _, _, _| {
            client.out.p1(42);
            false
        },
        None,
    );
    assert!(
        busy,
        "an idle slot must not park with an observed wire pending"
    );
    Host::client_tick(
        &mut c,
        &mut slot,
        "alice",
        None,
        None,
        &mut sends,
        &mut |_, _, _, _, _| false,
        None,
    );
    let mut received = [0];
    server.read_exact(&mut received).unwrap();
    assert_eq!(received, [42]);
    assert_eq!(c.out.pos, 0);
}

#[test]
fn client_tick_observe_runs_before_the_frame_paint() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let buf = FrameBuf::new();
    let render = slot_render(&buf);
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    assert!(!c.draw, "slots start with the renderer off");
    // A drawing slot paints this tick; an observe-after-frame would
    // skip it, so observe-before must run first.
    let observed = AtomicBool::new(false);
    Host::client_tick(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        &mut |c, _, _, _, _| {
            c.set_draw(true);
            observed.store(true, Ordering::Relaxed);
            false
        },
        None,
    );
    assert!(observed.load(Ordering::Relaxed));
    assert_eq!(
        buf.snapshot().len(),
        (client::client::APPLET_W * client::client::APPLET_H) as usize
    );
    let gen = buf.generation();
    Host::client_tick(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        &mut |c, _, _, _, _| {
            c.set_draw(false);
            false
        },
        None,
    );
    assert!(!c.draw);
    assert_eq!(
        buf.generation(),
        gen,
        "renderer off must not store a frame this tick"
    );
}

#[test]
fn debug_window_delta_is_since_last_summary_not_lifetime() {
    let prev = DebugSnap {
        loop_ns: 1_000_000,
        raster_ns: 2_000_000,
        observe_ns: 100_000,
        paint_n: 50,
        skip_n: 10,
        tick_n: 3,
    };
    let now = DebugSnap {
        loop_ns: 1_500_000,
        raster_ns: 2_400_000,
        observe_ns: 400_000,
        paint_n: 100,
        skip_n: 10,
        tick_n: 5,
    };
    assert_eq!(
        debug_window_delta(prev, now),
        (500, 400, 300, 50, 0, 2),
        "summary must be a window, not cumulative totals"
    );
}

#[test]
fn debug_hitch_is_one_frame_over_50ms_not_every_tick() {
    assert_eq!(debug_hitch_us(20_000), None);
    assert_eq!(debug_hitch_us(49_999), None);
    assert_eq!(debug_hitch_us(50_000), Some(50_000));
    assert_eq!(debug_hitch_us(120_000), Some(120_000));
}

#[test]
fn debug_observe_hitch_is_one_missed_frame_not_every_tick() {
    assert_eq!(debug_observe_hitch_us(15_999), None);
    assert_eq!(debug_observe_hitch_us(16_000), Some(16_000));
    assert_eq!(debug_observe_hitch_us(40_000), Some(40_000));
}

#[test]
fn raster_this_tick_watch_is_wall_clock_one_fps_capture_is_every_tick() {
    let t0 = Instant::now();
    let mut last = None;
    let mut on = false;
    assert!(!raster_this_tick(false, false, t0, &mut last, &mut on));
    assert!(
        raster_this_tick(true, false, t0, &mut last, &mut on),
        "rising edge paints now"
    );
    // Sub-second wakes (the parked slot's cadence) stay quiet…
    assert!(!raster_this_tick(
        true,
        false,
        t0 + Duration::from_millis(500),
        &mut last,
        &mut on
    ));
    // …and the paint lands once a wall-clock second elapses.
    assert!(raster_this_tick(
        true,
        false,
        t0 + Duration::from_secs(1),
        &mut last,
        &mut on
    ));
    assert!(!raster_this_tick(
        true,
        false,
        t0 + Duration::from_secs(1) + Duration::from_millis(100),
        &mut last,
        &mut on
    ));
    // Capture paints every tick (minimenu / TV static / full-rate).
    assert!(raster_this_tick(
        true,
        true,
        t0 + Duration::from_secs(1),
        &mut last,
        &mut on
    ));
    assert!(raster_this_tick(
        true,
        true,
        t0 + Duration::from_secs(1),
        &mut last,
        &mut on
    ));
    on = false;
    assert!(
        raster_this_tick(true, false, t0 + Duration::from_secs(1), &mut last, &mut on),
        "draw rising after off paints immediately"
    );
}

#[test]
fn clearing_gpu_nav_input_forces_one_head_paint_without_changing_cpu_cadence() {
    assert!(nav_overlay_refresh_due(
        true,
        true,
        false,
        Some(BackendKind::Gpu),
    ));
    assert!(!nav_overlay_refresh_due(
        false,
        true,
        false,
        Some(BackendKind::Gpu),
    ));
    assert!(!nav_overlay_refresh_due(
        true,
        true,
        false,
        Some(BackendKind::Cpu),
    ));
    assert!(!nav_overlay_refresh_due(
        true,
        false,
        false,
        Some(BackendKind::Gpu),
    ));
    assert!(!nav_overlay_refresh_due(
        true,
        true,
        true,
        Some(BackendKind::Gpu),
    ));
}

#[test]
fn captured_title_paints_only_on_flame_deadline() {
    let t0 = Instant::now();
    let mut last = None;
    let mut on = false;
    assert!(title_raster_this_tick(true, false, t0, &mut last, &mut on));
    assert!(!title_raster_this_tick(
        true,
        false,
        t0 + Duration::from_millis(20),
        &mut last,
        &mut on
    ));
    assert!(!title_raster_this_tick(
        true,
        false,
        t0 + Duration::from_millis(36),
        &mut last,
        &mut on
    ));
    assert!(title_raster_this_tick(
        true,
        false,
        t0 + Duration::from_millis(37),
        &mut last,
        &mut on
    ));
    assert!(
        title_raster_this_tick(
            true,
            true,
            t0 + Duration::from_millis(40),
            &mut last,
            &mut on
        ),
        "visible title input paints immediately"
    );
    assert!(
        !title_raster_this_tick(
            false,
            true,
            t0 + Duration::from_millis(74),
            &mut last,
            &mut on
        ),
        "draw off gates even a dirty title edge"
    );
}

#[test]
fn watch_rate_title_catches_up_flames_without_extra_paints() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let buf = FrameBuf::new();
    let render = slot_render(&buf);
    let mut slot = SlotLoop::new();
    // The paint cadence is measured on a pinned clock: how long a loaded
    // machine takes to run a tick (the first one builds the renderer) must
    // not decide whether the next tick is "a second later". The real sleep
    // below only gives the flame animation its own elapsed time to catch up.
    let t0 = Instant::now();
    slot.pacing_now = Some(t0);
    let mut sends = 0u32;
    let inp = SlotInput::new();
    c.set_draw(true);
    c.ingame = false;

    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        Some(&inp),
        Some(&render),
        &mut sends,
        None,
    );
    let first_cycle = slot
        .head
        .as_ref()
        .and_then(|head| head.renderer().title_flames.as_ref())
        .expect("title flames")
        .cycle;
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        Some(&inp),
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(buf.generation(), 1, "watch title stays at one fps");

    slot.pacing_now = Some(t0 + Duration::from_secs(1) + Duration::from_millis(50));
    thread::sleep(Duration::from_secs(1) + Duration::from_millis(50));
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        Some(&inp),
        Some(&render),
        &mut sends,
        None,
    );
    let second_cycle = slot
        .head
        .as_ref()
        .and_then(|head| head.renderer().title_flames.as_ref())
        .expect("title flames")
        .cycle;
    assert_eq!(buf.generation(), 2, "watch title repaints after one second");
    assert!(
        second_cycle - first_cycle > 1,
        "one watch paint catches up multiple 35 ms flame frames"
    );
}

#[test]
fn watch_only_paints_first_tick_then_once_per_second() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let buf = FrameBuf::new();
    let render = slot_render(&buf);
    let mut slot = SlotLoop::new();
    // Pinned pacing clock: the ticks' own run time must not decide how much
    // "time" passed between them.
    let t0 = Instant::now();
    slot.pacing_now = Some(t0);
    let mut sends = 0u32;
    c.set_draw(true);
    c.ingame = true;
    c.scene_state = 2;
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(buf.generation(), 1);
    // A fast second tick (the parked slot draining a burst) must not
    // repaint before a wall-clock second elapses.
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(buf.generation(), 1);
    slot.pacing_now = Some(t0 + Duration::from_secs(1) + Duration::from_millis(50));
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(buf.generation(), 2, "watch-only repaints after 1 s");
}

#[test]
fn full_rate_paints_every_tick_after_scene_ready() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let buf = FrameBuf::new();
    let render = slot_render(&buf);
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    c.set_draw(true);
    // The sidecar-50 pref drives the frame cadence through the shared
    // SlotInput, not a slot-local field.
    let inp = SlotInput::new();
    inp.set_full_rate(true);
    c.ingame = true;
    c.scene_state = 2;
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        Some(&inp),
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(buf.generation(), 1);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        Some(&inp),
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(
        buf.generation(),
        2,
        "TV full_rate must redraw 2D+3D every 20 ms, not 1 fps watch"
    );
    // Clearing the latch drops back to the 1 fps watch cadence.
    inp.set_full_rate(false);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        Some(&inp),
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(
        buf.generation(),
        2,
        "full_rate off must not paint sub-second"
    );
}

#[test]
fn loading_scene_paints_every_tick_for_tv_static() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let buf = FrameBuf::new();
    let render = slot_render(&buf);
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    c.set_draw(true);
    c.ingame = true;
    c.scene_state = 1;
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(buf.generation(), 1);
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        None,
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(
        buf.generation(),
        2,
        "scene_state != 2 must re-roll static every 20 ms"
    );
}

#[test]
fn capture_draw_copies_every_tick() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let buf = FrameBuf::new();
    let render = slot_render(&buf);
    let inp = SlotInput::new();
    inp.set_full_rate(true);
    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    c.set_draw(true);
    // In-game full-rate capture; the title's own cadence is pinned by
    // `captured_title_paints_only_on_flame_deadline`.
    c.ingame = true;
    c.scene_state = 2;
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        Some(&inp),
        Some(&render),
        &mut sends,
        None,
    );
    Host::client_frame(
        &mut c,
        &mut slot,
        "t",
        Some(&inp),
        Some(&render),
        &mut sends,
        None,
    );
    assert_eq!(buf.generation(), 2);
}

fn title_button_click(tx: &std::sync::mpsc::Sender<InputEv>) {
    tx.send(InputEv::Down {
        button: 1,
        x: client::client::APPLET_W / 2,
        y: client::client::APPLET_H / 2 + 40,
    })
    .unwrap();
    tx.send(InputEv::Up).unwrap();
}

#[test]
fn title_wait_animates_a_captured_title_and_drops_its_log_in() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    c.set_draw(true);
    let buf = FrameBuf::new();
    let inp = SlotInput::new();
    inp.set_enabled(true);
    let (tx, rx) = std::sync::mpsc::channel();
    inp.connect_rx(rx);
    let mut wait = TitleWait::new(Some(Arc::clone(&inp)), Some(slot_render(&buf)));
    // The wait's cadence runs on a pinned clock: how long a loaded machine
    // takes to paint the first frame must not decide whether the next call
    // is already due.
    let t0 = Instant::now();
    wait.slot.pacing_now = Some(t0);

    let next = wait.frame(&mut c, "alice", |_| {});
    assert_eq!(buf.generation(), 1, "the waiting title paints at once");
    assert!(next <= FRAME_MS, "a captured title keeps the 20 ms loop");
    let cycle = c.loop_cycle;
    wait.frame(&mut c, "alice", |_| {});
    assert_eq!(c.loop_cycle, cycle, "no frame runs before it is due");

    title_button_click(&tx);
    wait.slot.pacing_now = Some(t0 + TITLE_FLAME_FRAME_TIME);
    let mut applied = false;
    wait.frame(&mut c, "alice", |c| applied = c.take_title_login_request());
    assert!(applied, "input reaches the waiting title as it arrives");
    assert_eq!(buf.generation(), 2, "flames advance during the wait");

    title_button_click(&tx);
    wait.slot.pacing_now = Some(t0 + TITLE_FLAME_FRAME_TIME + FRAME_MS);
    wait.frame(&mut c, "alice", |_| {});
    assert!(
        !c.take_title_login_request(),
        "a Log In made while the login is pending asks for nothing new"
    );
}

#[test]
fn title_wait_keeps_draw_off_and_watch_titles_on_their_parks() {
    let _cpu = force_cpu_backend();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let buf = FrameBuf::new();
    let mut wait = TitleWait::new(Some(SlotInput::new()), Some(slot_render(&buf)));

    let next = wait.frame(&mut c, "alice", |_| {});
    assert!(
        next > IDLE_PARK_MS / 2 && next <= IDLE_PARK_MS,
        "a draw-off wait frames on the idle park"
    );
    assert!(wait.slot.head.is_none(), "a draw-off wait attaches no head");
    assert_eq!(buf.generation(), 0);

    thread::sleep(next);
    wait.frame(&mut c, "alice", |c| c.set_draw(true));
    assert_eq!(
        buf.generation(),
        1,
        "a draw toggle made on the parked frame paints that frame"
    );
    let next = wait.frame(&mut c, "alice", |_| {});
    assert_eq!(buf.generation(), 1);
    assert!(
        next > IDLE_PARK_MS && next <= WATCH_PARK_MS,
        "a visible watch-only title waits on the 1 s bound"
    );
}

/// Observe mirror: the shared handle the slot thread's observe hook
/// updates, so a `run_client` thread is observable without owning the
/// client. `(loop_cycle, reboot_timer)` for packet tests.
type Seen = std::sync::Arc<std::sync::Mutex<(i32, i32)>>;

fn seen() -> (Seen, Seen) {
    let s = std::sync::Arc::new(std::sync::Mutex::new((0, 0)));
    (std::sync::Arc::clone(&s), s)
}

// `Client` is !Send (its `present` target is a `Box<dyn PresentTarget>`),
// so like host-play's slot threads the tests build the client *inside*
// the spawned closure and only move Send handles across the boundary.

#[test]
fn idle_slot_parks_between_packets_and_wakes_on_one() {
    use std::io::Write;
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (wake, park) = crate::slot_io::wake_channel();
    let (mirror, seen) = seen();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = Arc::clone(&stop);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handle = thread::spawn(move || {
        let mut c = prepare_client(
            cfg(),
            1,
            Arc::new(Cache::default()),
            Arc::new(vec![]),
            Vec::new(),
        );
        let stream =
            client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap();
        c.stream = Some(stream);
        c.ingame = true;
        // The login handshake leaves the packet decoder mid-frame
        // (`ptype == -1` → read the next header byte); without it a
        // fresh client misreads the first socket byte as a header.
        c.ptype = -1;
        Host::run_client(
            &mut c,
            "idle",
            ProfileSettings::default(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(true)),
            Arc::new(super::lock_order::Mutex::new("strength".to_string())),
            None,
            None,
            Some(Arc::new(park)),
            ScriptRunPolicy::default(),
            |c, _, _, _, _| {
                let mut v = mirror.lock().unwrap();
                v.0 = c.loop_cycle;
                v.1 = c.reboot_timer;
                false
            },
            |_| stop2.load(Ordering::Relaxed),
            |_: &DetectedRandom| RandomClaim::Host,
        );
        done_tx.send(()).unwrap();
    });
    let (mut server, _) = listener.accept().unwrap();

    // First park happens after the opening tick; a quiet window must
    // not advance mainloop at all (no packet, no control, no timer yet).
    thread::sleep(Duration::from_millis(120));
    let before = *seen.lock().unwrap();
    thread::sleep(Duration::from_millis(120));
    let after = *seen.lock().unwrap();
    assert_eq!(
        after, before,
        "idle slot must not call mainloop between packet arrivals"
    );

    // A server packet (UPDATE_REBOOT_TIMER, two payload bytes) must
    // wake the park and apply within a frame.
    server.write_all(&[89, 0, 10]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let (_, reboot) = *seen.lock().unwrap();
        if reboot > 0 {
            break;
        }
        assert!(Instant::now() < deadline, "packet never applied");
        thread::sleep(Duration::from_millis(5));
    }

    stop.store(true, Ordering::Relaxed);
    wake.wake();
    done_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("stop control must return a parked slot");
    handle.join().unwrap();
}

#[test]
fn focused_slot_keeps_the_twenty_ms_cadence() {
    let _cpu = force_cpu_backend();
    let (mirror, seen) = seen();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = Arc::clone(&stop);
    let inp = SlotInput::new();
    inp.set_enabled(true);
    let render = slot_render(&FrameBuf::new());
    let handle = thread::spawn(move || {
        let mut c = prepare_client(
            cfg(),
            1,
            Arc::new(Cache::default()),
            Arc::new(vec![]),
            Vec::new(),
        );
        c.set_draw(true);
        Host::run_client(
            &mut c,
            "focused",
            ProfileSettings::default(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(true)),
            Arc::new(super::lock_order::Mutex::new("strength".to_string())),
            Some(inp),
            Some(render),
            None,
            ScriptRunPolicy::default(),
            |c, _, _, _, _| {
                mirror.lock().unwrap().0 = c.loop_cycle;
                false
            },
            |_| stop2.load(Ordering::Relaxed),
            |_: &DetectedRandom| RandomClaim::Host,
        );
    });
    // Gate on the count, not a fixed sleep: a parked slot (600 ms
    // timeout, no socket/control) manages ≤8 ticks in 5 s, so reaching
    // 12 proves the frame loop is running no matter how contended the
    // test machine is.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let cycles = seen.lock().unwrap().0;
        if cycles >= 12 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "focused slot never entered the frame loop, {cycles} ticks in 5 s"
        );
        thread::sleep(Duration::from_millis(10));
    }
    // Then the rate: the 20 ms cadence yields dozens per 300 ms; a
    // parked slot would yield ≤1.
    let t1 = seen.lock().unwrap().0;
    thread::sleep(Duration::from_millis(300));
    let t2 = seen.lock().unwrap().0;
    assert!(
        t2 >= t1 + 3,
        "focused slot must tick at ~20 ms, {t1} -> {t2} over 300 ms"
    );
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
}

#[test]
fn busy_observe_keeps_the_slot_on_the_frame_loop() {
    let (mirror, seen) = seen();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        let mut c = prepare_client(
            cfg(),
            1,
            Arc::new(Cache::default()),
            Arc::new(vec![]),
            Vec::new(),
        );
        Host::run_client(
            &mut c,
            "scripted",
            ProfileSettings::default(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(true)),
            Arc::new(super::lock_order::Mutex::new("strength".to_string())),
            None,
            None,
            None,
            ScriptRunPolicy::default(),
            |c, _, _, _, _| {
                mirror.lock().unwrap().0 = c.loop_cycle;
                true // script/cheat/nav work due: never park
            },
            |_| stop2.load(Ordering::Relaxed),
            |_: &DetectedRandom| RandomClaim::Host,
        );
    });
    // Same gate as the focused test: ≥12 ticks in 5 s is unreachable
    // for a parked slot (≤8), so this proves a busy slot never parks.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let cycles = seen.lock().unwrap().0;
        if cycles >= 12 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "a busy (scripted) slot must keep ticking, {cycles} ticks in 5 s"
        );
        thread::sleep(Duration::from_millis(10));
    }
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
}

#[test]
fn watch_only_sidecar_parks_wakes_once_per_second_and_paints() {
    let _cpu = force_cpu_backend();
    let (wake, park) = crate::slot_io::wake_channel();
    let (mirror, seen) = seen();
    let buf = FrameBuf::new();
    let render = slot_render(&buf);
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        let mut c = prepare_client(
            cfg(),
            1,
            Arc::new(Cache::default()),
            Arc::new(vec![]),
            Vec::new(),
        );
        c.set_draw(true);
        c.ingame = true;
        c.scene_state = 2;
        Host::run_client(
            &mut c,
            "sidecar",
            ProfileSettings::default(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(true)),
            Arc::new(super::lock_order::Mutex::new("strength".to_string())),
            None,
            Some(render),
            Some(Arc::new(park)),
            ScriptRunPolicy::default(),
            |_, _, _, _, _| {
                mirror.lock().unwrap().0 += 1;
                false
            },
            |_| stop2.load(Ordering::Relaxed),
            |_: &DetectedRandom| RandomClaim::Host,
        );
    });
    // The rising edge paints the first frame, then the slot parks.
    // Poll for the first paint — no fixed sleep, because under parallel
    // `--workspace` load the slot thread can be delayed arbitrarily.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if buf.generation() >= 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "watch-only sidecar never painted its first frame"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let g0 = buf.generation();
    assert!(g0 >= 1, "watch-only rising edge must paint the first frame");
    // The second paint is gated on a wall-clock second since the first
    // (the elapsed-time paint decision), so it must still arrive on the
    // 1 s park — poll for it with a generous deadline.
    let second = Instant::now();
    let deadline = second + Duration::from_secs(10);
    loop {
        if buf.generation() >= g0 + 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "watch-only sidecar never repainted (gen stuck at {})",
            buf.generation()
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        second.elapsed() >= Duration::from_millis(900),
        "watch-only repaint must wait a wall-clock second, not every tick"
    );
    // Count ordinary observe calls, not the entity cycles recovered at wake.
    // A 20 ms service loop would call observe ~100× in 2.2 s; the 1 s
    // park stays near 2–3 calls.
    let w1 = seen.lock().unwrap().0;
    thread::sleep(Duration::from_secs(2) + Duration::from_millis(200));
    let w2 = seen.lock().unwrap().0;
    let wakes = w2 - w1;
    assert!(
        (1..=5).contains(&wakes),
        "watch-only sidecar must wake ~1×/s, not 50×/s: wakes {w1} -> {w2} ({wakes} in 2.2 s)"
    );
    stop.store(true, Ordering::Relaxed);
    wake.wake();
    handle.join().unwrap();
}

#[test]
fn stop_control_wakes_a_parked_slot_and_returns() {
    let (wake, park) = crate::slot_io::wake_channel();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = Arc::clone(&stop);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handle = thread::spawn(move || {
        let mut c = prepare_client(
            cfg(),
            1,
            Arc::new(Cache::default()),
            Arc::new(vec![]),
            Vec::new(),
        );
        Host::run_client(
            &mut c,
            "parked",
            ProfileSettings::default(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(true)),
            Arc::new(super::lock_order::Mutex::new("strength".to_string())),
            None,
            None,
            Some(Arc::new(park)),
            ScriptRunPolicy::default(),
            |_, _, _, _, _| false,
            |_| stop2.load(Ordering::Relaxed),
            |_: &DetectedRandom| RandomClaim::Host,
        );
        done_tx.send(()).unwrap();
    });
    // Let the slot park, then stop + kick must return it promptly.
    thread::sleep(Duration::from_millis(100));
    stop.store(true, Ordering::Relaxed);
    wake.wake();
    done_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("a stop control must wake a parked slot");
    handle.join().unwrap();
}

#[test]
fn draw_kick_wakes_a_parked_slot_into_the_frame_loop() {
    let _cpu = force_cpu_backend();
    let (wake, park) = crate::slot_io::wake_channel();
    let (mirror, seen) = seen();
    let inp = SlotInput::new();
    // The panel mirrors focus into the slot thread via the observe
    // hook (per_frame → `set_draw`, capture → `input.set_enabled`).
    // The kick flips the slot from draw-off to focused+capture, which
    // must wake the park into the 20 ms frame loop.
    let want = Arc::new(AtomicBool::new(false));
    let want2 = Arc::clone(&want);
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        let mut c = prepare_client(
            cfg(),
            1,
            Arc::new(Cache::default()),
            Arc::new(vec![]),
            Vec::new(),
        );
        Host::run_client(
            &mut c,
            "kicked",
            ProfileSettings::default(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(true)),
            Arc::new(super::lock_order::Mutex::new("strength".to_string())),
            Some(Arc::clone(&inp)),
            None,
            Some(Arc::new(park)),
            ScriptRunPolicy::default(),
            |c, _, _, _, _| {
                let on = want2.load(Ordering::Relaxed);
                c.set_draw(on);
                inp.set_enabled(on);
                mirror.lock().unwrap().0 = c.loop_cycle;
                false
            },
            |_| stop2.load(Ordering::Relaxed),
            |_: &DetectedRandom| RandomClaim::Host,
        );
    });
    // Opening tick, then parked (draw off): a quiet window must not
    // advance the tick count.
    thread::sleep(Duration::from_millis(80));
    let before = seen.lock().unwrap().0;
    assert!(before <= 1, "draw-off slot must park, got {before} ticks");
    // The panel flips its draw intent and kicks the parked thread.
    want.store(true, Ordering::Relaxed);
    wake.wake();
    // Gate on the tick count, not a fixed deadline: under parallel load
    // the kicked slot can take a while to run 8 ticks, so give it a
    // generous window (a still-parked slot would be far slower).
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let t = seen.lock().unwrap().0;
        if t >= before + 8 {
            break; // the kicked slot is ticking again
        }
        assert!(
            Instant::now() < deadline,
            "kicked slot never resumed ticking, {t} ticks in 10 s"
        );
        thread::sleep(Duration::from_millis(10));
    }
    // Then the rate: ≥3 ticks per 300 ms is the ~20 ms cadence (a
    // parked slot yields ≤1), so the kick really re-entered the frame
    // loop instead of just ticking slowly.
    let t1 = seen.lock().unwrap().0;
    thread::sleep(Duration::from_millis(300));
    let t2 = seen.lock().unwrap().0;
    assert!(
        t2 >= t1 + 3,
        "kicked slot must tick at ~20 ms, {t1} -> {t2} over 300 ms"
    );
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
}

#[test]
fn spurious_kick_does_not_busy_loop_a_parked_slot() {
    let (wake, park) = crate::slot_io::wake_channel();
    let (mirror, seen) = seen();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = Arc::clone(&stop);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handle = thread::spawn(move || {
        let mut c = prepare_client(
            cfg(),
            1,
            Arc::new(Cache::default()),
            Arc::new(vec![]),
            Vec::new(),
        );
        Host::run_client(
            &mut c,
            "kicked-idle",
            ProfileSettings::default(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(true)),
            Arc::new(super::lock_order::Mutex::new("strength".to_string())),
            None,
            None,
            Some(Arc::new(park)),
            ScriptRunPolicy::default(),
            |c, _, _, _, _| {
                mirror.lock().unwrap().0 = c.loop_cycle;
                false // stays idle after the kick
            },
            |_| stop2.load(Ordering::Relaxed),
            |_: &DetectedRandom| RandomClaim::Host,
        );
        done_tx.send(()).unwrap();
    });
    thread::sleep(Duration::from_millis(80));
    let before = seen.lock().unwrap().0;
    // Two kicks while the slot stays idle: each must wake it once and
    // re-park — an undrained control fd would re-fire every park and
    // spin the thread.
    wake.wake();
    wake.wake();
    thread::sleep(Duration::from_millis(120));
    let after = seen.lock().unwrap().0;
    assert!(
        after <= before + 2,
        "a spurious kick must not busy-loop a parked slot, ticks {before} -> {after}"
    );
    stop.store(true, Ordering::Relaxed);
    wake.wake();
    done_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("stop must still return the slot");
    handle.join().unwrap();
}

#[test]
fn park_wakes_for_websocket_leftover_with_quiet_fd() {
    use client::io::client_stream::connect_ws_plain;
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (tcp, _) = listener.accept().unwrap();
        let mut ws = tungstenite::accept(tcp).unwrap();
        ws.send(tungstenite::Message::Binary(vec![1, 2, 3, 4, 5, 6, 7]))
            .unwrap();
        let _ = ws.read(); // No later traffic: wait until the client closes.
    });
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let mut stream = connect_ws_plain("127.0.0.1", address.port()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while stream.available().unwrap() != 7 {
        assert!(Instant::now() < deadline, "binary frame never arrived");
        thread::yield_now();
    }
    let mut first_five = [0; 5];
    stream.read_bytes(&mut first_five, 0, 5).unwrap();
    assert_eq!(first_five, [1, 2, 3, 4, 5]);
    assert_eq!(stream.available().unwrap(), 2);
    assert!(!slot_io::wait_readable(&[stream_wait_handle(&stream)], Duration::ZERO)[0]);
    c.stream = Some(stream);
    let wake = park(&mut c, None, true, Duration::from_millis(30));
    let suppressed = park(&mut c, None, false, Duration::from_millis(10));
    c.stream.as_mut().unwrap().close();
    server.join().unwrap();
    assert_eq!(
        wake,
        ParkWake::Socket,
        "already-received WS bytes must wake without another server packet"
    );
    assert_eq!(
        suppressed,
        ParkWake::Timeout,
        "partial-packet stall suppression must still win"
    );
}

#[test]
fn park_prefers_socket_when_control_and_socket_both_ready() {
    use std::io::Write;
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let stream = client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap();
    c.stream = Some(stream);
    let (mut server, _) = listener.accept().unwrap();
    let (wake, park_end) = crate::slot_io::wake_channel();

    server.write_all(&[1]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let h = stream_wait_handle(c.stream.as_ref().unwrap());
        if slot_io::wait_readable(&[h], Duration::from_millis(0))[0] {
            break;
        }
        assert!(Instant::now() < deadline, "socket never ready");
        thread::sleep(Duration::from_millis(5));
    }
    wake.wake();
    assert_eq!(
        park(&mut c, Some(&park_end), true, Duration::from_millis(1000)),
        ParkWake::Socket,
        "socket must win when both control and socket are ready"
    );
}

#[test]
fn park_suppresses_socket_when_poll_socket_false() {
    use std::io::Write;
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let stream = client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap();
    c.stream = Some(stream);
    let (mut server, _) = listener.accept().unwrap();
    let (wake, park_end) = crate::slot_io::wake_channel();

    server.write_all(&[1]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let h = stream_wait_handle(c.stream.as_ref().unwrap());
        if slot_io::wait_readable(&[h], Duration::from_millis(0))[0] {
            break;
        }
        assert!(Instant::now() < deadline, "socket never ready");
        thread::sleep(Duration::from_millis(5));
    }
    // Socket is readable, but poll_socket=false (stalled path): only control
    // is waited. Without a kick, park must time out instead of busy-spinning.
    let start = Instant::now();
    assert_eq!(
        park(&mut c, Some(&park_end), false, Duration::from_millis(50)),
        ParkWake::Timeout
    );
    assert!(start.elapsed() >= Duration::from_millis(30));
    wake.wake();
    assert_eq!(
        park(&mut c, Some(&park_end), false, Duration::from_millis(1000)),
        ParkWake::Control,
        "with socket suppressed, a control kick must still wake as Control"
    );
}

#[test]
fn park_no_fds_sleeps_timeout() {
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let start = Instant::now();
    assert_eq!(
        park(&mut c, None, true, Duration::from_millis(60)),
        ParkWake::Timeout
    );
    assert!(start.elapsed() >= Duration::from_millis(40));
}

/// The guardian kicks from `client_frame` right after `after_drain`
/// (Task 4): a dialog NPC on a fresh snapshot gets a Talk-to through
/// the real `Client` driver, and the slot latches `in_flight`.
#[test]
fn client_frame_kicks_guardian_after_drain() {
    use client::client::{ClientNpc, ClientPlayer};
    use client::config::NpcType;

    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    // Attached + ingame scene-2 so the `Interactions` preconditions
    // pass; the guardian then sends through the real client driver.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let stream =
        client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).expect("connect");
    std::mem::forget(listener);
    c.stream = Some(stream);
    c.ingame = true;
    c.scene_state = 2;
    c.map_build_base_x = 0;
    c.map_build_base_z = 0;
    c.self_slot = 0;

    // The local player and a dialog NPC that owns us (overhead name).
    let mut lp = ClientPlayer::at(0, 0);
    lp.name = Some("Test".to_string());
    c.local_player = Some(lp);
    {
        api::snapshot::clear_client_adapter_cache_for_tests(&c.cache);
        let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
        cache.npcs.push(NpcType {
            id: 0,
            name: "Genie".to_string(),
            op: vec![Some("Talk-to".to_string())],
            ..Default::default()
        });
    }
    let mut npc = ClientNpc::at(0, 0);
    npc.r#type = Some(0);
    npc.entity.chat_message = Some("Greetings Test!".to_string());
    c.npc[0] = Some(Box::new(npc));
    c.npc_ids[0] = 0;
    c.npc_count = 1;
    // Dirty families so `after_drain` rebuilds the snapshot.
    c.gens.npc = 1;
    c.gens.player = 1;
    c.gens.player_info = 1;
    c.gens.scene = 1;

    let mut slot = SlotLoop::new();
    let mut sends = 0u32;
    Host::client_frame(&mut c, &mut slot, "t", None, None, &mut sends, None);
    assert!(
        slot.guardian.in_flight(),
        "client_frame must run the guardian on a dialog NPC"
    );
    assert!(
        c.out.pos > 0,
        "the Talk-to went out on the real client driver"
    );
}

/// Lamp auto is live-mirrored like `random_events`: spawn with auto
/// off, flip the shared atomic mid-session, and the next guardian
/// tick rubs without a respawn.
#[test]
fn lamp_auto_live_mirror_reaches_guardian_without_respawn() {
    const LAMP_OBJ: i32 = 2528;

    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let stream =
        client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).expect("connect");
    std::mem::forget(listener);
    c.stream = Some(stream);
    ingame_scene2(&mut c);
    c.map_build_base_x = 0;
    c.map_build_base_z = 0;
    {
        api::snapshot::clear_client_adapter_cache_for_tests(&c.cache);
        let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
        while cache.objs.len() <= LAMP_OBJ as usize {
            cache.objs.push(client::config::ObjType::default());
        }
        cache.objs[LAMP_OBJ as usize] = client::config::ObjType {
            id: LAMP_OBJ,
            iop: [None, None, None, Some("Rub".into()), None],
            ..Default::default()
        };
    }
    c.side_icon[3] = 300;
    c.set_iface(
        300,
        IfType {
            id: 300,
            layer_id: 300,
            children: Some(vec![301]),
            ..Default::default()
        },
    );
    c.set_iface(
        301,
        IfType {
            id: 301,
            layer_id: 300,
            r#type: client::config::if_type::ComponentType::TYPE_INV,
            obj_ops: true,
            ..Default::default()
        },
    );
    c.set_iface_mut(
        301,
        IfTypeMut {
            link_obj_type: Some(vec![LAMP_OBJ + 1, 0]),
            link_obj_number: Some(vec![1, 0]),
            ..Default::default()
        },
    );
    c.gens.inv = 1;
    c.gens.iface = 1;
    c.gens.scene = 1;
    c.gens.player = 1;
    c.gens.player_info = 1;

    let lamp_auto = Arc::new(AtomicBool::new(false));
    let lamp_skill = Arc::new(super::lock_order::Mutex::new("strength".to_string()));
    let mut slot = SlotLoop {
        settings: ProfileSettings {
            lamp_auto: false,
            ..ProfileSettings::default()
        },
        random_events: Arc::new(AtomicBool::new(true)),
        lamp_auto: Arc::clone(&lamp_auto),
        lamp_skill: Arc::clone(&lamp_skill),
        ..SlotLoop::new()
    };
    let mut sends = 0u32;
    Host::client_frame(&mut c, &mut slot, "t", None, None, &mut sends, None);
    assert!(
        c.out.pos == 0,
        "lamp_auto off at spawn: guardian must not rub"
    );

    lamp_auto.store(true, Ordering::Relaxed);
    c.gens.player = 2;
    c.gens.player_info = 2;
    Host::client_frame(&mut c, &mut slot, "t", None, None, &mut sends, None);
    assert!(
        c.out.pos > 0,
        "lamp_auto flipped live: next guardian tick must rub"
    );
}

/// Which clock the measured slot loop reads.
#[derive(Clone, Copy)]
enum LoopClock {
    /// Timed-wake overshoot only.
    Overshoot,
    /// Injected run-queue wait (Linux).
    RunQueue,
    /// Injected thread CPU time: time off the CPU (macOS, Windows).
    OffCpu,
}

/// What each observe does: `own` of its own work (blocking for the
/// run-queue clock, like a slow script tick on its isolate thread; CPU
/// for the CPU clock, like a slow compiled tick), `starved` kept off a
/// CPU, and `bracketed` blocked inside [`capacity::off_cpu_wait`].
#[derive(Clone, Copy, Default)]
struct LoopFrame {
    own: Duration,
    starved: Duration,
    bracketed: Duration,
}

/// Drive four slot-loop services with the capacity recorder bound. Each
/// observe marks the bot Active and does `frame`. Returns the delays (ms)
/// recorded before the loop exits (leaving the loop parks the slot, which
/// drops them).
fn measured_loop(busy: bool, clock: LoopClock, frame: LoopFrame) -> Vec<u64> {
    measured_loop_with(busy, clock, frame, || {})
}

/// [`measured_loop`], with `work` done in each observe after `frame`.
fn measured_loop_with(
    busy: bool,
    clock: LoopClock,
    frame: LoopFrame,
    mut work: impl FnMut(),
) -> Vec<u64> {
    use capacity::TestClock;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    const SERVICES: u32 = 4;
    let mut c = prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    let monitor = Arc::new(CapacityMonitor::new());
    let total = Rc::new(Cell::new(Duration::ZERO));
    capacity::bind_capacity_for_test(
        &monitor,
        match clock {
            LoopClock::Overshoot => TestClock::Overshoot,
            LoopClock::RunQueue => TestClock::Waited(Rc::clone(&total)),
            LoopClock::OffCpu => TestClock::Cpu(Rc::clone(&total)),
        },
    );
    let ran = Cell::new(0u32);
    let delays = RefCell::new(Vec::new());
    Host::run_client(
        &mut c,
        "alice",
        ProfileSettings::default(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(super::lock_order::Mutex::new("strength".to_string())),
        None,
        None,
        None,
        ScriptRunPolicy::default(),
        |_, _, _, _, _| {
            set_service_class(ServiceClass::Active);
            match clock {
                LoopClock::Overshoot => thread::sleep(frame.own + frame.starved),
                LoopClock::RunQueue => {
                    thread::sleep(frame.own + frame.starved);
                    total.set(total.get() + frame.starved);
                }
                LoopClock::OffCpu => {
                    thread::sleep(frame.own + frame.starved);
                    total.set(total.get() + frame.own);
                }
            }
            capacity::off_cpu_wait(|| thread::sleep(frame.bracketed));
            work();
            ran.set(ran.get() + 1);
            busy
        },
        |_| {
            let done = ran.get() >= SERVICES;
            if done {
                *delays.borrow_mut() = monitor.recorded_delays();
            }
            done
        },
        |_: &DetectedRandom| RandomClaim::Host,
    );
    assert_eq!(
        monitor.recorded_delays(),
        Vec::<u64>::new(),
        "leaving the loop drops the slot's delays"
    );
    unbind_capacity();
    assert_eq!(monitor.registered(), 0, "unbind unregisters the slot");
    delays.into_inner()
}

/// Delays near `ms` each (real sleeps overshoot a little).
fn about(delays: &[u64], n: usize, ms: u64) -> bool {
    delays.len() == n && delays.iter().all(|&d| (ms..ms + 100).contains(&d))
}

#[test]
fn slot_loop_does_not_count_its_own_slow_frames() {
    // 650 ms frames on the 20 ms path: R1 counted each as 630 ms late.
    let own = LoopFrame {
        own: Duration::from_millis(650),
        ..LoopFrame::default()
    };
    for (clock, why) in [
        (
            LoopClock::Overshoot,
            "an overrun frame has no timed wake, so no overshoot",
        ),
        (LoopClock::RunQueue, "own work is not run-queue wait"),
        (LoopClock::OffCpu, "own work is CPU time, not time off it"),
    ] {
        assert_eq!(measured_loop(true, clock, own), Vec::<u64>::new(), "{why}");
    }
}

#[test]
fn slot_loop_counts_run_queue_wait_on_the_idle_park() {
    // An idle in-game bot (observe not busy) parks between services; each
    // wake waits 700 ms for a CPU. The first service is skipped (the class
    // only became Active during it).
    let starved = LoopFrame {
        starved: Duration::from_millis(700),
        ..LoopFrame::default()
    };
    assert_eq!(
        measured_loop(false, LoopClock::RunQueue, starved),
        [700, 700, 700]
    );
    // Time off the CPU sees the same 700 ms on the idle path (the park up
    // to its bound is the bot's own wait)...
    let delays = measured_loop(false, LoopClock::OffCpu, starved);
    assert!(about(&delays, 3, 700), "{delays:?}");
}

#[test]
fn slot_loop_counts_time_off_the_cpu_inside_a_busy_frame() {
    // ...and inside a busy frame, where the overshoot sees nothing.
    let starved = LoopFrame {
        own: Duration::from_millis(5),
        starved: Duration::from_millis(700),
        ..LoopFrame::default()
    };
    let delays = measured_loop(true, LoopClock::OffCpu, starved);
    assert!(about(&delays, 3, 700), "{delays:?}");
    assert_eq!(
        measured_loop(true, LoopClock::Overshoot, starved),
        Vec::<u64>::new()
    );
    // A wait the slot brackets (GPU set-up) is its own, not the host's.
    let bracketed = LoopFrame {
        bracketed: Duration::from_millis(700),
        ..LoopFrame::default()
    };
    assert_eq!(
        measured_loop(true, LoopClock::OffCpu, bracketed),
        Vec::<u64>::new()
    );
}

#[test]
fn slot_loop_does_not_count_a_send_blocked_on_the_peer() {
    use client::io::client_stream::connect_ws_plain;
    use std::net::TcpListener;
    use std::sync::mpsc;

    // Wait for each write to finish or block on the peer before reading.
    let stall = Duration::from_millis(700);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (send_start_tx, send_start_rx) = mpsc::channel::<()>();
    let (send_done_tx, send_done_rx) = mpsc::channel::<()>();
    let (resumed_tx, resumed_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (tcp, _) = listener.accept().unwrap();
        let mut ws = tungstenite::accept(tcp).unwrap();
        loop {
            send_start_rx.recv().unwrap();
            if send_done_rx.recv_timeout(stall).is_ok()
                || send_done_rx.recv_timeout(Duration::from_millis(50)).is_ok()
            {
                continue;
            }
            resumed_tx.send(Instant::now()).unwrap();
            let _ = std::io::copy(ws.get_mut(), &mut std::io::sink());
            break;
        }
    });
    let mut stream = connect_ws_plain("127.0.0.1", address.port()).unwrap();
    let payload = vec![0u8; 1 << 20];
    let mut service = 0;
    let mut send = None;
    // The thread's CPU clock stands still while a real send waits on its
    // socket, unlike a starved frame in the adjacent test.
    let delays = measured_loop_with(true, LoopClock::OffCpu, LoopFrame::default(), || {
        service += 1;
        if service == 2 {
            loop {
                let started = Instant::now();
                send_start_tx.send(()).unwrap();
                stream.write(&payload, payload.len()).unwrap();
                send_done_tx.send(()).unwrap();
                if resumed_rx.try_recv().is_ok() {
                    send = Some(started.elapsed());
                    break;
                }
            }
        }
    });
    drop(stream);
    server.join().unwrap();
    let send = send.expect("the loop ran the send");
    assert!(send >= stall, "the send waited for the peer only {send:?}");
    assert_eq!(
        delays,
        Vec::<u64>::new(),
        "a send blocked on the peer is the network's wait, not the host's"
    );
}

#[test]
fn snapshot_and_drain_receipt_count_all_applied_player_info_packets() {
    let mut client = Client::new(cfg());
    client.ingame = true;
    let mut pump = Pump::default();
    let mut snapshot = GameSnapshot::default();
    let at = Instant::now();
    for expected in [1_u64, 5] {
        for _ in 0..expected {
            dispatch_packet(
                &mut client,
                client::io::ServerProt::PLAYER_INFO,
                vec![0xe0, 0x50, 0xc0, 0],
            );
        }
        let drain = pump.drain_at(client.gens, client.session_start_gens(), at);
        assert_eq!(drain.packet_delta, expected);
        publish_snapshot(&mut snapshot, &client, drain);
        let receipt = snapshot.tick_health();
        assert_eq!(receipt.packet_delta, expected);
        assert_eq!(receipt.coalesced_observations, expected - 1);
        assert_eq!(u64::from(snapshot.tick()), receipt.server_ticks);
    }
    assert_eq!(snapshot.tick(), 6);
    let quiet = pump.drain_at(client.gens, client.session_start_gens(), at);
    publish_snapshot(&mut snapshot, &client, quiet);
    assert_eq!(snapshot.tick_health().packet_delta, 0);
    assert_eq!(snapshot.tick(), 6);
}
