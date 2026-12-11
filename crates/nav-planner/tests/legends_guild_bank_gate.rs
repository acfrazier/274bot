//! Regression tests for Legends' Guild bank route admission at stage 50+ (#40):
//! `scripts/quests/quest_legends/scripts/legends_gate.rs2:38` (`> 0`) and
//! `scripts/quests/quest_legends/scripts/legends_door.rs2:4-13` (`>= 50` entering,
//! unconditional leaving) vs Quest List completion at 75 (`quest.constant:42`).

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use api_read::game_data::for_revision;
use api_read::identity::Deadline;
use api_read::prereq_knowledge::Observation;
use api_read::quest_progress::{EvidenceProvider, EvidenceStamp};
use api_read::selected::{
    FactKey, FamilyPreparation, InclusiveRange, QuestGate, RunKey, StageWindow,
};
use api_read::snapshot::WorldTile;
use api_read::work::{PreparationPhase, SharedCancellation, SliceBudget, StepContext, SystemClock};
use client_data::io::ClientRevision;
use nav_planner::bank_fetch::{plan_bank_fetch, BankFetchRequest, BankStep};
use nav_planner::collision::{
    pack_walk, WorldCollision, LEVELS, SQ_BLOCKED, WALL_NORTH, WALL_SOUTH,
};
use nav_planner::pack::{BankAccess, BankStand};
use nav_planner::quest_gates::{QuestEvidence, QuestGates};
use nav_planner::router::{
    find_actionable_quest_gates, find_with, FindOptions, MissingReq, RouteError, SearchEnv,
};
use nav_planner::transport::{
    DoorDir, TransportEdge, TransportGraph, TransportGraphBuilder, TransportKind,
};
use nav_planner::world::NavWorld;
use nav_planner::WorldState;

const OUTSIDE_GUILD: WorldTile = WorldTile {
    x: 2729,
    z: 3348,
    level: 0,
};
const INSIDE_HALL: WorldTile = WorldTile {
    x: 2729,
    z: 3376,
    level: 0,
};
const GUILD_BANK: WorldTile = WorldTile {
    x: 2732,
    z: 3378,
    level: 2,
};

fn stamp() -> EvidenceStamp {
    EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 1,
        sequence: 1,
    }
}

#[derive(Clone, Copy)]
struct LegendsEvidence {
    range: InclusiveRange,
}

impl EvidenceProvider for LegendsEvidence {
    fn observe_gate(&self, gate: &QuestGate, required: EvidenceStamp) -> Option<Observation> {
        if !stamp().meets(required) {
            return None;
        }
        let truth = match gate {
            QuestGate::Window(w) | QuestGate::WindowOrComplete(w)
                if w.quest.0.as_ref() == "legends" && w.signal.0.as_ref() == "legendsquest" =>
            {
                w.values.test(&self.range)
            }
            QuestGate::Complete(q) if q.0.as_ref() == "legends" => InclusiveRange {
                min: Some(75),
                max: Some(75),
            }
            .test(&self.range),
            _ => return None,
        };
        Some(Observation {
            truth,
            observed: Some(stamp()),
        })
    }
}

fn state_for_range(min: i32, max: i32, establishable: Option<Arc<[StageWindow]>>) -> WorldState {
    let provider: Arc<dyn EvidenceProvider> = Arc::new(LegendsEvidence {
        range: InclusiveRange {
            min: Some(min),
            max: Some(max),
        },
    });
    WorldState {
        map_members: true,
        combat_level: Some(126),
        quest_evidence: Some(QuestEvidence::new(provider, stamp())),
        establishable,
        ..WorldState::empty()
    }
}

fn door_window() -> StageWindow {
    StageWindow {
        quest: FactKey::new("legends"),
        signal: FactKey::new("legendsquest"),
        values: InclusiveRange {
            min: Some(50),
            max: Some(75),
        },
    }
}

fn gate_window() -> StageWindow {
    StageWindow {
        quest: FactKey::new("legends"),
        signal: FactKey::new("legendsquest"),
        values: InclusiveRange {
            min: Some(1),
            max: None,
        },
    }
}

fn door_edge(
    loc_id: i32,
    at: WorldTile,
    to: WorldTile,
    dir: DoorDir,
    gate: Option<StageWindow>,
) -> TransportEdge {
    TransportEdge {
        extra: None,
        kind: TransportKind::Door,
        at,
        to,
        takeoff: None,
        player_delta: None,
        loc_id,
        option: 1,
        ticks: 1,
        dir: Some(dir),
        open_loc_id: Some(loc_id + 2),
        skill_req: vec![],
        item_req: vec![],
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![],
        worn_all_req: vec![],
        forbidden_held: vec![],
        forbidden_worn: vec![],
        members_req: true,
        wildy_cap: None,
        quest_gates: gate.map(|w| QuestGates::new([QuestGate::Window(w)]).expect("gate")),
    }
}

