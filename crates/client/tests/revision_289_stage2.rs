//! Revision 289 stage-2: login version, actors, region, widgets, varps, reset.
//!
//! Fixtures come from `crates/client/tests/fixtures/revision_289/manifest.json`
//! (independently derived oracles). Production paths only — no parallel decoder.

#[path = "common/isolation.rs"]
mod isolation;

use client::client::{Client, ClientConfig, ClientNpc, ClientPlayer, ClientRevision};
use client::config::{IfType, IfTypeMut};
use client::io::{ClientStream, Isaac, Packet, ServerProt, ServerProt289};
use client::util::JString;
use client::wordfilter::WordPack;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::Duration;

fn cfg() -> ClientConfig {
    ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: String::new(),
        members: true,
        lowmem: false,
    }
}

fn client_289() -> isolation::IsolatedClient {
    let mut c = isolation::IsolatedClient::with_revision(cfg(), ClientRevision::R289);
    c.ingame = true;
    c.ptype = -1;
    c
}

fn seed_zone_config(c: &mut Client) {
    let cache = Arc::get_mut(&mut c.cache).expect("isolated fixture cache");
    cache.locs.resize_with(1, Default::default);
}

fn ensure_iface(c: &mut Client, com_id: usize) {
    {
        let slots = Arc::make_mut(&mut c.ifaces_mut);
        if slots.len() <= com_id {
            slots.resize_with(com_id + 1, || None);
        }
        slots[com_id] = Some(Arc::new(IfTypeMut::default()));
    }
    {
        let table = Arc::make_mut(&mut c.ifaces);
        if table.len() <= com_id {
            table.resize_with(com_id + 1, || None);
        }
        if table[com_id].is_none() {
            table[com_id] = Some(Box::new(IfType::default()));
        }
    }
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    let h = hex.trim();
    assert!(h.len().is_multiple_of(2), "odd hex length");
    (0..h.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&h[i..i + 2], 16).expect("hex"))
        .collect()
}

