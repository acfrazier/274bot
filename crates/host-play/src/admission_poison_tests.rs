use super::*;
use api::WorldTile;
use nav_planner::collision::WorldCollision;
use nav_planner::transport::TransportGraph;
use nav_planner::zones::{Zone, ZoneClass, ZoneKind, ZoneTable};
use nav_planner::WorldState;

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

fn input(pos: WorldTile, combat: u8) -> RiskInput {
    let mut input = RiskInput::default();
    input.pos = pos;
    input.combat = Some(combat);
    input.hp = 99;
    input.hp_max = 99;
    input.defence = 99;
    input.poison = PoisonState::Clear;
    input.tick = 100;
    input.set_missing_facts(false);
    input.set_overflow(false);
    input.set_input_locked(false);
    input.set_unattributed(false);
    input.set_map_members(true);
    input
}

#[test]
fn witness_admits_poison_kind_key() {
    if !api::test_support::game_data_available() {
        return;
    }
    let origin = tile(0, 0);
    let from = tile(1, 1);
    let to = tile(35, 1);
    let mut graph = TransportGraph::default();
    // One corridor and a real poisonspider kind. The ordinary all-zone
    // grant permits the crossing, not a retry that singles out its key.
    graph.zones = Some(
        ZoneTable::from_parts(
            vec![Zone::npc(tile(20, 1), 0, ZoneClass::Always, u16::MAX, 0)],
            vec![ZoneKind::new(
                "poisonspider",
                "Poison spider",
                134,
                0,
                false,
                false,
            )],
            vec![],
            vec![],
            vec![],
            origin,
            40,
            3,
            &graph.wilderness,
        )
        .unwrap(),
    );
    let world = NavWorld::from_parts(
        WorldCollision {
            origin,
            width: 40,
            height: 3,
            walk: vec![0; 480],
            blocked: (0..480)
                .step_by(64)
                .map(|start| {
                    (start..(start + 64).min(480)).fold(0, |mask, i| {
                        if i / 40 == 1 {
                            mask
                        } else {
                            mask | (1 << (i % 64))
                        }
                    })
                })
                .collect(),
            flags: None,
        },
        graph,
        vec![],
    );
    let state = WorldState {
        combat_level: Some(80),
        map_members: true,
        ..WorldState::empty()
    };
    let decision = crate::WalkGlobals::default().manual_decision(true);
    let search = |pose| {
        let admission = Admission::manual(decision, pose, 1);
        route(
            &world,
            &admission,
            FindOptions {
                zones: decision.zones(),
                ..FindOptions::default()
            },
            |options| {
                let route = nav_planner::router::find_with(
                    &world.collision,
                    &world.graph,
                    from,
                    to,
                    options,
                    &state,
                )
                .unwrap();
                crate::RouteOutcome::Routed(route)
            },
            || panic!("the ordinary authorized route should be found"),
        )
    };
    let clear = search(input(from, 80));
    assert!(clear.refusal.is_none());
    let clear = clear.assessment.unwrap();
    assert_eq!(clear.verdict, Verdict::Survivable);
    assert_eq!(clear.crossings[0].key, ZoneKey::Zone(0));
    assert_eq!(clear.crossings[0].poison, 6);
    let hit = clear.poison.first_hit.unwrap();

    let mut pose = clear.input;
    pose.poison = PoisonState::Immune { until_lower: 160 };
    let immune = search(pose).assessment.unwrap();
    assert_eq!(immune.crossings[0].poison, 0);
    let mut just_expired = pose;
    just_expired.tick = 161 - hit;
    assert!(!fresh(&immune, just_expired));
    let recharged = search(just_expired).assessment.unwrap();
    assert_eq!(recharged.crossings[0].poison, 6);
    assert_eq!(recharged.poison.first_hit, Some(hit));
}

#[test]
fn rock_crab_pick_crossings_have_zero_poison() {
    if !api::test_support::game_data_available() {
        return;
    }
    let Some(path) =
        api::test_support::local_asset_path("BOT_NAV_PACK", "", "revision 289 nav pack")
    else {
        return;
    };
    let world = NavWorld::load_pack(&path).unwrap();
    let tables = tables(&world).unwrap();
    world
        .bind_named_bank_facts(tables.combat.selected())
        .unwrap();
    let from = tile(2712, 3707);
    let decision = crate::WalkGlobals::default().manual_decision(true);
    let state = WorldState {
        combat_level: Some(36),
        map_members: true,
        inventory_ready: true,
        equipment_ready: true,
        ..WorldState::empty()
    };
    let banks = world
        .named_bank_facts()
        .unwrap()
        .banks()
        .iter()
        .filter(|bank| {
            bank.routable
                && bank.eligible(
                    |skill| Some(if [0, 2, 3].contains(&skill) { 40 } else { 1 }),
                    |_| false,
                    api::named_banks::BankPreferences::default(),
                )
        })
        .map(|bank| bank.tile)
        .collect::<Vec<_>>();
    let route = nav_planner::router::find_first_with(
        &world.collision,
        &world.graph,
        from,
        &banks,
        FindOptions {
            zones: decision.zones(),
            ..FindOptions::default()
        },
        &state,
    )
    .into_route()
    .unwrap();
    let assessed = assess(
        &route,
        &world,
        &Admission::manual(decision, input(from, 36), 1),
    );
    assert!(
        assessed.plan.complete && !assessed.crossings.is_empty(),
        "{}",
        assessed.reason
    );
    assert!(assessed
        .crossings
        .iter()
        .all(|crossing| crossing.poison == 0));
    assert_eq!(assessed.poison.pulse, 0);
}
