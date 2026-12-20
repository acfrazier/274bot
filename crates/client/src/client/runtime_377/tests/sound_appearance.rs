use super::super::appearance::apply_appearance_377;
use super::*;
use super::{client, client_with_cache};

#[test]
fn area_sound_respects_radius_mute_lowmem_and_capacity() {
    let mut client = client();
    client.zone_update_x = 8;
    client.zone_update_z = 16;
    client.local_player = Some(ClientPlayer::at(10, 19));
    Arc::make_mut(&mut client.jagfx.delays)[0] = 7;
    for (muted, lowmem, x, count, expected) in [
        (false, false, 11, 0, 1),
        (false, false, 12, 0, 0),
        (true, false, 10, 0, 0),
        (false, true, 10, 0, 0),
        (false, false, 10, 50, 50),
    ] {
        client.wave_enabled = !muted;
        client.config.lowmem = lowmem;
        client.wave_count = count;
        client.local_player.as_mut().unwrap().route_x[0] = x;
        client
            .dispatch_packet_377(41, &mut Packet::new(vec![0x23, 0, 0, 0x12]))
            .unwrap();
        assert_eq!(client.wave_count, expected);
        if expected == 1 {
            assert_eq!(
                (
                    client.wave_ids[0],
                    client.wave_loops[0],
                    client.wave_delay[0]
                ),
                (0, 2, 7)
            );
        }
    }
}

#[test]
fn loc_merge_attaches_to_target_and_schedules_java_start_and_stop_cycles() {
    crate::dash3d::Model::unpack(4094, Some(&[0; 18]));
    let mut cache = Cache::default();
    cache.locs.push(crate::config::LocType {
        id: 0,
        model: Some(vec![4094]),
        width: 2,
        length: 3,
        ..Default::default()
    });
    let mut client = client_with_cache(cache);
    client.self_slot = 5;
    client.players[6] = Some(Box::new(ClientPlayer::at(10, 19)));
    client.zone_update_x = 8;
    client.zone_update_z = 16;
    client.loop_cycle = 50;
    for slot in [5, 6] {
        let bytes = vec![0, 0, 41, 253, 163, 127, 0, 136, slot, 0, 2, 126, 0, 2];
        let generation = client.gens.player;
        client
            .dispatch_packet_377(203, &mut Packet::new(bytes))
            .unwrap();
        let player = if slot == 5 {
            client.local_player.as_ref().unwrap()
        } else {
            client.players[6].as_ref().unwrap()
        };
        assert!(player.loc_model.is_some());
        assert_eq!((player.loc_start_cycle, player.loc_stop_cycle), (52, 58));
        assert_eq!((player.loc_offset_x, player.loc_offset_z), (1472, 2560));
        assert_eq!(
            (
                player.min_tile_x,
                player.max_tile_x,
                player.min_tile_z,
                player.max_tile_z
            ),
            (9, 13, 17, 21)
        );
        assert_eq!(client.gens.player, generation + 1);
        let change = client.loc_changes.head().unwrap();
        assert_eq!((change.start_time, change.end_time), (3, 9));
    }
    client.zone_update_x = 104;
    client
        .dispatch_packet_377(
            203,
            &mut Packet::new(vec![0, 0, 41, 253, 163, 127, 0, 136, 5, 0, 2, 126, 0, 2]),
        )
        .unwrap();
    assert_eq!(client.local_player.as_ref().unwrap().loc_start_cycle, 52);
}

#[test]
fn local_player_teleport_watermark_tracks_only_local_teleport_events() {
    let mut client = client();
    let local = LOCAL_PLAYER_INDEX as usize;

    client.move_actor_377(
        false,
        local,
        &ActorMovement377::Step {
            first_direction: 0,
            second_direction: None,
        },
    );
    assert_eq!(client.local_player_teleport_watermark, 0);

    client.move_actor_377(
        false,
        local,
        &ActorMovement377::Offset {
            dx: 1,
            dz: 0,
            jump: true,
        },
    );
    assert_eq!(client.local_player_teleport_watermark, 0);

    client.move_actor_377(
        false,
        local,
        &ActorMovement377::Teleport {
            plane: Some(0),
            x: 1,
            z: 0,
            jump: true,
        },
    );
    assert_eq!(client.local_player_teleport_watermark, 1);

    client.players[0] = Some(Box::new(ClientPlayer::default()));
    client.move_actor_377(
        false,
        0,
        &ActorMovement377::Teleport {
            plane: Some(1),
            x: 2,
            z: 0,
            jump: true,
        },
    );
    assert_eq!(client.local_player_teleport_watermark, 1);
}

#[test]
fn appearance_keeps_signed_377_icons_and_last_nonzero_team() {
    use crate::client::packet_377::entity_377::{DataTransform377, TransformedBytes377};
    use crate::config::ObjType;

    let cache = Cache {
        objs: vec![
            ObjType {
                team: 2,
                ..ObjType::default()
            },
            ObjType::default(),
            ObjType {
                team: 9,
                ..ObjType::default()
            },
        ],
        ..Cache::default()
    };

    let mut equipment = [None; 12];
    equipment[0] = Some(512);
    equipment[1] = Some(513);
    equipment[2] = Some(514);
    equipment[3] = Some(65_535);
    let appearance = PlayerAppearance377 {
        raw: TransformedBytes377 {
            wire: &[],
            transform: DataTransform377::Reverse,
        },
        gender: 0,
        head_icon: -1,
        skull_icon: 8,
        equipment,
        npc_transform: None,
        body_colours: [0; 5],
        sequences: [None; 7],
        username_base37: 1,
        combat_level: 1,
        skill_level: 0,
    };
    let mut player = ClientPlayer {
        headicons: u8::MAX,
        team: 77,
        ..ClientPlayer::default()
    };

    apply_appearance_377(&mut player, &appearance, &cache);

    assert_eq!(player.headicons, 0);
    assert_eq!(player.pk_icon_377, -1);
    assert_eq!(player.prayer_icon_377, 8);
    assert_eq!(player.team, 9);
    assert_eq!(&player.appearance[..4], &[512, 513, 514, 65_535]);
}

#[test]
fn appearance_scalar_storage_preserves_complete_byte_domains() {
    use crate::client::packet_377::entity_377::{DataTransform377, TransformedBytes377};
    use crate::config::ObjType;

    let cache = Cache {
        objs: vec![ObjType {
            team: 255,
            ..ObjType::default()
        }],
        ..Cache::default()
    };
    let mut equipment = [None; 12];
    equipment[0] = Some(512);
    let appearance = PlayerAppearance377 {
        raw: TransformedBytes377 {
            wire: &[],
            transform: DataTransform377::Reverse,
        },
        gender: 0,
        head_icon: -128,
        skull_icon: 127,
        equipment,
        npc_transform: None,
        body_colours: [0; 5],
        sequences: [None; 7],
        username_base37: 1,
        combat_level: 1,
        skill_level: 0,
    };
    let mut player = ClientPlayer::default();
    apply_appearance_377(&mut player, &appearance, &cache);
    assert_eq!(player.pk_icon_377, -128);
    assert_eq!(player.prayer_icon_377, 127);
    assert_eq!(player.team, 255);
}
