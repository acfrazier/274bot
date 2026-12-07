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

use api_read::snapshot::WorldTile;
use nav_planner::router::{find_first_with, FindOptions, Leg, Route, RouteError};
use nav_planner::transport::{EdgeFacts, TransportKind};
use nav_planner::world::NavWorld;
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
