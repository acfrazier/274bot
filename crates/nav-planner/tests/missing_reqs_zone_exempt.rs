//! Regression for #28 (`boat-fare-brimhaven-start`): missing-item diagnosis
//! (`Relax::CarryWorn`) must honour the walk's granted `options.zones` rather
//! than stopping on a `ZoneExempt::NONE` detour that requires unheld items
//! (such as Brimhaven boat -> Ardougne lever -> Deserted Keep slashable web
//! needing a Knife).

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use api_read::identity::Deadline;
use api_read::snapshot::WorldTile;
use api_read::work::{
    InspectionPhase, MonotonicClock, SharedCancellation, SliceBudget, StepContext, SystemClock,
};
use nav_planner::grid::StepGrid;
use nav_planner::producer;
use nav_planner::router::{
    find_missing_item_reqs, find_with, AvoidRect, CursorStep, FindOptions, MissingReq,
    MissingReqView, SearchCursor, SearchOutcome, SearchRequest, NODE_BUDGET,
};
use nav_planner::tile::Tile;
use nav_planner::transport::{
    TransportEdge, TransportGraphBuilder, TransportKind, WildernessRules,
};
use nav_planner::world::NavWorld;
use nav_planner::zones::{
    Zone, ZoneClass, ZoneExempt, ZoneGrid, ZoneKind, ZoneKindFlags, ZoneTable, ZoneTableParts,
};
use nav_planner::WorldState;

const COINS_ID: i32 = 995;
const KNIFE_ID: i32 = 946;
const BOAT_FARE: i32 = 30;
const BRIMHAVEN_CART: WorldTile = WorldTile {
    x: 0,
    z: 2,
    level: 0,
};
const BRIMHAVEN_DOCK: WorldTile = WorldTile {
    x: 0,
    z: 3,
    level: 0,
};
const MUSA_DOCK: WorldTile = WorldTile {
    x: 4,
    z: 2,
    level: 0,
};
const WILDY_KEEP: WorldTile = WorldTile {
    x: 6,
    z: 6,
    level: 0,
};
const PORT_SARIM: WorldTile = WorldTile {
    x: 10,
    z: 2,
    level: 0,
};

fn base_edge(kind: TransportKind, at: WorldTile, to: WorldTile, ticks: i32) -> TransportEdge {
    TransportEdge {
        kind,
        at,
        to,
        takeoff: Some(at),
        player_delta: None,
        loc_id: 0,
        option: 1,
        ticks,
        dir: None,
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
        extra: None,
    }
}

fn scorpion_zones() -> ZoneTable {
    let kinds = vec![ZoneKind::new(
        "npc-scorpion",
        "Scorpion",
        107,
        14,
        ZoneKindFlags::default(),
    )];
    let zones = vec![Zone::npc(
        WorldTile {
            x: 2,
            z: 2,
            level: 0,
        },
        1,
        ZoneClass::LevelRule,
        28,
        0,
    )];
    let parts = ZoneTableParts {
        zones,
        kinds,
        groups: Vec::new(),
        carves: Vec::new(),
        shapes: Vec::new(),
    };
    let grid = ZoneGrid {
        origin: WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        cols: 16,
        rows: 16,
    };
    ZoneTable::from_parts(parts, grid, &WildernessRules::default()).expect("valid scorpion zone")
}

fn karamja_fixture() -> Arc<NavWorld> {
    let (width, height) = (12usize, 8usize);
    let mut walk = vec![0u8; width * height];
    for x in 0..=4 {
        walk[2 * width + x] = 1;
    }
    walk[3 * width] = 1;
    walk[6 * width + 6] = 1;
    walk[2 * width + 10] = 1;
    let grid = StepGrid::from_parts(
        Tile {
            x: 0,
            z: 0,
            level: 0,
        },
        width,
        height,
        walk,
        vec![],
    );
    let mut world = NavWorld::from_grid(&grid);

    let mut musa_boat = base_edge(TransportKind::Boat, MUSA_DOCK, PORT_SARIM, 10);
    musa_boat.consumed_req = vec![(COINS_ID, BOAT_FARE)];

    let mut brim_boat = base_edge(TransportKind::Boat, BRIMHAVEN_DOCK, WILDY_KEEP, 50);
    brim_boat.consumed_req = vec![(COINS_ID, BOAT_FARE)];

    let mut wildy_web = base_edge(TransportKind::AgilityShortcut, WILDY_KEEP, PORT_SARIM, 100);
    wildy_web.loc_id = 733;
    wildy_web.option = 0;
    wildy_web.item_req = vec![(KNIFE_ID, 1)];

    let builder = TransportGraphBuilder {
        edges: vec![musa_boat, brim_boat, wildy_web],
        approaches: vec![None, None, None],
        zones: Some(scorpion_zones()),
        ..Default::default()
    };
    world.graph = builder.build_indexed(&world.collision);
    Arc::new(world)
}