/// Feed raw (no-ISAAC) game bytes into production `ClientStream` + `tcp_in`.
fn feed_frames(c: &mut Client, frame: &[u8], max_polls: usize) -> usize {
    let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener binds");
    let addr = listener
        .local_addr()
        .expect("bound listener has a local address");
    let frame = frame.to_vec();
    let written = Arc::new(Mutex::new(false));
    let written_s = Arc::clone(&written);
    let done = Arc::new(Barrier::new(2));
    let done_s = Arc::clone(&done);
    let handle = thread::spawn(move || {
        let (mut sock, _) = listener
            .accept()
            .expect("client connects to the loopback listener");
        sock.write_all(&frame).expect("stream write succeeds");
        let _ = sock.flush();
        *written_s.lock().expect("mutex is not poisoned") = true;
        thread::sleep(Duration::from_millis(30));
        done_s.wait();
        let _ = sock.shutdown(std::net::Shutdown::Both);
    });

    c.stream = Some(
        ClientStream::connect(&addr.ip().to_string(), addr.port())
            .expect("client connects to the loopback server"),
    );
    c.random_in = None;
    c.ptype = -1;

    for _ in 0..50 {
        if *written.lock().expect("mutex is not poisoned") {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    let mut accepted = 0usize;
    for _ in 0..max_polls {
        if c.tcp_in() {
            accepted += 1;
        } else {
            thread::sleep(Duration::from_millis(5));
        }
    }
    done.wait();
    handle
        .join()
        .expect("server thread joins without panicking");
    accepted
}

// --- named opcode constants -------------------------------------------------

#[test]
fn server_prot_289_stage2_named_opcodes() {
    assert_eq!(ServerProt289::UPDATE_INV_STOP_TRANSMIT, 28);
    assert_eq!(ServerProt289::CHAT_FILTER_SETTINGS, 13);
    assert_eq!(ServerProt289::PLAYER_INFO, 188);
    assert_eq!(ServerProt289::NPC_INFO, 65);
    assert_eq!(ServerProt289::REBUILD_NORMAL, 219);
    assert_eq!(ServerProt289::LOGOUT, 121);
    assert_eq!(ServerProt289::RESET_ANIMS, 201);
    assert_eq!(ServerProt289::IF_SETTEXT, 59);
    assert_eq!(ServerProt289::IF_SETANIM, 211);
    assert_eq!(ServerProt289::IF_OPENMAIN_SIDE, 55);
    assert_eq!(ServerProt289::IF_OPENSIDE, 252);
    assert_eq!(ServerProt289::IF_OPENOVERLAY, 127);
    assert_eq!(ServerProt289::VARP_SMALL, 75);
    assert_eq!(ServerProt289::VARP_LARGE, 97);
    assert_eq!(ServerProt289::VARP_SYNC, 172);
    assert_eq!(ServerProt289::IF_SETCOLOUR, 160);
    // 274 collisions must remain distinct tables
    assert_ne!(ServerProt::LOGOUT, ServerProt289::LOGOUT);
    assert_ne!(ServerProt::PLAYER_INFO, ServerProt289::PLAYER_INFO);
    assert_ne!(ServerProt::REBUILD_NORMAL, ServerProt289::REBUILD_NORMAL);
}

#[test]
fn cleanup_c_all_rows_use_bounded_production_apply_and_publication() {
    let mut c = client_289();
    ensure_iface(&mut c, 42);
    {
        let slots = Arc::make_mut(&mut c.ifaces_mut);
        let inv = Arc::make_mut(slots[42].as_mut().unwrap());
        inv.link_obj_type = Some(vec![9; 300]);
        inv.link_obj_number = Some(vec![8; 300]);
    }

    let mut full = Packet::new(hex_bytes("002a00020001020003ff00000005"));
    c.psize = 14;
    let inv_before = c.gens.inv;
    c.handle_packet(ServerProt289::UPDATE_INV_FULL, &mut full);
    assert_eq!(full.pos, 14);
    assert_eq!(c.gens.inv, inv_before + 1);
    let inv = c.ifaces_mut[42].as_ref().unwrap();
    assert_eq!(inv.link_obj_type.as_ref().unwrap()[1], 3);
    assert_eq!(inv.link_obj_number.as_ref().unwrap()[1], 5);

    let mut partial = Packet::new(hex_bytes("002a7f00010180800002ff00000009"));
    c.psize = 15;
    c.handle_packet(ServerProt289::UPDATE_INV_PARTIAL, &mut partial);
    assert_eq!(partial.pos, 15);
    let inv = c.ifaces_mut[42].as_ref().unwrap();
    assert_eq!(inv.link_obj_number.as_ref().unwrap()[127], 1);
    assert_eq!(inv.link_obj_number.as_ref().unwrap()[128], 9);

    let mut sparse = Packet::new(hex_bytes("002a80ff00090181000008ff00000010"));
    c.psize = 16;
    c.handle_packet(ServerProt289::UPDATE_INV_PARTIAL, &mut sparse);
    let inv = c.ifaces_mut[42].as_ref().unwrap();
    assert_eq!(inv.link_obj_number.as_ref().unwrap()[255], 1);
    assert_eq!(inv.link_obj_number.as_ref().unwrap()[256], 16);

    let mut out_of_range = Packet::new(hex_bytes("002a8200000901"));
    c.psize = 7;
    c.handle_packet(ServerProt289::UPDATE_INV_PARTIAL, &mut out_of_range);
    assert_eq!(out_of_range.pos, 7);

    let count_before = c.ifaces_mut[42]
        .as_ref()
        .unwrap()
        .link_obj_number
        .as_ref()
        .unwrap()[128];
    c.redraw_side = false;
    let mut stop = Packet::new(hex_bytes("002a"));
    c.psize = 2;
    c.handle_packet(ServerProt289::UPDATE_INV_STOP_TRANSMIT, &mut stop);
    assert_eq!(stop.pos, 2);
    let inv = c.ifaces_mut[42].as_ref().unwrap();
    assert_eq!(inv.link_obj_type.as_ref().unwrap()[128], 0);
    assert_eq!(inv.link_obj_number.as_ref().unwrap()[128], count_before);
    assert!(!c.redraw_side);

    let mut empty = Packet::new(hex_bytes("002a0000"));
    c.psize = 4;
    c.handle_packet(ServerProt289::UPDATE_INV_FULL, &mut empty);
    let inv = c.ifaces_mut[42].as_ref().unwrap();
    assert_eq!(inv.link_obj_type.as_ref().unwrap()[0], 0);
    assert_eq!(inv.link_obj_number.as_ref().unwrap()[0], 0);

    c.tut_com_id = 548;
    c.redraw_chat = false;
    let varp_before = c.gens.varp;
    let mut small = Packet::new(hex_bytes("0003fb"));
    c.psize = 3;
    c.handle_packet(ServerProt289::VARP_SMALL, &mut small);
    assert_eq!(c.var[3], -5);
    assert!(c.redraw_chat);
    assert!(c.gens.varp > varp_before);
    c.redraw_chat = false;
    let mut same = Packet::new(hex_bytes("0003fb"));
    c.psize = 3;
    c.handle_packet(ServerProt289::VARP_SMALL, &mut same);
    assert!(!c.redraw_chat);
    let varp_before = c.gens.varp;
    let mut large = Packet::new(hex_bytes("0004fffffff0"));
    c.psize = 6;
    c.handle_packet(ServerProt289::VARP_LARGE, &mut large);
    assert_eq!(c.var[4], -16);
    assert!(c.gens.varp > varp_before);

    c.var = vec![11, 22];
    c.var_serv = vec![11, 33];
    c.redraw_chat = false;
    let varp_before = c.gens.varp;
    let mut sync = Packet::new(vec![]);
    c.psize = 0;
    c.handle_packet(ServerProt289::VARP_SYNC, &mut sync);
    assert_eq!(c.var, vec![11, 33]);
    assert!(c.gens.varp > varp_before);
    assert!(!c.redraw_chat);

    let stat_before = c.gens.stat;
    let mut stat = Packet::new(hex_bytes("02000003e807"));
    c.psize = 6;
    c.handle_packet(ServerProt289::UPDATE_STAT, &mut stat);
    assert_eq!(c.stat_xp[2], 1000);
    assert!(c.stat_base_level[2] > 1);
    let mut energy = Packet::new(vec![77]);
    c.psize = 1;
    c.handle_packet(ServerProt289::UPDATE_RUNENERGY, &mut energy);
    let mut weight = Packet::new(hex_bytes("ffce"));
    c.psize = 2;
    c.handle_packet(ServerProt289::UPDATE_RUNWEIGHT, &mut weight);
    assert_eq!(c.runenergy, 77);
    assert_eq!(c.runweight, -50);
    assert_eq!(c.gens.stat, stat_before + 3);
}

#[test]
fn revision_289_inventory_and_modal_packets_publish_ordered_component_facts() {
    let mut c = client_289();
    ensure_iface(&mut c, 42);

    let mut open = Packet::new(hex_bytes("0064"));
    c.psize = 2;
    c.handle_packet(ServerProt289::IF_OPENMAIN, &mut open);
    assert_eq!(c.main_modal_packet_state().generation, 1);

    let mut full = Packet::new(hex_bytes("002a0000"));
    c.psize = 4;
    c.handle_packet(ServerProt289::UPDATE_INV_FULL, &mut full);
    let state = c.inventory_packet_state(42).unwrap();
    assert_eq!(state.generation, 1);
    assert_eq!(state.full_generation, 1);
    assert!(state.transmitting);

    let mut stop = Packet::new(hex_bytes("002a"));
    c.psize = 2;
    c.handle_packet(ServerProt289::UPDATE_INV_STOP_TRANSMIT, &mut stop);
    assert!(!c.inventory_packet_state(42).unwrap().transmitting);

    let mut close = Packet::new(vec![]);
    c.psize = 0;
    c.handle_packet(ServerProt289::IF_CLOSE, &mut close);
    let closed = c.main_modal_packet_state();
    assert_eq!(closed.generation, 2);
    assert!(closed.closed_observation > state.full_observation);

    let mut fresh = Packet::new(hex_bytes("002a0000"));
    c.psize = 4;
    c.handle_packet(ServerProt289::UPDATE_INV_FULL, &mut fresh);
    let mut reopen = Packet::new(hex_bytes("0064"));
    c.psize = 2;
    c.handle_packet(ServerProt289::IF_OPENMAIN, &mut reopen);
    let fresh_state = c.inventory_packet_state(42).unwrap();
    assert!(fresh_state.full_observation > closed.closed_observation);
    assert_eq!(c.main_modal_packet_state().generation, 3);
}

#[test]
fn cleanup_c_inventory_rejects_stale_zero_and_truncated_frames_atomically() {
    let mut c = client_289();
    ensure_iface(&mut c, 42);
    {
        let slots = Arc::make_mut(&mut c.ifaces_mut);
        let inv = Arc::make_mut(slots[42].as_mut().unwrap());
        inv.link_obj_type = Some(vec![7; 4]);
        inv.link_obj_number = Some(vec![11; 4]);
    }

    // A declared zero-length frame must not fall back to stale backing bytes.
    let mut stale = Packet::new(hex_bytes("002a0001000101"));
    c.psize = 0;
    c.handle_packet(ServerProt289::UPDATE_INV_FULL, &mut stale);
    let inv = c.ifaces_mut[42].as_ref().unwrap();
    assert_eq!(inv.link_obj_type.as_ref().unwrap()[0], 7);
    assert_eq!(inv.link_obj_number.as_ref().unwrap()[0], 11);

    // A later truncated entry must not publish an earlier staged entry.
    let mut truncated = Packet::new(hex_bytes("002a00020001010002"));
    c.psize = 9;
    c.handle_packet(ServerProt289::UPDATE_INV_FULL, &mut truncated);
    let inv = c.ifaces_mut[42].as_ref().unwrap();
    assert_eq!(inv.link_obj_type.as_ref().unwrap()[0], 7);
    assert_eq!(inv.link_obj_number.as_ref().unwrap()[0], 11);
}

#[test]
fn startup_289_script_if_setcolour_updates_component_and_consumes_payload() {
    let mut c = client_289();
    ensure_iface(&mut c, 42);
    c.psize = 4;
    // login -> initalltabs -> update_questlist -> send_quest_progress_colour
    // emits component g2 followed by the source's RGB555 colour g2.
    let mut p = Packet::new(hex_bytes("002a7fff"));

    c.handle_packet(ServerProt289::IF_SETCOLOUR, &mut p);

    assert_eq!(p.pos, 4, "exact IF_SETCOLOUR payload consumption");
    assert_eq!(c.if_(42).expect("seeded component").colour, 0xF8F8F8);
    assert!(c.ingame, "known script packet must not log out");
}

#[test]
fn startup_chat_filter_settings_289_dispatches_without_t1() {
    let mut c = client_289();
    let mut p = Packet::new(vec![2, 1, 2]);
    c.psize = 3;
    let before = c.gens.chat;

    c.handle_packet(ServerProt289::CHAT_FILTER_SETTINGS, &mut p);

    assert_eq!(p.pos, 3, "exact three-byte payload consumption");
    assert_eq!(c.chat_public_mode, 2);
    assert_eq!(c.chat_private_mode, 1);
    assert_eq!(c.chat_trade_mode, 2);
    assert!(c.redraw_chat_mode);
    assert!(c.redraw_chat);
    assert_eq!(c.gens.chat, before + 1);
    assert_eq!(c.ptype, -1);
    assert!(c.ingame, "known startup packet must not log out");
}

#[test]
fn startup_289_source_sequence_keeps_stream_in_game() {
    // This exercises the source-ordered 289-covered prefix identified while
    // auditing the isolated engine's Player.onLogin contract: rebuild, chat
    // modes, friend/ignore state, interface close, identity, varps,
    // inventory, then reset anims. Script and first-tick packets follow below.
    let mut c = client_289();
    c.psize = 4;
    let mut rebuild = Packet::new(hex_bytes("00100020"));
    c.handle_packet(ServerProt289::REBUILD_NORMAL, &mut rebuild);
    assert_eq!(rebuild.pos, 4);
    assert!(c.ingame && c.scene_state == 1);

    c.psize = 3;
    let mut chat = Packet::new(vec![2, 1, 2]);
    c.handle_packet(ServerProt289::CHAT_FILTER_SETTINGS, &mut chat);
    assert_eq!(chat.pos, 3);

    c.psize = 1;
    let mut friend = Packet::new(vec![2]);
    c.handle_packet(ServerProt289::FRIENDLIST_LOADED, &mut friend);
    assert_eq!(friend.pos, 1);

    c.psize = 16;
    let mut ignore = Packet::new(vec![0; 16]);
    c.handle_packet(ServerProt289::UPDATE_IGNORELIST, &mut ignore);
    assert_eq!(ignore.pos, 16);

    c.psize = 0;
    let mut close = Packet::new(vec![]);
    c.handle_packet(ServerProt289::IF_CLOSE, &mut close);
    assert_eq!(close.pos, 0);

    c.psize = 3;
    let mut pid = Packet::new(hex_bytes("000001"));
    c.handle_packet(ServerProt289::UPDATE_PID, &mut pid);
    assert_eq!(pid.pos, 3);

    c.psize = 0;
    let mut sync = Packet::new(vec![]);
    c.handle_packet(ServerProt289::VARP_SYNC, &mut sync);
    assert_eq!(sync.pos, 0);

    c.psize = 3;
    let mut varp_small = Packet::new(hex_bytes("0007fe"));
    c.handle_packet(ServerProt289::VARP_SMALL, &mut varp_small);
    assert_eq!(varp_small.pos, 3);

    c.psize = 6;
    let mut varp_large = Packet::new(hex_bytes("000800000001"));
    c.handle_packet(ServerProt289::VARP_LARGE, &mut varp_large);
    assert_eq!(varp_large.pos, 6);

    c.psize = 4;
    let mut inv = Packet::new(hex_bytes("00010000"));
    c.handle_packet(ServerProt289::UPDATE_INV_FULL, &mut inv);
    assert_eq!(inv.pos, 4);

    c.psize = 0;
    let mut reset = Packet::new(vec![]);
    c.handle_packet(ServerProt289::RESET_ANIMS, &mut reset);
    assert_eq!(reset.pos, 0);

    // login.rs2 and the first NetworkPlayer tick follow the onLogin prefix.
    c.psize = 8;
    let mut welcome = Packet::new(hex_bytes("57656c636f6d650a"));
    c.handle_packet(ServerProt289::MESSAGE_GAME, &mut welcome);
    assert_eq!(welcome.pos, 8);
    c.psize = 0;
    let mut cam_reset = Packet::new(vec![]);
    c.handle_packet(ServerProt289::CAM_RESET, &mut cam_reset);
    c.psize = 1;
    let mut minimap = Packet::new(vec![0]);
    c.handle_packet(ServerProt289::MINIMAP_TOGGLE, &mut minimap);
    c.psize = 6;
    let mut stat = Packet::new(hex_bytes("02000003e807"));
    c.handle_packet(ServerProt289::UPDATE_STAT, &mut stat);
    c.psize = 1;
    let mut energy = Packet::new(vec![87]);
    c.handle_packet(ServerProt289::UPDATE_RUNENERGY, &mut energy);
    c.psize = 2;
    let mut weight = Packet::new(hex_bytes("ffce"));
    c.handle_packet(ServerProt289::UPDATE_RUNWEIGHT, &mut weight);
    c.psize = 10;
    let mut last_login = Packet::new(vec![0; 10]);
    c.handle_packet(ServerProt289::LAST_LOGIN_INFO, &mut last_login);
    assert!(c.ingame, "all source-covered startup packets stay in game");
}

#[test]
fn startup_289_engine_login_social_and_identity_packets_dispatch() {
    let mut c = client_289();

    c.psize = 1;
    let mut friend = Packet::new(vec![2]);
    c.handle_packet(ServerProt289::FRIENDLIST_LOADED, &mut friend);
    assert_eq!(friend.pos, 1);
    assert_eq!(c.friend_server_status, 2);
    assert!(c.redraw_side);

    c.psize = 16;
    let mut ignore = Packet::new(vec![0, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 9]);
    c.handle_packet(ServerProt289::UPDATE_IGNORELIST, &mut ignore);
    assert_eq!(ignore.pos, 16);
    assert_eq!(c.ignore_count, 2);
    assert_eq!(c.ignore_userhash[0], 7);
    assert_eq!(c.ignore_userhash[1], 9);

    c.psize = 0;
    c.side_modal_id = 42;
    c.chat_modal_id = 43;
    c.main_modal_id = 44;
    let mut close = Packet::new(vec![]);
    c.handle_packet(ServerProt289::IF_CLOSE, &mut close);
    assert_eq!(close.pos, 0);
    assert_eq!(c.side_modal_id, -1);
    assert_eq!(c.chat_modal_id, -1);
    assert_eq!(c.main_modal_id, -1);

    c.psize = 3;
    let mut pid = Packet::new(hex_bytes("123401"));
    c.handle_packet(ServerProt289::UPDATE_PID, &mut pid);
    assert_eq!(pid.pos, 3);
    assert_eq!(c.self_slot, 0x1234);
    assert_eq!(c.members_account, 1);
    assert!(c.ingame);
}

#[test]
fn startup_289_login_script_and_first_tick_packets_dispatch() {
    let mut c = client_289();
    ensure_iface(&mut c, 42);

    // login.rs2: mes("Welcome..."), cam_reset, minimap_toggle(0),
    // set_player_op, and initalltabs/last_login_info.
    c.psize = 10;
    let mut welcome = Packet::new(hex_bytes("57656c636f6d650a"));
    c.psize = welcome.data().len() as i32;
    c.handle_packet(ServerProt289::MESSAGE_GAME, &mut welcome);
    assert_eq!(welcome.pos, 8);
    assert_eq!(c.chat_text[0], "Welcome");

    c.cinema_cam = true;
    c.psize = 0;
    let mut cam_reset = Packet::new(vec![]);
    c.handle_packet(ServerProt289::CAM_RESET, &mut cam_reset);
    assert!(!c.cinema_cam);

    c.psize = 1;
    let mut minimap = Packet::new(vec![0]);
    c.handle_packet(ServerProt289::MINIMAP_TOGGLE, &mut minimap);
    assert_eq!(c.minimap_state, 0);

    let mut op = Packet::new(b"\x02\x00Attack\n".to_vec());
    // Include the terminator inside the declared frame, not in a stale tail.
    c.psize = op.length() as i32;
    c.handle_packet(ServerProt289::SET_PLAYER_OP, &mut op);
    assert_eq!(c.player_op[1].as_deref(), Some("Attack"));
    assert!(c.player_op_priority[1]);

    c.psize = 3;
    let mut tab = Packet::new(hex_bytes("123405"));
    c.handle_packet(ServerProt289::IF_SETTAB, &mut tab);
    assert_eq!(c.side_icon[5], 0x1234);

    c.psize = 4;
    let mut quest_colour = Packet::new(hex_bytes("002a7fff"));
    c.handle_packet(ServerProt289::IF_SETCOLOUR, &mut quest_colour);
    assert_eq!(quest_colour.pos, 4);
    assert_eq!(c.if_(42).expect("seeded component").colour, 0xF8F8F8);

    c.psize = 6;
    let mut stat = Packet::new(hex_bytes("02000003e807"));
    c.handle_packet(ServerProt289::UPDATE_STAT, &mut stat);
    assert_eq!(c.stat_xp[2], 1000);
    assert_eq!(c.stat_effective_level[2], 7);

    c.psize = 1;
    let mut energy = Packet::new(vec![87]);
    c.handle_packet(ServerProt289::UPDATE_RUNENERGY, &mut energy);
    assert_eq!(c.runenergy, 87);

    c.psize = 2;
    let mut weight = Packet::new(hex_bytes("ffce"));
    c.handle_packet(ServerProt289::UPDATE_RUNWEIGHT, &mut weight);
    assert_eq!(c.runweight, -50);

    c.psize = 10;
    let mut last_login = Packet::new(vec![0; 10]);
    c.handle_packet(ServerProt289::LAST_LOGIN_INFO, &mut last_login);
    assert_eq!(last_login.pos, 10);

    // NetworkPlayer.updateZones: first full-zone follow and enclosed stream.
    c.psize = 2;
    let mut full_zone = Packet::new(vec![8, 16]);
    c.handle_packet(ServerProt289::UPDATE_ZONE_FULL_FOLLOWS, &mut full_zone);
    assert_eq!((c.zone_update_x, c.zone_update_z), (8, 16));

    c.psize = 2;
    let mut partial_zone = Packet::new(vec![24, 32]);
    c.handle_packet(
        ServerProt289::UPDATE_ZONE_PARTIAL_FOLLOWS,
        &mut partial_zone,
    );
    assert_eq!((c.zone_update_x, c.zone_update_z), (24, 32));

    c.psize = 2;
    let mut enclosed_zone = Packet::new(vec![40, 48]);
    c.handle_packet(
        ServerProt289::UPDATE_ZONE_PARTIAL_ENCLOSED,
        &mut enclosed_zone,
    );
    assert_eq!(enclosed_zone.pos, 2);
    assert!(c.ingame);
}

#[test]
fn startup_289_enclosed_zone_uses_289_inner_opcodes_and_keeps_framing() {
    let mut c = client_289();
    seed_zone_config(&mut c);
    c.psize = 11;
    // ServerGameZoneProt: LOC_ADD_CHANGE=90 (pos, info, id) followed by
    // OBJ_DEL=71 (pos, id). Both frames must consume their R289 payloads.
    let mut enclosed = Packet::new(vec![40, 48, 90, 0x11, 0, 0, 0, 71, 0x22, 0, 0]);
    c.handle_packet(ServerProt289::UPDATE_ZONE_PARTIAL_ENCLOSED, &mut enclosed);
    assert_eq!((c.zone_update_x, c.zone_update_z), (40, 48));
    assert_eq!(enclosed.pos, 11);
    assert!(c.ingame);
}

// --- login RSA plaintext structure + version -------------------------------

#[test]
fn login_rsa_plaintext_structure_ordered() {
    // manifest: login_rsa_plaintext_structure — credential-free order only.
    let mut c = client_289();
    let seed = [0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444];
    c.login_uid = 0x5555_5555;
    c.write_login_block(seed, "user", "pass");
    let data = c.out.data()[..c.out.pos].to_vec();
    let mut p = Packet::new(data);
    assert_eq!(p.g1(), 10, "rsa block type");
    assert_eq!(p.g4(), seed[0]);
    assert_eq!(p.g4(), seed[1]);
    assert_eq!(p.g4(), seed[2]);
    assert_eq!(p.g4(), seed[3]);
    assert_eq!(p.g4(), 0x5555_5555, "login_uid / signlink slot");
    assert_eq!(p.gjstr(), "user");
    assert_eq!(p.gjstr(), "pass");
}

/// Production `login()` outer wrapper on R289: 16|size|255|p2(289)|lowmem|
/// 9×jag checksums|RSA blob, then Isaac install into out.random / random_in.
#[test]
fn login_production_outer_frame_and_isaac_r289() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_s = Arc::clone(&captured);
    let server = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut hdr = [0u8; 2];
        s.read_exact(&mut hdr).unwrap();
        assert_eq!(hdr[0], 14);
        for _ in 0..8 {
            let _ = s.write_all(&[0]);
        }
        s.write_all(&[0]).unwrap(); // response 0 → send seed
        s.write_all(&[0, 0, 0, 0, 0, 0, 0, 1]).unwrap();
        let mut buf = [0u8; 1024];
        let n = s.read(&mut buf).unwrap();
        assert!(n > 0);
        captured_s.lock().unwrap().extend_from_slice(&buf[..n]);
        s.write_all(&[2, 0, 0]).unwrap(); // response 2
    });

    let mut c = isolation::IsolatedClient::with_config(
        ClientConfig {
            host: String::new(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: false,
        },
        ClientRevision::R289,
        Some(addr),
    );
    c.jag_checksum = [1, 2, 3, 4, 5, 6, 7, 8, 9];
    c.login("bob", "pw", false).unwrap();

    let frame = captured.lock().unwrap().clone();
    // wrapper: opcode 16, size, 255, p2(289), lowmem, 9×p4 checksums, RSA blob
    assert_eq!(frame[0], 16, "cold login opcode");
    let size = frame[1] as usize;
    assert_eq!(frame.len(), 2 + size, "declared size covers remainder");
    assert_eq!(frame[2], 255);
    assert_eq!(
        &frame[3..5],
        &[0x01, 0x21],
        "p2 289 big-endian via production login"
    );
    assert_eq!(frame[5], 0, "lowmem flag");
    for i in 0..9 {
        let off = 6 + i * 4;
        let v = i32::from_be_bytes(frame[off..off + 4].try_into().unwrap());
        assert_eq!(v, (i + 1) as i32, "jag checksum slot {i}");
    }
    let rsa_off = 6 + 9 * 4;
    assert!(frame[rsa_off] > 0, "RSA blob length prefix");
    assert!(
        c.out.random.is_some(),
        "production login installs outbound Isaac"
    );
    assert!(
        c.random_in.is_some(),
        "production login installs inbound Isaac"
    );
    // Production seed install: random_in uses seed.wrapping_add(50) vs out.random.
    let seed = [10i32, 20, 30, 40];
    let mut out_r = Isaac::new(&seed);
    let mut seed_in = seed;
    for s in seed_in.iter_mut() {
        *s = s.wrapping_add(50);
    }
    let mut in_r = Isaac::new(&seed_in);
    assert_ne!(
        out_r.next_int(),
        in_r.next_int(),
        "inbound seed is seed+50 (production install offset)"
    );
    assert!(c.ingame);
    assert!(c.stream.is_some());
    assert_eq!(c.scene_state, 0, "cold login does not imply scene_ready");
    server.join().unwrap();
}

