use std::collections::BTreeMap;
#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::UnixListener;
use std::sync::Arc;
use std::time::Duration;

use crate::SlotInput;
use api::obj_names::ItemDefView;
use api::selected::ClientRevision;
use api::snapshot::{
    ActorKind, ActorTargetView, ActorView, AnimationUpdateView, GameSnapshot, HitmarkView,
    HitmarksView, ItemActionFamily, ItemContainer, ItemView, LocalPlayerView, NpcView, PlayerView,
    ProjectileView, SceneView, SideTabView, StatView, VarpView, WidgetKind, WidgetRoot, WidgetView,
    WorldStateView, WorldTile,
};
use client_adapter::client_types::ClientConfig;
use client_adapter::config::Cache;
use client_adapter::io::Isaac;
use client_adapter::Client;
use script::combat::CombatTables;

use super::*;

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
    client.as_raw_mut().ingame = true;
    client.as_raw_mut().scene_state = 2;
    client.as_raw_mut().out.random = Some(Isaac::new(&[11, 22, 33, 44]));
    client
}

fn make_item(id: i32, name: &str, slot: i32, count: i32, op1: &str) -> ItemView {
    ItemView {
        def: ItemDefView {
            id,
            name: Some(name.to_owned()),
            stackable: count > 1,
            members: true,
            base_value: 100,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        container: ItemContainer::Inventory,
        action_family: ItemActionFamily::Held,
        slot,
        count,
        actions: vec![
            Some(op1.to_owned()),
            Some("Wield".to_owned()),
            None,
            Some("Rub".to_owned()),
            Some("Drop".to_owned()),
        ],
        component_id: 3214,
    }
}

fn make_prayer_widget(component_id: i32) -> WidgetView {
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

fn seed_combat_snapshot(tables: &CombatTables) -> GameSnapshot {
    let mut snap = GameSnapshot::new();
    snap.seed_ingame(2);
    snap.seed_tick(12);
    snap.seed_tile(WorldTile::new(3133, 3542, 0));
    snap.seed_runenergy(85);
    snap.seed_world(WorldStateView {
        map_base_x: 3088,
        map_base_z: 3496,
        level: 0,
        members: true,
        multi_combat: true,
        player_count: 2,
        npc_count: 1,
        cycle: 360,
    });
    let mut flags = vec![0i32; 104 * 104];
    flags[45 * 104 + 46] = 0x1234;
    snap.seed_scene(SceneView {
        available: true,
        base_x: 3088,
        base_z: 3496,
        level: 0,
        width: 104,
        height: 104,
        collision_flags: flags.into(),
    });
    let stats: Vec<StatView> = (0..7)
        .map(|idx| StatView {
            index: idx,
            name: api::snapshot::stat_name(idx as usize).to_owned(),
            effective: if idx == 3 { 62 } else { 70 },
            base: if idx == 5 { 43 } else { 70 },
            xp: 750_000,
            used: true,
        })
        .collect();
    snap.seed_stats(stats);
    snap.seed_varps(vec![
        VarpView {
            index: 43,
            value: 1,
        },
        VarpView {
            index: 91,
            value: 1,
        },
        VarpView {
            index: 97,
            value: 1,
        },
        VarpView {
            index: 173,
            value: 1,
        },
        VarpView {
            index: 300,
            value: 1000,
        },
        VarpView {
            index: 301,
            value: 1,
        },
    ]);
    seed_actors_and_items(&mut snap, tables);
    snap
}

fn seed_actors_and_items(snap: &mut GameSnapshot, tables: &CombatTables) {
    let actor = ActorView {
        name: Some("alice".to_owned()),
        actions: Vec::new(),
        tile: WorldTile::new(3133, 3542, 0),
        distance: 0,
        animation: -1,
        animation_frame: 0,
        pose_animation: 808,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: 0,
        health: 20,
        total_health: 30,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: true,
    };
    snap.seed_local_player(LocalPlayerView {
        player: PlayerView {
            index: 1,
            actor: actor.clone(),
            network: WorldTile::new(3133, 3542, 0),
            combat_level: 88,
            skill_level: 0,
            headicons: 1,
            weapon: Some(1333),
        },
        energy: 85,
        weight: 16,
        animation_update: None,
    });
    snap.seed_players(vec![PlayerView {
        index: 2,
        actor: ActorView {
            name: Some("bob".to_owned()),
            actions: vec![None, Some("Attack".to_owned())],
            tile: WorldTile::new(3134, 3542, 0),
            distance: 1,
            target: Some(ActorTargetView {
                kind: ActorKind::Player,
                index: 1,
            }),
            ..actor
        },
        network: WorldTile::new(3134, 3542, 0),
        combat_level: 89,
        skill_level: 0,
        headicons: 9,
        weapon: Some(853),
    }]);
    snap.seed_npcs(vec![NpcView {
        index: 5,
        r#type: Some(123),
        name: Some("Hobgoblin".to_owned()),
        actions: vec![None, Some("Attack".to_owned())],
        tile: WorldTile::new(3135, 3543, 0),
        distance: 2,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: 0,
        health: 15,
        total_health: 29,
        face_entity: -1,
        target: Some(ActorTargetView {
            kind: ActorKind::Player,
            index: 1,
        }),
        moving: false,
        running: false,
        in_combat: true,
        level: 42,
        size: 1,
        network: WorldTile::new(3135, 3543, 0),
        x: 0,
        z: 0,
        yaw: 0,
    }]);
    snap.seed_hitmarks(HitmarksView {
        marks: [
            HitmarkView {
                value: 11,
                kind: 1,
                cycle: 400,
            },
            HitmarkView {
                value: 0,
                kind: 0,
                cycle: 0,
            },
            HitmarkView {
                value: 0,
                kind: 0,
                cycle: 0,
            },
            HitmarkView {
                value: 0,
                kind: 0,
                cycle: 0,
            },
        ],
        loop_cycle: 360,
    });
    snap.seed_projectiles(vec![ProjectileView {
        spotanim: 24,
        level: 0,
        src: WorldTile::new(3136, 3544, 0),
        target: Some(ActorTargetView {
            kind: ActorKind::Player,
            index: 1,
        }),
        t1: 350,
        t2: 410,
    }]);
    let ppot_id = tables
        .potion(script::combat::tables::PotionKind::Prayer)
        .and_then(|fam| fam.doses[3])
        .map_or(2434, |dose| dose.id);
    snap.seed_inventory(
        vec![
            make_item(379, "Lobster", 0, 1, "Eat"),
            make_item(3144, "Cooked karambwan", 1, 1, "Eat"),
            make_item(ppot_id, "Prayer potion(4)", 2, 1, "Drink"),
            make_item(1215, "Dragon dagger", 3, 1, "Wield"),
        ],
        28,
    );
    let mut worn = make_item(1333, "Rune scimitar", 3, 1, "Remove");
    worn.container = ItemContainer::Equipment;
    worn.component_id = 1688;
    snap.seed_equipment(vec![worn]);
    let prot_melee_com = tables
        .prayer(script::combat::tables::PrayerRole::Protect, 2)
        .map_or(5623, |p| p.button_com);
    let widgets = vec![make_prayer_widget(prot_melee_com)];
    snap.seed_side_tabs(
        vec![SideTabView {
            index: 5,
            root_component_id: 5608,
            available: true,
            active: true,
            visible: true,
            widgets,
        }],
        5,
    );
}

#[cfg(unix)]
#[test]
fn rpc_client_frames_chunked_json_lines_and_surfaces_rejections() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after epoch")
        .subsec_nanos();
    let ws_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("workspace root");
    let dir = ws_root.join("target");
    std::fs::create_dir_all(&dir).expect("create target dir");
    let sock_path = dir.join(format!("l{}_{unique}.s", std::process::id()));
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).expect("bind uds");

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
        let mut line = String::new();

        reader.read_line(&mut line).expect("read reset");
        assert!(line.contains("\"cmd\":\"reset\""));
        stream
            .write_all(b"{\"ok\":true,\"tick\":1,\"scrubMs\":0.4,\"resetMs\":1.1,")
            .expect("part 1");
        stream.flush().expect("flush 1");
        stream
            .write_all(
                b"\"slots\":[1,2],\"arenaNpcs\":[],\"invCom\":3214,\"outBytes\":{\"1\":420,\"2\":418}}\n",
            )
            .expect("part 2");

        line.clear();
        reader.read_line(&mut line).expect("read step");
        assert!(line.contains("\"cmd\":\"step\""));
        stream
            .write_all(b"{\"ok\":false,\"error\":\"simulated barrier mismatch\"}\n")
            .expect("reject");
    });

    let mut rpc = LockstepRpcClient::connect(&sock_path).expect("connect rpc");
    rpc.set_timeout(Some(Duration::from_secs(3)))
        .expect("set timeout");
    let reset = rpc.reset(42, None).expect("chunked reset reply");
    assert_eq!(reset.tick, 1);
    assert_eq!(reset.slots, vec![1, 2]);
    assert_eq!(
        out_bytes_for_slot(&reset.out_bytes, 1).expect("slot 1"),
        420
    );
    assert!(out_bytes_for_slot(&reset.out_bytes, 9).is_err());

    let mut expected = BTreeMap::new();
    expected.insert("1".to_owned(), 7);
    let err = rpc.step(1, &expected).expect_err("must surface rejection");
    assert!(matches!(err, LockstepGymError::RpcRejected { .. }));

    server.join().expect("server thread");
    let _ = std::fs::remove_file(&sock_path);
}

