use super::client;
use super::*;
use super::{loc_anim::spinning_loc, loc_anim::spinning_scene};

#[test]
fn r274_loc_anim_replaces_only_the_first_wall_model() {
    loc_anim::assert_legacy_wall_animation(ClientRevision::R274);
}

#[test]
fn r289_loc_anim_replaces_only_the_first_wall_model() {
    loc_anim::assert_legacy_wall_animation(ClientRevision::R289);
}

#[test]
fn spinning_loc_animation_rejects_invalid_frames_and_late_enclosed_references() {
    let mut client = spinning_scene();
    client.ptype = 73;
    let generation = client.gens.scene;
    let stamp = client
        .world
        .as_deref()
        .unwrap()
        .get_scene(0, 12, 19)
        .unwrap()
        .model_stamp;
    for bytes in [
        vec![0, 1, 168],
        vec![0, 1, 168, 0x43, 0],
        vec![0, 2, 168, 0x43],
        vec![0, 1, 220, 0x43],
    ] {
        let mut packet = Packet::new(bytes);
        assert!(client.dispatch_packet_377(142, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert_eq!(client.ptype, 73);
        assert_eq!(client.gens.scene, generation);
        let scene = client
            .world
            .as_deref()
            .unwrap()
            .get_scene(0, 12, 19)
            .unwrap();
        assert_eq!((scene.anim_seq, scene.model_stamp), (-1, stamp));
    }
    // A valid first child must not apply before an invalid second sequence.
    let mut enclosed = Packet::new(vec![40, 176, 142, 0, 1, 168, 0x43, 142, 0, 2, 168, 0x43]);
    assert!(client.dispatch_packet_377(183, &mut enclosed).is_err());
    assert_eq!(enclosed.pos, 0);
    assert_eq!(client.ptype, 73);
    assert_eq!(client.gens.scene, generation);
    assert_eq!(
        client
            .world
            .as_deref()
            .unwrap()
            .get_scene(0, 12, 19)
            .unwrap()
            .anim_seq,
        -1
    );
    assert_eq!((client.zone_update_x, client.zone_update_z), (8, 16));
}

#[test]
fn spinning_loc_animation_consumes_missing_locations_and_java_edge_tiles() {
    let mut client = spinning_scene();
    client.zone_update_x = 96;
    assert!(client.world.as_deref_mut().unwrap().add_scenery(
        0,
        102,
        19,
        SceneryFootprint::SINGLE_TILE,
        &spinning_loc(),
    ));
    assert!(client.world.as_deref_mut().unwrap().add_scenery(
        0,
        103,
        19,
        SceneryFootprint::SINGLE_TILE,
        &spinning_loc(),
    ));
    for tile in [0x03, 0x63, 0x73] {
        let mut packet = Packet::new(vec![0, 1, 168, tile]);
        client.dispatch_packet_377(142, &mut packet).unwrap();
        assert_eq!(packet.pos, 4);
    }
    assert_eq!(
        client
            .world
            .as_deref()
            .unwrap()
            .get_scene(0, 102, 19)
            .unwrap()
            .anim_seq,
        1
    );
    assert_eq!(
        client
            .world
            .as_deref()
            .unwrap()
            .get_scene(0, 103, 19)
            .unwrap()
            .anim_seq,
        -1
    );
    assert!(client.ingame);
}

#[test]
fn unset_map_flag_clears_the_visible_route_and_publishes() {
    let mut client = client();
    client.minimap_flag_x = 12;
    client.try_move_path = vec![(10, 20), (11, 20)];
    let map_flag_generation = client.gens.map_flag;
    let mut packet = Packet::new(vec![]);

    client.dispatch_packet_377(61, &mut packet).unwrap();

    assert_eq!(client.minimap_flag_x, 0);
    assert!(client.try_move_path.is_empty());
    assert_eq!(client.gens.map_flag, map_flag_generation + 1);
}

#[test]
fn old_visible_mask_resolves_before_list_compaction() {
    let mut client = client();
    client.loop_cycle = 10;
    client.player_count = 2;
    client.player_ids[..2].copy_from_slice(&[5, 8]);
    client.players[5] = Some(Box::<ClientPlayer>::default());
    client.players[8] = Some(Box::<ClientPlayer>::default());
    let info = PlayerInfo377 {
        local_movement: None,
        old_visible_count: 2,
        old_visible: vec![
            OldVisibleActor377 {
                movement: None,
                removed: true,
            },
            OldVisibleActor377 {
                movement: None,
                removed: false,
            },
        ],
        additions: vec![],
        updates: vec![
            crate::client::packet_377::player_info_377::PlayerActorUpdate377 {
                actor: ActorReference377::OldVisible(1),
                blocks: 0..1,
            },
        ],
        blocks: vec![P::Say { text: b"retained" }],
    };
    let operation = O::PlayerInfo(info);
    client.preflight_377(&operation).unwrap();
    let O::PlayerInfo(info) = operation else {
        unreachable!()
    };
    client.apply_players_377(info);
    assert_eq!(client.player_count, 1);
    assert_eq!(client.player_ids[0], 8);
    assert!(client.players[5].is_none());
    assert_eq!(
        client.players[8].as_ref().unwrap().chat_message.as_deref(),
        Some("retained")
    );
}
