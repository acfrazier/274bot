use std::sync::Arc;

use api::obj_names::ItemDefView;
use api::selected::ClientRevision;
use api::snapshot::{
    ActorKind, ActorTargetView, ActorView, GameSnapshot, HitmarkView, HitmarksView,
    ItemActionFamily, ItemContainer, ItemView, LocalPlayerView, NpcView, PlayerView, SceneView,
    SideTabView, StatView, VarpView, WidgetKind, WidgetRoot, WidgetView, WorldStateView, WorldTile,
};
use client::client::{Client, ClientConfig};
use client::config::Cache;
use client::io::Isaac;
use host::SlotInput;
use script::combat::schedule::OpKind;
use script::combat::CombatTables;

use super::action_items::{first_cure_or_boost_potion, sorted_nearby_npcs};
use super::*;

fn r289_tables() -> Option<Arc<CombatTables>> {
    let data = match api::game_data::for_revision(ClientRevision::R289) {
        Ok(data) => data,
        Err(api::game_data::GameDataError::LocalDataUnavailable)
            if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
                || api::test_support::no_local_game_data() =>
        {
            return None;
        }
        Err(err) => panic!("embedded 289 game data: {err}"),
    };
    Some(CombatTables::build(data).expect("289 combat tables"))
}

fn offline_client() -> Client {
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
    client.ingame = true;
    client.scene_state = 2;
    client.out.random = Some(Isaac::new(&[1, 2, 3, 4]));
    client
}

