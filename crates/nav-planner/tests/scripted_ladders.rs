use std::sync::Arc;

use api_read::prereq_knowledge::Observation;
use api_read::quest_progress::{EvidenceProvider, EvidenceStamp};
use api_read::selected::{InclusiveRange, QuestGate, RunKey};
use api_read::snapshot::WorldTile;
use nav_planner::quest_gates::QuestEvidence;
use nav_planner::router::{find_first_with, find_with, FindOptions, Leg, RouteError};
use nav_planner::transport::{EdgeFacts, TransportKind};
use nav_planner::world::NavWorld;
use nav_planner::WorldState;

/// Answers Dwarf Cannon stage windows from the held stage; every other gate stays unknown.
struct McannonStage(i32);

impl EvidenceProvider for McannonStage {
    fn observe_gate(&self, gate: &QuestGate, required_after: EvidenceStamp) -> Option<Observation> {
        let QuestGate::Window(window) = gate else {
            return None;
        };
        (&*window.signal.0 == "mcannon").then(|| Observation {
            truth: window.values.test(&InclusiveRange {
                min: Some(self.0),
                max: Some(self.0),
            }),
            observed: Some(required_after),
        })
    }
}

fn at_mcannon_stage(stage: i32) -> WorldState {
    WorldState::empty()
        .with_map_members(true)
        .with_quest_evidence(QuestEvidence::new(
            Arc::new(McannonStage(stage)),
            EvidenceStamp {
                run: RunKey {
                    slot: 1,
                    run: 1,
                    session: 1,
                },
                tick: 0,
                sequence: 0,
            },
        ))
}

/// `ladders.rs2` hands the guard tower ladder at `0_40_53_10_49` to
/// `@ladder_to_dwarf_remains`, which climbs only at or after stage
/// `^mcannon_tasked_with_checking_guard_tower` (2)
/// (`quest_mcannon/scripts/locs/mcannon_ladders.rs2:1-8`).
#[test]
#[ignore = "requires NAV_SCRIPTED_LADDERS_PACK pointing to a real 289 pack; absence fails"]
fn guard_tower_ladder_climbs_only_once_the_tower_check_is_tasked() {
    let path = std::env::var_os("NAV_SCRIPTED_LADDERS_PACK")
        .expect("NAV_SCRIPTED_LADDERS_PACK must name the real 289 pack");
    let world = NavWorld::load_pack(std::path::Path::new(&path)).expect("decode real 289 pack");
    let below = WorldTile {
        x: 2572,
        z: 3463,
        level: 0,
    };
    let remains = WorldTile {
        x: 2567,
        z: 3444,
        level: 2,
    };
    let foot = WorldTile {
        x: 2570,
        z: 3441,
        level: 0,
    };
    let options = FindOptions {
        allow_teleports: false,
        allow_bank_fetch: false,
        ..FindOptions::default()
    };
    let route = find_with(
        &world.collision,
        &world.graph,
        below,
        remains,
        options,
        &at_mcannon_stage(2),
    )
    .expect("a tasked player climbs the guard tower to the dwarf remains");
    assert!(
        route.legs.iter().any(|leg| matches!(leg,
            Leg::Transport { edge }
                if edge.loc_id == 1747 && edge.at == foot && edge.to.level == 1)),
        "route must climb the handed-off ground-floor ladder: {route:?}"
    );
    assert_eq!(
        find_with(
            &world.collision,
            &world.graph,
            below,
            remains,
            options,
            &at_mcannon_stage(1),
        )
        .unwrap_err(),
        RouteError::NoPath,
        "the trap door stays shut before the tower check is tasked"
    );
}

#[test]
#[ignore = "requires NAV_SCRIPTED_LADDERS_PACK pointing to a real 289 pack; absence fails"]
fn mainland_web_path_reaches_mage_arena_bank_cellar() {
    let path = std::env::var_os("NAV_SCRIPTED_LADDERS_PACK")
        .expect("NAV_SCRIPTED_LADDERS_PACK must name the real 289 pack");
    let world = NavWorld::load_pack(std::path::Path::new(&path)).expect("decode real 289 pack");
    let origin = WorldTile {
        x: 3097,
        z: 3957,
        level: 0,
    };
    let bank = WorldTile {
        x: 2534,
        z: 4713,
        level: 0,
    };
    let state = WorldState {
        combat_level: Some(126),
        inv: std::collections::HashMap::from([(946, 1)]),
        ..WorldState::empty().with_map_members(true)
    };
    let route = find_with(
        &world.collision,
        &world.graph,
        origin,
        bank,
        FindOptions {
            allow_wilderness: true,
            allow_teleports: false,
            allow_bank_fetch: false,
            ..FindOptions::default()
        },
        &state,
    )
    .expect("mainland side of Mage Arena webs must reach Gundai's cellar");
    let hops: Vec<_> = route
        .legs
        .iter()
        .filter_map(|leg| match leg {
            Leg::Transport { edge } => Some(edge.as_ref()),
            _ => None,
        })
        .collect();
    assert!(
        hops.iter().any(|edge| edge.loc_id() == 733),
        "route must cross a Mage Arena web: {route:?}"
    );
    assert!(
        hops.iter()
            .any(|edge| edge.kind() == TransportKind::Ladder && edge.loc_id() == 2871),
        "route must climb the content-derived cellar ladder: {route:?}"
    );
    assert_eq!(route.dest, bank);
    println!("edges={} route={route:?}", world.graph.edge_count());
}

#[test]
#[ignore = "requires NAV_SCRIPTED_LADDERS_PACK pointing to a real 289 pack; absence fails"]
fn refused_rellekka_search_does_not_flood_from_a_nominal_stair_landing() {
    use std::collections::{HashMap, HashSet};

    let path = std::env::var_os("NAV_SCRIPTED_LADDERS_PACK")
        .expect("NAV_SCRIPTED_LADDERS_PACK must name the real 289 pack");
    let world = NavWorld::load_pack(std::path::Path::new(&path)).expect("decode real 289 pack");
    let state = WorldState {
        map_members: true,
        combat_level: Some(126),
        quests: HashSet::from([
            "Prince Ali Rescue".into(),
            "Rune Mysteries".into(),
            "Lost City".into(),
            "Shilo Village".into(),
            "Tree Gnome Village".into(),
            "The Grand Tree".into(),
        ]),
        inv: HashMap::from([
            (995, 10_000),
            (554, 1_000),
            (555, 1_000),
            (556, 1_000),
            (557, 1_000),
            (558, 1_000),
            (561, 1_000),
            (563, 1_000),
        ]),
        stats: (0..21).map(|skill| (skill, 99)).collect(),
        ..WorldState::empty()
    };
    let search = find_first_with(
        &world.collision,
        &world.graph,
        WorldTile {
            x: 3222,
            z: 3218,
            level: 0,
        },
        &[WorldTile {
            x: 2664,
            z: 3664,
            level: 0,
        }],
        FindOptions::default(),
        &state,
    );
    assert_eq!(search.route().unwrap_err(), RouteError::NoPath);
    println!(
        "refused_rellekka settled={} proof={:?} scratch={:?}",
        search.settled(),
        search.proof(),
        search.scratch_capacities(),
    );
}