#[test]
fn obs2196_matches_exact_layout_and_canonicalizes_zero_and_oob_tiles() {
    let Some(tables) = build_r289_tables() else {
        return;
    };
    let client = build_offline_r289_client();
    let mut snap = seed_combat_snapshot(&tables);
    let cooldowns = SlotCooldowns::default();

    let obs_a = encode_obs2196(ObsEncodeInput {
        snapshot: &snap,
        client: &client,
        tables: &tables,
        cooldowns: &cooldowns,
        wilderness_level: 3,
        friendly: None,
    });
    let obs_b = encode_obs2196(ObsEncodeInput {
        snapshot: &snap,
        client: &client,
        tables: &tables,
        cooldowns: &cooldowns,
        wilderness_level: 3,
        friendly: None,
    });

    assert_eq!(obs_a.as_bytes().len(), OBS_BYTE_LEN);
    assert_eq!(OBS_BYTE_LEN, 2196);
    assert_eq!(obs_a.sha256_hex(), obs_b.sha256_hex());

    let f = obs_a.f32_slice();
    let ints = obs_a.i32_slice();
    assert!((f[0] - (62.0 / 99.0)).abs() < 1e-5);
    assert!((f[1] - (70.0 / 99.0)).abs() < 1e-5);
    assert!((f[12] - 1.0).abs() < 1e-5);
    assert_eq!(f[13], 1.0);
    assert!((f[14] - (3.0 / 56.0)).abs() < 1e-5);
    assert_eq!(f[19], 1.0);
    assert_eq!(f[20], 1.0);
    assert_eq!(f[23], 1.0);
    assert!((f[31] - (11.0 / 99.0)).abs() < 1e-5);
    assert_eq!(f[32], 1.0);
    assert_eq!(f[108], 1.0);
    assert_eq!(f[172], 1.0);
    assert_eq!(f[244], 1.0);
    assert_eq!(ints[0], ItemSemanticClass::StandardFood as i32);
    assert_eq!(ints[1], ItemSemanticClass::ComboFood as i32);
    assert_eq!(ints[2], ItemSemanticClass::PrayerPotion as i32);
    assert_eq!(ints[3], ItemSemanticClass::SpecWeapon as i32);
    assert_eq!(ints[28], 380);
    assert_eq!(ints[56 + 7 * 15 + 7], 0x1234);

    snap.seed_tile(WorldTile::new(3088, 3496, 0));
    let edge_obs = encode_obs2196(ObsEncodeInput {
        snapshot: &snap,
        client: &client,
        tables: &tables,
        cooldowns: &cooldowns,
        wilderness_level: 0,
        friendly: None,
    });
    assert_eq!(edge_obs.i32_slice()[56], 0x0100_0000);
}

