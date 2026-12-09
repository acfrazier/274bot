//! BotTest soak regressions (session-20261209-073353) against the real 289
//! navpack: a `Never` walk that danger zones wall refuses with the honest
//! `DangerZonesBlocked` refusal naming those zones — never a zero-search
//! bound claim, never a boat fare — while `Always` walks the same Karamja
//! foot route on foot, and a genuine unpaid fare still reports its items.
use std::path::PathBuf;

use api::snapshot::WorldTile;
use host_play::admission::{Admission, RiskInput, WalkRefusal};
use host_play::walk_map::{
    ActionError, ActionKind, FocusToken, MapCommand, MapContext, MapModel, WalkOnFacts,
};
use host_play::{SlotArm, WalkArms, WalkGlobals, WalkRoute};
use nav_planner::bank_fetch::BankRows;
use nav_planner::router::{Leg, MissingReq, Route};
use nav_planner::tile::Tile;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;

fn tile(x: i32, z: i32) -> Tile {
    Tile { x, z, level: 0 }
}

fn world_tile(tile: Tile) -> WorldTile {
    WorldTile {
        x: tile.x,
        z: tile.z,
        level: tile.level,
    }
}

fn pack() -> PathBuf {
    std::env::var_os("NAV_BOTTEST_PACK").map_or_else(
        || {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/local-data/nav/289/274bot.navpack")
        },
        PathBuf::from,
    )
}

fn world() -> NavWorld {
    NavWorld::load_pack(&pack()).expect("real 289 pack")
}

/// The captured soak account: members world, observed empty inventory (0
/// coins), combat 13 — every level-rule danger zone applies.
fn soak_state() -> WorldState {
    let mut state = WorldState::empty().with_map_members(true);
    state.combat_level = Some(13);
    state.inventory_ready = true;
    state
}

fn never_globals() -> WalkGlobals {
    WalkGlobals {
        allow_danger_zones: false,
        ..WalkGlobals::default()
    }
}

fn always_globals() -> WalkGlobals {
    WalkGlobals::default()
}

/// The manual WalkTo command of one soak walk: the production seam
/// (`WalkGlobals::manual_options` for the routing options,
/// [`MapModel::confirm`] for the command) minus the live login checks.
fn walk_command(
    world: &NavWorld,
    origin: Tile,
    dest: Tile,
    globals: WalkGlobals,
) -> (MapCommand, MapContext) {
    let context = MapContext {
        focus: Some(FocusToken::capture(&SlotArm::new(1, false))),
        nav: nav_planner::producer::identity(world)
            .expect("world identity")
            .pack(),
        overlay: None,
        generation: 1,
    };
    let mut model = MapModel::default();
    model.bind(context);
    model.select_tile(world, dest);
    let command = model
        .confirm(
            ActionKind::Walk,
            &context,
            Some(origin),
            globals.manual_options(false),
        )
        .expect("confirm the walk");
    assert_eq!(command.destination(), dest, "the soak tile snaps to itself");
    (command, context)
}

fn run_walk(
    world: &NavWorld,
    command: MapCommand,
    context: &MapContext,
    globals: WalkGlobals,
) -> Result<WalkRoute, ActionError> {
    let state = soak_state();
    let arms = WalkArms::default();
    let admission = Admission::manual(globals.manual_decision(false), RiskInput::default(), 1);
    command.walk_on(
        world,
        context,
        "soak",
        WalkOnFacts {
            state: &state,
            bank: &BankRows::default(),
            admission,
            arms: &arms,
        },
    )
}

/// The checks every zone-walled soak route shares, and the refusal's detail.
fn danger_zones_blocked(error: &ActionError) -> &str {
    let ActionError::RiskRefused { refusal, detail } = error else {
        panic!("a zone-walled walk refuses as a risk refusal, not {error:?}");
    };
    assert_eq!(refusal, &WalkRefusal::DangerZonesBlocked);
    assert_eq!(
        refusal.to_string(),
        "no route without crossing a danger zone"
    );
    assert!(
        !detail.contains("search attempts") && !detail.contains("within bounds"),
        "the refusal must not read as a survivability search: {detail}"
    );
    assert!(
        detail.contains("blocked by danger zones"),
        "the detail names the zones that walled the search: {detail}"
    );
    detail
}

