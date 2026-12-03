//! Ape Atoll (Monkey Madness) on a real 289 pack: the climbing ropes of the
//! Ape Atoll caverns are modelled, and the walks content forbids stay refused.
//!
//! Content facts (QUEST-CAMPAIGN-1109, gap "mm | stage mm:ch2 step talk-garkor"):
//! - The south dungeon behind the bamboo ladder (`ape_atoll_dungeon.rs2:1-6`)
//!   is a closed cave. The cavern with the crates and the three ropes
//!   (`quest_mm.rs2:1000-1017`, `mm_temple.rs2:23-28`) is a separate cave
//!   that the village trapdoors and the crate hole drop into
//!   (`mm_temple.rs2:9-17`, `quest_mm.rs2:964-994`).
//! - The village main gate opens only for a monkey
//!   (`quest_mm.rs2:1110-1121`), so no walk reaches the village from the
//!   landing; a human enters by being knocked out (`mm_archer.rs2:66-80`,
//!   `aa_monkey_guard.rs2:48-76`).

use api::snapshot::WorldTile;
use nav_planner::router::{find_with, FindOptions, Leg, RouteError};
use nav_planner::transport::{EdgeFacts, TransportKind};
use nav_planner::world::NavWorld;
use nav_planner::zones::ZoneExempt;
use nav_planner::WorldState;

const PACK_ENV: &str = "NAV_APE_ATOLL_PACK";
/// `mm_climbing_rope_bottom_eastern_warehouse` (`pack/loc.pack`).
const EASTERN_ROPE: i32 = 4728;
/// `mm_climbing_rope_bottom_temple`.
const TEMPLE_ROPE: i32 = 4881;
/// `mm_climbing_rope_bottom_western_warehouse`.
const WESTERN_ROPE: i32 = 4889;

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

fn world() -> NavWorld {
    let path = std::env::var_os(PACK_ENV)
        .unwrap_or_else(|| panic!("{PACK_ENV} must name the real 289 pack"));
    NavWorld::load_pack(std::path::Path::new(&path)).expect("decode real 289 pack")
}

/// Danger zones are exempt so each result tests geometry and transports; the
/// Quester's `cross` declaration grants the same walk.
fn route(
    world: &NavWorld,
    from: WorldTile,
    to: WorldTile,
) -> Result<nav_planner::router::Route, RouteError> {
    let state = WorldState {
        map_members: true,
        stats: (0..21).map(|skill| (skill, 99)).collect(),
        ..WorldState::empty()
    };
    find_with(
        &world.collision,
        &world.graph,
        from,
        to,
        FindOptions {
            zones: ZoneExempt::all(),
            ..FindOptions::default()
        },
        &state,
    )
}

fn rope_hops(route: &nav_planner::router::Route) -> Vec<i32> {
    route
        .legs
        .iter()
        .filter_map(|leg| match leg {
            Leg::Transport { edge } if edge.kind == TransportKind::Ladder => Some(edge.loc_id),
            _ => None,
        })
        .collect()
}

#[test]
#[ignore = "requires NAV_APE_ATOLL_PACK pointing to a real 289 pack; absence fails"]
fn the_ropes_are_packed_with_scattered_landings() {
    let world = world();
    for (loc, to) in [
        (EASTERN_ROPE, tile(2764, 2769)),
        (TEMPLE_ROPE, tile(2806, 2785)),
        (WESTERN_ROPE, tile(2749, 2768)),
    ] {
        let edges: Vec<_> = world
            .graph
            .edges()
            .filter(|edge| edge.loc_id() == loc)
            .collect();
        assert_eq!(edges.len(), 1, "one placement of loc {loc}");
        assert_eq!(
            edges[0].to(),
            to,
            "loc {loc} lands beside its script's centre"
        );
        assert_eq!(edges[0].player_delta(), None);
        assert!(edges[0].far_landing_arrival_radius().is_some());
    }
}

#[test]
#[ignore = "requires NAV_APE_ATOLL_PACK pointing to a real 289 pack; absence fails"]
fn the_cavern_reaches_garkor_through_the_eastern_rope() {
    let world = world();
    // Where the crate hole drops the player (`quest_mm.rs2:978`), and where the
    // temple trapdoor does (`mm_temple.rs2:13`).
    for from in [tile(2801, 9169), tile(2807, 9201)] {
        let route = route(&world, from, tile(2805, 2761))
            .unwrap_or_else(|error| panic!("{from:?} reaches Garkor's village: {error:?}"));
        let ropes = rope_hops(&route);
        assert!(
            ropes.contains(&EASTERN_ROPE) || ropes.contains(&TEMPLE_ROPE),
            "{from:?} climbs a rope: {ropes:?}"
        );
    }
}

#[test]
#[ignore = "requires NAV_APE_ATOLL_PACK pointing to a real 289 pack; absence fails"]
fn the_landing_still_has_no_walk_to_garkor() {
    let world = world();
    let landing = tile(2801, 2707);
    assert_eq!(
        route(&world, landing, tile(2805, 2761)).err(),
        Some(RouteError::NoPath),
        "the main gate is monkey-only and the south dungeon is a closed cave"
    );
    // The ladder works: the dungeon is reachable and is a dead end.
    let dungeon = route(&world, landing, tile(2764, 9103)).expect("the bamboo ladder leads down");
    assert_eq!(rope_hops(&dungeon), vec![4780]);
    assert_eq!(
        route(&world, tile(2764, 9103), tile(2805, 2761)).err(),
        Some(RouteError::NoPath),
        "no passage joins the south dungeon to the rope cavern"
    );
}

#[test]
#[ignore = "requires NAV_APE_ATOLL_PACK pointing to a real 289 pack; absence fails"]
fn the_western_warehouse_is_sealed() {
    let world = world();
    // The western rope lands inside a warehouse whose door is locked
    // (`quest_mm.rs2:1019-1021`) and whose trapdoor is locked from inside
    // (`quest_mm.rs2:1007-1010`).
    assert_eq!(
        route(&world, tile(2749, 2768), tile(2805, 2761)).err(),
        Some(RouteError::NoPath)
    );
}