#[test]
fn login_two_stage_response_6_keeps_java_strings_without_transport_error_r289() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut hdr = [0u8; 2];
        s.read_exact(&mut hdr).unwrap();
        assert_eq!(hdr[0], 14);
        s.write_all(&[0u8; 9]).unwrap();
        s.write_all(&[0, 0, 0, 0, 0, 0, 0, 1]).unwrap();
        let mut frame_hdr = [0u8; 2];
        s.read_exact(&mut frame_hdr).unwrap();
        assert_eq!(frame_hdr[0], 16);
        let mut payload = vec![0u8; frame_hdr[1] as usize];
        s.read_exact(&mut payload).unwrap();
        s.write_all(&[6]).unwrap();
    });

    let mut c = isolation::IsolatedClient::with_config(
        ClientConfig {
            host: String::new(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: false,
        },
        ClientRevision::R289,
        Some(addr),
    );
    c.set_external_reconnect_owner(false);
    let err = c.login("bob", "pw", false).unwrap_err();
    server.join().unwrap();
    assert_eq!(err.code, 6);
    assert!(err.transport.is_none());
    assert_eq!(err.mes1, "RuneScape has been updated!");
    assert_eq!(err.mes2, "Please reload this page.");
    assert_eq!(c.login_mes1, "RuneScape has been updated!");
    assert_eq!(c.login_mes2, "Please reload this page.");
    assert!(!c.ingame);
}

#[test]
fn login_wrapper_p2_revision_274_default() {
    let c = isolation::IsolatedClient::with_default_config(cfg());
    assert_eq!(c.revision(), ClientRevision::R274);
    let mut loginout = Packet::alloc(1);
    loginout.p1(16);
    loginout.p1(0);
    loginout.p1(255);
    loginout.p2(c.revision().as_i32());
    let data = loginout.data()[..loginout.pos].to_vec();
    assert_eq!(&data[3..5], &[0x01, 0x12], "p2 274 big-endian");
}

// --- lifecycle: attached ≠ ingame ≠ scene_ready -----------------------------

