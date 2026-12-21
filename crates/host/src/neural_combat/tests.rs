//! Unit tests for `neural_combat`: shared `Arc<GruPolicy>` across 4 bots, independent `[f32; 256]`
//! recurrent states, `0` steady-state heap allocations, `FriendlySet` lockout + sparring toggle,
//! and `RLG2` loading, sampling, and stop conditions.

use std::path::PathBuf;
use std::sync::Arc;

use api::obj_names::ItemDefView;
use api::selected::ClientRevision;
use api::snapshot::{
    ActorKind, ActorTargetView, ActorView, GameSnapshot, ItemActionFamily, ItemContainer, ItemView,
    LocalPlayerView, NpcView, PlayerView, ProjectileView, SceneView, SideTabView, StatView,
    VarpView, WorldStateView, WorldTile,
};
use client_adapter::client_types::ClientConfig;
use client_adapter::config::Cache;
use client_adapter::io::Isaac;
use client_adapter::Client;
use script::combat::CombatTables;
use script::team::{MemberState, TeamHub, TeamOp};

use super::*;
use crate::combat_engine::BUNDLED_PVP_POLICY;

/// The embedded 289 game data, or `None` where the content is not available (CI without it).
pub(crate) fn r289_game_data() -> Option<Arc<api::game_data::SelectedGameData>> {
    match api::game_data::for_revision(ClientRevision::R289) {
        Ok(data) => Some(data),
        Err(api::game_data::GameDataError::LocalDataUnavailable)
            if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
                || api::test_support::no_local_game_data() =>
        {
            None
        }
        Err(err) => panic!("embedded 289 game data: {err}"),
    }
}

fn r289_tables() -> Option<Arc<CombatTables>> {
    Some(CombatTables::build(r289_game_data()?).expect("289 combat tables"))
}

pub(crate) fn offline_client(seed: i32) -> Client {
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
    client.as_raw_mut().out.random = Some(Isaac::new(&[seed, seed ^ 0x55aa, 17, 29]));
    client
}

fn synthetic_rlg2_bytes(hidden_dim: u32) -> Vec<u8> {
    let count = expected_gru_param_count(hidden_dim as usize);
    let mut out = Vec::with_capacity(RLG_HEADER_LEN + count * 4);
    out.extend_from_slice(&RLG_MAGIC);
    out.extend_from_slice(&RLG_VERSION.to_le_bytes());
    out.extend_from_slice(&hidden_dim.to_le_bytes());
    for idx in 0..count {
        let weight = (((idx % 97) as f32) - 48.0) * 0.0035;
        out.extend_from_slice(&weight.to_le_bytes());
    }
    out
}

pub(crate) fn write_temp_rlg2(label: &str, hidden_dim: u32) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "274bot-neural-combat-{label}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp rlg2 dir");
    let path = dir.join("policy.rlg2");
    std::fs::write(&path, synthetic_rlg2_bytes(hidden_dim)).expect("write temp rlg2");
    path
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

fn base_actor(name: &str, tile: WorldTile, health: i32) -> ActorView {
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
        spot_animation: -1,
        spot_animation_stamp: 0,
        health,
        total_health: 99,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
    }
}

fn player_view(index: usize, actor: ActorView, combat_level: i32) -> PlayerView {
    PlayerView {
        index,
        network: actor.tile,
        actor,
        combat_level,
        skill_level: 0,
        headicons: 0,
        weapon: None,
    }
}

fn make_remote_player(index: usize, name: &str, tile: WorldTile, level: i32) -> PlayerView {
    player_view(index, base_actor(name, tile, 90), level)
}

pub(crate) fn make_npc(
    index: usize,
    type_id: usize,
    tile: WorldTile,
    hp: i32,
    max_hp: i32,
) -> NpcView {
    NpcView {
        index,
        r#type: Some(type_id),
        name: Some("Kalphite Queen".to_owned()),
        actions: vec![None, Some("Attack".to_owned())],
        tile,
        distance: 2,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: 0,
        health: hp,
        total_health: max_hp,
        face_entity: -1,
        target: Some(ActorTargetView {
            kind: ActorKind::Player,
            index: 1,
        }),
        moving: false,
        running: false,
        in_combat: true,
        level: 333,
        size: 3,
        network: tile,
        x: 0,
        z: 0,
        yaw: 0,
    }
}

