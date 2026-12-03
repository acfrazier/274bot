use std::num::{NonZeroU32, NonZeroU64};
use std::sync::Arc;
use std::time::Duration;

use api::identity::{Deadline, ProcessIncarnation, RequestIdMinter, Scope, WorkIdentity};
use api::snapshot::{GameSnapshot, LocView, SceneView, WorldTile};
use api::work::{
    InputRevision, InspectionPhase, MonotonicClock, SharedCancellation, SliceBudget, StepContext,
    SystemClock,
};
use client::dash3d::CollisionFlag;

use crate::collision::{pack_walk, WorldCollision, LEVELS};
use crate::contract::{NavLease, RoutePlanLease};
use crate::producer::{self, OwnerResultLedger};
use crate::router::{
    find_with, CursorStep, FindOptions, Route, SearchCursor, SearchOutcome, SearchRequest,
};
use crate::transport::{
    Condition, EdgeExtra, OperateAction, Sequence, SlotContent, StateTables, StateTerm, StateVar,
    TransportEdge, TransportGraphBuilder,
};
use crate::{world::NavWorld, WorldState};

/// A ready snapshot of a player at `player` that completes the observation
/// of value `value` of `spec` (design §5.3): every probe zone is
/// replay-complete, every slot is settled, and exactly the locs of that value
/// stand on their probe slots. The snapshot seeds need api's `test-support`,
/// which each consumer selects with its own test features.
pub fn observed_snapshot(spec: &StateVar, value: u8, player: WorldTile) -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_tile(player);
    snapshot.seed_scene(SceneView {
        available: true,
        base_x: player.x - 48,
        base_z: player.z - 48,
        level: player.level,
        width: 104,
        height: 104,
        ..SceneView::default()
    });
    let probes = spec.values.iter().flat_map(|value| value.probes.iter());
    let tiles: Vec<WorldTile> = probes.map(|probe| probe.tile).collect();
    snapshot.seed_loc_observation(&tiles, &[]);
    snapshot.seed_locs(
        spec.values[usize::from(value)]
            .probes
            .iter()
            .filter_map(|probe| match probe.content {
                SlotContent::Loc(id) => Some(LocView {
                    typecode: 0,
                    info: 0,
                    id,
                    name: None,
                    description: None,
                    actions: Vec::new(),
                    tile: probe.tile,
                    distance: 0,
                    layer: probe.layer,
                    shape: 0,
                    angle: 0,
                    width: 1,
                    length: 1,
                    footprint_width: 1,
                    footprint_length: 1,
                    block_walk: false,
                    block_range: false,
                    active: false,
                    animation: -1,
                    map_function: -1,
                    map_scene: -1,
                    force_approach: 0,
                }),
                SlotContent::Empty => None,
            })
            .collect(),
    );
    snapshot
}

/// The world of [`closed_passage_routes`]: a straight passage from the stand
/// to the landing whose inward crossing needs the open state, one sequence
/// row from the stand over `path`, and a conventional outward door.
pub fn closed_passage_world(
    action: OperateAction,
    mut inward: TransportEdge,
    path: Box<[WorldTile]>,
) -> Arc<NavWorld> {
    let stand = action.stand;
    let landing = inward.to;
    let takeoff = *path.last().expect("fixture has a path to the gate");
    assert_eq!(landing.x, takeoff.x + 1);
    let width = (landing.x - stand.x + 1) as usize;
    let mut flags = vec![0; width * LEVELS];
    flags[width - 2] = CollisionFlag::W_E as u32;
    flags[width - 1] = CollisionFlag::W_W as u32;
    let (walk, blocked) = pack_walk(&flags);
    let collision = WorldCollision {
        origin: stand,
        width,
        height: 1,
        walk,
        blocked,
        flags: None,
    };
    inward.at = takeoff;
    inward.takeoff = Some(takeoff);
    inward.dir = None;
    inward.extra = Some(Box::new(EdgeExtra {
        conditions: vec![Condition::State(StateTerm {
            var: action.var,
            want: action.to,
            spec: Arc::clone(&action.spec),
        })],
        walk_through: true,
        sequence: None,
    }));
    let mut sequence = inward.clone();
    sequence.takeoff = Some(stand);
    sequence.ticks += action.ticks;
    sequence.extra = Some(Box::new(EdgeExtra {
        conditions: Vec::new(),
        walk_through: false,
        sequence: Some(0),
    }));
    let mut outward = inward.clone();
    outward.takeoff = Some(landing);
    outward.to = takeoff;
    outward.extra = None;
    let graph = TransportGraphBuilder {
        edges: vec![inward, sequence, outward],
        at: [(takeoff, vec![0]), (stand, vec![1]), (landing, vec![2])].into(),
        ..TransportGraphBuilder::default()
    }
    .build_with_state(StateTables {
        vars: Box::new([Arc::clone(&action.spec)]),
        actions: Box::new([action]),
        paths: Box::new([path]),
        sequences: Box::new([Sequence {
            action: 0,
            path: 0,
            crossing: 0,
        }]),
    })
    .expect("valid closed-passage fixture");
    Arc::new(NavWorld::from_parts(collision, graph, Vec::new()))
}

