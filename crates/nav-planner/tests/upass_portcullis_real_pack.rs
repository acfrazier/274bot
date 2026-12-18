//! The Underground Pass portcullis lever on a real 289 pack.
//!
//! Content facts (QUEST-CAMPAIGN-1109, gap "upass | stage upass:2 step
//! cross-double-springtrap"):
//! - The pocket at the west end of the floor grid is closed on its west side
//!   by `portcullis_upass` locs at x 2465, z 9674-9681 (`m38_151.jm2`).
//! - The only way out is `portcullis_lever_up` at (2466,9672)
//!   (`quest_upass/scripts/upass_grid.rs2:1-42`). It asks for nothing, swaps
//!   itself for a down lever, and moves the player through the portcullis in
//!   three forced moves, net (-2, +4) from the tile they stood on. No lever
//!   stands on the far side, so the crossing is one way.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use api_read::identity::Deadline;
use api_read::snapshot::WorldTile;
use api_read::work::{
    InspectionPhase, MonotonicClock, SharedCancellation, SliceBudget, StepContext, SystemClock,
};
use nav_planner::producer;
use nav_planner::router::{find_first_with, FindOptions, Leg, Route, RouteError};
use nav_planner::router::{CursorStep, SearchCursor, SearchOutcome, SearchRequest, NODE_BUDGET};
use nav_planner::transport::{EdgeFacts, TransportKind};
use nav_planner::world::NavWorld;
use nav_planner::zones::ZoneExempt;
use nav_planner::WorldState;

const PACK_ENV: &str = "NAV_UPASS_PACK";
/// `portcullis_lever_up` (`pack/loc.pack`).
const PORTCULLIS_LEVER: i32 = 3337;

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

fn world() -> NavWorld {
    let path = std::env::var_os(PACK_ENV)
        .unwrap_or_else(|| panic!("{PACK_ENV} must name the real 289 pack"));
    NavWorld::load_pack(std::path::Path::new(&path)).expect("decode real 289 pack")
}

/// The area search the Quester's walk makes: any tile within `radius` of the
/// anchor, danger zones as the account sees them (combat level 70, the level
/// of the account that stopped at the springtrap).
fn walk(
    world: &NavWorld,
    from: WorldTile,
    anchor: WorldTile,
    radius: i32,
) -> Result<Route, RouteError> {
    let targets: Vec<_> = (anchor.x - radius..=anchor.x + radius)
        .flat_map(|x| (anchor.z - radius..=anchor.z + radius).map(move |z| tile(x, z)))
        .filter(|&at| world.collision.walkable(at))
        .collect();
    let state = WorldState {
        map_members: true,
        combat_level: Some(70),
        ..WorldState::empty()
    };
    find_first_with(
        &world.collision,
        &world.graph,
        from,
        &targets,
        FindOptions::default(),
        &state,
    )
    .route()
    .cloned()
}