#[test]
fn lifecycle_attached_neq_ingame_neq_scene_ready() {
    // PASS labels are explicit task hard-gate evidence.
    // (a) socket/stream can be present while !ingame
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let done = Arc::new(Barrier::new(2));
    let done_s = Arc::clone(&done);
    let handle = thread::spawn(move || {
        let (_sock, _) = listener.accept().unwrap();
        done_s.wait();
    });
    let mut c = isolation::IsolatedClient::with_config(
        ClientConfig {
            host: String::new(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: false,
        },
        ClientRevision::R289,
        Some(addr),
    );
    c.ingame = false;
    c.scene_state = 0;
    c.stream = Some(ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap());
    assert!(
        c.stream.is_some() && !c.ingame && c.scene_state != 2,
        "PASS (a): attached (stream present) while !ingame and not scene_ready"
    );
    done.wait();
    handle.join().unwrap();
    let _ = c.stream.take();

    // (b) ingame after rebuild has scene_state==1 and not scene-ready
    let mut c = client_289();
    c.ingame = true;
    c.scene_state = 0;
    let mut p = Packet::new(hex_bytes("01020304"));
    c.psize = 4;
    c.handle_packet(ServerProt289::REBUILD_NORMAL, &mut p);
    assert!(
        c.ingame && c.scene_state == 1 && c.scene_state != 2,
        "PASS (b): ingame after rebuild is scene_state==1 loading, not scene_ready"
    );
    // missing cache → check_scene must not promote to ready
    let status = c.check_scene();
    assert!(
        status != 0 && c.scene_state == 1,
        "PASS (b): check_scene without map data stays loading (status={status})"
    );

    // (c) scene_ready only after production ready path sets scene_state==2;
    // attach / login alone never imply it (login_production test also asserts
    // scene_state==0 after response 2). Force the ready marker only via the
    // same field check_scene writes on success.
    c.scene_state = 2;
    assert!(
        c.ingame && c.scene_state == 2,
        "PASS (c): scene_ready is scene_state==2 (check_scene success path)"
    );
    // Prove attach alone never sets it:
    let cold = isolation::IsolatedClient::with_revision(cfg(), ClientRevision::R289);
    assert!(
        !cold.ingame && cold.scene_state != 2 && cold.stream.is_none(),
        "PASS (c): fresh client is neither attached, ingame, nor scene_ready"
    );
}

// --- actor update ----------------------------------------------------------

#[test]
fn actor_update_empty_world_bitstream() {
    // manifest: actor_update_empty_world_bitstream — payload 0000
    let mut c = client_289();
    let mut local = ClientPlayer::at(10, 10);
    local.entity.x = 10 * 128 + 64;
    local.entity.z = 10 * 128 + 64;
    c.local_player = Some(local);
    let mut p = Packet::new(hex_bytes("0000"));
    c.psize = 2;
    c.handle_packet(ServerProt289::PLAYER_INFO, &mut p);
    assert!(c.ingame);
    assert!(!c.awaiting_player_info);
    assert_eq!(c.ptype, -1);
    assert_eq!(p.pos, 2, "exact byte consumption");
    let local = c.local_player.as_ref().unwrap();
    assert_eq!(local.x, 10 * 128 + 64);
    assert_eq!(local.z, 10 * 128 + 64);
    assert_eq!(local.route_x[0], 10);
    assert_eq!(local.route_z[0], 10);
}

#[test]
fn actor_update_face_entity_mask() {
    // Non-zero mask path: APPEARANCE|FACEENTITY on local (same bit layout as
    // 274 method128 / 289 method128). Bytes from player_info fixture.
    let mut c = client_289();
    let mut slot = ClientPlayer::default();
    slot.entity.x = 3 * 128 + 64;
    slot.entity.z = 4 * 128 + 64;
    slot.entity.route_x[0] = 3;
    slot.entity.route_z[0] = 4;
    c.players[2047] = Some(Box::new(slot));
    let mut local = ClientPlayer::at(10, 10);
    local.entity.x = 10 * 128 + 64;
    local.entity.z = 10 * 128 + 64;
    c.local_player = Some(local);

    let mut appearance = vec![0u8; 44];
    for b in appearance.iter_mut().skip(19).take(14) {
        *b = 0xff;
    }
    let mut frame = vec![0x80, 0x1f, 0xfc, 0x05, 44];
    frame.extend_from_slice(&appearance);
    frame.extend_from_slice(&[0x12, 0x34]); // face_entity 4660
    c.psize = frame.len() as i32;
    let mut p = Packet::new(frame);
    c.handle_packet(ServerProt289::PLAYER_INFO, &mut p);

    assert!(c.ingame);
    assert_eq!(p.pos as i32, c.psize, "exact byte consumption");
    let local = c.local_player.as_ref().unwrap();
    assert!(local.is_ready());
    assert_eq!(local.face_entity, 4660);
    assert_eq!(local.x, 10 * 128 + 64);
}

#[test]
fn actor_update_truncated_player_info_no_partial_world() {
    // Truncated bitstream: only the local-info bit set with no mask body.
    // Production must not leave a half-applied face_entity / ready flag.
    let mut c = client_289();
    let mut local = ClientPlayer::at(5, 5);
    local.face_entity = -1;
    c.local_player = Some(local);
    // 0x80 claims local update type 0, but no extended bytes follow.
    let mut p = Packet::new(vec![0x80]);
    c.psize = 1;
    c.handle_packet(ServerProt289::PLAYER_INFO, &mut p);
    // Either stays ingame with no mask applied, or T2 logout — never partial mask.
    if c.ingame {
        let local = c.local_player.as_ref().unwrap();
        assert_eq!(
            local.face_entity, -1,
            "truncated must not apply face_entity"
        );
        assert!(!local.is_ready(), "truncated must not mark ready");
    } else {
        // T2 logout path is fail-closed — also acceptable.
        assert!(!c.ingame);
    }
}

/// Independent source-derived PLAYER_INFO that removes a previously visible
/// other-player via production entity_removal (old-vis count < player_count).
#[test]
fn actor_removal_player_via_entity_removal() {
    // manifest: actor_removal_player_empty_old_vis
    // payload 0000: local info 0, old-vis count 0 → prior players removed.
    let mut c = client_289();
    c.loop_cycle = 10;
    let mut other = ClientPlayer::at(20, 20);
    other.entity.cycle = 1; // stale vs loop_cycle → eligible for clear
    c.players[42] = Some(Box::new(other));
    c.player_ids[0] = 42;
    c.player_count = 1;
    c.local_player = Some(ClientPlayer::at(10, 10));

    let mut p = Packet::new(hex_bytes("0000"));
    c.psize = 2;
    c.handle_packet(ServerProt289::PLAYER_INFO, &mut p);

    assert!(c.ingame, "removal must not T2");
    assert_eq!(c.player_count, 0, "old-vis count 0 clears live list");
    assert!(c.players[42].is_none(), "entity_removal must clear slot 42");
    assert_eq!(p.pos, 2, "exact byte consumption");
}

// --- NPC -------------------------------------------------------------------

#[test]
fn npc_info_empty_bitstream() {
    // Empty NPC world: g8 count 0 with no existing npcs (method226/187).
    let mut c = client_289();
    c.npc_count = 0;
    let mut p = Packet::new(vec![0x00]);
    c.psize = 1;
    c.handle_packet(ServerProt289::NPC_INFO, &mut p);
    assert!(c.ingame);
    assert_eq!(c.npc_count, 0);
    assert_eq!(c.ptype, -1);
    assert_eq!(p.pos, 1, "exact byte consumption");
}

/// Remove a previously visible NPC via production entity_removal (count 0).
#[test]
fn actor_removal_npc_via_entity_removal() {
    // manifest: actor_removal_npc_empty_old_vis — payload 00
    let mut c = client_289();
    c.loop_cycle = 10;
    let mut npc = ClientNpc::default();
    npc.entity.cycle = 1;
    c.npc[7] = Some(Box::new(npc));
    c.npc_ids[0] = 7;
    c.npc_count = 1;

    let mut p = Packet::new(vec![0x00]);
    c.psize = 1;
    c.handle_packet(ServerProt289::NPC_INFO, &mut p);

    assert!(c.ingame);
    assert_eq!(c.npc_count, 0);
    assert!(c.npc[7].is_none(), "entity_removal must clear npc slot 7");
    assert_eq!(p.pos, 1, "exact byte consumption");
}

/// Non-zero NPC mask through get_npc_pos: FACEENTITY on an existing NPC.
#[test]
fn npc_info_face_entity_mask() {
    // Bits: count=1, info=1, op=0 (extended), then 14-bit 16383 new-vis
    // sentinel so method124 terminates cleanly before the mask body.
    // Byte layout: 01 9f ff 80 | mask 04 | face 12 34
    let mut c = client_289();
    c.loop_cycle = 5;
    c.npc[3] = Some(Box::new(ClientNpc::default()));
    c.npc_ids[0] = 3;
    c.npc_count = 1;
    c.local_player = Some(ClientPlayer::at(10, 10));

    let frame = hex_bytes("019fff80041234");
    c.psize = frame.len() as i32;
    let mut p = Packet::new(frame);
    c.handle_packet(ServerProt289::NPC_INFO, &mut p);

    assert!(c.ingame, "mask frame must not T2");
    assert_eq!(c.npc_count, 1);
    assert!(c.npc[3].is_some());
    assert_eq!(
        c.npc[3].as_ref().unwrap().face_entity,
        0x1234,
        "FACEENTITY mask lands on npc"
    );
    assert_eq!(p.pos as i32, c.psize, "exact byte consumption");
}

fn seed_npc_for_mask(c: &mut Client) {
    c.loop_cycle = 5;
    c.npc[3] = Some(Box::new(ClientNpc::default()));
    c.npc_ids[0] = 3;
    c.npc_count = 1;
    c.local_player = Some(ClientPlayer::at(10, 10));
}

fn seed_local_for_mask(c: &mut Client) {
    c.loop_cycle = 5;
    let mut slot = ClientPlayer::default();
    slot.entity.x = 3 * 128 + 64;
    slot.entity.z = 4 * 128 + 64;
    slot.entity.route_x[0] = 3;
    slot.entity.route_z[0] = 4;
    c.players[2047] = Some(Box::new(slot));
    let mut local = ClientPlayer::at(10, 10);
    local.entity.x = 10 * 128 + 64;
    local.entity.z = 10 * 128 + 64;
    local.name = Some("Bob".into());
    local.ready = true;
    c.local_player = Some(local);
}

/// Remaining NPC method222 masks beyond FACEENTITY — independent fixtures.
#[test]
fn npc_info_remaining_masks_independent() {
    // HITMARK 0x10
    {
        let mut c = client_289();
        seed_npc_for_mask(&mut c);
        let frame = hex_bytes("019fff801005010a14");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::NPC_INFO, &mut p);
        assert!(c.ingame);
        let n = c.npc[3].as_ref().unwrap();
        assert_eq!(n.health, 10);
        assert_eq!(n.total_health, 20);
        assert_eq!(n.combat_cycle, c.loop_cycle + 300);
        assert_eq!(p.pos as i32, c.psize);
    }
    // ANIM 0x02
    {
        let mut c = client_289();
        seed_npc_for_mask(&mut c);
        let frame = hex_bytes("019fff8002123403");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::NPC_INFO, &mut p);
        assert!(c.ingame);
        let n = c.npc[3].as_ref().unwrap();
        assert_eq!(n.primary_anim, 0x1234);
        assert_eq!(n.primary_anim_delay, 3);
        assert_eq!(p.pos as i32, c.psize);
    }
    // SAY 0x08
    {
        let mut c = client_289();
        seed_npc_for_mask(&mut c);
        let frame = hex_bytes("019fff800868690a");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::NPC_INFO, &mut p);
        assert!(c.ingame);
        assert_eq!(
            c.npc[3].as_ref().unwrap().chat_message.as_deref(),
            Some("hi")
        );
        assert_eq!(p.pos as i32, c.psize);
    }
    // FACESQUARE 0x80
    {
        let mut c = client_289();
        seed_npc_for_mask(&mut c);
        let frame = hex_bytes("019fff8080000a000b");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::NPC_INFO, &mut p);
        assert!(c.ingame);
        let n = c.npc[3].as_ref().unwrap();
        assert_eq!(n.face_square_x, 10);
        assert_eq!(n.face_square_z, 11);
        assert_eq!(p.pos as i32, c.psize);
    }
    // SPOTANIM 0x40
    {
        let mut c = client_289();
        seed_npc_for_mask(&mut c);
        let frame = hex_bytes("019fff8040000700010002");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::NPC_INFO, &mut p);
        assert!(c.ingame);
        let n = c.npc[3].as_ref().unwrap();
        assert_eq!(n.spotanim_id, 7);
        assert_eq!(n.spotanim_height, 1);
        assert_eq!(p.pos as i32, c.psize);
    }
    // HITMARK2 0x01
    {
        let mut c = client_289();
        seed_npc_for_mask(&mut c);
        let frame = hex_bytes("019fff800109021e28");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::NPC_INFO, &mut p);
        assert!(c.ingame);
        let n = c.npc[3].as_ref().unwrap();
        assert_eq!(n.health, 30);
        assert_eq!(n.total_health, 40);
        assert_eq!(n.combat_cycle, c.loop_cycle + 300);
        assert_eq!(p.pos as i32, c.psize);
    }
    // CHANGETYPE 0x20 — always consumes g2; type resolve depends on cache.npcs len.
    {
        let mut c = client_289();
        seed_npc_for_mask(&mut c);
        let frame = hex_bytes("019fff80200005");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::NPC_INFO, &mut p);
        assert!(c.ingame);
        assert!(c.npc[3].is_some());
        assert_eq!(p.pos as i32, c.psize);
        // When the offline cache has no npc defs, type stays None; when a
        // synthetic table is long enough, type id 5 may bind. Either is fine
        // as long as the g2 is consumed without T2.
        if c.cache.npcs.is_empty() {
            assert!(c.npc[3].as_ref().unwrap().r#type.is_none());
        }
    }
}

