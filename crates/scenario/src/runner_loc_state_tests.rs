use super::*;
use api::snapshot::LocLayer;
use nav_planner::router::Leg;
use nav_planner::test_support::state_route::{closed_passage_world, observed_snapshot};
use nav_planner::transport::{
    Condition, DoorDir, EdgeExtra, OperateAction, Probe, SlotContent, StateTerm, StateValue,
    StateVar, StateVarId, TransportEdge, TransportKind,
};

use crate::{ScenarioSettings, Seed};

const STAND: WorldTile = WorldTile {
    x: 3200,
    z: 3200,
    level: 0,
};
const LEVER: WorldTile = WorldTile { x: 3201, ..STAND };
const TAKEOFF: WorldTile = WorldTile { x: 3203, ..STAND };
const LANDING: WorldTile = WorldTile { x: 3204, ..STAND };
const CLOSED: i32 = 37;
const OPEN: i32 = 38;

/// The closed-passage world: an inward walk-through row that needs the gate
/// open, and the lever sequence from the stand.
fn gate_world() -> (Arc<NavWorld>, Arc<StateVar>) {
    let spec = Arc::new(StateVar {
        values: [CLOSED, OPEN]
            .map(|id| StateValue {
                probes: Box::new([Probe {
                    tile: TAKEOFF,
                    layer: LocLayer::Wall,
                    content: SlotContent::Loc(id),
                }]),
            })
            .into(),
    });
    let action = OperateAction {
        loc_id: 33,
        option: 1,
        at: LEVER,
        layer: LocLayer::WallDecoration,
        stand: STAND,
        ticks: 2,
        var: StateVarId(0),
        spec: Arc::clone(&spec),
        from: 0,
        to: 1,
        life: 500,
    };
    let inward = TransportEdge {
        kind: TransportKind::Door,
        at: TAKEOFF,
        to: LANDING,
        takeoff: Some(TAKEOFF),
        player_delta: None,
        loc_id: CLOSED,
        option: 1,
        ticks: 1,
        dir: Some(DoorDir::E),
        open_loc_id: None,
        skill_req: Vec::new(),
        item_req: Vec::new(),
        consumed_req: Vec::new(),
        item_returns: Vec::new(),
        quest_req: Vec::new(),
        varp_req: Vec::new(),
        worn_req: Vec::new(),
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
        extra: Some(Box::new(EdgeExtra {
            conditions: vec![Condition::State(StateTerm {
                var: StateVarId(0),
                want: 1,
                spec: Arc::clone(&spec),
            })],
            walk_through: true,
            sequence: None,
        })),
    };
    let path = Box::new([STAND, LEVER, WorldTile { x: 3202, ..STAND }, TAKEOFF]);
    (closed_passage_world(action, inward, path), spec)
}

fn runner(world: Arc<NavWorld>, snapshot: GameSnapshot) -> ScenarioRunner {
    let mut runner = ScenarioRunner::with_world(
        Scenario {
            name: "rat gate route",
            seed: Seed {
                profiles: Vec::new(),
                mainland: false,
            },
            steps: Vec::new(),
            proof: Proof::Item {
                name: "Bones",
                count: 1,
            },
            companions: Vec::new(),
            settings: ScenarioSettings::default(),
        },
        Some(world),
    );
    runner.snapshot = snapshot;
    runner
}

fn armed_operates(runner: &mut ScenarioRunner) -> bool {
    runner
        .arm_route(LANDING, FindOptions::default())
        .unwrap_or_else(|error| panic!("fixture route arms: {error}"));
    runner
        .route
        .as_ref()
        .expect("armed route")
        .legs
        .iter()
        .any(|leg| matches!(leg, Leg::Operate { .. }))
}

/// The live runner arms its route from its own snapshot: a completed Open
/// observation admits the gate's direct row, a completed Closed one needs
/// the lever, and a snapshot that cannot complete the observation (the gate
/// zone not replayed) is Unknown and goes to the lever too.
#[test]
fn the_runner_route_reads_the_snapshot_loc_observation() {
    let (world, spec) = gate_world();
    let mut open = runner(Arc::clone(&world), observed_snapshot(&spec, 1, STAND));
    assert!(
        !armed_operates(&mut open),
        "an observed open gate is crossed directly"
    );
    let mut closed = runner(Arc::clone(&world), observed_snapshot(&spec, 0, STAND));
    assert!(
        armed_operates(&mut closed),
        "an observed closed gate needs the lever"
    );
    let mut replaying = observed_snapshot(&spec, 1, STAND);
    replaying.seed_loc_observation(&[], &[]);
    let mut unknown = runner(world, replaying);
    assert!(
        armed_operates(&mut unknown),
        "an incomplete observation is Unknown, not Open"
    );
}
