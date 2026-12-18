//! Focused `lockstep_gym` unit tests verifying [`crate::friendly::FriendlySet`] hard action-mask
//! lockout, hostile-first player sorting in `Obs2196`, and vault sparring toggle semantics.

use std::sync::Arc;

use api::selected::ClientRevision;
use api::snapshot::{
    ActorView, GameSnapshot, LocalPlayerView, PlayerView, SceneView, StatView, WorldStateView,
    WorldTile,
};
use client_adapter::client_types::ClientConfig;
use client_adapter::config::Cache;
use client_adapter::Client;
use script::combat::CombatTables;

use crate::friendly::{FriendlySet, FriendlyTargetConfig};

use super::*;

fn tables_r289() -> Option<Arc<CombatTables>> {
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

fn bare_client() -> Client {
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
    client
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

fn player_view(index: usize, actor: ActorView) -> PlayerView {
    PlayerView {
        index,
        network: actor.tile,
        actor,
        combat_level: 100,
        skill_level: 0,
        headicons: 0,
        weapon: None,
    }
}

fn remote_player(index: usize, name: &str, tile: WorldTile) -> PlayerView {
    player_view(index, base_actor(name, tile, 80))
}

fn wildy_snapshot(ego: WorldTile, players: Vec<PlayerView>) -> GameSnapshot {
    let mut snap = GameSnapshot::new();
    snap.seed_ingame(2);
    snap.seed_tick(5);
    snap.seed_tile(ego);
    snap.seed_world(WorldStateView {
        map_base_x: 3088,
        map_base_z: 3512,
        level: 0,
        members: true,
        multi_combat: true,
        player_count: players.len() as i32 + 1,
        npc_count: 0,
        cycle: 150,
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
    let mut ego_actor = base_actor("ego", ego, 99);
    ego_actor.actions = Vec::new();
    ego_actor.distance = 0;
    snap.seed_local_player(LocalPlayerView {
        player: player_view(1, ego_actor),
        energy: 100,
        weight: 0,
        animation_update: None,
    });
    snap.seed_players(players);
    snap
}

#[test]
fn lockstep_mask_and_obs_lock_out_friendlies_and_toggle_vault_sparring() {
    let Some(tables) = tables_r289() else {
        return;
    };
    let ego = WorldTile::new(3133, 3560, 0);
    let snap = wildy_snapshot(
        ego,
        vec![
            remote_player(2, "Vault_Buddy", WorldTile::new(3134, 3560, 0)),
            remote_player(3, "External_Friend", WorldTile::new(3135, 3560, 0)),
            remote_player(4, "Hostile_Stranger", WorldTile::new(3139, 3560, 0)),
        ],
    );
    let vault_names = vec!["vault buddy".to_owned()];
    let team_names = vec!["ego".to_owned()];
    let cfg_locked = FriendlyTargetConfig::new(true, ["  External_Friend "]);
    let set_locked = FriendlySet::from_sources(&cfg_locked, &vault_names, &team_names);
    let cd = SlotCooldowns::default();
    let client = bare_client();

    let mask_locked = compute_action_mask_with_friendly(&snap, &tables, &cd, 6, Some(&set_locked));
    assert_eq!(&mask_locked[36..40], &[true, false, false, false]);
    let obs_locked = encode_obs2196(ObsEncodeInput {
        snapshot: &snap,
        client: &client,
        tables: &tables,
        cooldowns: &cd,
        wilderness_level: 6,
        friendly: Some(&set_locked),
    });
    let f = obs_locked.f32_slice();
    assert!(
        (f[111] - (6.0 / 15.0)).abs() < 1.0e-5,
        "hostile ranks first"
    );
    assert!((f[115] - 1.0).abs() < 1.0e-5 && f[131].abs() < 1.0e-5);
    assert!(
        (f[127] - (1.0 / 15.0)).abs() < 1.0e-5,
        "friendlies follow by distance"
    );

    let cfg_spar = FriendlyTargetConfig::new(false, ["External_Friend"]);
    let set_spar = FriendlySet::from_sources(&cfg_spar, &vault_names, &team_names);
    let mask_spar = compute_action_mask_with_friendly(&snap, &tables, &cd, 6, Some(&set_spar));
    assert_eq!(&mask_spar[36..40], &[true, true, false, false]);
    let obs_spar = encode_obs2196(ObsEncodeInput {
        snapshot: &snap,
        client: &client,
        tables: &tables,
        cooldowns: &cd,
        wilderness_level: 6,
        friendly: Some(&set_spar),
    });
    let f = obs_spar.f32_slice();
    assert!((f[111] - (1.0 / 15.0)).abs() < 1.0e-5 && (f[115] - 1.0).abs() < 1.0e-5);
    assert!((f[127] - (6.0 / 15.0)).abs() < 1.0e-5 && (f[131] - 1.0).abs() < 1.0e-5);
    assert!((f[143] - (2.0 / 15.0)).abs() < 1.0e-5 && f[147].abs() < 1.0e-5);
}
