use std::sync::Arc;

use api::obj_names::ItemDefView;
use api::selected::ClientRevision;
use api::snapshot::{
    ActorKind, ActorTargetView, ActorView, GameSnapshot, ItemActionFamily, ItemContainer, ItemView,
    LocalPlayerView, NpcView, PlayerView, StatView, VarpView, WorldTile,
};
use client_adapter::client_types::ClientConfig;
use client_adapter::config::Cache;
use client_adapter::Client;
use script::combat::CombatTables;

use super::{
    encode_obs_v3_with_target, ObsV3, OBS_V3_BYTE_LEN, OBS_V3_EXTRA_F32_LEN, OBS_V3_F32_LEN,
};
use crate::lockstep_gym::{GymAction, ObsEncodeInput, SlotCooldowns, OBS_F32_LEN};

fn build_r289_tables() -> Option<Arc<CombatTables>> {
    let data = match api::game_data::for_revision(ClientRevision::R289) {
        Ok(data) => data,
        Err(api::game_data::GameDataError::LocalDataUnavailable)
            if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
                || api::test_support::no_local_game_data() =>
        {
            return None;
        }
        Err(error) => panic!("embedded 289 game data: {error}"),
    };
    Some(CombatTables::build(data).expect("289 combat tables"))
}

fn build_offline_r289_client() -> Client {
    let mut client = Client::from_shared_with_revision(
        ClientConfig {
            host: "127.0.0.1".to_owned(),
            port: 43594,
            cache_dir: String::new(),
            members: true,
            lowmem: false,
        },
        Arc::new(Cache::default()),
        Arc::new(Vec::new()),
        Vec::new(),
        ClientRevision::R289,
    );
    client.set_draw(false);
    client
}

fn make_stats(hp: i32, max_hp: i32, pray: i32, max_pray: i32) -> Vec<StatView> {
    (0..7)
        .map(|idx| StatView {
            index: idx,
            name: api::snapshot::stat_name(idx as usize).to_owned(),
            effective: match idx {
                3 => hp,
                5 => pray,
                _ => 40,
            },
            base: match idx {
                3 => max_hp,
                5 => max_pray,
                _ => 40,
            },
            xp: 0,
            used: true,
        })
        .collect()
}

fn make_actor(
    name: &str,
    tile: WorldTile,
    target: Option<ActorTargetView>,
    spot: (i32, i32),
) -> ActorView {
    ActorView {
        name: Some(name.to_owned()),
        actions: vec![None, Some("Attack".to_owned())],
        tile,
        distance: 1,
        animation: -1,
        animation_frame: 0,
        pose_animation: 808,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: spot.0,
        spot_animation_stamp: spot.1,
        health: 10,
        total_health: 10,
        face_entity: -1,
        target,
        moving: false,
        running: false,
        in_combat: true,
    }
}

fn make_npc(index: usize, npc_type: usize, name: &str) -> NpcView {
    NpcView {
        index,
        r#type: Some(npc_type),
        name: Some(name.to_owned()),
        actions: vec![None, Some("Attack".to_owned())],
        tile: WorldTile::new(3001, 3370, 0),
        distance: 1,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: 0,
        health: 10,
        total_health: 10,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: true,
        level: 10,
        size: 1,
        network: WorldTile::new(3001, 3370, 0),
        x: 0,
        z: 0,
        yaw: 0,
    }
}