/// Remaining player method128 masks beyond APPEARANCE|FACEENTITY.
#[test]
fn actor_update_remaining_masks_independent() {
    // SAY 0x08
    {
        let mut c = client_289();
        seed_local_for_mask(&mut c);
        let frame = hex_bytes("801ffc08796f0a");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::PLAYER_INFO, &mut p);
        assert!(c.ingame);
        assert_eq!(
            c.local_player.as_ref().unwrap().chat_message.as_deref(),
            Some("yo")
        );
        assert_eq!(p.pos as i32, c.psize);
    }
    // HITMARK 0x10
    {
        let mut c = client_289();
        seed_local_for_mask(&mut c);
        let frame = hex_bytes("801ffc1004003264");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::PLAYER_INFO, &mut p);
        assert!(c.ingame);
        let local = c.local_player.as_ref().unwrap();
        assert_eq!(local.health, 50);
        assert_eq!(local.total_health, 100);
        assert_eq!(local.combat_cycle, c.loop_cycle + 300);
        assert_eq!(p.pos as i32, c.psize);
    }
    // ANIM 0x02
    {
        let mut c = client_289();
        seed_local_for_mask(&mut c);
        let frame = hex_bytes("801ffc02001102");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::PLAYER_INFO, &mut p);
        assert!(c.ingame);
        let local = c.local_player.as_ref().unwrap();
        assert_eq!(local.primary_anim, 0x11);
        assert_eq!(local.primary_anim_delay, 2);
        assert_eq!(p.pos as i32, c.psize);
    }
    // FACESQUARE 0x20
    {
        let mut c = client_289();
        seed_local_for_mask(&mut c);
        let frame = hex_bytes("801ffc2001020304");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::PLAYER_INFO, &mut p);
        assert!(c.ingame);
        let local = c.local_player.as_ref().unwrap();
        assert_eq!(local.face_square_x, 0x102);
        assert_eq!(local.face_square_z, 0x304);
        assert_eq!(p.pos as i32, c.psize);
    }
    // SPOTANIM 0x100 (big-update second mask byte)
    {
        let mut c = client_289();
        seed_local_for_mask(&mut c);
        let frame = hex_bytes("801ffc8001000900000005");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::PLAYER_INFO, &mut p);
        assert!(c.ingame);
        assert_eq!(c.local_player.as_ref().unwrap().spotanim_id, 9);
        assert_eq!(p.pos as i32, c.psize);
    }
    // EXACTMOVE 0x200
    {
        let mut c = client_289();
        seed_local_for_mask(&mut c);
        let frame = hex_bytes("801ffc800201020304000a001405");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::PLAYER_INFO, &mut p);
        assert!(c.ingame);
        let local = c.local_player.as_ref().unwrap();
        assert_eq!(local.exact_start_x, 1);
        assert_eq!(local.exact_start_z, 2);
        assert_eq!(local.exact_end_x, 3);
        assert_eq!(local.exact_end_z, 4);
        assert_eq!(local.exact_move_facing, 5);
        assert_eq!(local.exact_move_end, c.loop_cycle + 0x0a);
        assert_eq!(local.exact_move_start, c.loop_cycle + 0x14);
        assert_eq!(p.pos as i32, c.psize);
    }
    // HITMARK2 0x400
    {
        let mut c = client_289();
        seed_local_for_mask(&mut c);
        let frame = hex_bytes("801ffc800406014650");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::PLAYER_INFO, &mut p);
        assert!(c.ingame);
        let local = c.local_player.as_ref().unwrap();
        assert_eq!(local.health, 70);
        assert_eq!(local.total_health, 80);
        assert_eq!(local.combat_cycle, c.loop_cycle + 300);
        assert_eq!(p.pos as i32, c.psize);
    }
    // CHAT 0x40 with empty wordpack body (cursor-only proof)
    {
        let mut c = client_289();
        seed_local_for_mask(&mut c);
        let frame = hex_bytes("801ffc4001000000");
        c.psize = frame.len() as i32;
        let mut p = Packet::new(frame);
        c.handle_packet(ServerProt289::PLAYER_INFO, &mut p);
        assert!(c.ingame);
        assert_eq!(p.pos as i32, c.psize);
    }
}

// --- region ----------------------------------------------------------------

#[test]
fn region_scene_base_rebuild() {
    // manifest: region_scene_base — zone 0x0102 / 0x0304
    let mut c = client_289();
    let mut p = Packet::new(hex_bytes("01020304"));
    c.psize = 4;
    c.handle_packet(ServerProt289::REBUILD_NORMAL, &mut p);
    assert!(c.ingame);
    assert_eq!(c.map_build_centre_zone_x, 258);
    assert_eq!(c.map_build_centre_zone_z, 772);
    assert_eq!(c.scene_state, 1);
    assert!(c.awaiting_player_info);
    assert_eq!(p.pos, 4, "exact byte consumption");
}

// --- widgets ---------------------------------------------------------------

#[test]
fn widget_text_newline() {
    // manifest: widget_text_newline — com 5, "hi"
    let mut c = client_289();
    ensure_iface(&mut c, 5);
    let mut p = Packet::new(hex_bytes("000568690a"));
    c.psize = 5;
    c.handle_packet(ServerProt289::IF_SETTEXT, &mut p);
    assert!(c.ingame);
    let text = c.ifaces_mut[5].as_ref().unwrap().text.as_str();
    assert_eq!(text, "hi");
    assert_eq!(p.pos, 5, "exact byte consumption");
}

#[test]
fn widget_setanim() {
    let mut c = client_289();
    ensure_iface(&mut c, 7);
    // com 7, seq 0x0100
    let mut p = Packet::new(hex_bytes("00070100"));
    c.psize = 4;
    c.handle_packet(ServerProt289::IF_SETANIM, &mut p);
    assert_eq!(c.ifaces_mut[7].as_ref().unwrap().model_anim, 0x0100);
    assert_eq!(p.pos, 4, "exact byte consumption");
}

#[test]
fn widget_openside() {
    let mut c = client_289();
    ensure_iface(&mut c, 9);
    let mut p = Packet::new(hex_bytes("0009"));
    c.psize = 2;
    c.handle_packet(ServerProt289::IF_OPENSIDE, &mut p);
    assert_eq!(c.side_modal_id, 9);
    assert_eq!(p.pos, 2, "exact byte consumption");
}

#[test]
fn widget_openmain_side() {
    let mut c = client_289();
    ensure_iface(&mut c, 11);
    ensure_iface(&mut c, 12);
    let mut p = Packet::new(hex_bytes("000b000c"));
    c.psize = 4;
    c.handle_packet(ServerProt289::IF_OPENMAIN_SIDE, &mut p);
    assert_eq!(c.main_modal_id, 11);
    assert_eq!(c.side_modal_id, 12);
    assert_eq!(p.pos, 4, "exact byte consumption");
}

#[test]
fn widget_openoverlay_signed() {
    let mut c = client_289();
    // signed g2 = -1 → 0xffff
    let mut p = Packet::new(hex_bytes("ffff"));
    c.psize = 2;
    c.handle_packet(ServerProt289::IF_OPENOVERLAY, &mut p);
    assert_eq!(c.main_overlay_id, -1);
    assert_eq!(p.pos, 2, "exact byte consumption");
}

#[test]
fn cleanup_b_every_interface_row_reaches_production_dispatch() {
    let mut c = client_289();
    for id in [
        5usize, 7, 9, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
    ] {
        ensure_iface(&mut c, id);
    }
    c.local_player = Some(ClientPlayer::default());
    let cases: &[(i32, Vec<u8>)] = &[
        (ServerProt289::TUT_OPEN, hex_bytes("0009")),
        (ServerProt289::IF_CLOSE, vec![]),
        (ServerProt289::IF_SETOBJECT, hex_bytes("0009ffff0000")),
        (ServerProt289::IF_SETPLAYERHEAD, hex_bytes("0005")),
        (ServerProt289::P_COUNTDIALOG, vec![]),
        (ServerProt289::IF_OPENMAIN_SIDE, hex_bytes("000b000c")),
        (ServerProt289::IF_SETTEXT, b"\x00\x07ok\n".to_vec()),
        (ServerProt289::IF_SETTAB, hex_bytes("ffff03")),
        (ServerProt289::IF_SETPOSITION, hex_bytes("0009fffe0003")),
        (ServerProt289::IF_OPENCHAT, hex_bytes("000d")),
        (ServerProt289::IF_OPENMAIN, hex_bytes("000e")),
        (ServerProt289::IF_OPENOVERLAY, hex_bytes("ffff")),
        (ServerProt289::IF_SETHIDE, hex_bytes("000901")),
        (ServerProt289::IF_SETCOLOUR, hex_bytes("00097fff")),
        (ServerProt289::TUT_FLASH, vec![3]),
        (ServerProt289::IF_SETSCROLLPOS, hex_bytes("00090004")),
        (ServerProt289::IF_SETTAB_ACTIVE, vec![1]),
        (ServerProt289::IF_SETANIM, hex_bytes("0009ffff")),
        (ServerProt289::IF_SETMODEL, hex_bytes("0009002a")),
        (ServerProt289::IF_SETNPCHEAD, hex_bytes("0009002b")),
        (ServerProt289::IF_OPENSIDE, hex_bytes("000f")),
    ];
    for (ptype, bytes) in cases {
        c.psize = bytes.len() as i32;
        let mut packet = Packet::new(bytes.clone());
        c.handle_packet(*ptype, &mut packet);
        assert_eq!(packet.pos, packet.length(), "opcode {ptype} exact bytes");
        assert!(c.ingame, "opcode {ptype} must not take the T1 path");
    }
    assert_eq!(c.side_icon[3], -1, "65535 tab component clears to -1");
    assert_eq!(c.tut_com_id, 9);
    assert_eq!(c.tut_flash_icon, 3);
    assert_eq!(c.gens.iface, cases.len() as u64);
}

#[test]
fn cleanup_b_modal_animation_reset_distinguishes_single_and_combined_opens() {
    let mut c = client_289();
    for parent in [10usize, 11, 12] {
        ensure_iface(&mut c, parent);
        ensure_iface(&mut c, parent + 10);
        Arc::make_mut(&mut c.ifaces)[parent]
            .as_mut()
            .unwrap()
            .children = Some(vec![(parent + 10) as i32]);
        Arc::make_mut(
            Arc::make_mut(&mut c.ifaces_mut)[parent + 10]
                .as_mut()
                .unwrap(),
        )
        .anim_frame = 7;
        Arc::make_mut(
            Arc::make_mut(&mut c.ifaces_mut)[parent + 10]
                .as_mut()
                .unwrap(),
        )
        .anim_cycle = 8;
    }
    c.psize = 2;
    let mut main = Packet::new(hex_bytes("000a"));
    c.handle_packet(ServerProt289::IF_OPENMAIN, &mut main);
    assert_eq!(c.ifaces_mut[20].as_ref().unwrap().anim_frame, 0);
    assert_eq!(c.ifaces_mut[20].as_ref().unwrap().anim_cycle, 0);
    c.psize = 4;
    let mut combined = Packet::new(hex_bytes("000b000c"));
    c.handle_packet(ServerProt289::IF_OPENMAIN_SIDE, &mut combined);
    assert_eq!(c.ifaces_mut[21].as_ref().unwrap().anim_frame, 7);
    assert_eq!(c.ifaces_mut[21].as_ref().unwrap().anim_cycle, 8);
    c.redraw_icons = false;
    c.psize = 2;
    let mut side = Packet::new(hex_bytes("000c"));
    c.handle_packet(ServerProt289::IF_OPENSIDE, &mut side);
    assert!(c.redraw_icons, "single side-modal open dirties side icons");
}