fn describe(route: &Route) {
    println!("route ticks={} legs={}", route.ticks, route.legs.len());
    for (i, leg) in route.legs.iter().enumerate() {
        match leg {
            Leg::Walk { tiles } => println!(
                "  [{i}] walk {} tiles {:?}..{:?}",
                tiles.len(),
                tiles.first().map(|t| (t.x, t.z)).unwrap_or_default(),
                tiles.last().map(|t| (t.x, t.z)).unwrap_or_default()
            ),
            Leg::Transport { edge } => println!(
                "  [{i}] transport kind={:?} loc={} at=({},{}) to=({},{})",
                edge.kind, edge.loc_id, edge.at.x, edge.at.z, edge.to.x, edge.to.z
            ),
            Leg::Operate { action } => println!("  [{i}] operate {:?}", action),
        }
    }
}

#[test]
#[ignore = "requires the real 289 navpack: NAV_BOTTEST_PACK or target/local-data/nav/289/274bot.navpack"]
fn never_draynor_to_catherby_names_white_wolf_mountain() {
    let world = world();
    let (command, context) =
        walk_command(&world, tile(3092, 3243), tile(2844, 3434), never_globals());
    let error = run_walk(&world, command, &context, never_globals()).expect_err("walled");
    let detail = danger_zones_blocked(&error);
    println!("detail: {detail}");
    assert!(
        detail.contains("white-wolf-mountain"),
        "names the blocking zone: {detail}"
    );
}

#[test]
#[ignore = "requires the real 289 navpack: NAV_BOTTEST_PACK or target/local-data/nav/289/274bot.navpack"]
fn never_musa_point_to_brimhaven_never_blames_the_boat_fare() {
    let world = world();
    let (command, context) =
        walk_command(&world, tile(2956, 3146), tile(2772, 3220), never_globals());
    let options = command.options();
    let error = run_walk(&world, command, &context, never_globals()).expect_err("walled");
    let detail = danger_zones_blocked(&error);
    println!("detail: {detail}");
    assert!(
        detail.contains("Scorpion"),
        "names the Karamja zones that walled the search: {detail}"
    );
    assert!(
        !detail.to_lowercase().contains("coins"),
        "an on-foot route's danger refusal never blames a fare: {detail}"
    );
    // The 60-coin two-boat detour around the Karamja zones exists, so the
    // old fare diagnosis would have refused this walk as `InsufficientItems`;
    // the danger refusal must win it back.
    assert_eq!(
        nav_planner::router::find_missing_item_reqs(
            &world.collision,
            &world.graph,
            world_tile(tile(2956, 3146)),
            world_tile(tile(2772, 3220)),
            options,
            &soak_state(),
        ),
        Some(vec![MissingReq::Carry { id: 995, count: 60 }])
    );
}

#[test]
#[ignore = "requires the real 289 navpack: NAV_BOTTEST_PACK or target/local-data/nav/289/274bot.navpack"]
fn always_musa_point_to_brimhaven_walks_the_foot_route() {
    let world = world();
    let (command, context) =
        walk_command(&world, tile(2956, 3146), tile(2781, 3214), always_globals());
    let walked = run_walk(&world, command, &context, always_globals()).expect("the foot route");
    describe(&walked.route);
    assert!(
        walked
            .route
            .legs
            .iter()
            .any(|leg| matches!(leg, Leg::Transport { edge } if edge.loc_id == 1597)),
        "the foot route crosses Door:1597"
    );
    assert!(
        nav_planner::router::missing_item_reqs(&walked.route, &soak_state()).is_empty(),
        "the foot route needs no items the soak account lacks"
    );
}

#[test]
#[ignore = "requires the real 289 navpack: NAV_BOTTEST_PACK or target/local-data/nav/289/274bot.navpack"]
fn unpaid_boat_fare_still_reports_insufficient_items() {
    let world = world();
    let (command, context) =
        walk_command(&world, tile(3027, 3218), tile(2956, 3142), never_globals());
    match run_walk(&world, command, &context, never_globals()) {
        Err(ActionError::InsufficientItems { detail }) => {
            println!("fare detail: {detail}");
            assert!(
                detail.contains("item #995") && detail.contains("need 30"),
                "names the 30-coin boat fare: {detail}"
            );
        }
        other => panic!("a fare-blocked crossing reports its items, not {other:?}"),
    }
}