fn make_item(id: i32, name: &str, slot: i32) -> ItemView {
    ItemView {
        def: ItemDefView {
            id,
            name: Some(name.to_owned()),
            stackable: false,
            members: true,
            base_value: 10,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        container: ItemContainer::Inventory,
        action_family: ItemActionFamily::Held,
        slot,
        count: 1,
        actions: vec![Some("Eat".to_owned())],
        component_id: 3214,
    }
}

struct SnapshotSeed {
    hp: i32,
    max_hp: i32,
    pray: i32,
    max_pray: i32,
    local_target: Option<ActorTargetView>,
    local_spot: (i32, i32),
    npcs: Vec<NpcView>,
    players: Vec<PlayerView>,
    varps: Vec<VarpView>,
    inventory: Vec<ItemView>,
}

fn seed_snapshot(s: SnapshotSeed) -> GameSnapshot {
    let mut snap = GameSnapshot::new();
    snap.seed_ingame(2);
    snap.seed_tile(WorldTile::new(3000, 3370, 0));
    snap.seed_stats(make_stats(s.hp, s.max_hp, s.pray, s.max_pray));
    snap.seed_varps(s.varps);
    snap.seed_inventory(s.inventory, 28);
    snap.seed_local_player(LocalPlayerView {
        player: PlayerView {
            index: 1,
            actor: make_actor(
                "alice",
                WorldTile::new(3000, 3370, 0),
                s.local_target,
                s.local_spot,
            ),
            network: WorldTile::new(3000, 3370, 0),
            combat_level: 10,
            skill_level: 0,
            headicons: 0,
            weapon: None,
        },
        energy: 100,
        weight: 0,
        animation_update: None,
    });
    snap.seed_npcs(s.npcs);
    snap.seed_players(s.players);
    snap
}

#[test]
fn obs_v3_encodes_scale_invariant_hp_ratio_for_10hp_vs_10_of_99() {
    let Some(tables) = build_r289_tables() else {
        return;
    };
    let client = build_offline_r289_client();
    let cooldowns = SlotCooldowns::default();

    let gardener = make_npc(4, 1217, "Gardener");
    let snap_10_10 = seed_snapshot(SnapshotSeed {
        hp: 10,
        max_hp: 10,
        pray: 1,
        max_pray: 1,
        local_target: Some(ActorTargetView {
            kind: ActorKind::Npc,
            index: 4,
        }),
        local_spot: (-1, 0),
        npcs: vec![gardener.clone()],
        players: Vec::new(),
        varps: vec![VarpView {
            index: 108,
            value: 3,
        }],
        inventory: vec![make_item(315, "Shrimps", 0)],
    });
    let snap_10_99 = seed_snapshot(SnapshotSeed {
        hp: 10,
        max_hp: 99,
        pray: 43,
        max_pray: 99,
        local_target: None,
        local_spot: (-1, 0),
        npcs: vec![gardener],
        players: Vec::new(),
        varps: Vec::new(),
        inventory: Vec::new(),
    });

    let o10 = encode_obs_v3_with_target(
        ObsEncodeInput {
            snapshot: &snap_10_10,
            client: &client,
            tables: &tables,
            cooldowns: &cooldowns,
            wilderness_level: 0,
            friendly: None,
        },
        Some(1217),
    );
    let o99 = encode_obs_v3_with_target(
        ObsEncodeInput {
            snapshot: &snap_10_99,
            client: &client,
            tables: &tables,
            cooldowns: &cooldowns,
            wilderness_level: 0,
            friendly: None,
        },
        Some(1217),
    );

    assert_eq!(o10.as_bytes().len(), OBS_V3_BYTE_LEN);
    assert_eq!(o10.f32_slice().len(), OBS_V3_F32_LEN);
    assert_eq!(o10.extra_f32_slice().len(), OBS_V3_EXTRA_F32_LEN);
    assert_eq!(ObsV3::from_bytes(o10.as_bytes()), Some(o10.clone()));

    let e10 = o10.extra_f32_slice();
    let e99 = o99.extra_f32_slice();
    assert!((e10[0] - 1.0).abs() < 1e-6);
    assert!((e10[2] - 0.0).abs() < 1e-6);
    assert!(
        (e10[3] - 0.3).abs() < 1e-6,
        "shrimp heals 3/10 = 0.30 of bar"
    );
    assert_eq!(e10[10], 1.0, "autocast varp 108 == 3 must report armed");
    assert_eq!(e10[11], 1.0, "local player targeting NPC slot 0");
    assert_eq!(e10[19], 1.0, "target_is_npc");

    assert!((e99[0] - (10.0 / 99.0)).abs() < 1e-6);
    assert!((e99[1] - (43.0 / 99.0)).abs() < 1e-6);
    assert!((e99[2] - (89.0 / 99.0)).abs() < 1e-6);
    assert_eq!(e99[10], 0.0);
    assert_eq!(e99[11], 0.0);
}

#[test]
fn obs_v3_separates_ranged_and_magic_npc_threats_and_tracks_temporal_and_freeze_state() {
    let Some(tables) = build_r289_tables() else {
        return;
    };
    let client = build_offline_r289_client();

    for (npc_id, name, dist_x, exp_mel, exp_rng, exp_mag) in [
        (1007usize, "Zamorak wizard", 1, 0.0f32, 0.0f32, 1.0f32),
        (1555usize, "Arrg", 1, 1.0, 0.0, 0.0),
        (1555usize, "Arrg", 4, 1.0, 1.0, 0.0),
        (1556usize, "Arrg", 1, 1.0, 1.0, 0.0),
        (1472usize, "Jungle demon", 1, 1.0, 0.0, 1.0),
    ] {
        let mut npc = make_npc(9, npc_id, name);
        npc.tile.x = 3000 + dist_x;
        npc.network.x = 3000 + dist_x;
        let snap = seed_snapshot(SnapshotSeed {
            hp: 40,
            max_hp: 40,
            pray: 43,
            max_pray: 43,
            local_target: None,
            local_spot: (-1, 0),
            npcs: vec![npc],
            players: Vec::new(),
            varps: Vec::new(),
            inventory: Vec::new(),
        });
        let obs = encode_obs_v3_with_target(
            ObsEncodeInput {
                snapshot: &snap,
                client: &client,
                tables: &tables,
                cooldowns: &SlotCooldowns::default(),
                wilderness_level: 0,
                friendly: None,
            },
            Some(npc_id as i32),
        );
        let ex = obs.extra_f32_slice();
        assert_eq!(
            (ex[13], ex[14], ex[15]),
            (exp_mel, exp_rng, exp_mag),
            "unconflated threat flags mismatch for {name}"
        );
    }

    let mut cd = SlotCooldowns {
        episode_tick: 10,
        last_attack_tick: Some(8),
        last_action: GymAction {
            move_op: 17,
            consume_op: 2,
            pray_op: 3,
            equip_op: 4,
            combat_op: 12,
        },
        ..Default::default()
    };
    let opponent = PlayerView {
        index: 2,
        actor: make_actor("bob", WorldTile::new(3002, 3550, 0), None, (181, 7)),
        network: WorldTile::new(3002, 3550, 0),
        combat_level: 90,
        skill_level: 0,
        headicons: 1 << 3,
        weapon: Some(1387),
    };
    let pvp_snap = seed_snapshot(SnapshotSeed {
        hp: 70,
        max_hp: 99,
        pray: 60,
        max_pray: 70,
        local_target: Some(ActorTargetView {
            kind: ActorKind::Player,
            index: 2,
        }),
        local_spot: (179, 5),
        npcs: Vec::new(),
        players: vec![opponent],
        varps: Vec::new(),
        inventory: Vec::new(),
    });
    cd.observe_post_tick(&pvp_snap, &tables);

    let obs = encode_obs_v3_with_target(
        ObsEncodeInput {
            snapshot: &pvp_snap,
            client: &client,
            tables: &tables,
            cooldowns: &cd,
            wilderness_level: 10,
            friendly: None,
        },
        None,
    );
    assert_eq!(
        obs.to_obs2196().f32_slice(),
        &obs.f32_slice()[..OBS_F32_LEN]
    );
    let ex = obs.extra_f32_slice();
    assert!((ex[4] - (2.0 / 8.0)).abs() < 1e-6);
    assert!((ex[5] - 1.0).abs() < 1e-6);
    assert!((ex[9] - (12.0 / 15.0)).abs() < 1e-6);
    assert_eq!(ex[11], 1.0);
    assert_eq!((ex[13], ex[14], ex[15]), (0.0, 0.0, 1.0));
    assert!((ex[16] - 1.0).abs() < 1e-6, "self Entangle 24/24");
    assert!((ex[17] - (8.0 / 24.0)).abs() < 1e-6, "opponent Bind 8/24");
    assert_eq!(ex[18], 1.0);
    assert_eq!(ex[19], 0.0);
}

#[test]
fn obs_v3_tracks_npc_freeze_and_evicts_soonest_expiring_remote_freeze() {
    let Some(tables) = build_r289_tables() else {
        return;
    };
    let client = build_offline_r289_client();

    let mut npc = make_npc(11, 221, "Black Knight Titan");
    npc.spot_animation = 180;
    npc.spot_animation_stamp = 42;
    let npc_snap = seed_snapshot(SnapshotSeed {
        hp: 40,
        max_hp: 40,
        pray: 43,
        max_pray: 43,
        local_target: None,
        local_spot: (-1, 0),
        npcs: vec![npc],
        players: Vec::new(),
        varps: Vec::new(),
        inventory: Vec::new(),
    });
    let mut cd = SlotCooldowns {
        episode_tick: 5,
        ..Default::default()
    };
    cd.observe_post_tick(&npc_snap, &tables);
    let obs = encode_obs_v3_with_target(
        ObsEncodeInput {
            snapshot: &npc_snap,
            client: &client,
            tables: &tables,
            cooldowns: &cd,
            wilderness_level: 0,
            friendly: None,
        },
        Some(221),
    );
    assert!((obs.extra_f32_slice()[17] - (16.0 / 24.0)).abs() < 1e-6);

    let mut players = Vec::new();
    for idx in 2..=10usize {
        let (spot, stamp) = if idx == 4 {
            (181, 100)
        } else {
            (179, 100 + idx as i32)
        };
        players.push(PlayerView {
            index: idx,
            actor: make_actor("p", WorldTile::new(3002, 3550, 0), None, (spot, stamp)),
            network: WorldTile::new(3002, 3550, 0),
            combat_level: 80,
            skill_level: 0,
            headicons: 0,
            weapon: None,
        });
    }
    let swarm_snap = seed_snapshot(SnapshotSeed {
        hp: 70,
        max_hp: 99,
        pray: 70,
        max_pray: 70,
        local_target: None,
        local_spot: (-1, 0),
        npcs: Vec::new(),
        players,
        varps: Vec::new(),
        inventory: Vec::new(),
    });
    let mut cd2 = SlotCooldowns {
        episode_tick: 10,
        ..Default::default()
    };
    cd2.observe_post_tick(&swarm_snap, &tables);
    assert_eq!(cd2.player_frozen_rem(2), 24);
    assert_eq!(
        cd2.player_frozen_rem(4),
        0,
        "soonest-expiring Bind(8t) must be evicted, not slot 0 Entangle(24t)"
    );
    assert_eq!(cd2.player_frozen_rem(10), 24);
}