#[test]
fn action_validation_mask_and_noop_keepalive_enforce_rev289_budget() {
    assert!(GymAction::new(18, 0, 0, 0, 0).is_err());
    assert!(GymAction::new(0, 5, 0, 0, 0).is_err());
    assert!(GymAction::new(0, 0, 7, 0, 0).is_err());
    assert!(GymAction::new(0, 0, 0, 5, 0).is_err());
    assert!(GymAction::new(0, 0, 0, 0, 16).is_err());
    assert!(GymAction::from_slice(&[0, 0, 0, 0]).is_err());
    assert_eq!(
        GymAction::from_legacy_v2(2, 1, 3, 13).expect("legacy spec switch"),
        GymAction::new(2, 1, 3, 4, 0).expect("v3 spec switch")
    );

    let Some(tables) = build_r289_tables() else {
        return;
    };
    let snap = seed_combat_snapshot(&tables);
    let mut client = build_offline_r289_client();
    let slot_input = SlotInput::new();
    let observer = bind_lockstep_observer(&mut client, &slot_input);
    let mut cooldowns = SlotCooldowns::default();

    let mask_wild3 = compute_action_mask(&snap, &tables, &cooldowns, 3);
    assert_eq!(mask_wild3.len(), ACTION_MASK_LEN);
    assert_eq!(ACTION_MASK_LEN, 51);
    assert!(mask_wild3[0] && mask_wild3[19] && mask_wild3[20] && mask_wild3[21]);
    assert!(mask_wild3[30] && mask_wild3[34] && mask_wild3[35] && mask_wild3[36]);

    let mask_wild35 = compute_action_mask(&snap, &tables, &cooldowns, 35);
    assert!(!mask_wild35[35 + 13] && !mask_wild35[35 + 14]);

    let noop_report = decode_and_dispatch_action(
        GymAction::NOOP,
        ActionDispatchCtx {
            client: &mut client,
            snapshot: &snap,
            tables: &tables,
            cooldowns: &mut cooldowns,
            wilderness_level: 3,
            world: None,
            retreat_anchor: None,
            friendly: None,
        },
    )
    .expect("noop dispatch");
    client.as_raw_mut().out.finish_packet();
    assert_eq!(noop_report.user_events_emitted, 0);
    assert_eq!(observer.take_pending_bytes(), 1);
    client.as_raw_mut().out.pos = 0;

    let drink_conflict = GymAction::new(1, 3, 0, 0, 5).expect("valid indices");
    let drink_report = decode_and_dispatch_action(
        drink_conflict,
        ActionDispatchCtx {
            client: &mut client,
            snapshot: &snap,
            tables: &tables,
            cooldowns: &mut cooldowns,
            wilderness_level: 3,
            world: None,
            retreat_anchor: None,
            friendly: None,
        },
    )
    .expect("drink conflict dispatch");
    client.as_raw_mut().out.finish_packet();
    assert!(drink_report.user_events_emitted <= MAX_USER_EVENTS_PER_TICK);
    assert!(!drink_report.terminal_op_sent);
    assert!(observer.take_pending_bytes() >= 1);
    assert!(client
        .as_raw()
        .last_response
        .is_some_and(|t| t.elapsed() < Duration::from_secs(1)));
}

