use super::*;
use crate::acquire::test_fixture::{fixture_world, stats_with};
use crate::combat::{CombatRequest, CombatTables};
use crate::ctx::test_support::NullDriver;
use crate::native::{minimal_selected_data_for_test, PreparedConfig};
use api::snapshot::{
    ActorView, GameSnapshot, HitmarkView, HitmarksView, LocalPlayerView, PlayerView,
    WorldStateView, WorldTile,
};
use serde_json::json;

fn finished(result: Result<Preparation, compiled::PrepareRunError>) -> Preparation {
    let job = match result {
        Ok(job) => job,
        Err(compiled::PrepareRunError::Full) => panic!("worker pool full"),
        Err(compiled::PrepareRunError::Other(error)) => panic!("{error:?}"),
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !job.is_finished() {
        assert!(Instant::now() < deadline, "preparation timed out");
        std::thread::yield_now();
    }
    job
}

fn join_turn(slot: &mut SlotScript, snap: &GameSnapshot) {
    slot.tick_api(&mut ScriptCtx {
        driver: &mut NullDriver::default(),
        tick: 10,
        here: Some((3185, 3436, 0)),
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: Some(snap),
        obj_names: None,
        compiled: Default::default(),
    });
}

#[test]
fn gather_publishes_its_first_status_on_the_join_turn() {
    let fixture = fixture_world();
    let mut data: api::game_data::SelectedGameData = serde_json::from_value(json!({
        "schema_version": 5, "revision": 289, "items": [], "consumption": [], "pickpocket": [],
        "gather_resources": [{
            "skill": "mining", "method": "mining.iron", "methods": ["mining.iron"],
            "aliases": [], "key": "iron", "resources": ["iron"], "label": "Iron ore",
            "level": 15, "selectable": true
        }]
    }))
    .unwrap();
    data.bind_test_catalogs(fixture.recipes, Some(fixture.gather));
    let bag = SettingsBag::from_iter([
        ("skill".into(), json!("Mining")),
        ("miningResources".into(), json!(["iron"])),
        ("disposition".into(), json!("Power")),
    ]);
    let retained = Arc::new(Mutex::new(RetainedMemory::default()));
    let job = finished(compiled::prepare_run(compiled::PendingCompiledStart {
        card: &crate::gatherer::CARD,
        run: RunKey {
            slot: 41,
            run: 2,
            session: 1,
        },
        bag: Arc::new(bag),
        selected: Arc::new(data),
        banks: fixture.banks,
        retained: Arc::clone(&retained),
        account: String::new(),
    }));
    let mut slot = SlotScript::new();
    slot.retained = Some(retained);
    slot.api = Some(Box::new(ApiSeat {
        gather: GatherSeat::Preparing { token: 7, job },
        ..Default::default()
    }));
    join_turn(&mut slot, &GameSnapshot::new());
    let api = slot.api.as_ref().unwrap();
    let page = api
        .page
        .as_ref()
        .unwrap_or_else(|| panic!("{:?}", api.terminal));
    assert_eq!(page.token, 7);
    assert_eq!(page.status.as_ref().unwrap().card, crate::gatherer::CARD.id);
}

#[test]
fn one_turn_combat_settles_on_the_join_turn() {
    let cell = SettleCell::default();
    let card_cell = Arc::clone(&cell);
    let job = finished(compiled::prepare_native_run(
        RunKey {
            slot: 42,
            run: 2,
            session: 1,
        },
        minimal_selected_data_for_test(),
        String::new(),
        move |data| {
            let tables = CombatTables::build(Arc::clone(data)).unwrap();
            let request = CombatRequest {
                until_ticks: 1,
                ..Default::default()
            };
            let card = CombatSessionCard::new(Arc::new(request), tables, card_cell);
            let config = PreparedConfig::new(
                crate::combat_session::CARD_ID,
                1,
                1,
                Arc::new(SettingsBag::new()),
                (),
            );
            Ok((Box::new(card), config))
        },
    ));
    let mut slot = SlotScript::new();
    slot.api = Some(Box::new(ApiSeat {
        combat: CombatSeat::Preparing {
            token: 8,
            job,
            cell,
            cancelled: None,
            #[cfg(feature = "neural-combat")]
            request: Arc::default(),
            #[cfg(feature = "neural-combat")]
            neural_declined: false,
        },
        ..Default::default()
    }));
    join_turn(&mut slot, &combat_snapshot());
    let result = slot.api.as_ref().unwrap().combat_terminal.as_ref();
    let Some(CombatEnd::Fought { token: 8, report }) = result else {
        panic!("expected combat result on join, got {result:?}");
    };
    assert_eq!(report.end, crate::api_combat::ReportEnd::Budget);
    assert_eq!(report.ticks, 1);
}

fn combat_snapshot() -> GameSnapshot {
    let mut snap = GameSnapshot::new();
    let tile = WorldTile::new(3185, 3436, 0);
    snap.seed_ingame(2);
    snap.seed_tick(10);
    snap.seed_tile(tile);
    snap.seed_stats(stats_with(&[("Hitpoints", 10)]));
    snap.seed_varps(
        (0..api::prayer::PRAYER_COUNT)
            .map(|offset| api::snapshot::VarpView {
                index: api::prayer::PRAYER_VARP0 + offset as i32,
                value: 0,
            })
            .collect(),
    );
    snap.seed_inventory(Vec::new(), 28);
    snap.seed_equipment(Vec::new());
    snap.seed_world(WorldStateView {
        map_base_x: 3136,
        map_base_z: 3392,
        level: 0,
        members: false,
        multi_combat: false,
        player_count: 1,
        npc_count: 0,
        cycle: 300,
    });
    snap.seed_hitmarks(HitmarksView {
        marks: [HitmarkView {
            kind: 0,
            value: 0,
            cycle: 0,
        }; 4],
        loop_cycle: 300,
    });
    snap.seed_local_player(LocalPlayerView {
        player: PlayerView {
            index: 0,
            network: tile,
            actor: ActorView {
                name: Some("alice".into()),
                actions: Vec::new(),
                tile,
                distance: 0,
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
                in_combat: false,
            },
            combat_level: 3,
            skill_level: 3,
            headicons: 0,
            weapon: None,
        },
        energy: 100,
        weight: 0,
        animation_update: None,
    });
    snap
}