pub(crate) fn seed_wildy_combat_snapshot(
    ego: WorldTile,
    ego_hp: i32,
    players: Vec<PlayerView>,
    npcs: Vec<NpcView>,
) -> GameSnapshot {
    let mut snap = GameSnapshot::new();
    snap.seed_ingame(2);
    snap.seed_tick(24);
    snap.seed_tile(ego);
    snap.seed_runenergy(90);
    snap.seed_world(WorldStateView {
        map_base_x: 3088,
        map_base_z: 3512,
        level: 0,
        members: true,
        multi_combat: true,
        player_count: players.len() as i32 + 1,
        npc_count: npcs.len() as i32,
        cycle: 420,
    });
    snap.seed_scene(SceneView {
        available: true,
        base_x: 3088,
        base_z: 3512,
        level: 0,
        width: 104,
        height: 104,
        collision_flags: vec![0i32; 104 * 104].into(),
    });
    seed_ego_loadout_and_stats(&mut snap, ego, ego_hp);
    snap.seed_players(players);
    snap.seed_npcs(npcs);
    snap.seed_projectiles(vec![ProjectileView {
        spotanim: 156,
        level: 0,
        src: ego,
        target: Some(ActorTargetView {
            kind: ActorKind::Player,
            index: 1,
        }),
        t1: 400,
        t2: 450,
    }]);
    snap
}