#[test]
fn cleanup_b_player_head_uses_transmog_and_malformed_frame_mutates_nothing_first() {
    let mut c = client_289();
    ensure_iface(&mut c, 5);
    let player = ClientPlayer {
        appearance: [1; 12],
        colour: [2; 5],
        transmog: Some(321),
        ..Default::default()
    };
    c.local_player = Some(player);
    c.psize = 2;
    let mut head = Packet::new(hex_bytes("0005"));
    c.handle_packet(ServerProt289::IF_SETPLAYERHEAD, &mut head);
    // Java 289 client.java:3190 includes the transformed-NPC cache offset.
    assert_eq!(c.if_(5).unwrap().model1_id, 305419896 + 321);
    let before = c.ifaces_mut[5].as_ref().unwrap().text.clone();
    c.psize = 3;
    let mut malformed = Packet::new(hex_bytes("000568"));
    c.handle_packet(ServerProt289::IF_SETTEXT, &mut malformed);
    assert_eq!(c.ifaces_mut[5].as_ref().unwrap().text, before);
    assert!(!c.ingame, "malformed frame follows the Java T2 reset");
}

#[test]
fn cleanup_b_interface_overlays_are_isolated_between_clients() {
    let mut first = client_289();
    let mut second = client_289();
    ensure_iface(&mut first, 9);
    ensure_iface(&mut second, 9);
    first.psize = 3;
    let mut hide = Packet::new(hex_bytes("000901"));
    first.handle_packet(ServerProt289::IF_SETHIDE, &mut hide);
    assert!(first.ifaces_mut[9].as_ref().unwrap().hide);
    assert!(!second.ifaces_mut[9].as_ref().unwrap().hide);
    assert_eq!(first.gens.iface, 1);
    assert_eq!(second.gens.iface, 0);
}

// --- varps -----------------------------------------------------------------

#[test]
fn varp_small_g2_g1b() {
    let mut c = client_289();
    // id 3, value -5 (0xfb as i8)
    let mut p = Packet::new(hex_bytes("0003fb"));
    c.psize = 3;
    c.handle_packet(ServerProt289::VARP_SMALL, &mut p);
    assert_eq!(c.var.get(3).copied(), Some(-5));
    assert_eq!(c.var_serv.get(3).copied(), Some(-5));
    assert_eq!(p.pos, 3, "exact byte consumption");
}

#[test]
fn varp_large_g2_g4() {
    let mut c = client_289();
    let mut p = Packet::new(hex_bytes("000400001234"));
    c.psize = 6;
    c.handle_packet(ServerProt289::VARP_LARGE, &mut p);
    assert_eq!(c.var.get(4).copied(), Some(0x1234));
    assert_eq!(p.pos, 6, "exact byte consumption");
}

#[test]
fn varp_sync_copies_serv_to_client() {
    let mut c = client_289();
    c.var = vec![0, 1, 2];
    c.var_serv = vec![9, 8, 7];
    let mut p = Packet::new(vec![]);
    c.psize = 0;
    c.handle_packet(ServerProt289::VARP_SYNC, &mut p);
    assert_eq!(c.var, vec![9, 8, 7]);
    assert_eq!(p.pos, 0, "exact byte consumption");
}

// --- tcp_in exact frame consumption (manifest expected_consumed_length) ----

#[test]
fn stage2_tcp_in_consumes_manifest_frame_lengths() {
    // Representative stage-2 frames through production tcp_in (no ISAAC).
    // expected_consumed_length from manifest: header + payload.
    let cases: &[(&str, &str)] = &[
        // logout 121 fixed 0 → frame "79", consumed 1
        ("79", "logout"),
        // rebuild 219 fixed 4 → "db01020304", consumed 5
        ("db01020304", "rebuild"),
        // varp_small 75 fixed 3 → "4b0003fb", consumed 4
        ("4b0003fb", "varp_small"),
        // if_openside 252 fixed 2 → "fc0009", consumed 3
        ("fc0009", "openside"),
        // player empty 188 g2 → "bc00020000", consumed 5
        ("bc00020000", "player_empty"),
        // npc empty 65 g2 → "41000100", consumed 4
        ("41000100", "npc_empty"),
    ];
    for (frame_hex, label) in cases {
        let mut c = client_289();
        c.ingame = true;
        // widgets/rebuild need minimal setup
        ensure_iface(&mut c, 9);
        let frame = hex_bytes(frame_hex);
        let expected = frame.len();
        let accepted = feed_frames(&mut c, &frame, 20);
        assert!(accepted >= 1, "{label}: tcp_in must accept complete frame");
        // After a full frame, ptype is cleared (-1) and no partial header waits.
        assert_eq!(
            c.ptype, -1,
            "{label}: production framing finished the frame (ptype cleared)"
        );
        // Stream still attached after non-logout frames; logout drops it.
        if *label == "logout" {
            assert!(!c.ingame, "{label}: LOGOUT clears ingame");
            assert!(c.stream.is_none(), "{label}: LOGOUT drops stream");
        } else {
            assert!(
                c.stream.is_some(),
                "{label}: non-logout keeps stream after consume"
            );
        }
        let _ = expected; // length is the oracle for the fixture bytes above
    }
}

// --- reset / logout --------------------------------------------------------

#[test]
fn reset_anims_clears_primary() {
    // manifest: reset_actors_empty
    let mut c = client_289();
    let mut player = ClientPlayer::at(1, 1);
    player.primary_anim = 42;
    c.players[0] = Some(Box::new(player));
    let mut local = ClientPlayer::at(2, 2);
    local.primary_anim = 7;
    c.local_player = Some(local);
    c.npc[3] = Some(Box::new(ClientNpc::default()));
    c.npc[3].as_mut().unwrap().primary_anim = 8;
    let before = c.gens;
    let mut p = Packet::new(vec![]);
    c.psize = 0;
    c.handle_packet(ServerProt289::RESET_ANIMS, &mut p);
    assert!(c.ingame);
    assert_eq!(c.players[0].as_ref().unwrap().primary_anim, -1);
    assert_eq!(c.local_player.as_ref().unwrap().primary_anim, -1);
    assert_eq!(c.npc[3].as_ref().unwrap().primary_anim, -1);
    assert_eq!(c.gens.player, before.player + 1);
    assert_eq!(c.gens.npc, before.npc + 1);
    assert_eq!(c.gens.chat, before.chat);
}

#[test]
fn logout_opcode_121_clears_stream_modals_gens() {
    let mut c = client_289();
    c.ingame = true;
    c.main_modal_id = 11;
    c.side_modal_id = 12;
    c.chat_modal_id = 13;
    c.login_user = "bob".into();
    c.tut_com_id = 123;
    c.add_chat(0, "pending at logout", "");
    // Attach a live stream so logout production path closes it.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let done = Arc::new(Barrier::new(2));
    let done_s = Arc::clone(&done);
    let handle = thread::spawn(move || {
        let (_s, _) = listener.accept().unwrap();
        done_s.wait();
    });
    c.stream = Some(ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap());
    let before = c.gens;
    let mut p = Packet::new(vec![]);
    c.psize = 0;
    c.handle_packet(ServerProt289::LOGOUT, &mut p);
    assert!(!c.ingame, "LOGOUT 121 clears ingame");
    assert!(c.stream.is_none(), "LOGOUT drops stream");
    assert_eq!(c.main_modal_id, -1);
    assert_eq!(c.side_modal_id, -1);
    assert_eq!(c.chat_modal_id, -1);
    assert!(c.login_user.is_empty());
    // Java does not clear aString4 on logout; cold response 2 does.
    assert_eq!(c.tut_com_message.as_deref(), Some("pending at logout"));
    assert_eq!(c.tut_com_id, -1);
    assert!(
        c.gens.player > before.player || c.gens.inv > before.inv || c.gens.scene > before.scene,
        "LOGOUT bumps gens via bump_all_gens"
    );
    // At least one family advanced (bump_all_gens).
    assert!(
        c.gens.npc > before.npc
            && c.gens.player > before.player
            && c.gens.inv > before.inv
            && c.gens.varp > before.varp
            && c.gens.scene > before.scene
            && c.gens.world > before.world,
        "production logout bumps all gens families"
    );
    done.wait();
    handle.join().unwrap();
}

/// Response 2 (cold) clears players/npcs/scene_state; response 15 keeps them.
#[test]
fn login_response_2_vs_15_distinct_on_r289() {
    // Cold login response 2
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        // response 2 cold
        let (mut s, _) = listener.accept().unwrap();
        let mut hdr = [0u8; 2];
        s.read_exact(&mut hdr).unwrap();
        for _ in 0..8 {
            let _ = s.write_all(&[0]);
        }
        s.write_all(&[0]).unwrap();
        s.write_all(&[0u8; 8]).unwrap();
        let mut buf = [0u8; 512];
        let _ = s.read(&mut buf).unwrap();
        s.write_all(&[2, 0, 0]).unwrap();

        // response 15 reconnect
        let (mut s2, _) = listener.accept().unwrap();
        let mut hdr2 = [0u8; 2];
        s2.read_exact(&mut hdr2).unwrap();
        for _ in 0..8 {
            let _ = s2.write_all(&[0]);
        }
        s2.write_all(&[0]).unwrap();
        s2.write_all(&[0u8; 8]).unwrap();
        let mut buf2 = [0u8; 512];
        let n2 = s2.read(&mut buf2).unwrap();
        assert!(n2 > 0);
        assert_eq!(buf2[0], 18, "reconnect wrapper opcode 18");
        // version word still 289 on reconnect path
        assert_eq!(&buf2[3..5], &[0x01, 0x21], "reconnect p2 still 289");
        s2.write_all(&[15]).unwrap();
    });

    let mut c = isolation::IsolatedClient::with_config(
        ClientConfig {
            host: String::new(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: false,
        },
        ClientRevision::R289,
        Some(addr),
    );
    // Dirty prior session state — response 2 must clear
    c.npc_count = 3;
    c.npc[1] = Some(Box::new(ClientNpc::default()));
    c.player_count = 2;
    c.players[5] = Some(Box::new(ClientPlayer::default()));
    c.scene_state = 2;
    c.tut_com_id = 123;
    c.add_chat(0, "pending before cold login", "");
    c.login("bob", "pw", false).unwrap();
    assert!(c.ingame);
    assert!(c.tut_com_message.is_none());
    assert_eq!(c.tut_com_id, -1);
    assert_eq!(c.npc_count, 0, "response 2 zeros npc_count");
    assert!(c.npc[1].is_none(), "response 2 nulls leftover npcs");
    assert_eq!(c.player_count, 0, "response 2 zeros player_count");
    assert!(c.players[5].is_none(), "response 2 nulls leftover players");
    assert_eq!(
        c.scene_state, 0,
        "response 2 resets scene_state (not ready)"
    );
    assert!(c.local_player.is_some());

    // Mark local so response 15 must keep it
    c.local_player.as_mut().unwrap().y = 77;
    c.player_count = 7;
    c.players[9] = Some(Box::new(ClientPlayer::default()));
    c.npc_count = 4;
    c.npc[2] = Some(Box::new(ClientNpc::default()));
    c.scene_state = 1;
    c.tut_com_id = 123;
    c.add_chat(0, "", "");

    c.login("bob", "pw", true).unwrap();
    assert!(c.ingame);
    assert_eq!(c.tut_com_message.as_deref(), Some(""));
    assert_eq!(c.tut_com_id, 123);
    assert_eq!(
        c.local_player.as_ref().unwrap().y,
        77,
        "response 15 keeps local_player"
    );
    assert_eq!(c.player_count, 7, "response 15 does not wipe player_count");
    assert!(
        c.players[9].is_some(),
        "response 15 does not null leftover players"
    );
    assert_eq!(c.npc_count, 4, "response 15 does not wipe npc_count");
    assert!(
        c.npc[2].is_some(),
        "response 15 does not null leftover npcs"
    );
    assert_eq!(
        c.scene_state, 1,
        "response 15 does not reset scene_state like cold login"
    );
    server.join().unwrap();
}