fn seed_tribrid_magic_snapshot(tables: &CombatTables) -> GameSnapshot {
    let mut snap = seed_combat_snapshot(tables);
    let stats: Vec<StatView> = (0..7)
        .map(|idx| StatView {
            index: idx,
            name: api::snapshot::stat_name(idx as usize).to_owned(),
            effective: if idx == 6 { 82 } else { 75 },
            base: if idx == 6 { 82 } else { 75 },
            xp: 2_500_000,
            used: true,
        })
        .collect();
    snap.seed_stats(stats);
    snap.seed_varps(vec![
        VarpView {
            index: 300,
            value: 1000,
        },
        VarpView {
            index: 301,
            value: 0,
        },
    ]);
    snap.seed_inventory(
        vec![
            make_item(1381, "Staff of air", 0, 1, "Wield"),
            make_item(565, "Blood rune", 1, 10, "Use"),
            make_item(554, "Fire rune", 2, 70, "Use"),
            make_item(561, "Nature rune", 3, 10, "Use"),
            make_item(555, "Water rune", 4, 50, "Use"),
            make_item(557, "Earth rune", 5, 50, "Use"),
            make_item(1215, "Dragon dagger", 6, 1, "Wield"),
        ],
        28,
    );
    snap
}

#[test]
fn one_tick_staff_switch_and_pvp_magic_cast_respect_effective_weapon_and_budget() {
    let Some(tables) = build_r289_tables() else {
        return;
    };
    let mut snap = seed_tribrid_magic_snapshot(&tables);
    let mut client = build_offline_r289_client();
    let slot_input = SlotInput::new();
    let observer = bind_lockstep_observer(&mut client, &slot_input);
    let mut cooldowns = SlotCooldowns::default();

    let obs = encode_obs2196(ObsEncodeInput {
        snapshot: &snap,
        client: &client,
        tables: &tables,
        cooldowns: &cooldowns,
        wilderness_level: 5,
        friendly: None,
    });
    assert_eq!(obs.i32_slice()[0], ItemSemanticClass::MagicWeapon as i32);
    assert_eq!(obs.i32_slice()[3], ItemSemanticClass::Rune as i32);

    let mask = compute_action_mask(&snap, &tables, &cooldowns, 5);
    assert!(mask[33] && mask[46] && mask[47]);

    let refused_rep = dispatch_probe_action(
        GymAction::new(0, 0, 0, 0, 11).expect("cast without staff switch"),
        &mut client,
        &snap,
        &tables,
        &mut cooldowns,
        &observer,
    );
    assert_eq!(refused_rep.0.switch_sent, 0);
    assert!(!refused_rep.0.terminal_op_sent);

    let (wave_rep, wave_bytes) = dispatch_probe_action(
        GymAction::new(0, 0, 1, 3, 11).expect("1-tick staff + pray + Fire Wave"),
        &mut client,
        &snap,
        &tables,
        &mut cooldowns,
        &observer,
    );
    assert_eq!(wave_rep.switch_sent, 1);
    assert!(wave_rep.pray_sent && wave_rep.terminal_op_sent);
    assert_eq!(wave_rep.user_events_emitted, 3);
    assert!(wave_bytes > 10);

    let (dds_rep, _) = dispatch_probe_action(
        GymAction::new(5, 0, 0, 4, 1).expect("1-tick DDS spec + attack"),
        &mut client,
        &snap,
        &tables,
        &mut cooldowns,
        &observer,
    );
    assert_eq!(dds_rep.switch_sent, 2);
    assert!(dds_rep.terminal_op_sent && dds_rep.user_events_emitted <= MAX_USER_EVENTS_PER_TICK);
    verify_special_and_magic_swing_cooldowns(&mut snap, &tables);
}