/// A straight passage with a closed inward sequence and a conventional outward door.
pub fn closed_passage_routes(
    action: OperateAction,
    inward: TransportEdge,
    path: Box<[WorldTile]>,
    snapshot: &GameSnapshot,
) -> [(Route, RoutePlanLease); 2] {
    let stand = action.stand;
    let landing = inward.to;
    let world = closed_passage_world(action, inward, path);
    let lease = producer::lease(&world).expect("fixture fits the lease limits");
    let state = Arc::new(WorldState::empty().with_loc_state(&lease, snapshot));
    [(stand, landing), (landing, stand)].map(|(from, to)| {
        let legacy = find_with(
            &world.collision,
            &world.graph,
            from,
            to,
            FindOptions::default(),
            &state,
        )
        .unwrap_or_else(|error| panic!("no fixture route from {from:?} to {to:?}: {error:?}"));
        (legacy, publish(&lease, Arc::clone(&state), from, to))
    })
}

fn publish(
    lease: &NavLease,
    state: Arc<WorldState>,
    from: WorldTile,
    to: WorldTile,
) -> RoutePlanLease {
    let mut cursor = SearchCursor::new(
        SearchRequest::Single {
            from,
            to,
            options: FindOptions::default(),
            avoid: Box::new([]),
            max_settles: 32,
        },
        lease.clone(),
        state,
    )
    .expect("fixture search has valid endpoints and a matching pack");
    let units = NonZeroU32::new(64).expect("positive fixture slice budget");
    let clock = SystemClock;
    let cancel = SharedCancellation::new();
    let route = (0..32)
        .find_map(|_| {
            let budget =
                SliceBudget::new(units, Deadline::after(clock.now(), Duration::from_secs(5)));
            match cursor.advance(&mut StepContext::<InspectionPhase>::new(
                &clock, budget, &cancel,
            )) {
                CursorStep::Complete(completion) => {
                    let SearchOutcome::Single { route } = completion.into_parts().0 else {
                        panic!("single-target search returned another result shape");
                    };
                    Some(route.expect("fixture route must exist"))
                }
                CursorStep::Yielded => None,
                CursorStep::Cancelled(reason) => panic!("fixture search was cancelled: {reason:?}"),
                CursorStep::Failed(error) => panic!("fixture search failed: {error:?}"),
            }
        })
        .expect("small fixture route search completes");
    let bound = producer::compact_route_result_bytes(&route).expect("fixture has a bounded route");
    let ledger = OwnerResultLedger::with_limits(bound, bound);
    let charge = ledger
        .reserve_compact_route(&route)
        .expect("ledger budget covers the fixture route");
    let identity = WorkIdentity::new(
        RequestIdMinter::new()
            .mint()
            .expect("the first request ID is available"),
        ProcessIncarnation::from_start_nonce(NonZeroU64::MIN),
        Scope::Process,
        None,
    )
    .expect("fixture uses a process-scoped identity");
    producer::publish_compact_route(lease, identity, InputRevision::FIRST, route, charge)
}
