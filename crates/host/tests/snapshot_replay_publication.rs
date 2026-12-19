use std::sync::Arc;

use api::snapshot::{GameSnapshot, LocLayer, SceneView, WorldTile};
use api::ClientRevision;
use client_adapter::client_types::{ClientConfig, Placement};
use client_adapter::config::{Cache, CornerHeights, IfType, IfTypeMut, LocType};
use client_adapter::dash3d::{ClientPlayer, Model};
use client_adapter::io::{Packet, ServerProt289};
use client_adapter::Client;
use host::{publish_snapshot, Pump};

const PROBE: WorldTile = WorldTile {
    x: 49,
    z: 50,
    level: 0,
};
const GATE: i32 = 37;
const GATE_MODEL: i32 = 4058;

fn client() -> Client {
    let config = ClientConfig {
        host: String::new(),
        port: 0,
        cache_dir: String::new(),
        members: true,
        lowmem: false,
    };
    let mut cache = Cache::default();
    cache.locs.resize_with(38, Default::default);
    cache.locs[GATE as usize] = LocType {
        id: GATE,
        model: Some(vec![GATE_MODEL]),
        shape: Some(vec![0]),
        active: true,
        ..LocType::default()
    };
    let mut client = Client::from_shared_with_revision(
        config,
        Arc::new(cache),
        Arc::new(Vec::<Option<Box<IfType>>>::new()),
        Arc::new(Vec::<Option<Arc<IfTypeMut>>>::new()),
        ClientRevision::R289,
    );
    client.as_raw_mut().ingame = true;
    client.as_raw_mut().scene_state = 2;
    client.as_raw_mut().draw = false;
    client.as_raw_mut().map_build_base_x = 0;
    client.as_raw_mut().map_build_base_z = 0;
    client.as_raw_mut().local_player = Some(ClientPlayer::at(48, 48));
    client
}

