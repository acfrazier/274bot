//! Replay-completion hook tests through the real revision-289 packet dispatcher.
#[path = "common/isolation.rs"]
mod isolation;

use client::client::{Client, ClientConfig, ClientPlayer, ClientRevision};
use client::config::{Cache, CornerHeights, IfTypeMut};
use client::core::build::Placement;
use client::dash3d::LocChange;
use client::io::{Packet, ServerProt289};
use std::sync::Arc;

fn client(revision: ClientRevision) -> isolation::IsolatedClient {
    let mut cache = Cache::default();
    cache.locs.resize_with(38, Default::default);
    let mut client = isolation::IsolatedClient::with_shared(
        ClientConfig {
            host: String::new(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: false,
        },
        Arc::new(cache),
        Arc::default(),
        Arc::<Vec<Option<Arc<IfTypeMut>>>>::default(),
        revision,
        None,
    );
    client.ingame = true;
    client.scene_state = 2;
    client.map_build_base_x = 0;
    client.map_build_base_z = 0;
    client.local_player = Some(ClientPlayer::at(48, 48));
    client
}

fn dispatch(client: &mut Client, opcode: i32, bytes: &[u8]) {
    client.psize = bytes.len() as i32;
    let mut packet = Packet::new(bytes.to_vec());
    packet.set_frame_end(bytes.len());
    client.handle_packet(opcode, &mut packet);
    assert_eq!(packet.available(), 0, "packet {opcode} was not consumed");
}

fn bits(fields: &[(usize, u32)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut position = 0usize;
    for &(width, value) in fields {
        assert!(value < (1 << width));
        for shift in (0..width).rev() {
            if position.is_multiple_of(8) {
                bytes.push(0);
            }
            let last = bytes.last_mut().expect("buffer is not empty");
            *last |= (((value >> shift) & 1) as u8) << (7 - position % 8);
            position += 1;
        }
    }
    bytes
}

fn player_info_idle() -> Vec<u8> {
    bits(&[(1, 0), (8, 0), (11, 2047)])
}

fn player_info_teleport(level: u32, x: u32, z: u32) -> Vec<u8> {
    bits(&[
        (1, 1),
        (2, 3),
        (2, level),
        (7, x),
        (7, z),
        (1, 1),
        (1, 0),
        (8, 0),
        (11, 2047),
    ])
}

fn replay_complete(client: &Client, scene_x: usize, scene_z: usize) -> bool {
    let bit = scene_x * 13 + scene_z;
    let words = client.zone_replay_complete_zones();
    words[bit / 64] & (1 << (bit % 64)) != 0
}

#[test]
fn reset_loc_and_player_info_complete_first_visit_then_return_is_incomplete() {
    let mut client = client(ClientRevision::R289);

    // A full-follow reset starts a pending replay; the loc packet is a later
    // packet in the same server tick and does not complete it by itself.
    dispatch(&mut client, 144, &[48, 48]);
    assert!(!replay_complete(&client, 6, 6));
    dispatch(&mut client, 90, &[0x12, 0, 0, 37]);
    assert!(!replay_complete(&client, 6, 6));
    assert_eq!(client.loc_changes.head().unwrap().x, 49);
    assert_eq!(client.loc_changes.head().unwrap().z, 50);

    // The following PLAYER_INFO closes the stream interval after the reset.
    dispatch(
        &mut client,
        ServerProt289::PLAYER_INFO,
        &player_info_teleport(0, 48, 48),
    );
    assert!(replay_complete(&client, 6, 6));

    // Moving four zones away and back without a rebuild drops the old mark.
    dispatch(
        &mut client,
        ServerProt289::PLAYER_INFO,
        &player_info_teleport(0, 80, 48),
    );
    assert!(!replay_complete(&client, 6, 6));
    dispatch(
        &mut client,
        ServerProt289::PLAYER_INFO,
        &player_info_teleport(0, 48, 48),
    );
    assert!(!replay_complete(&client, 6, 6));
}

#[test]
fn rebuild_level_change_and_logout_clear_replay_marks() {
    let mut client = client(ClientRevision::R289);
    dispatch(&mut client, 144, &[48, 48]);
    dispatch(
        &mut client,
        ServerProt289::PLAYER_INFO,
        &player_info_teleport(0, 48, 48),
    );
    assert!(replay_complete(&client, 6, 6));

    dispatch(&mut client, ServerProt289::REBUILD_NORMAL, &[0, 7, 0, 7]);
    assert!(!client
        .zone_replay_complete_zones()
        .iter()
        .any(|word| *word != 0));

    dispatch(&mut client, 144, &[8, 8]);
    dispatch(
        &mut client,
        ServerProt289::PLAYER_INFO,
        &player_info_teleport(0, 8, 8),
    );
    assert!(replay_complete(&client, 1, 1));
    dispatch(
        &mut client,
        ServerProt289::PLAYER_INFO,
        &player_info_teleport(1, 8, 8),
    );
    assert!(!client
        .zone_replay_complete_zones()
        .iter()
        .any(|word| *word != 0));

    dispatch(&mut client, 144, &[8, 8]);
    dispatch(&mut client, ServerProt289::PLAYER_INFO, &player_info_idle());
    assert!(replay_complete(&client, 1, 1));
    dispatch(&mut client, ServerProt289::LOGOUT, &[]);
    assert!(!client
        .zone_replay_complete_zones()
        .iter()
        .any(|word| *word != 0));
}

#[test]
fn unsupported_revision_hooks_never_claim_replay_completion() {
    for revision in [ClientRevision::R274, ClientRevision::R377] {
        let client = client(revision);
        assert!(!client
            .zone_replay_complete_zones()
            .iter()
            .any(|word| *word != 0));
    }
}

#[test]
fn hook_reads_leave_client_state_and_link_list_cursor_untouched() {
    let mut client = client(ClientRevision::R289);
    client.loc_changes.push(LocChange {
        x: 1,
        ..Default::default()
    });
    client.loc_changes.push(LocChange {
        x: 2,
        ..Default::default()
    });
    assert_eq!(client.loc_changes.head().unwrap().x, 1);
    let gens = client.gens;

    let marks = client.zone_replay_complete_zones();
    assert!(marks.iter().all(|word| *word == 0));
    let mut count = 0;
    client.loc_changes.for_each(|_| count += 1);

    assert_eq!(count, 2);
    assert_eq!(client.loc_changes.next_node().unwrap().x, 2);
    assert_eq!(client.gens.world, gens.world);
    assert_eq!(client.gens.scene, gens.scene);
    assert_eq!(client.gens.player_info, gens.player_info);
}

#[test]
fn reading_hooks_does_not_change_packet_replay() {
    let run = |read_hooks| {
        let mut client = client(ClientRevision::R289);
        client.world.as_deref_mut().unwrap().set_wall(
            0,
            49,
            50,
            0,
            0,
            &Placement {
                y: 0,
                typecode: 37 << 14,
                typecode2: 0,
                heights: CornerHeights {
                    sw: 0,
                    se: 0,
                    ne: 0,
                    nw: 0,
                },
            },
        );
        let mut states = Vec::new();
        for (opcode, packet) in [
            (144, vec![48, 48]),
            (194, vec![0x12, 0x29]),
            (ServerProt289::PLAYER_INFO, player_info_idle()),
            (ServerProt289::PLAYER_INFO, player_info_teleport(0, 80, 48)),
            (ServerProt289::PLAYER_INFO, player_info_teleport(0, 48, 48)),
        ] {
            dispatch(&mut client, opcode, &packet);
            if read_hooks {
                std::hint::black_box(client.zone_replay_complete_zones());
                client.loc_changes.for_each(|change| {
                    std::hint::black_box(change);
                });
            }
            let player = client.local_player.as_ref().unwrap();
            let at = (player.route_x[0], player.route_z[0]);
            let world_wall_present = client
                .world
                .as_deref()
                .unwrap()
                .get_wall(0, 49, 50)
                .is_some();
            let mut queue = Vec::new();
            client
                .loc_changes
                .for_each(|row| queue.push((row.x, row.z, row.start_time, row.end_time)));
            states.push((
                at,
                world_wall_present,
                queue,
                client.gens.world,
                client.gens.player_info,
            ));
        }
        states
    };
    assert_eq!(run(true), run(false));
}