fn make_inv_item(id: i32, name: &str, slot: i32, op1: &str) -> ItemView {
    ItemView {
        def: ItemDefView {
            id,
            name: Some(name.to_owned()),
            stackable: false,
            members: true,
            base_value: 100,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        container: ItemContainer::Inventory,
        action_family: ItemActionFamily::Held,
        slot,
        count: 1,
        actions: vec![
            Some(op1.to_owned()),
            Some("Wield".to_owned()),
            None,
            None,
            Some("Drop".to_owned()),
        ],
        component_id: 3214,
    }
}

struct NpcSeed {
    index: usize,
    type_id: usize,
    size: i32,
    tile: WorldTile,
    target_player: usize,
    attackable: bool,
}

fn make_npc(seed: NpcSeed) -> NpcView {
    let actions = if seed.attackable {
        vec![None, Some("Attack".to_owned())]
    } else {
        Vec::new()
    };
    NpcView {
        index: seed.index,
        r#type: Some(seed.type_id),
        name: Some("Kalphite".to_owned()),
        actions,
        tile: seed.tile,
        distance: 1,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: 0,
        health: 255,
        total_health: 255,
        face_entity: -1,
        target: Some(ActorTargetView {
            kind: ActorKind::Player,
            index: seed.target_player,
        }),
        moving: false,
        running: false,
        in_combat: true,
        level: 333,
        size: seed.size,
        network: seed.tile,
        x: 0,
        z: 0,
        yaw: 0,
    }
}

fn seed_kq_chamber_snapshot(kq_type: usize, tables: &CombatTables) -> GameSnapshot {
    let mut snap = GameSnapshot::new();
    snap.seed_ingame(2);
    snap.seed_tick(10);
    let ego = WorldTile::new(3484, 9498, 0);
    snap.seed_tile(ego);
    snap.seed_world(WorldStateView {
        map_base_x: 3440,
        map_base_z: 9456,
        level: 0,
        members: true,
        multi_combat: true,
        player_count: 4,
        npc_count: 8,
        cycle: 300,
    });
    snap.seed_scene(SceneView {
        available: true,
        base_x: 3440,
        base_z: 9456,
        level: 0,
        width: 104,
        height: 104,
        collision_flags: vec![0i32; 104 * 104].into(),
    });
    seed_kq_local_and_stats(&mut snap, ego);
    seed_kq_gear_and_prayers(&mut snap, tables);
    seed_kq_and_worker_swarm(&mut snap, ego, kq_type);
    snap
}

fn seed_kq_local_and_stats(snap: &mut GameSnapshot, ego: WorldTile) {
    let stats: Vec<StatView> = (0..7)
        .map(|idx| StatView {
            index: idx,
            name: api::snapshot::stat_name(idx as usize).to_owned(),
            effective: 99,
            base: 99,
            xp: 14_000_000,
            used: true,
        })
        .collect();
    snap.seed_stats(stats);
    snap.seed_varps(vec![
        VarpView {
            index: 147,
            value: 6,
        },
        VarpView {
            index: 300,
            value: 250,
        },
        VarpView {
            index: 301,
            value: 0,
        },
    ]);
    let actor = ActorView {
        name: Some("bob".to_owned()),
        actions: Vec::new(),
        tile: ego,
        distance: 0,
        animation: -1,
        animation_frame: 0,
        pose_animation: 808,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: 0,
        health: 99,
        total_health: 99,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: true,
    };
    snap.seed_local_player(LocalPlayerView {
        player: PlayerView {
            index: 2,
            actor,
            network: ego,
            combat_level: 126,
            skill_level: 0,
            headicons: 0,
            weapon: Some(1432),
        },
        energy: 100,
        weight: 20,
        animation_update: None,
    });
}

fn seed_kq_gear_and_prayers(snap: &mut GameSnapshot, tables: &CombatTables) {
    snap.seed_inventory(
        vec![
            make_inv_item(861, "Magic shortbow", 0, "Wield"),
            make_inv_item(1434, "Dragon mace", 1, "Wield"),
            make_inv_item(385, "Shark", 2, "Eat"),
            make_inv_item(3144, "Cooked karambwan", 3, "Eat"),
            make_inv_item(2434, "Prayer potion(4)", 4, "Drink"),
            make_inv_item(2436, "Super attack(4)", 5, "Drink"),
            make_inv_item(2440, "Super strength(4)", 6, "Drink"),
            make_inv_item(2448, "Superantipoison(4)", 7, "Drink"),
        ],
        28,
    );
    let mut mace = make_inv_item(1432, "Rune mace", 3, "Remove");
    mace.container = ItemContainer::Equipment;
    mace.component_id = 1688;
    snap.seed_equipment(vec![mace]);
    let prot_magic_com = tables
        .prayer(script::combat::tables::PrayerRole::Protect, 0)
        .map_or(5621, |p| p.button_com);
    snap.seed_side_tabs(
        vec![SideTabView {
            index: 5,
            root_component_id: 5608,
            available: true,
            active: true,
            visible: true,
            widgets: vec![make_button_widget(prot_magic_com)],
        }],
        5,
    );
}

fn make_button_widget(component_id: i32) -> WidgetView {
    WidgetView {
        kind: WidgetKind::Widget,
        component_id,
        layer_id: 5608,
        parent_id: -1,
        root_component_id: 5608,
        root: WidgetRoot::Side,
        type_: 5,
        button_type: 1,
        client_code: 0,
        x: 0,
        y: 0,
        width: 32,
        height: 32,
        scroll_height: 0,
        scroll_position: 0,
        inventory_ready: false,
        hidden: false,
        text: None,
        alternate_text: None,
        button_text: Some("Activate".to_owned()),
        target_verb: None,
        target_base: None,
        target_mask: 0,
        model_type: 0,
        model_id: -1,
        alternate_model_type: 0,
        alternate_model_id: -1,
        scripts: None,
        script_comparators: None,
        script_operands: None,
        varp_bindings: Vec::new(),
        colour: 0,
        actions: vec![Some("Activate".to_owned())],
        items: Vec::new(),
    }
}

fn seed_kq_and_worker_swarm(snap: &mut GameSnapshot, ego: WorldTile, kq_type: usize) {
    let mut npcs = Vec::with_capacity(8);
    for k in 0..6 {
        npcs.push(make_npc(NpcSeed {
            index: 10 + k,
            type_id: 1156,
            size: 2,
            tile: WorldTile::new(ego.x - 1, ego.z + (k as i32) - 2, 0),
            target_player: 2,
            attackable: true,
        }));
    }
    npcs.push(make_npc(NpcSeed {
        index: 50,
        type_id: 1159,
        size: 5,
        tile: WorldTile::new(ego.x - 1, ego.z - 1, 0),
        target_player: 2,
        attackable: false,
    }));
    npcs.push(make_npc(NpcSeed {
        index: 99,
        type_id: kq_type,
        size: 5,
        tile: WorldTile::new(3474, 9496, 0),
        target_player: 1,
        attackable: true,
    }));
    snap.seed_npcs(npcs);
}

#[test]
fn kq_phase1_and_phase2_are_distinguishable_in_obs2196_and_outrank_worker_swarm() {
    let Some(tables) = r289_tables() else {
        return;
    };
    let client = offline_client();
    let cd = SlotCooldowns::default();
    let snap_p1 = seed_kq_chamber_snapshot(1158, &tables);
    let snap_p2 = seed_kq_chamber_snapshot(1160, &tables);

    let obs_p1 = encode_obs2196(ObsEncodeInput {
        snapshot: &snap_p1,
        client: &client,
        tables: &tables,
        cooldowns: &cd,
        wilderness_level: 0,
        friendly: None,
    });
    let obs_p2 = encode_obs2196(ObsEncodeInput {
        snapshot: &snap_p2,
        client: &client,
        tables: &tables,
        cooldowns: &cd,
        wilderness_level: 0,
        friendly: None,
    });
    assert_eq!(obs_p1.as_bytes().len(), 2196);
    assert_ne!(obs_p1.sha256_hex(), obs_p2.sha256_hex());

    let f1 = obs_p1.f32_slice();
    let f2 = obs_p2.f32_slice();
    assert_eq!(f1[172 + 4], 1.0);
    assert_eq!(f1[172 + 8], 1.0);
    assert_eq!([f1[172 + 9], f1[172 + 10]], [1.0, -1.0]);
    assert_eq!([f2[172 + 9], f2[172 + 10]], [-1.0, 1.0]);
    assert!((f1[184 + 4] - 0.4).abs() < 1e-6);
    assert_eq!([f1[184 + 9], f1[184 + 10]], [1.0, 0.0]);
    verify_small_attacker_outranks_medium_bystander(&tables);
}

fn verify_small_attacker_outranks_medium_bystander(tables: &CombatTables) {
    let mut snap = GameSnapshot::new();
    let ego = WorldTile::new(3200, 3200, 0);
    snap.seed_tile(ego);
    seed_kq_local_and_stats(&mut snap, ego);
    snap.seed_npcs(vec![
        make_npc(NpcSeed {
            index: 10,
            type_id: 1156,
            size: 2,
            tile: WorldTile::new(3201, 3200, 0),
            target_player: 1,
            attackable: true,
        }),
        make_npc(NpcSeed {
            index: 11,
            type_id: 123,
            size: 1,
            tile: WorldTile::new(3203, 3200, 0),
            target_player: 2,
            attackable: true,
        }),
    ]);
    let ordered = sorted_nearby_npcs(&snap, tables);
    assert_eq!(ordered[0].index, 11);
    assert_eq!(ordered[1].index, 10);

    // Size-5 boss (KQ 1158) must always outrank an actively meleeing size-4 Guardian (1157).
    snap.seed_npcs(vec![
        make_npc(NpcSeed {
            index: 20,
            type_id: 1157,
            size: 4,
            tile: WorldTile::new(3201, 3200, 0),
            target_player: 2,
            attackable: true,
        }),
        make_npc(NpcSeed {
            index: 21,
            type_id: 1158,
            size: 5,
            tile: WorldTile::new(3210, 3200, 0),
            target_player: 1,
            attackable: true,
        }),
    ]);
    let boss_order = sorted_nearby_npcs(&snap, tables);
    assert_eq!(boss_order[0].index, 21);
    assert_eq!(boss_order[1].index, 20);
}

#[test]
fn pvm_one_tick_switches_consecutive_dmace_specs_and_boost_cure_potions_work() {
    let Some(tables) = r289_tables() else {
        return;
    };
    let mut snap = seed_kq_chamber_snapshot(1158, &tables);
    let mut client = offline_client();
    let slot_input = SlotInput::new();
    let _observer = bind_lockstep_observer(&mut client, &slot_input);
    let mut cd = SlotCooldowns::default();

    let mask = compute_action_mask(&snap, &tables, &cd, 0);
    assert!(mask[19] && mask[20] && mask[21] && mask[22]);
    assert!(mask[32] && mask[34] && mask[40]);

    let dmace_rep = decode_and_dispatch_action(
        GymAction::new(0, 0, 3, 4, 5).expect("1-tick dmace spec + prot magic + attack KQ"),
        ActionDispatchCtx {
            client: &mut client,
            snapshot: &snap,
            tables: &tables,
            cooldowns: &mut cd,
            wilderness_level: 0,
            world: None,
            retreat_anchor: None,
            friendly: None,
        },
    )
    .expect("dispatch dmace spec");
    assert_eq!(dmace_rep.switch_sent, 2);
    assert!(dmace_rep.pray_sent && dmace_rep.terminal_op_sent);
    assert!(dmace_rep.user_events_emitted <= MAX_USER_EVENTS_PER_TICK);
    assert!(!cd.schedule.ready(OpKind::Attack, 5) && cd.schedule.ready(OpKind::Attack, 6));

    verify_worn_dmace_rearm_and_msb_switch(&mut snap, &mut client, &tables);
    verify_boost_and_poison_cure_selection(&mut snap, &tables);
}

fn verify_worn_dmace_rearm_and_msb_switch(
    snap: &mut GameSnapshot,
    client: &mut Client,
    tables: &CombatTables,
) {
    let mut worn_dmace = make_inv_item(1434, "Dragon mace", 3, "Remove");
    worn_dmace.container = ItemContainer::Equipment;
    worn_dmace.component_id = 1688;
    snap.seed_equipment(vec![worn_dmace]);
    snap.seed_inventory(
        vec![
            make_inv_item(861, "Magic shortbow", 0, "Wield"),
            make_inv_item(1432, "Rune mace", 1, "Wield"),
        ],
        28,
    );
    let mut cd = SlotCooldowns::default();
    let mask = compute_action_mask(snap, tables, &cd, 0);
    assert!(mask[31] && mask[32] && mask[34] && mask[40]);

    let rearm = decode_and_dispatch_action(
        GymAction::new(0, 0, 0, 4, 5).expect("rearm worn dmace + attack KQ"),
        ActionDispatchCtx {
            client,
            snapshot: snap,
            tables,
            cooldowns: &mut cd,
            wilderness_level: 0,
            world: None,
            retreat_anchor: None,
            friendly: None,
        },
    )
    .expect("rearm dispatch");
    assert_eq!(rearm.switch_sent, 1);
    assert!(rearm.terminal_op_sent && !cd.schedule.ready(OpKind::Attack, 5));
    assert!(cd.schedule.ready(OpKind::Attack, 6));

    let mut cd_rng = SlotCooldowns::default();
    let msb = decode_and_dispatch_action(
        GymAction::new(0, 0, 0, 2, 5).expect("1-tick MSB switch + attack KQ"),
        ActionDispatchCtx {
            client,
            snapshot: snap,
            tables,
            cooldowns: &mut cd_rng,
            wilderness_level: 0,
            world: None,
            retreat_anchor: None,
            friendly: None,
        },
    )
    .expect("msb dispatch");
    assert_eq!(msb.switch_sent, 1);
    assert!(msb.terminal_op_sent && !cd_rng.schedule.ready(OpKind::Attack, 3));
    assert!(cd_rng.schedule.ready(OpKind::Attack, 4));
}

fn verify_boost_and_poison_cure_selection(snap: &mut GameSnapshot, tables: &CombatTables) {
    snap.seed_inventory(
        vec![
            make_inv_item(2436, "Super attack(4)", 0, "Drink"),
            make_inv_item(2440, "Super strength(4)", 1, "Drink"),
            make_inv_item(2448, "Superantipoison(4)", 2, "Drink"),
        ],
        28,
    );
    let mut stats: Vec<StatView> = snap.stats().to_vec();
    stats[0].effective = 118;
    snap.seed_stats(stats);
    let pick_str = first_cure_or_boost_potion(snap, tables).expect("unboosted strength pot");
    assert_eq!(pick_str.def.id, 2440);

    let zero = HitmarkView {
        value: 0,
        kind: 0,
        cycle: 0,
    };
    snap.seed_hitmarks(HitmarksView {
        marks: [
            HitmarkView {
                value: 6,
                kind: 2,
                cycle: 340,
            },
            zero,
            zero,
            zero,
        ],
        loop_cycle: 300,
    });
    let no_double_dose =
        first_cure_or_boost_potion(snap, tables).expect("stale poison splat must not double-dose");
    assert_eq!(no_double_dose.def.id, 2440);

    snap.seed_hitmarks(HitmarksView {
        marks: [
            HitmarkView {
                value: 6,
                kind: 2,
                cycle: 370,
            },
            zero,
            zero,
            zero,
        ],
        loop_cycle: 300,
    });
    let pick_cure = first_cure_or_boost_potion(snap, tables).expect("current-tick poison cure pot");
    assert_eq!(pick_cure.def.id, 2448);
}