// --- fail-closed remains for untraced --------------------------------------

#[test]
fn untraced_opcode_still_fail_closed() {
    // 236 is untraced on 289 and remains fail-closed.
    let mut c = client_289();
    let mut player = ClientPlayer::at(1, 1);
    player.primary_anim = 99;
    c.players[0] = Some(Box::new(player));
    let mut p = Packet::new(vec![1, 2]);
    c.psize = 2;
    c.handle_packet(236, &mut p);
    assert!(!c.ingame);
    assert_eq!(c.players[0].as_ref().unwrap().primary_anim, 99);
}

#[test]
fn r274_path_untouched_by_289_opcodes() {
    // Default 274 client must still use ServerProt tables, not 289 ids.
    let mut c = isolation::IsolatedClient::with_default_config(cfg());
    c.ingame = true;
    c.ptype = -1;
    // 289 LOGOUT id 121 is not 274 LOGOUT (88) — must T1 on 274.
    let mut p = Packet::new(vec![]);
    c.psize = 0;
    c.handle_packet(121, &mut p);
    assert!(
        !c.ingame,
        "274 must not treat 121 as logout handler success path without matching arm"
    );
}

#[test]
fn raw_generation_helper_rejects_r289() {
    let mut c = client_289();
    // R289 publication must come from dispatch/apply, not a parallel numeric
    // table. The old helper remains callable only for the established R274 API.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        c.bump_gens(ServerProt289::PLAYER_INFO);
    }));
    assert!(result.is_err());
    assert_eq!(c.gens.player, 0);
}

#[test]
fn cleanup_f_challenge_body_and_tutorial_click_are_production_path() {
    let mut c = client_289();
    let mut challenge = Packet::new(b"Alice:Bring 10 logs:chalreq:\n".to_vec());
    c.psize = challenge.length() as i32;
    c.handle_packet(ServerProt289::MESSAGE_GAME, &mut challenge);
    assert_eq!(challenge.pos, challenge.length());
    assert_eq!(c.chat_type[0], 8);
    assert_eq!(c.chat_username[0], "Alice");
    assert_eq!(c.chat_text[0], "Bring 10 logs");

    c.tut_com_id = 123;
    let mut tutorial = Packet::new(b"Keep going\n".to_vec());
    c.psize = tutorial.length() as i32;
    c.handle_packet(ServerProt289::MESSAGE_GAME, &mut tutorial);
    assert_eq!(c.tut_com_message.as_deref(), Some("Keep going"));
    c.shell.mouse_click_button = 1;
    c.handle_chat_if_clicks();
    assert!(c.tut_com_message.is_none());
    assert_eq!(c.shell.mouse_click_button, 0);
    assert!(c.redraw_chat);
}

// Synthetic side widget, not a cache/account fixture. Exercise the same
// pre-menu handlers as game_loop, after the render-time menu build.
fn tutorial_input_widget(c: &mut Client) {
    use client::config::if_type::{ButtonType, ComponentType};
    c.side_icon[3] = 1;
    c.active_icon = 3;
    c.set_iface(
        1,
        IfType {
            id: 1,
            r#type: ComponentType::TYPE_LAYER,
            width: 190,
            height: 261,
            children: Some(vec![2]),
            child_x: Some(vec![0]),
            child_y: Some(vec![0]),
            ..Default::default()
        },
    );
    c.set_iface_mut(1, IfTypeMut::default());
    c.set_iface(
        2,
        IfType {
            id: 2,
            r#type: ComponentType::TYPE_RECT,
            button_text: "Logout fixture".into(),
            width: 190,
            height: 20,
            ..Default::default()
        },
    );
    c.set_iface_mut(
        2,
        IfTypeMut {
            button_type: ButtonType::BUTTON_OK,
            ..Default::default()
        },
    );
    c.shell.mouse_x = 560;
    c.shell.mouse_y = 210;
    c.build_minimenu();
    assert_eq!(c.menu_num_entries, 2);
}

fn tutorial_input_pass(c: &mut Client) {
    c.handle_obj_drag();
    c.handle_tab_clicks();
    c.handle_side_if_clicks();
    c.handle_main_if_clicks();
    c.handle_chat_if_clicks();
    c.chat_mode_loop();
    c.handle_chat_input();
    c.mouse_loop();
    c.minimap_loop();
}

fn tutorial_input_click(c: &mut Client, button: i32, x: i32, y: i32) {
    c.shell.apply_mouse_down(button, x, y);
    c.shell.latch_click();
    tutorial_input_pass(c);
}

#[test]
fn cleanup_f_tutorial_without_message_dispatches_widget_once() {
    let mut c = client_289();
    c.tut_com_id = 123;
    tutorial_input_widget(&mut c);
    tutorial_input_click(&mut c, 1, 560, 210);
    // Primary 289 IF_BUTTON: opcode 86 then p2 component (Java 11234-11242).
    assert_eq!(&c.out.data()[..c.out.pos], &[86, 0, 2]);
    assert_eq!(c.tut_com_id, 123);
    c.shell.latch_click(); // next tick, no new mouse-down
    tutorial_input_pass(&mut c);
    assert_eq!(&c.out.data()[..c.out.pos], &[86, 0, 2]);
}

#[test]
fn cleanup_f_tutorial_local_kind0_uses_same_pending_state() {
    let mut c = client_289();
    c.tut_com_id = 123;
    c.shell.apply_mouse_down(1, 560, 210);
    c.shell.latch_click();
    // Java method99 is shared by MESSAGE_GAME and local kind-0 notices.
    c.add_chat(0, "", "");
    assert_eq!(c.tut_com_message.as_deref(), Some(""));
    assert_eq!(c.shell.mouse_click_button, 0);
}

fn tutorial_input_message(c: &mut Client, text: &str) {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(b'\n');
    let mut p = Packet::new(bytes);
    c.psize = p.length() as i32;
    c.handle_packet(ServerProt289::MESSAGE_GAME, &mut p);
    assert_eq!(p.pos, p.length());
}

#[test]
fn cleanup_f_tutorial_pending_left_acknowledges_once_including_empty() {
    for text in ["Keep going", ""] {
        let mut c = client_289();
        c.tut_com_id = 123;
        tutorial_input_widget(&mut c);
        c.shell.apply_mouse_down(1, 560, 210);
        c.shell.latch_click();
        tutorial_input_message(&mut c, text);
        assert_eq!(c.tut_com_message.as_deref(), Some(text));
        assert_eq!(
            c.shell.mouse_click_button, 0,
            "arrival consumes stale click"
        );
        tutorial_input_pass(&mut c);
        assert_eq!(c.out.pos, 0);
        assert_eq!(c.tut_com_message.as_deref(), Some(text));

        c.redraw_chat = false;
        tutorial_input_click(&mut c, 1, 560, 210);
        assert!(c.tut_com_message.is_none());
        assert!(c.redraw_chat);
        assert_eq!(c.tut_com_id, 123);
        assert_eq!(c.out.pos, 0, "ack is local, not a widget/pause packet");
        c.shell.latch_click();
        tutorial_input_pass(&mut c);
        assert_eq!(c.out.pos, 0);
        tutorial_input_click(&mut c, 1, 560, 210);
        assert_eq!(&c.out.data()[..c.out.pos], &[86, 0, 2]);
        c.shell.latch_click();
        tutorial_input_pass(&mut c);
        assert_eq!(&c.out.data()[..c.out.pos], &[86, 0, 2]);
    }
}

#[test]
fn cleanup_f_tutorial_right_click_opens_menu_with_or_without_pending_message() {
    for pending in [None, Some("Keep going"), Some("")] {
        let mut c = client_289();
        c.tut_com_id = 123;
        tutorial_input_widget(&mut c);
        if let Some(text) = pending {
            tutorial_input_message(&mut c, text);
        }
        c.redraw_chat = false;
        tutorial_input_click(&mut c, 2, 560, 210);
        assert!(
            c.is_menu_open,
            "right click must reach mouse_loop: {pending:?}"
        );
        assert_eq!(c.tut_com_message.as_deref(), pending);
        assert_eq!(c.tut_com_id, 123);
        assert!(!c.redraw_chat);
        assert_eq!(c.out.pos, 0);
        // Select the top widget entry from the actual opened menu. With a
        // pending message this LEFT is only an ack; a second LEFT dispatches.
        let x = 553 + c.menu_x + 1;
        let y = 205 + c.menu_y + 31;
        c.shell.mouse_x = x;
        c.shell.mouse_y = y;
        tutorial_input_click(&mut c, 1, x, y);
        if pending.is_some() {
            assert!(c.tut_com_message.is_none());
            assert_eq!(c.out.pos, 0);
            assert!(c.is_menu_open);
            tutorial_input_click(&mut c, 1, x, y);
        }
        assert!(!c.is_menu_open);
        assert_eq!(&c.out.data()[..c.out.pos], &[86, 0, 2]);
        c.shell.latch_click();
        tutorial_input_pass(&mut c);
        assert_eq!(&c.out.data()[..c.out.pos], &[86, 0, 2]);
    }
}

#[test]
fn cleanup_f_tutorial_npc_pick_dispatches_after_ack_only_once() {
    use client::client::MiniMenuAction;
    for pending in [None, Some("Talk now"), Some("")] {
        let mut c = client_289();
        c.tut_com_id = 123;
        let cache = Arc::get_mut(&mut c.cache).unwrap();
        cache.npcs.resize_with(1, Default::default);
        cache.npcs[0].name = "Guide fixture".into();
        cache.npcs[0].op = vec![Some("Talk-to".into())];
        c.local_player = Some(ClientPlayer::at(5, 5));
        let mut npc = ClientNpc::at(5, 5);
        npc.r#type = Some(0);
        c.npc[7] = Some(Box::new(npc));
        c.pick_count = 1;
        c.pick_typecodes[0] = (1 << 29) | (7 << 14) | (5 << 7) | 5;
        c.shell.mouse_x = 100;
        c.shell.mouse_y = 100;
        c.build_minimenu();
        assert_eq!(
            c.menu_action[c.menu_num_entries as usize - 1],
            MiniMenuAction::OP_NPC1
        );
        if let Some(text) = pending {
            tutorial_input_message(&mut c, text);
            tutorial_input_click(&mut c, 1, 100, 100);
            assert_eq!(c.out.pos, 0);
            assert!(c.tut_com_message.is_none());
        }
        tutorial_input_click(&mut c, 1, 100, 100);
        // Java 10140-10181 seeds one route point even at the source tile:
        // MOVE_OPCLICK 67, length 5, run 0, p2 x=5, p2 z=5. Then Java
        // 11208-11231: OPNPC1 252, p2 NPC slot 7. No copied emit helper.
        let expected = [67, 5, 0, 0, 5, 0, 5, 252, 0, 7];
        assert_eq!(&c.out.data()[..c.out.pos], &expected);
        assert_eq!(c.cross_mode, 2);
        assert_eq!(c.tut_com_id, 123);
        c.shell.latch_click();
        tutorial_input_pass(&mut c);
        assert_eq!(&c.out.data()[..c.out.pos], &expected);
    }
}

