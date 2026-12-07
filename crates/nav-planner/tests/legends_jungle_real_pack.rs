//! Legends: the Kharazi jungle exit on a real 289 pack. QUEST-CAMPAIGN-1109,
//! gap "legends | stage legends:15 step buy-vial-water".
//!
//! Content facts:
//! - Chopping a jungle tree or bush needs the map (`thkaramjamap` or
//!   `thkaramjamapcomp`, both named "Radimus notes"), an axe the player can
//!   use and a machete carried or worn (`jungle_tree.rs2:8-25`).
//! - The baker emits one edge per way of crossing: each map item, each axe
//!   carried (or any axe worn) and the machete carried or worn.
//!
//! A relaxed search keeps the first of those equal-cost variants. The refusal
//! for an account holding `thkaramjamapcomp` and a machete but no axe used to
//! name "1 more Radimus notes" (the other map item) and hide the axe.

use std::collections::HashMap;

use api_read::snapshot::WorldTile;
use nav_planner::router::{find_missing_item_reqs, find_with, FindOptions, MissingReq, RouteError};
use nav_planner::world::NavWorld;
use nav_planner::zones::ZoneExempt;
use nav_planner::WorldState;

const PACK_ENV: &str = "NAV_PACK";
/// `pack/obj.pack`.
const MAP: i32 = 714;
const MAP_COMPLETE: i32 = 715;
const MACHETE: i32 = 975;
const RUNE_AXE: i32 = 1359;
/// Every axe the jungle crossing accepts, carried or worn (`legends.rs` AXES).
const AXES: [i32; 7] = [1349, 1351, 1353, 1355, 1357, 1359, 1361];

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

fn world() -> NavWorld {
    let path = std::env::var_os(PACK_ENV)
        .unwrap_or_else(|| panic!("{PACK_ENV} must name the real 289 pack"));
    NavWorld::load_pack(std::path::Path::new(&path)).expect("decode real 289 pack")
}

fn carrying(items: &[i32]) -> WorldState {
    WorldState {
        map_members: true,
        stats: (0..21).map(|skill| (skill, 99)).collect(),
        inv: items.iter().map(|&id| (id, 1)).collect::<HashMap<_, _>>(),
        inventory_ready: true,
        equipment_ready: true,
        ..WorldState::empty()
    }
}

/// The walk of the Legends lane: the jungle exit at (2762, 2920) to
/// Jiminua's Jungle Store at (2767, 3122). Danger zones are exempt: the
/// guide declares them.
fn walk(world: &NavWorld, state: &WorldState) -> Result<(), RouteError> {
    find_with(
        &world.collision,
        &world.graph,
        tile(2762, 2920),
        tile(2767, 3122),
        FindOptions {
            zones: ZoneExempt::all(),
            ..FindOptions::default()
        },
        state,
    )
    .map(|_| ())
}

fn missing(world: &NavWorld, state: &WorldState) -> Option<Vec<MissingReq>> {
    find_missing_item_reqs(
        &world.collision,
        &world.graph,
        tile(2762, 2920),
        tile(2767, 3122),
        FindOptions {
            zones: ZoneExempt::all(),
            ..FindOptions::default()
        },
        state,
    )
}

fn names_an_axe(missing: &[MissingReq]) -> bool {
    missing.iter().any(|req| match req {
        MissingReq::Carry { id, .. } => AXES.contains(id),
        MissingReq::WearAny { ids } | MissingReq::CarryOrWearAny { ids } => {
            ids.iter().all(|id| AXES.contains(id))
        }
    })
}

/// The axe requirement is any axe carried or worn, not worn only: the pack
/// holds a carried variant for each axe beside the worn-any one.
fn names_a_carried_or_worn_axe(missing: &[MissingReq]) -> bool {
    missing.iter().any(|req| {
        matches!(req, MissingReq::CarryOrWearAny { ids }
            if ids.iter().all(|id| AXES.contains(id)))
    })
}

fn carries(missing: &[MissingReq], item: i32) -> bool {
    missing
        .iter()
        .any(|req| matches!(req, MissingReq::Carry { id, .. } if *id == item))
}

#[test]
#[ignore = "requires NAV_PACK pointing to a real 289 pack; absence fails"]
fn the_refusal_names_the_axe_not_the_map_the_account_holds() {
    let world = world();
    for held in [vec![MAP_COMPLETE, MACHETE], vec![MAP, MACHETE]] {
        let state = carrying(&held);
        assert_eq!(walk(&world, &state), Err(RouteError::NoPath), "{held:?}");
        let missing = missing(&world, &state).expect("an item shortfall");
        assert!(
            names_an_axe(&missing),
            "an account without an axe must be told about the axe: {missing:?}"
        );
        assert!(
            names_a_carried_or_worn_axe(&missing),
            "the jungle accepts the axe carried or worn: {missing:?}"
        );
        let other_map = if held[0] == MAP { MAP_COMPLETE } else { MAP };
        assert!(
            !carries(&missing, other_map),
            "the other Radimus notes item is not needed: {missing:?}"
        );
    }
    let both = carrying(&[MAP, MAP_COMPLETE, MACHETE]);
    let missing = missing(&world, &both).expect("an item shortfall");
    assert!(names_an_axe(&missing), "{missing:?}");
    assert!(
        names_a_carried_or_worn_axe(&missing),
        "the jungle accepts the axe carried or worn: {missing:?}"
    );
}

#[test]
#[ignore = "requires NAV_PACK pointing to a real 289 pack; absence fails"]
fn the_walk_routes_with_the_map_a_machete_and_any_axe() {
    let world = world();
    for map in [MAP, MAP_COMPLETE] {
        let state = carrying(&[map, MACHETE, RUNE_AXE]);
        assert_eq!(walk(&world, &state), Ok(()), "map item {map}");
        assert_eq!(missing(&world, &state), Some(Vec::new()));
    }
}