fn low_combat_short_of_fare() -> WorldState {
    let mut state = WorldState::empty();
    state.combat_level = Some(13);
    state.inventory_ready = true;
    state.equipment_ready = true;
    state.inv.insert(COINS_ID, 5);
    state
}

fn cursor_missing_reqs(
    world: &Arc<NavWorld>,
    from: WorldTile,
    to: WorldTile,
    options: FindOptions,
    state: WorldState,
) -> Option<Vec<MissingReq>> {
    let lease = producer::lease(world).expect("lease fixture");
    let request = SearchRequest::MissingItemReqs {
        from,
        targets: Box::new([to]),
        fallback: Box::<[WorldTile]>::default(),
        options,
        avoid: Box::<[AvoidRect]>::default(),
        max_settles: NODE_BUDGET,
    };
    let mut cursor =
        SearchCursor::new(request, lease, Arc::new(state)).expect("construct missing-reqs cursor");
    let clock = SystemClock;
    let cancellation = SharedCancellation::new();
    let units = NonZeroU32::new(64).expect("64 work units");
    for _ in 0..4096 {
        let budget = SliceBudget::new(units, Deadline::after(clock.now(), Duration::from_secs(5)));
        let mut ctx = StepContext::<InspectionPhase>::new(&clock, budget, &cancellation);
        match cursor.advance(&mut ctx) {
            CursorStep::Complete(done) => {
                let (SearchOutcome::MissingItemReqs(reqs), _) = done.into_parts() else {
                    panic!("expected MissingItemReqs outcome");
                };
                return reqs.map(|rows| {
                    (0..rows.len())
                        .map(|idx| match rows.requirement_at(idx) {
                            Some(MissingReqView::Carry { id, count }) => {
                                MissingReq::Carry { id, count }
                            }
                            other => panic!("unexpected missing requirement view: {other:?}"),
                        })
                        .collect()
                });
            }
            CursorStep::Yielded => {}
            CursorStep::Cancelled(reason) => panic!("unexpected cancellation: {reason:?}"),
            CursorStep::Failed(error) => panic!("unexpected cursor error: {error:?}"),
        }
    }
    panic!("missing-reqs cursor exceeded slice bound");
}

#[test]
fn granted_zones_report_only_boat_fare_instead_of_safe_knife_detour() {
    let world = karamja_fixture();
    let state = low_combat_short_of_fare();
    let granted = FindOptions {
        allow_wilderness: true,
        zones: ZoneExempt::all(),
        ..FindOptions::default()
    };
    let expected_fare = Some(vec![MissingReq::Carry {
        id: COINS_ID,
        count: BOAT_FARE,
    }]);

    assert_eq!(
        find_missing_item_reqs(
            &world.collision,
            &world.graph,
            BRIMHAVEN_CART,
            PORT_SARIM,
            granted,
            &state,
        ),
        expected_fare,
        "sync diagnosis under granted zones must use the permitted overland boat route"
    );
    assert_eq!(
        cursor_missing_reqs(&world, BRIMHAVEN_CART, PORT_SARIM, granted, state),
        expected_fare,
        "cooperative diagnosis under granted zones must match sync diagnosis"
    );
}

#[test]
fn ungranted_zones_still_report_safe_detour_items_and_overland_foot_route_needs_none() {
    let world = karamja_fixture();
    let state = low_combat_short_of_fare();
    let safe_only = FindOptions {
        allow_wilderness: true,
        zones: ZoneExempt::NONE,
        ..FindOptions::default()
    };
    let expected_detour = Some(vec![
        MissingReq::Carry {
            id: KNIFE_ID,
            count: 1,
        },
        MissingReq::Carry {
            id: COINS_ID,
            count: BOAT_FARE,
        },
    ]);
    assert_eq!(
        find_missing_item_reqs(
            &world.collision,
            &world.graph,
            BRIMHAVEN_CART,
            PORT_SARIM,
            safe_only,
            &state,
        ),
        expected_detour
    );
    assert_eq!(
        cursor_missing_reqs(&world, BRIMHAVEN_CART, PORT_SARIM, safe_only, state.clone()),
        expected_detour
    );

    let granted = FindOptions {
        allow_wilderness: true,
        zones: ZoneExempt::all(),
        ..FindOptions::default()
    };
    assert!(
        find_with(
            &world.collision,
            &world.graph,
            BRIMHAVEN_CART,
            MUSA_DOCK,
            granted,
            &state
        )
        .is_ok(),
        "strict foot walk across permitted danger zone to Luthas side succeeds with 5 coins"
    );
    assert_eq!(
        find_missing_item_reqs(
            &world.collision,
            &world.graph,
            BRIMHAVEN_CART,
            MUSA_DOCK,
            granted,
            &state,
        ),
        Some(Vec::new()),
        "permitted overland foot walk must not hallucinate missing detour items"
    );
}