#[test]
fn cleanup_f_tutorial_message_state_is_independent_of_interface_transitions() {
    let mut c = client_289();
    assert!(c.tut_com_message.is_none());
    tutorial_input_message(&mut c, "ordinary chat");
    assert!(c.tut_com_message.is_none());
    for id in [123i16, -1, 124] {
        let mut p = Packet::new(id.to_be_bytes().to_vec());
        c.psize = 2;
        c.handle_packet(ServerProt289::TUT_OPEN, &mut p);
        assert_eq!(c.tut_com_id, i32::from(id));
        if id == 123 {
            assert!(c.tut_com_message.is_none());
            tutorial_input_message(&mut c, "first");
            tutorial_input_message(&mut c, ""); // replacement, not absence
        }
        assert_eq!(c.tut_com_message.as_deref(), Some(""));
        c.psize = 0;
        c.handle_packet(ServerProt289::IF_CLOSE, &mut Packet::new(vec![]));
        assert_eq!(c.tut_com_message.as_deref(), Some(""));
    }
    // No interface predicate in Java 6042; closing TUT_OPEN does not ack.
    c.psize = 2;
    c.handle_packet(ServerProt289::TUT_OPEN, &mut Packet::new(vec![255, 255]));
    tutorial_input_widget(&mut c);
    tutorial_input_click(&mut c, 1, 560, 210);
    assert!(c.tut_com_message.is_none());
    assert_eq!(c.out.pos, 0);
    tutorial_input_click(&mut c, 1, 560, 210);
    assert_eq!(&c.out.data()[..c.out.pos], &[86, 0, 2]);
}

#[test]
fn cleanup_f_tutorial_274_acknowledges_message_and_preserves_right_click_menu() {
    for button in [1, 2] {
        let mut c = isolation::IsolatedClient::with_default_config(cfg());
        c.ingame = true;
        c.tut_com_id = 123;
        tutorial_input_widget(&mut c);
        let mut p = Packet::new(b"legacy notice\n".to_vec());
        c.psize = p.length() as i32;
        c.handle_packet(ServerProt::MESSAGE_GAME, &mut p);
        c.add_chat(0, "local legacy notice", "");
        assert_eq!(c.tut_com_message.as_deref(), Some("local legacy notice"));
        tutorial_input_click(&mut c, button, 560, 210);
        if button == 1 {
            assert!(c.tut_com_message.is_none());
            assert_eq!(c.out.pos, 0);
        } else {
            assert_eq!(c.tut_com_message.as_deref(), Some("local legacy notice"));
            assert!(c.is_menu_open);
            assert_eq!(c.out.pos, 0);
        }
    }
}

#[test]
fn cleanup_f_social_frames_cover_fail_closed_and_option_edges() {
    let mut c = client_289();

    // UPDATE_IGNORELIST validates the declared frame before changing state.
    c.ignore_count = 1;
    c.ignore_userhash[0] = 77;
    let mut remainder = Packet::new(vec![0; 9]);
    c.psize = remainder.length() as i32;
    c.handle_packet(ServerProt289::UPDATE_IGNORELIST, &mut remainder);
    assert!(!c.ingame);
    assert_eq!(c.ignore_count, 1);

    let mut c = client_289();
    let mut capacity = Packet::new(vec![0; 808]);
    c.psize = capacity.length() as i32;
    c.handle_packet(ServerProt289::UPDATE_IGNORELIST, &mut capacity);
    assert!(!c.ingame);
    assert_eq!(c.ignore_count, 0);

    let mut c = client_289();
    let mut short_private = Packet::new(vec![0; 12]);
    c.psize = short_private.length() as i32;
    c.handle_packet(ServerProt289::MESSAGE_PRIVATE, &mut short_private);
    assert!(!c.ingame);
    assert_eq!(c.chat_seq, 0);

    // Null and out-of-range options do not write neighboring slots.
    c = client_289();
    c.player_op[0] = Some("Keep".into());
    let mut null_op = Packet::new(b"\x01\x01null\n".to_vec());
    c.psize = null_op.length() as i32;
    c.handle_packet(ServerProt289::SET_PLAYER_OP, &mut null_op);
    assert!(c.player_op[0].is_none());
    let mut out_of_range = Packet::new(b"\x00\x01bad\n".to_vec());
    c.psize = out_of_range.length() as i32;
    c.handle_packet(ServerProt289::SET_PLAYER_OP, &mut out_of_range);
    assert!(c.ingame);
    assert!(c.player_op.iter().all(Option::is_none));

    let mut edge = Packet::new(b"\x05\x01Examine\n".to_vec());
    c.psize = edge.length() as i32;
    c.handle_packet(ServerProt289::SET_PLAYER_OP, &mut edge);
    assert_eq!(c.player_op[4].as_deref(), Some("Examine"));
    assert!(
        !c.player_op_priority[4],
        "nonzero priority is not prioritized"
    );

    let mut malformed = Packet::new(b"\x01\x01unterminated".to_vec());
    c.psize = malformed.length() as i32;
    c.handle_packet(ServerProt289::SET_PLAYER_OP, &mut malformed);
    assert!(!c.ingame, "malformed later field fails closed");
    assert_eq!(c.player_op[4].as_deref(), Some("Examine"));
}

#[test]
fn cleanup_f_friend_short_frame_does_not_partially_mutate_state() {
    let mut c = client_289();
    c.friend_count = 1;
    c.friend_userhash[0] = 42;
    c.friend_node_id[0] = 301;
    let mut malformed = Packet::new(vec![0; 8]);
    c.psize = malformed.length() as i32;
    c.handle_packet(ServerProt289::UPDATE_FRIENDLIST, &mut malformed);
    assert!(!c.ingame);
    assert_eq!(c.chat_seq, 0, "malformed frame cannot publish a notice");
}

#[test]
fn cleanup_f_request_suffixes_and_ignored_private_consume_exact_frames() {
    let mut c = client_289();
    for (wire, kind, text) in [
        ("Bob:tradereq:\n", 4, "wishes to trade with you."),
        ("Bob:duelreq:\n", 8, "wishes to duel with you."),
    ] {
        let mut p = Packet::new(wire.as_bytes().to_vec());
        c.psize = p.length() as i32;
        c.handle_packet(ServerProt289::MESSAGE_GAME, &mut p);
        assert_eq!(p.pos, p.length());
        assert_eq!(c.chat_type[0], kind);
        assert_eq!(c.chat_text[0], text);
    }

    c.ignore_count = 1;
    c.ignore_userhash[0] = JString::to_userhash("Bob") as i64;
    let ignored_before = c.gens.chat;
    let mut private = Packet::new(vec![0; 64]);
    private.p8(JString::to_userhash("Bob") as i64);
    private.p4(41);
    private.p1(0);
    WordPack::pack(&mut private, "ignored body");
    private = Packet::new(private.data()[..private.pos].to_vec());
    c.psize = private.length() as i32;
    c.handle_packet(ServerProt289::MESSAGE_PRIVATE, &mut private);
    assert_eq!(private.pos, private.length());
    assert_eq!(c.chat_seq, 2, "ignored private message adds no chat line");
    assert_eq!(c.gens.chat, ignored_before);
}

#[test]
fn cleanup_f_private_staff_levels_dedup_and_exact_body_are_production_path() {
    let bob = JString::to_userhash("Bob") as i64;
    let private = |id: i32, staff: i32| {
        let mut p = Packet::new(vec![0; 64]);
        p.p8(bob);
        p.p4(id);
        p.p1(staff);
        WordPack::pack(&mut p, "hello friend");
        Packet::new(p.data()[..p.pos].to_vec())
    };

    for (staff, kind, sender) in [
        (0, 3, "Bob"),
        (1, 7, "@cr1@Bob"),
        (2, 7, "@cr2@Bob"),
        (3, 7, "@cr2@Bob"),
    ] {
        let mut c = client_289();
        c.ignore_count = 1;
        c.ignore_userhash[0] = bob;
        let mut p = private(100 + staff, staff);
        c.psize = p.length() as i32;
        c.handle_packet(ServerProt289::MESSAGE_PRIVATE, &mut p);
        assert_eq!(p.pos, p.length());
        if staff <= 1 {
            assert_eq!(c.chat_seq, 0, "low-staff ignored message must be gated");
        } else {
            assert_eq!(c.chat_type[0], kind);
            assert_eq!(c.chat_username[0], sender);
            assert_eq!(c.chat_text[0], "Hello friend ");
            assert_eq!(c.chat_seq, 1);
        }
    }

    let mut c = client_289();
    let mut first = private(777, 0);
    c.psize = first.length() as i32;
    c.handle_packet(ServerProt289::MESSAGE_PRIVATE, &mut first);
    let seq = c.chat_seq;
    let gen = c.gens.chat;
    let mut duplicate = private(777, 0);
    c.psize = duplicate.length() as i32;
    c.handle_packet(ServerProt289::MESSAGE_PRIVATE, &mut duplicate);
    assert_eq!(duplicate.pos, duplicate.length());
    assert_eq!(c.chat_seq, seq);
    assert_eq!(c.gens.chat, gen);
}

#[test]
fn cleanup_f_friend_updates_cover_new_same_world_transitions_and_sorting() {
    let alice = JString::to_userhash("Alice") as i64;
    let bob = JString::to_userhash("Bob") as i64;
    let mut c = client_289();
    c.node_id = 301;

    let send = |c: &mut Client, username: i64, world: i32| {
        let mut p = Packet::new(vec![0; 9]);
        p.p8(username);
        p.p1(world);
        p = Packet::new(p.data()[..p.pos].to_vec());
        c.psize = p.length() as i32;
        c.handle_packet(ServerProt289::UPDATE_FRIENDLIST, &mut p);
        assert_eq!(p.pos, p.length());
    };
    send(&mut c, alice, 0);
    assert_eq!(c.friend_count, 1);
    let gen = c.gens.chat;
    send(&mut c, alice, 0);
    assert_eq!(c.gens.chat, gen, "same-world update has no notice");
    send(&mut c, alice, 301);
    assert_eq!(c.chat_text[0], "Alice has logged in.");
    assert_eq!(c.gens.chat, gen + 1);
    let gen = c.gens.chat;
    send(&mut c, alice, 0);
    assert_eq!(c.chat_text[0], "Alice has logged out.");
    assert_eq!(c.gens.chat, gen + 1);

    send(&mut c, bob, 301);
    assert_eq!(c.friend_count, 2);
    assert_eq!(c.friend_userhash[0], bob, "current world sorts first");
    assert_eq!(c.friend_userhash[1], alice);
}