fn seed_ego_loadout_and_stats(snap: &mut GameSnapshot, ego: WorldTile, ego_hp: i32) {
    let stats: Vec<StatView> = (0..7)
        .map(|idx| StatView {
            index: idx,
            name: api::snapshot::stat_name(idx as usize).to_owned(),
            effective: if idx == 3 { ego_hp } else { 99 },
            base: 99,
            xp: 14_000_000,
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
    let mut wore = make_item(1381, "Staff of air", 3, 1, "Wield");
    wore.container = ItemContainer::Equipment;
    wore.component_id = 1688;
    snap.seed_equipment(vec![wore]);
    snap.seed_inventory(
        vec![
            make_item(385, "Shark", 0, 1, "Eat"),
            make_item(565, "Blood rune", 1, 50, "Use"),
            make_item(554, "Fire rune", 2, 200, "Use"),
            make_item(561, "Nature rune", 3, 50, "Use"),
            make_item(555, "Water rune", 4, 150, "Use"),
            make_item(557, "Earth rune", 5, 150, "Use"),
            make_item(1215, "Dragon dagger", 6, 1, "Wield"),
        ],
        28,
    );
    snap.seed_side_tabs(
        vec![SideTabView {
            index: 3,
            root_component_id: 3213,
            available: true,
            active: true,
            visible: true,
            widgets: Vec::new(),
        }],
        3,
    );
    let mut ego_actor = base_actor("ego_bot", ego, ego_hp);
    ego_actor.actions = Vec::new();
    ego_actor.distance = 0;
    snap.seed_local_player(LocalPlayerView {
        player: player_view(1, ego_actor, 126),
        energy: 90,
        weight: 0,
        animation_update: None,
    });
}

#[test]
fn bundled_pve_and_pvp_models_decode_resolve_by_alias_and_share_one_arc_each() {
    let cache = NeuralPolicyCache::new();
    let pve = cache.load_file("pve").expect("bundled pve");
    let pvp = cache.load_file("pvp").expect("bundled pvp");
    assert_eq!(pve.policy().format_tag(), "RLG3");
    assert!(pve.policy().is_v3());
    assert_eq!(pve.policy().param_count(), 701_556);
    assert_eq!(pve.policy().action_dim(), 51);
    assert_eq!(pvp.policy().format_tag(), "RLG2");
    assert!(!pvp.policy().is_v3());
    assert_eq!(pvp.policy().param_count(), 696_436);
    assert_eq!(pvp.policy().action_dim(), 51);
    assert!(!pve.shares_weights_with(&pvp));
    assert_ne!(pve.sha256(), pvp.sha256());
    assert_eq!(cache.cached_policy_count(), 2);

    for alias in ["", "  ", "PVE", " bundled:pve "] {
        let again = cache.load_file(alias).expect("pve alias");
        assert!(again.shares_weights_with(&pve), "alias {alias:?}");
    }
    let again = cache.load_file("bundled:pvp").expect("pvp alias");
    assert!(again.shares_weights_with(&pvp));
    assert_eq!(cache.cached_policy_count(), 2);

    let config = NeuralCombatConfig::new(BUNDLED_PVP_POLICY);
    let driver = NeuralCombatDriver::from_cache(&cache, config).expect("driver on bundled pvp");
    assert!(driver.policy_handle().shares_weights_with(&pvp));

    assert!(cache.load_file("/nonexistent/custom.rlg").is_err());
    assert!(NeuralPolicyHandle::load("pvp").is_ok());
}

#[test]
fn four_bots_share_one_arc_gru_policy_with_independent_hidden_states_and_zero_steady_allocs() {
    let Some(tables) = r289_tables() else {
        return;
    };
    let policy_path = write_temp_rlg2("four-bots", GRU_DEFAULT_HIDDEN_DIM as u32);
    let cache = NeuralPolicyCache::new();
    let cfg = NeuralCombatConfig::new(policy_path.to_string_lossy().into_owned());
    let mut drivers: [NeuralCombatDriver; 4] = std::array::from_fn(|_| {
        NeuralCombatDriver::from_cache(&cache, cfg.clone()).expect("load shared RLG2")
    });
    assert_eq!(cache.cached_policy_count(), 1);
    for peer in &drivers[1..] {
        assert!(drivers[0]
            .policy_handle()
            .shares_weights_with(peer.policy_handle()));
    }
    assert_eq!(Arc::strong_count(drivers[0].policy_handle().policy()), 5);

    let friendly = FriendlySet::from_names(["bot_0", "bot_1", "bot_2", "bot_3"]);
    let snaps: [GameSnapshot; 4] = std::array::from_fn(|i| {
        let ego = WorldTile::new(3130 + (i as i32) * 2, 3560 + (i as i32), 0);
        let players = vec![
            make_remote_player(2, "bot_1", WorldTile::new(3131, 3560, 0), 126),
            make_remote_player(3, "hostile_pker", WorldTile::new(3134, 3562, 0), 124),
        ];
        let npcs = vec![make_npc(10, 1158, WorldTile::new(3132, 3561, 0), 190, 255)];
        seed_wildy_combat_snapshot(ego, 95 - (i as i32) * 12, players, npcs)
    });
    let mut clients: [Client; 4] = std::array::from_fn(|i| offline_client(100 + i as i32));
    let mut rngs: [Xorshift64; 4] = std::array::from_fn(|i| Xorshift64::from_seed(900 + i as u64));

    verify_independent_states_and_zero_allocs(
        &mut drivers,
        &mut clients,
        &snaps,
        &tables,
        &friendly,
        &mut rngs,
    );
    let _ = std::fs::remove_dir_all(policy_path.parent().expect("temp dir"));
}

fn verify_independent_states_and_zero_allocs(
    drivers: &mut [NeuralCombatDriver; 4],
    clients: &mut [Client; 4],
    snaps: &[GameSnapshot; 4],
    tables: &CombatTables,
    friendly: &FriendlySet,
    rngs: &mut [Xorshift64; 4],
) {
    for idx in 0..4 {
        let out = drivers[idx]
            .step(
                &mut clients[idx],
                &snaps[idx],
                tables,
                Some(friendly),
                &mut rngs[idx],
            )
            .expect("warmup step");
        assert!(matches!(
            out,
            NeuralCombatStepOutcome::Stepped { tick: 1, .. }
        ));
        clients[idx].as_raw_mut().out.pos = 0;
        assert_eq!(drivers[idx].hidden_state().len(), GRU_DEFAULT_HIDDEN_DIM);
    }
    assert_ne!(drivers[0].hidden_state(), drivers[1].hidden_state());
    assert_ne!(drivers[1].hidden_state(), drivers[2].hidden_state());
    assert_ne!(drivers[2].hidden_state(), drivers[3].hidden_state());

    let h0_before = drivers[0].hidden_state().to_vec();
    drivers[2].reset();
    assert!(drivers[2].hidden_state().iter().all(|&v| v == 0.0));
    assert_eq!(drivers[0].hidden_state(), h0_before.as_slice());

    let _ = drivers[2]
        .step(
            &mut clients[2],
            &snaps[2],
            tables,
            Some(friendly),
            &mut rngs[2],
        )
        .expect("re-warm bot 2");
    clients[2].as_raw_mut().out.pos = 0;

    let measured = allocation_counter::measure(|| {
        for _tick in 0..16 {
            for idx in 0..4 {
                let res = drivers[idx]
                    .step(
                        &mut clients[idx],
                        &snaps[idx],
                        tables,
                        Some(friendly),
                        &mut rngs[idx],
                    )
                    .expect("steady-state step");
                std::hint::black_box(res);
                clients[idx].as_raw_mut().out.pos = 0;
            }
        }
    });
    assert_eq!(
        measured.count_total, 0,
        "4-bot steady-state NeuralCombatDriver::step allocated {} times ({} bytes)",
        measured.count_total, measured.bytes_total
    );
}

#[test]
fn friendly_set_locks_out_vault_extra_and_team_members_and_sorts_hostiles_first() {
    let Some(tables) = r289_tables() else {
        return;
    };
    let teams = TeamHub::default();
    teams
        .apply(
            &script::team::canonical_account_name("ego_bot"),
            TeamOp::Join {
                roster: vec!["ego_bot".to_owned(), "Team_Pal".to_owned()],
            },
            MemberState::Active,
        )
        .expect("register team roster");
    let team_members = teams.roster_members("ego_bot").expect("ego_bot roster");
    let vault_profiles = vec!["Vault_Mate".to_owned(), "Alt 2".to_owned()];
    let mut cfg = FriendlyTargetConfig::default();
    assert!(cfg.treat_vault_profiles_as_friendly());
    assert!(cfg
        .add_extra_friendly_name("  Clan_Ally  ")
        .expect("add ally"));

    let friendly = FriendlySet::from_sources(&cfg, &vault_profiles, &team_members);
    let allocs = allocation_counter::measure(|| {
        assert!(friendly.contains("vault mate") && friendly.contains("VAULT_MATE"));
        assert!(friendly.contains("Clan Ally") && friendly.contains("team pal"));
        assert!(!friendly.contains("Enemy_PKer"));
    });
    assert_eq!(allocs.count_total, 0);

    let ego = WorldTile::new(3133, 3560, 0);
    let only_friendlies = seed_wildy_combat_snapshot(
        ego,
        99,
        vec![
            make_remote_player(2, "Vault Mate", WorldTile::new(3134, 3560, 0), 126),
            make_remote_player(3, "Clan Ally", WorldTile::new(3135, 3560, 0), 126),
            make_remote_player(4, "Team Pal", WorldTile::new(3136, 3560, 0), 126),
        ],
        Vec::new(),
    );
    let cd = SlotCooldowns::default();
    let mask_all_friendly =
        compute_action_mask_with_friendly(&only_friendlies, &tables, &cd, 6, Some(&friendly));
    assert_eq!(&mask_all_friendly[36..40], &[false, false, false, false]);
    assert!(!mask_all_friendly[46] && !mask_all_friendly[47]);

    verify_hostile_sorted_ahead_of_closer_friendlies(ego, &tables, &friendly);
}

fn verify_hostile_sorted_ahead_of_closer_friendlies(
    ego: WorldTile,
    tables: &CombatTables,
    friendly: &FriendlySet,
) {
    let snap = seed_wildy_combat_snapshot(
        ego,
        99,
        vec![
            make_remote_player(2, "Vault Mate", WorldTile::new(3134, 3560, 0), 126),
            make_remote_player(3, "Clan Ally", WorldTile::new(3135, 3560, 0), 126),
            make_remote_player(4, "Team Pal", WorldTile::new(3136, 3560, 0), 126),
            make_remote_player(5, "Enemy PKer", WorldTile::new(3138, 3560, 0), 126),
        ],
        Vec::new(),
    );
    let mut client = offline_client(77);
    let mut cd = SlotCooldowns::default();
    let obs = encode_obs2196(ObsEncodeInput {
        snapshot: &snap,
        client: &client,
        tables,
        cooldowns: &cd,
        wilderness_level: 6,
        friendly: Some(friendly),
    });
    let f = obs.f32_slice();
    assert!((f[108] - 1.0).abs() < 1.0e-5 && (f[115] - 1.0).abs() < 1.0e-5);
    assert!(
        (f[111] - (5.0 / 15.0)).abs() < 1.0e-5,
        "hostile ranks first"
    );
    assert!(f[131].abs() < 1.0e-5, "closer friendly is not attackable");

    let mask = compute_action_mask_with_friendly(&snap, tables, &cd, 6, Some(friendly));
    assert_eq!(&mask[36..40], &[true, false, false, false]);
    assert!(mask[46] && mask[47]);

    let blocked = decode_and_dispatch_action(
        GymAction::new(0, 0, 0, 0, 2).expect("slot 1 friendly attack"),
        ActionDispatchCtx {
            client: &mut client,
            snapshot: &snap,
            tables,
            cooldowns: &mut cd,
            wilderness_level: 6,
            world: None,
            retreat_anchor: None,
            friendly: Some(friendly),
        },
    )
    .expect("dispatch friendly-guarded slot 1");
    assert!(!blocked.terminal_op_sent);
}

#[test]
fn disabling_treat_vault_profiles_as_friendly_permits_sparring_only_with_vault_accounts() {
    let Some(tables) = r289_tables() else {
        return;
    };
    let vault_profiles = vec!["Vault_Spar_Partner".to_owned()];
    let team_members = vec!["ego_bot".to_owned(), "Team_Pal".to_owned()];
    let mut cfg = FriendlyTargetConfig::new(false, ["Clan_Ally"]);
    assert!(!cfg.treat_vault_profiles_as_friendly());
    cfg.set_treat_vault_profiles_as_friendly(false);

    let friendly = FriendlySet::from_sources(&cfg, &vault_profiles, &team_members);
    assert!(!friendly.contains("Vault Spar Partner"));
    assert!(friendly.contains("Clan Ally") && friendly.contains("Team Pal"));

    let ego = WorldTile::new(3133, 3560, 0);
    let snap = seed_wildy_combat_snapshot(
        ego,
        99,
        vec![
            make_remote_player(2, "Clan Ally", WorldTile::new(3134, 3560, 0), 126),
            make_remote_player(3, "Team Pal", WorldTile::new(3135, 3560, 0), 126),
            make_remote_player(4, "Vault Spar Partner", WorldTile::new(3137, 3560, 0), 126),
        ],
        Vec::new(),
    );
    let cd = SlotCooldowns::default();
    let mask = compute_action_mask_with_friendly(&snap, &tables, &cd, 6, Some(&friendly));
    assert_eq!(&mask[36..40], &[true, false, false, false]);
    assert!(mask[46] && mask[47]);
}

#[test]
fn rlg2_loads_and_steps_greedy_and_stochastic_and_honors_stop_conditions() {
    let Some(tables) = r289_tables() else {
        return;
    };
    let policy_path = write_temp_rlg2("hub-stops", 16);
    let path_str = policy_path.to_string_lossy().into_owned();
    let hub = NeuralCombatHub::default();
    let mut cfg = NeuralCombatConfig::new(&path_str).with_stochastic(0.35);
    cfg.max_ticks = Some(2);
    hub.start_slot("bot0", cfg, None)
        .expect("start stochastic slot");
    assert!(hub.is_running("bot0"));
    assert_eq!(
        hub.slot_status("bot0").expect("status").policy_format,
        "RLG2"
    );
    assert_eq!(
        hub.stop_slot("bot0"),
        Some(NeuralCombatStopReason::ExplicitStop)
    );
    assert!(!hub.is_running("bot0"));

    verify_driver_stop_conditions(&path_str, &tables);
    let _ = std::fs::remove_dir_all(policy_path.parent().expect("temp dir"));
}

fn verify_driver_stop_conditions(path_str: &str, tables: &CombatTables) {
    let cache = NeuralPolicyCache::new();
    let mut max_cfg = NeuralCombatConfig::new(path_str).with_stochastic(0.4);
    max_cfg.max_ticks = Some(2);
    let mut drv = NeuralCombatDriver::from_cache(&cache, max_cfg).expect("driver");
    let ego = WorldTile::new(3133, 3560, 0);
    let alive_kq = make_npc(10, 1158, WorldTile::new(3135, 3560, 0), 120, 255);
    let snap = seed_wildy_combat_snapshot(ego, 99, Vec::new(), vec![alive_kq]);
    let mut client = offline_client(5);
    let mut rng = Xorshift64::from_seed(42);

    assert!(matches!(
        drv.step(&mut client, &snap, tables, None, &mut rng)
            .expect("t1"),
        NeuralCombatStepOutcome::Stepped { tick: 1, .. }
    ));
    assert!(matches!(
        drv.step(&mut client, &snap, tables, None, &mut rng)
            .expect("t2"),
        NeuralCombatStepOutcome::Stepped { tick: 2, .. }
    ));
    assert_eq!(
        drv.step(&mut client, &snap, tables, None, &mut rng)
            .expect("t3"),
        NeuralCombatStepOutcome::Stopped(NeuralCombatStopReason::MaxTicksReached)
    );
    verify_npc_player_and_logout_stops(&cache, path_str, ego, &mut client, tables, &mut rng);
}

fn verify_npc_player_and_logout_stops(
    cache: &NeuralPolicyCache,
    path_str: &str,
    ego: WorldTile,
    client: &mut Client,
    tables: &CombatTables,
    rng: &mut Xorshift64,
) {
    let mut npc_cfg = NeuralCombatConfig::new(path_str);
    npc_cfg.stop_on_npc_dead = Some(1160);
    let mut npc_drv = NeuralCombatDriver::from_cache(cache, npc_cfg).expect("npc driver");
    // Phase 1->2 transform (`npc_changetype_keepall`, kalphite_queen.rs2:47) can show 0/255
    // before the target NPC has ever been observed alive; that must not false-trigger a kill.
    let transform_kq = make_npc(10, 1160, WorldTile::new(3135, 3560, 0), 0, 255);
    let transform_snap = seed_wildy_combat_snapshot(ego, 99, Vec::new(), vec![transform_kq]);
    assert!(matches!(
        npc_drv
            .step(client, &transform_snap, tables, None, rng)
            .expect("transform hitbar must not false-trigger TargetNpcDead"),
        NeuralCombatStepOutcome::Stepped { tick: 1, .. }
    ));
    let alive_kq = make_npc(10, 1160, WorldTile::new(3135, 3560, 0), 255, 255);
    let alive_snap = seed_wildy_combat_snapshot(ego, 99, Vec::new(), vec![alive_kq]);
    assert!(matches!(
        npc_drv
            .step(client, &alive_snap, tables, None, rng)
            .expect("alive phase 2"),
        NeuralCombatStepOutcome::Stepped { tick: 2, .. }
    ));
    let dead_kq = make_npc(10, 1160, WorldTile::new(3135, 3560, 0), 0, 255);
    let dead_npc_snap = seed_wildy_combat_snapshot(ego, 99, Vec::new(), vec![dead_kq]);
    assert_eq!(
        npc_drv
            .step(client, &dead_npc_snap, tables, None, rng)
            .expect("npc dead after being seen alive"),
        NeuralCombatStepOutcome::Stopped(NeuralCombatStopReason::TargetNpcDead)
    );

    npc_drv.reset();
    let dead_player_snap = seed_wildy_combat_snapshot(ego, 0, Vec::new(), Vec::new());
    assert_eq!(
        npc_drv
            .step(client, &dead_player_snap, tables, None, rng)
            .expect("player dead"),
        NeuralCombatStepOutcome::Stopped(NeuralCombatStopReason::PlayerDead)
    );

    npc_drv.reset();
    let logout_snap = GameSnapshot::new();
    assert_eq!(
        npc_drv
            .step(client, &logout_snap, tables, None, rng)
            .expect("logged out"),
        NeuralCombatStepOutcome::Stopped(NeuralCombatStopReason::LoggedOut)
    );
}

fn snapshot_with_supplies(
    ego: WorldTile,
    hp: i32,
    prayer: i32,
    inventory: Vec<ItemView>,
) -> GameSnapshot {
    let alive_kq = make_npc(10, 1158, WorldTile::new(3135, 3560, 0), 120, 255);
    let mut snap = seed_wildy_combat_snapshot(ego, hp, Vec::new(), vec![alive_kq]);
    let mut stats: Vec<StatView> = snap.stats().to_vec();
    for stat in &mut stats {
        if stat.index == 3 {
            stat.effective = hp;
            stat.base = 99;
        } else if stat.index == 5 {
            stat.effective = prayer;
            stat.base = 99;
        }
    }
    snap.seed_stats(stats);
    snap.seed_inventory(inventory, 28);
    snap
}

#[test]
fn ripcords_trip_before_policy_dispatch_and_stay_clear_when_supplies_remain() {
    let Some(tables) = r289_tables() else {
        return;
    };
    let policy_path = write_temp_rlg2("ripcord", 16);
    let path_str = policy_path.to_string_lossy().into_owned();
    let cache = NeuralPolicyCache::new();
    let ripcord = NeuralRipcord {
        flee_out_of_food_hp_pct: Some(55),
        flee_out_of_prayer: true,
        emergency_hp: Some(25),
    };
    let cfg = NeuralCombatConfig::new(&path_str).with_ripcord(ripcord);
    let ego = WorldTile::new(3133, 3560, 0);
    let mut client = offline_client(11);
    let mut rng = Xorshift64::from_seed(99);
    let prayer_pot_id = tables
        .potion(script::combat::tables::PotionKind::Prayer)
        .and_then(|fam| fam.doses[3])
        .map_or(2434, |dose| dose.id);

    let mut drv = NeuralCombatDriver::from_cache(&cache, cfg).expect("driver");
    let before_pkts = client.as_raw().out.committed_packet_count();
    let snap = snapshot_with_supplies(ego, 25, 50, Vec::new());
    assert_eq!(
        drv.step(&mut client, &snap, &tables, None, &mut rng)
            .expect("emergency hp"),
        NeuralCombatStepOutcome::Stopped(NeuralCombatStopReason::Flee(
            NeuralRipcordReason::EmergencyHp
        ))
    );
    assert_eq!(drv.ticks_elapsed(), 0);
    assert_eq!(client.as_raw().out.committed_packet_count(), before_pkts);

    drv.reset();
    let snap = snapshot_with_supplies(ego, 54, 50, Vec::new());
    assert_eq!(
        drv.step(&mut client, &snap, &tables, None, &mut rng)
            .expect("out of food"),
        NeuralCombatStepOutcome::Stopped(NeuralCombatStopReason::Flee(
            NeuralRipcordReason::OutOfFood
        ))
    );
    assert_eq!(drv.ticks_elapsed(), 0);

    drv.reset();
    let snap = snapshot_with_supplies(ego, 99, 5, vec![make_item(385, "Shark", 0, 1, "Eat")]);
    assert_eq!(
        drv.step(&mut client, &snap, &tables, None, &mut rng)
            .expect("out of prayer"),
        NeuralCombatStepOutcome::Stopped(NeuralCombatStopReason::Flee(
            NeuralRipcordReason::OutOfPrayer
        ))
    );
    assert_eq!(drv.ticks_elapsed(), 0);

    drv.reset();
    let snap = snapshot_with_supplies(
        ego,
        20,
        50,
        vec![
            make_item(385, "Shark", 0, 1, "Eat"),
            make_item(prayer_pot_id, "Prayer potion(4)", 1, 1, "Drink"),
        ],
    );
    assert!(matches!(
        drv.step(&mut client, &snap, &tables, None, &mut rng)
            .expect("food prevents hp ripcord"),
        NeuralCombatStepOutcome::Stepped { tick: 1, .. }
    ));

    drv.reset();
    let snap = snapshot_with_supplies(
        ego,
        80,
        3,
        vec![make_item(prayer_pot_id, "Prayer potion(4)", 0, 1, "Drink")],
    );
    assert!(matches!(
        drv.step(&mut client, &snap, &tables, None, &mut rng)
            .expect("prayer pot prevents prayer ripcord"),
        NeuralCombatStepOutcome::Stepped { tick: 1, .. }
    ));

    let _ = std::fs::remove_dir_all(policy_path.parent().expect("temp dir"));
}