fn verify_special_and_magic_swing_cooldowns(snap: &mut GameSnapshot, tables: &CombatTables) {
    let mut lp = snap.local_player().expect("seeded local player").clone();
    lp.animation_update = Some(AnimationUpdateView {
        serial: 1,
        sequence: 1062,
    });
    snap.seed_local_player(lp.clone());
    let mut cd = SlotCooldowns {
        episode_tick: 1,
        ..SlotCooldowns::default()
    };
    cd.observe_post_tick(snap, tables);
    assert_eq!(cd.attack_rem(), 4);

    lp.animation_update = Some(AnimationUpdateView {
        serial: 2,
        sequence: 710,
    });
    snap.seed_local_player(lp);
    cd.episode_tick = 2;
    cd.observe_post_tick(snap, tables);
    assert_eq!(cd.attack_rem(), 5);
}

fn dispatch_probe_action(
    action: GymAction,
    client: &mut Client,
    snap: &GameSnapshot,
    tables: &CombatTables,
    cooldowns: &mut SlotCooldowns,
    observer: &LockstepWireObserver,
) -> (ActionDispatchReport, u64) {
    let rep = decode_and_dispatch_action(
        action,
        ActionDispatchCtx {
            client,
            snapshot: snap,
            tables,
            cooldowns,
            wilderness_level: 5,
            world: None,
            retreat_anchor: None,
            friendly: None,
        },
    )
    .expect("dispatch probe action");
    client.as_raw_mut().out.finish_packet();
    let bytes = observer.take_pending_bytes();
    client.as_raw_mut().out.pos = 0;
    (rep, bytes)
}