fn dispatch(client: &mut Client, opcode: i32, bytes: &[u8]) {
    client.as_raw_mut().psize = bytes.len() as i32;
    let mut packet = Packet::new(bytes.to_vec());
    packet.set_frame_end(bytes.len());
    client.as_raw_mut().handle_packet(opcode, &mut packet);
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
            let last = bytes.last_mut().expect("the current byte was allocated");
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

fn publish(snapshot: &mut GameSnapshot, client: &Client, pump: &mut Pump) {
    let result = pump.drain_client(client);
    publish_snapshot(snapshot, client, result);
}

fn has_wall(snapshot: &GameSnapshot, tile: WorldTile, id: i32) -> bool {
    snapshot
        .locs()
        .iter()
        .any(|loc| loc.tile == tile && loc.layer == LocLayer::Wall && loc.id == id)
}

fn plant_closed_gate(client: &mut Client) {
    client
        .as_raw_mut()
        .world_mut()
        .expect("a standalone client keeps its 3D world")
        .set_wall(
            0,
            PROBE.x,
            PROBE.z,
            0,
            0,
            &Placement {
                y: 0,
                typecode: GATE << 14,
                typecode2: 0,
                heights: CornerHeights {
                    sw: 0,
                    se: 0,
                    ne: 0,
                    nw: 0,
                },
            },
        );
}

fn reset(client: &mut Client) {
    dispatch(client, ServerProt289::UPDATE_ZONE_FULL_FOLLOWS, &[48, 48]);
}

fn remove_gate(client: &mut Client) {
    dispatch(client, 194, &[0x12, 0]);
}

fn end_replay(client: &mut Client) {
    dispatch(client, ServerProt289::PLAYER_INFO, &player_info_idle());
}

#[test]
fn publication_waits_for_a_queued_change_and_then_for_a_queued_restore() {
    let mut client = client();
    plant_closed_gate(&mut client);
    client.as_raw_mut().scene_state = 1;
    let mut pump = Pump::from_gens(client.api_gens());
    let mut snapshot = GameSnapshot::new();

    reset(&mut client);
    remove_gate(&mut client);
    publish(&mut snapshot, &client, &mut pump);
    assert!(!snapshot.zone_replay_complete(PROBE));
    assert!(!snapshot.loc_slot_settled(PROBE, LocLayer::Wall));

    end_replay(&mut client);
    client.as_raw_mut().scene_state = 2;
    publish(&mut snapshot, &client, &mut pump);
    assert!(snapshot.zone_replay_complete(PROBE));
    assert!(snapshot.tile_in_active_zones(PROBE));
    assert!(has_wall(&snapshot, PROBE, GATE));
    assert!(!snapshot.loc_slot_settled(PROBE, LocLayer::Wall));

    client.as_raw_mut().game_loop();
    publish(&mut snapshot, &client, &mut pump);
    assert!(!has_wall(&snapshot, PROBE, GATE));
    assert!(snapshot.loc_slot_settled(PROBE, LocLayer::Wall));

    reset(&mut client);
    end_replay(&mut client);
    client.as_raw_mut().game_loop();
    publish(&mut snapshot, &client, &mut pump);
    assert!(snapshot.zone_replay_complete(PROBE));
    assert!(!has_wall(&snapshot, PROBE, GATE));
    assert!(!snapshot.loc_slot_settled(PROBE, LocLayer::Wall));

    Model::unpack(GATE_MODEL, Some(&[0; 18]));
    client.as_raw_mut().game_loop();
    publish(&mut snapshot, &client, &mut pump);
    assert!(has_wall(&snapshot, PROBE, GATE));
    assert!(snapshot.loc_slot_settled(PROBE, LocLayer::Wall));
}

#[test]
fn split_replay_publication_does_not_trust_the_map_gate_before_player_info() {
    for server_open in [true, false] {
        let mut client = client();
        plant_closed_gate(&mut client);
        let mut pump = Pump::from_gens(client.api_gens());
        let mut snapshot = GameSnapshot::new();

        reset(&mut client);
        publish(&mut snapshot, &client, &mut pump);
        assert!(has_wall(&snapshot, PROBE, GATE));
        assert!(!snapshot.zone_replay_complete(PROBE));

        dispatch(&mut client, 194, &[0x13, 0]);
        if server_open {
            remove_gate(&mut client);
        }
        client.as_raw_mut().game_loop();
        publish(&mut snapshot, &client, &mut pump);
        assert_eq!(has_wall(&snapshot, PROBE, GATE), !server_open);
        assert!(snapshot.loc_slot_settled(PROBE, LocLayer::Wall));
        assert!(!snapshot.zone_replay_complete(PROBE));

        end_replay(&mut client);
        publish(&mut snapshot, &client, &mut pump);
        assert!(snapshot.zone_replay_complete(PROBE));
        assert!(snapshot.loc_slot_settled(PROBE, LocLayer::Wall));
        assert_eq!(has_wall(&snapshot, PROBE, GATE), !server_open);
    }
}

#[test]
fn returning_to_the_open_gate_drops_its_mark_without_rebuilding_the_world() {
    let mut client = client();
    plant_closed_gate(&mut client);
    let mut pump = Pump::from_gens(client.api_gens());
    let mut snapshot = GameSnapshot::new();
    reset(&mut client);
    remove_gate(&mut client);
    end_replay(&mut client);
    client.as_raw_mut().game_loop();
    publish(&mut snapshot, &client, &mut pump);
    assert!(snapshot.zone_replay_complete(PROBE));
    assert!(!has_wall(&snapshot, PROBE, GATE));

    for x in [80, 48] {
        dispatch(
            &mut client,
            ServerProt289::PLAYER_INFO,
            &player_info_teleport(0, x, 48),
        );
        publish(&mut snapshot, &client, &mut pump);
        assert!(!snapshot.zone_replay_complete(PROBE));
        assert!(!has_wall(&snapshot, PROBE, GATE));
    }
    assert!(snapshot.tile_in_active_zones(PROBE));
}

#[test]
fn observation_fixture_seed_and_active_zone_accessors_match_world_tiles() {
    let mut snapshot = GameSnapshot::new();
    let player = WorldTile {
        x: 48,
        z: 48,
        level: 0,
    };
    let probe = WorldTile {
        x: 49,
        z: 50,
        level: 0,
    };
    let far = WorldTile {
        x: 8,
        z: 8,
        level: 0,
    };
    snapshot.seed_ingame(2);
    snapshot.seed_scene(SceneView {
        available: true,
        base_x: 0,
        base_z: 0,
        level: 0,
        width: 104,
        height: 104,
        collision_flags: Vec::new().into(),
    });
    snapshot.seed_tile(player);
    snapshot.seed_loc_observation(&[probe], &[(probe, LocLayer::Wall)]);

    assert!(snapshot.zone_replay_complete(probe));
    assert!(snapshot.tile_in_active_zones(probe));
    assert!(!snapshot.tile_in_active_zones(far));
    assert!(!snapshot.loc_slot_settled(probe, LocLayer::Wall));
    snapshot.seed_loc_observation(&[probe], &[]);
    assert!(snapshot.loc_slot_settled(probe, LocLayer::Wall));
}

#[test]
fn unchanged_publication_loop_allocates_nothing_after_warmup() {
    std::thread::spawn(|| {
        let mut client = client();
        let mut snapshot = GameSnapshot::new();
        let mut pump = Pump::from_gens(client.api_gens());
        reset(&mut client);
        remove_gate(&mut client);
        end_replay(&mut client);
        publish(&mut snapshot, &client, &mut pump);
        assert!(snapshot.zone_replay_complete(PROBE));
        assert!(!snapshot.loc_slot_settled(PROBE, LocLayer::Wall));
        let measured = allocation_counter::measure(|| {
            for _ in 0..1_000 {
                publish(&mut snapshot, &client, &mut pump);
                std::hint::black_box(snapshot.zone_replay_complete(PROBE));
                std::hint::black_box(snapshot.loc_slot_settled(PROBE, LocLayer::Wall));
            }
        });
        assert_eq!(measured.count_total, 0, "{measured:?}");
        assert_eq!(measured.bytes_total, 0, "{measured:?}");
    })
    .join()
    .expect("snapshot publisher thread");
}

#[test]
fn logout_session_publication_clears_loc_observation_state() {
    let mut client = client();
    let mut snapshot = GameSnapshot::new();
    let probe = WorldTile {
        x: 49,
        z: 50,
        level: 0,
    };
    snapshot.seed_ingame(2);
    snapshot.seed_scene(SceneView {
        available: true,
        base_x: 0,
        base_z: 0,
        level: 0,
        width: 104,
        height: 104,
        collision_flags: Vec::new().into(),
    });
    snapshot.seed_tile(WorldTile {
        x: 48,
        z: 48,
        level: 0,
    });
    snapshot.seed_loc_observation(&[probe], &[(probe, LocLayer::Wall)]);
    assert!(snapshot.zone_replay_complete(probe));
    assert!(!snapshot.loc_slot_settled(probe, LocLayer::Wall));

    let mut pump = Pump::from_gens(client.api_gens());
    client.logout();
    publish(&mut snapshot, &client, &mut pump);
    assert!(!snapshot.zone_replay_complete(probe));
    assert!(snapshot.loc_slot_settled(probe, LocLayer::Wall));
}