#[test]
#[ignore = "requires NAV_UPASS_PACK pointing to a real 289 pack; absence fails"]
fn regicide_walks_stay_local_with_a_charged_glory() {
    let world = Arc::new(world());
    let lease = producer::lease(&world).expect("real pack lease");
    let state = Arc::new(WorldState {
        map_members: true,
        combat_level: Some(70),
        inv: [(1706, 1)].into(),
        ..WorldState::empty()
    });
    assert!(world.graph.teleports().any(|edge| state.allows(edge)));
    let options = FindOptions {
        zones: ZoneExempt::all(),
        allow_teleports: true,
        ..FindOptions::default()
    };
    let clock = SystemClock;
    let cancellation = SharedCancellation::new();
    let upper = |x, z| WorldTile { x, z, level: 1 };
    // The swing forces (2462,9699) then moves four east (upass_obstacles.rs2:93-123).
    for (from, to) in [
        (tile(2438, 9715), tile(2460, 9699)),
        (tile(2466, 9699), tile(2491, 9692)),
        (tile(2485, 9649), tile(2480, 9629)),
        (tile(2478, 9629), tile(2468, 9646)),
        (tile(2466, 9646), tile(2457, 9633)),
        (tile(2455, 9633), tile(2456, 9647)),
        (tile(2454, 9647), tile(2449, 9650)),
        (tile(2482, 9715), tile(2479, 9721)),
        (tile(2477, 9721), tile(2468, 9723)),
        (tile(2466, 9723), tile(2460, 9721)),
        (tile(2460, 9719), tile(2446, 9723)),
        (tile(2438, 9715), tile(2444, 9699)),
        (tile(2444, 9699), tile(2449, 9696)),
        (tile(2449, 9696), tile(2460, 9699)),
        (tile(2491, 9690), tile(2483, 9679)),
        (tile(2481, 9679), tile(2477, 9677)),
        (tile(2477, 9677), tile(2466, 9673)),
        (tile(2464, 9677), tile(2444, 9677)),
        (tile(2442, 9677), tile(2441, 9677)),
        (tile(2439, 9677), tile(2436, 9676)),
        (tile(2434, 9676), tile(2433, 9676)),
        (tile(2423, 9660), tile(2393, 9656)),
        (tile(2393, 9654), tile(2393, 9651)),
        // Successful ledge and rock bridge landings (upass_obstacles.rs2:246-328).
        (tile(2374, 9638), tile(2379, 9634)),
        (tile(2381, 9634), tile(2386, 9631)),
        (tile(2388, 9631), tile(2391, 9627)),
        (tile(2393, 9627), tile(2398, 9632)),
        (tile(2400, 9632), tile(2405, 9637)),
        (tile(2407, 9637), tile(2419, 9605)),
        (tile(2387, 9605), tile(2376, 9610)),
        (tile(2371, 9666), tile(2407, 9725)),
        // Collapsed bridges (upass_obstacles.rs2:368-406).
        (upper(2173, 4725), upper(2120, 4686)),
        (upper(2113, 4729), upper(2120, 4686)),
        (upper(2124, 4686), upper(2162, 4666)),
        (upper(2162, 4662), upper(2161, 4657)),
        (upper(2161, 4653), upper(2145, 4648)),
    ] {
        let start = Instant::now();
        let request = SearchRequest::Single {
            from,
            to,
            options,
            avoid: Box::new([]),
            max_settles: NODE_BUDGET,
        };
        let mut cursor = SearchCursor::new(request, lease.clone(), Arc::clone(&state)).unwrap();
        let budget = SliceBudget::new(
            NonZeroU32::new(10_000_000).unwrap(),
            Deadline::after(clock.now(), Duration::from_secs(5)),
        );
        let mut context = StepContext::<InspectionPhase>::new(&clock, budget, &cancellation);
        let CursorStep::Complete(done) = cursor.advance(&mut context) else {
            panic!(
                "{from:?} -> {to:?} exceeded local work: {}",
                cursor.forward_settled()
            );
        };
        let settled = done.forward_settled();
        let (SearchOutcome::Single { route }, _) = done.into_parts() else {
            panic!("expected single search");
        };
        let route = route.unwrap_or_else(|e| panic!("{from:?} -> {to:?}: {e:?}"));
        assert_eq!(route.destination(), to);
        let single_time = start.elapsed();
        let first_start = Instant::now();
        let first = find_first_with(&world.collision, &world.graph, from, &[to], options, &state);
        println!(
            "{from:?} -> {to:?}: single={settled} {single_time:?}, first={} {:?}",
            first.settled(),
            first_start.elapsed()
        );
        let selected = first.route().unwrap();
        assert_eq!(selected.dest, to);
        assert_eq!(selected.ticks, route.ticks());
        let walking = find_first_with(
            &world.collision,
            &world.graph,
            from,
            &[to],
            FindOptions {
                allow_teleports: false,
                ..options
            },
            &state,
        );
        assert_eq!(selected.ticks, walking.route().unwrap().ticks);
        assert!(matches!(selected.legs.as_slice(), [Leg::Walk { .. }]));
        assert!(settled < 100_000 && first.settled() < 100_000);
    }
}

fn lever_hops(route: &Route) -> usize {
    route
        .legs
        .iter()
        .filter(|leg| matches!(leg, Leg::Transport { edge } if edge.loc_id == PORTCULLIS_LEVER))
        .count()
}

#[test]
#[ignore = "requires NAV_UPASS_PACK pointing to a real 289 pack; absence fails"]
fn the_portcullis_lever_is_one_edge_with_no_requirement() {
    let world = world();
    let edges: Vec<_> = world
        .graph
        .edges()
        .filter(|edge| edge.loc_id() == PORTCULLIS_LEVER)
        .collect();
    assert_eq!(edges.len(), 1, "{edges:?}");
    let edge = edges[0];
    assert_eq!(edge.kind(), TransportKind::AgilityShortcut);
    assert_eq!((edge.at(), edge.option()), (tile(2466, 9672), 1));
    assert_eq!(edge.takeoff(), Some(tile(2466, 9673)));
    assert_eq!(edge.to(), tile(2464, 9677), "net step (-2, +4)");
    assert_eq!(edge.ticks(), 8);
    assert!(edge.skill_req().is_empty() && edge.item_req().is_empty());
    assert!(edge.varp_req().is_empty() && edge.quest_gates().is_empty());
}

#[test]
#[ignore = "requires NAV_UPASS_PACK pointing to a real 289 pack; absence fails"]
fn the_grid_exit_reaches_the_double_springtrap_through_the_lever() {
    let world = world();
    let route = walk(&world, tile(2466, 9677), tile(2396, 9677), 1)
        .expect("the springtrap anchor is reachable from the grid exit");
    assert_eq!(lever_hops(&route), 1, "one lever pull");
    assert!(
        (2395..=2397).contains(&route.dest.x) && (9676..=9678).contains(&route.dest.z),
        "{:?}",
        route.dest
    );
}

#[test]
#[ignore = "requires NAV_UPASS_PACK pointing to a real 289 pack; absence fails"]
fn the_way_back_east_through_the_portcullis_stays_closed() {
    let world = world();
    assert!(
        matches!(
            walk(&world, tile(2464, 9677), tile(2466, 9677), 0),
            Err(RouteError::NoPath)
        ),
        "no lever stands west of the portcullis"
    );
}