fn stair_edge(loc_id: i32, at: WorldTile, to: WorldTile) -> TransportEdge {
    TransportEdge {
        extra: None,
        kind: TransportKind::Stairs,
        at,
        to,
        takeoff: None,
        player_delta: None,
        loc_id,
        option: 1,
        ticks: 1,
        dir: None,
        open_loc_id: None,
        skill_req: vec![],
        item_req: vec![],
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![],
        worn_all_req: vec![],
        forbidden_held: vec![],
        forbidden_worn: vec![],
        members_req: true,
        wildy_cap: None,
        quest_gates: None,
    }
}

fn add_north_wall(flags: &mut [u32], origin: WorldTile, width: usize, z: i32) {
    for dx in 0..width {
        let row_s = ((z - origin.z) as usize) * width + dx;
        let row_n = ((z + 1 - origin.z) as usize) * width + dx;
        flags[row_s] |= WALL_NORTH;
        flags[row_n] |= WALL_SOUTH;
    }
}

fn synthetic_legends_world() -> (WorldCollision, TransportGraph, Vec<BankStand>) {
    let origin = WorldTile {
        x: 2726,
        z: 3345,
        level: 0,
    };
    let (width, height) = (10usize, 40usize);
    let plane_len = width * height;
    let mut flags = vec![0u32; LEVELS * plane_len];
    add_north_wall(&mut flags, origin, width, 3349);
    add_north_wall(&mut flags, origin, width, 3373);
    let booth_idx =
        2 * plane_len + ((3379 - origin.z) as usize) * width + (2732 - origin.x) as usize;
    flags[booth_idx] = SQ_BLOCKED;
    let (walk, blocked) = pack_walk(&flags);
    let collision = WorldCollision {
        origin,
        width,
        height,
        walk,
        blocked,
        flags: None,
    };
    let mut builder = TransportGraphBuilder::default();
    let gate_at = WorldTile {
        x: 2729,
        z: 3349,
        level: 0,
    };
    let gate_to = WorldTile {
        x: 2729,
        z: 3350,
        level: 0,
    };
    builder.edges.push(door_edge(
        2392,
        gate_at,
        gate_to,
        DoorDir::N,
        Some(gate_window()),
    ));
    builder.edges.push(door_edge(
        2392,
        gate_at,
        gate_at,
        DoorDir::S,
        Some(gate_window()),
    ));
    let door_at = WorldTile {
        x: 2729,
        z: 3373,
        level: 0,
    };
    let door_to = WorldTile {
        x: 2729,
        z: 3374,
        level: 0,
    };
    builder.edges.push(door_edge(
        2897,
        door_at,
        door_to,
        DoorDir::N,
        Some(door_window()),
    ));
    builder
        .edges
        .push(door_edge(2897, door_at, door_at, DoorDir::S, None));
    let hall_stair = WorldTile {
        x: 2732,
        z: 3376,
        level: 0,
    };
    let bank_stair = WorldTile {
        x: 2732,
        z: 3376,
        level: 2,
    };
    builder.edges.push(stair_edge(1738, hall_stair, bank_stair));
    builder.edges.push(stair_edge(1740, bank_stair, hall_stair));
    builder.rebuild_index(&collision);
    let stands = vec![BankStand {
        name: "Bank booth".into(),
        tile: WorldTile {
            x: 2732,
            z: 3379,
            level: 2,
        },
        access: BankAccess::Booth { op: 2 },
    }];
    (collision, builder.build(), stands)
}

fn assert_legends_guild_routes(collision: &WorldCollision, graph: &TransportGraph) {
    for (min, max) in [(0, 0), (1, 1), (45, 45), (1, 45), (1, 74)] {
        let state = state_for_range(min, max, None);
        assert_eq!(
            find_with(
                collision,
                graph,
                OUTSIDE_GUILD,
                GUILD_BANK,
                FindOptions::default(),
                &state
            ),
            Err(RouteError::NoPath),
            "outside -> Legends Guild bank must refuse range [{min}, {max}]"
        );
    }

    for (min, max) in [(50, 50), (51, 74), (50, 75), (75, 75)] {
        let state = state_for_range(min, max, None);
        let route = find_with(
            collision,
            graph,
            OUTSIDE_GUILD,
            GUILD_BANK,
            FindOptions::default(),
            &state,
        )
        .unwrap_or_else(|e| panic!("stage [{min}, {max}] must enter Legends Guild bank: {e:?}"));
        assert_eq!(route.dest, GUILD_BANK);
    }

    let in_progress = state_for_range(1, 74, None);
    assert!(
        find_with(
            collision,
            graph,
            INSIDE_HALL,
            GUILD_BANK,
            FindOptions::default(),
            &in_progress
        )
        .is_ok(),
        "already inside hall -> upstairs bank crosses no quest-gated door"
    );
    assert!(
        find_with(
            collision,
            graph,
            GUILD_BANK,
            OUTSIDE_GUILD,
            FindOptions::default(),
            &in_progress
        )
        .is_ok(),
        "leaving Legends Guild bank -> outside only requires started outer gate (>= 1)"
    );
    assert!(
        find_with(
            collision,
            graph,
            GUILD_BANK,
            WorldTile {
                x: 2729,
                z: 3372,
                level: 0
            },
            FindOptions::default(),
            &state_for_range(0, 0, None)
        )
        .is_ok(),
        "leaving Legends Guild main hall -> courtyard is unconditional"
    );
}