#[test]
fn zero_sum_pvp_and_telescopic_escape_rewards_satisfy_invariants() {
    let pvp_cfg = ZeroSumPvpRewardConfig::default();
    let dense = compute_zero_sum_pvp_rewards(
        &pvp_cfg,
        [
            PvpStepMetrics {
                prev_hp: 70,
                hp: 58,
                max_hp: 70,
                prayer: 40,
                max_prayer: 43,
            },
            PvpStepMetrics {
                prev_hp: 70,
                hp: 65,
                max_hp: 70,
                prayer: 39,
                max_prayer: 43,
            },
        ],
        PvpRewardOutcome::Ongoing,
    );
    assert!((dense[0] + dense[1]).abs() < 1e-6);
    assert!(dense[1] > 0.0);

    let ko = compute_zero_sum_pvp_rewards(
        &pvp_cfg,
        [
            PvpStepMetrics {
                prev_hp: 12,
                hp: 0,
                max_hp: 70,
                prayer: 10,
                max_prayer: 43,
            },
            PvpStepMetrics {
                prev_hp: 35,
                hp: 35,
                max_hp: 70,
                prayer: 22,
                max_prayer: 43,
            },
        ],
        PvpRewardOutcome::Slot1Won,
    );
    assert!((ko[0] + ko[1]).abs() < 1e-6);
    assert!(ko[1] > 1.0);

    let esc_cfg = EscapeRewardConfig::default();
    let mono_a = compute_escape_reward(
        &esc_cfg,
        EscapeStepMetrics {
            prev_dist: 20,
            dist: 10,
            hp: 40,
            max_hp: 60,
        },
        EscapeOutcome::Ongoing,
    );
    let mono_b = compute_escape_reward(
        &esc_cfg,
        EscapeStepMetrics {
            prev_dist: 10,
            dist: 0,
            hp: 40,
            max_hp: 60,
        },
        EscapeOutcome::Ongoing,
    );
    let osc_1 = compute_escape_reward(
        &esc_cfg,
        EscapeStepMetrics {
            prev_dist: 20,
            dist: 25,
            hp: 40,
            max_hp: 60,
        },
        EscapeOutcome::Ongoing,
    );
    let osc_2 = compute_escape_reward(
        &esc_cfg,
        EscapeStepMetrics {
            prev_dist: 25,
            dist: 0,
            hp: 40,
            max_hp: 60,
        },
        EscapeOutcome::Ongoing,
    );
    assert!(((mono_a + mono_b) - (osc_1 + osc_2)).abs() < 1e-6);
}