#[test]
fn legends_guild_bank_routes_at_stage_50_and_diagnoses_journal_gate() {
    let (collision, graph, stands) = synthetic_legends_world();
    assert_legends_guild_routes(&collision, &graph);

    let missing = [MissingReq::Carry {
        id: 995,
        count: 100,
    }];
    let bank = [(995, 100)];
    let state_45 = state_for_range(45, 45, None);
    assert!(
        plan_bank_fetch(
            BankFetchRequest {
                missing: &missing,
                bank: &bank,
                stands: &stands,
                from: OUTSIDE_GUILD,
                options: FindOptions::default(),
            },
            SearchEnv {
                collision: &collision,
                graph: &graph,
                state: &state_45,
                avoid: &[],
            },
        )
        .is_err(),
        "plan_bank_fetch must reject Legends Guild below stage 50"
    );

    let state_50 = state_for_range(50, 50, None);
    let fetch = plan_bank_fetch(
        BankFetchRequest {
            missing: &missing,
            bank: &bank,
            stands: &stands,
            from: OUTSIDE_GUILD,
            options: FindOptions::default(),
        },
        SearchEnv {
            collision: &collision,
            graph: &graph,
            state: &state_50,
            avoid: &[],
        },
    )
    .expect("plan_bank_fetch must reach Legends Guild bank at stage 50");
    assert_eq!(
        fetch.steps.first(),
        Some(&BankStep::Walk {
            x: GUILD_BANK.x,
            z: GUILD_BANK.z,
            level: GUILD_BANK.level,
        })
    );

    if !local_289_game_data_available() {
        return;
    }
    let data = for_revision(ClientRevision::R289).expect("289 game data");
    let clock = SystemClock;
    let cancel = SharedCancellation::new();
    let budget = SliceBudget::new(
        NonZeroU32::MIN,
        Deadline::at(Instant::now() + Duration::from_secs(10)),
    );
    let mut step = StepContext::<PreparationPhase>::new(&clock, budget, &cancel);
    let catalog = FamilyPreparation::within(&mut step, |worker| data.prepare_prereq_steps(worker))
        .expect("289 prereq catalog");
    let journal_windows: Arc<[StageWindow]> = catalog
        .establishable_windows()
        .iter()
        .filter(|w| {
            catalog
                .for_journal(&QuestGate::Window((*w).clone()))
                .is_some()
        })
        .cloned()
        .collect::<Vec<_>>()
        .into();

    let unknown_in_progress = state_for_range(1, 74, Some(Arc::clone(&journal_windows)));
    let diagnosed = find_actionable_quest_gates(
        SearchEnv {
            collision: &collision,
            graph: &graph,
            state: &unknown_in_progress,
            avoid: &[],
        },
        OUTSIDE_GUILD,
        &[GUILD_BANK],
        FindOptions::default(),
    )
    .expect("Unknown InProgress Legends Quest must diagnose journal-backed door gate");
    assert!(
        diagnosed
            .iter()
            .any(|g| g.gate == QuestGate::Window(door_window())),
        "expected Window(legends, 50..=75) in {diagnosed:?}"
    );
}

#[test]
#[ignore = "requires NAV_LEGENDS_GUILD_PACK naming a freshly baked real 289 pack"]
fn real_289_legends_guild_door_routes_at_stage_50() {
    let path = std::env::var_os("NAV_LEGENDS_GUILD_PACK")
        .expect("NAV_LEGENDS_GUILD_PACK must name a freshly baked real 289 pack");
    let world = NavWorld::load_pack(Path::new(&path)).expect("decode real 289 pack");
    assert_legends_guild_routes(&world.collision, &world.graph);
}

fn local_289_game_data_available() -> bool {
    let disabled = std::env::var_os("BOT_NO_LOCAL_GAME_DATA").is_some_and(|v| {
        matches!(
            v.to_string_lossy().trim().to_ascii_lowercase().as_ref(),
            "1" | "true" | "yes"
        )
    });
    if disabled || !api_read::game_data::local_game_data_available() {
        return false;
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../api/data/game-data/289.json");
    if path.exists() {
        return true;
    }
    if std::env::var_os("GITHUB_ACTIONS").as_deref() == Some(std::ffi::OsStr::new("true")) {
        return false;
    }
    panic!(
        "missing revision 289 game data at {}; generate local assets with `python tools/local-data/build.py`",
        path.display()
    );
}
