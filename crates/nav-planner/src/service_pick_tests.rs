use api::service_pick::{ServiceCandidate, ServiceKind};
use api::snapshot::WorldTile;

use crate::collision::{
    pack_walk, WorldCollision, WALK_SCENERY, WALL_EAST, WALL_NORTH, WALL_SOUTH, WALL_WEST,
};
use crate::named_banks::{AccessReach, Footprint};
use crate::router::{FindOptions, SearchEnv, SearchRequest};
use crate::service_pick::{
    nearest_service_air, nearest_service_routed, routed_request, service_access_tiles, Sides,
};
use crate::service_pick::{
    resolve_ground_stands, RowStandsBuilder, StandCoverage, GROUND_ROW_STANDS, SITE_ROW_STANDS,
};
use crate::transport::{TransportEdge, TransportGraphBuilder as TransportGraph, TransportKind};
use crate::world_state::WorldState;

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

fn collision(width: usize, height: usize, extras: &[(i32, i32, u32)]) -> WorldCollision {
    let mut plane = vec![0u32; width * height];
    for &(x, z, flags) in extras {
        plane[z as usize * width + x as usize] |= flags;
    }
    let mut flags = vec![0u32; plane.len() * 4];
    flags[..plane.len()].copy_from_slice(&plane);
    let (walk, blocked) = pack_walk(&flags);
    WorldCollision {
        origin: tile(0, 0),
        width,
        height,
        walk,
        blocked,
        flags: None,
    }
}

#[test]
fn packed_forceapproach_rotates_open_edge_for_a_one_by_two_footprint() {
    let wc = collision(8, 8, &[]);
    let footprint = Footprint {
        x: 2,
        z: 2,
        level: 0,
        width: 1,
        length: 2,
    };
    let east: Vec<_> = service_access_tiles(
        &wc,
        footprint,
        AccessReach::InLine,
        Sides::from_approach(0b1101, 0),
    )
    .collect();
    assert_eq!(east, vec![tile(3, 2), tile(3, 3)]);

    let south: Vec<_> = service_access_tiles(
        &wc,
        footprint,
        AccessReach::InLine,
        Sides::from_approach(0b1101, 1),
    )
    .collect();
    assert_eq!(south, vec![tile(2, 1)]);

    let west: Vec<_> = service_access_tiles(
        &wc,
        footprint,
        AccessReach::InLine,
        Sides::from_approach(0b1101, 2),
    )
    .collect();
    assert_eq!(west, vec![tile(1, 2), tile(1, 3)]);

    let north: Vec<_> = service_access_tiles(
        &wc,
        footprint,
        AccessReach::InLine,
        Sides::from_approach(0b1101, 3),
    )
    .collect();
    assert_eq!(north, vec![tile(2, 4)]);
}

#[test]
fn approach_zero_allows_each_side_and_fire_like_footprint_excludes_its_tile() {
    let wc = collision(8, 8, &[]);
    let footprint = Footprint {
        x: 2,
        z: 2,
        level: 0,
        width: 1,
        length: 2,
    };
    let all: Vec<_> = service_access_tiles(
        &wc,
        footprint,
        AccessReach::Adjacent,
        Sides::from_approach(0, 0),
    )
    .collect();
    assert!(all.iter().any(|t| t.x < 2));
    assert!(all.iter().any(|t| t.x > 2));
    assert!(all.iter().any(|t| t.z < 2));
    assert!(all.iter().any(|t| t.z > 3));

    let one_tile = Footprint::tile(tile(4, 4));
    assert!(
        !service_access_tiles(&wc, one_tile, AccessReach::Adjacent, Sides::ALL)
            .any(|access| access == tile(4, 4))
    );
}

#[test]
fn service_access_excludes_a_walled_shared_edge() {
    let wc = collision(8, 8, &[(3, 2, WALL_WEST)]);
    let footprint = Footprint {
        x: 2,
        z: 2,
        level: 0,
        width: 1,
        length: 2,
    };
    let access: Vec<_> =
        service_access_tiles(&wc, footprint, AccessReach::InLine, Sides::ALL).collect();
    assert!(!access.contains(&tile(3, 2)));
    assert!(access.contains(&tile(3, 3)));
}

fn candidate(index: u16, at: WorldTile, access: &[WorldTile]) -> ServiceCandidate<'_> {
    ServiceCandidate {
        kind: ServiceKind::Bank,
        index,
        tile: at,
        width: 1,
        length: 1,
        access,
    }
}

#[test]
fn air_pick_ranks_borrowed_candidates_without_allocating() {
    let near_access = [tile(2, 2)];
    let far_access = [tile(4, 3)];
    let candidates = [
        candidate(1, tile(3, 3), &far_access),
        candidate(2, tile(3, 2), &near_access),
    ];
    let mut result = None;
    let measured = allocation_counter::measure(|| {
        result = nearest_service_air(candidates.iter().copied(), tile(0, 0));
    });
    assert_eq!(measured.count_total, 0);
    let pick = result.expect("air candidate");
    assert_eq!(pick.index, 2);
    assert_eq!(pick.access_tile, tile(2, 2));
}

fn transport_to(from: WorldTile, to: WorldTile) -> crate::transport::TransportGraphBuilder {
    let edge = TransportEdge {
        extra: None,
        takeoff: None,
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        kind: TransportKind::Door,
        player_delta: None,
        at: from,
        to,
        loc_id: 1,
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
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
    };
    let mut graph = TransportGraph::default();
    graph.at.entry(from).or_default().push(0);
    graph.edges.push(edge);
    graph
}

#[test]
fn routed_pick_chooses_cheaper_route_than_air_nearest_candidate() {
    let wc = collision(40, 40, &[]);
    let from = tile(1, 1);
    let near = tile(10, 2);
    let cheap = tile(30, 30);
    let graph = transport_to(from, cheap).build();
    let targets = [near, cheap];
    let result = nearest_service_routed(
        SearchEnv {
            collision: &wc,
            graph: &graph,
            state: &WorldState::empty(),
            avoid: &[],
        },
        from,
        &targets,
        FindOptions::default(),
        (100, 100),
    );
    assert_eq!(result.route().expect("reachable candidate").dest, cheap);
}

#[test]
fn routed_pick_skips_isolated_keeper_access_in_the_complete_target_set() {
    let blocked = WALK_SCENERY;
    let wc = collision(
        12,
        12,
        &[
            (2, 2, blocked),
            (3, 2, blocked),
            (4, 2, blocked),
            (2, 3, blocked),
            (4, 3, blocked),
            (2, 4, blocked),
            (3, 4, blocked),
            (4, 4, blocked),
        ],
    );
    let isolated = tile(3, 3);
    let reachable = tile(8, 1);
    let result = nearest_service_routed(
        SearchEnv {
            collision: &wc,
            graph: &TransportGraph::default().build(),
            state: &WorldState::empty(),
            avoid: &[],
        },
        tile(1, 1),
        &[isolated, reachable],
        FindOptions::default(),
        (1000, 1000),
    );
    assert_eq!(
        result
            .route()
            .expect("the other keeper remains reachable")
            .dest,
        reachable,
    );
}

#[test]
fn routed_pick_searches_all_72_targets_and_air_pick_remains_air_nearest() {
    let wc = collision(48, 48, &[]);
    let from = tile(1, 1);
    let mut targets = Vec::with_capacity(72);
    for n in 0..71 {
        targets.push(tile(10 + n % 12, 2 + n / 12));
    }
    let last_by_air = tile(35, 35);
    targets.push(last_by_air);
    let graph = transport_to(from, last_by_air).build();
    let search = nearest_service_routed(
        SearchEnv {
            collision: &wc,
            graph: &graph,
            state: &WorldState::empty(),
            avoid: &[],
        },
        from,
        &targets,
        FindOptions::default(),
        (1000, 1000),
    );
    assert_eq!(
        search
            .route()
            .expect("the final target is directly routed")
            .dest,
        last_by_air
    );

    let access_near = [targets[0]];
    let access_last = [last_by_air];
    let candidates = [
        candidate(0, targets[0], &access_near),
        candidate(71, last_by_air, &access_last),
    ];
    assert_eq!(
        nearest_service_air(candidates.into_iter(), from)
            .expect("air pick")
            .index,
        0
    );
}

#[test]
fn routed_search_does_not_choose_a_quest_gated_last_target() {
    let wc = collision(48, 48, &[]);
    let from = tile(1, 1);
    let near = tile(10, 2);
    let gated_last = tile(35, 35);
    let mut graph = transport_to(from, gated_last);
    graph.edges[0]
        .quest_req
        .push(String::from("Unfinished quest"));
    let graph = graph.build();
    let targets = [near, gated_last];
    let search = nearest_service_routed(
        SearchEnv {
            collision: &wc,
            graph: &graph,
            state: &WorldState::empty(),
            avoid: &[],
        },
        from,
        &targets,
        FindOptions::default(),
        (1000, 1000),
    );
    assert_eq!(
        search
            .route()
            .expect("ungated candidate remains reachable")
            .dest,
        near
    );
}

#[test]
fn cooperative_routed_request_owns_one_complete_target_set_with_teleports_off() {
    let targets: Box<[WorldTile]> = (0..72).map(|n| tile(n, 0)).collect();
    let request = routed_request(
        tile(1, 1),
        targets,
        FindOptions {
            allow_teleports: true,
            allow_bank_fetch: true,
            ..FindOptions::default()
        },
        Box::default(),
        123,
    );
    match request {
        SearchRequest::First {
            targets,
            fallback,
            options,
            max_settles,
            ..
        } => {
            assert_eq!(targets.len(), 72);
            assert!(fallback.is_empty());
            assert!(!options.allow_teleports);
            assert!(!options.allow_bank_fetch);
            assert_eq!(max_settles, 123);
        }
        _ => panic!("routed request must be a first-goal cooperative search"),
    }
}

#[test]
fn bank_only_binding_does_not_initialize_shop_keeper_catalog() {
    if !api::test_support::game_data_available() {
        return;
    }
    for revision in [
        api::selected::ClientRevision::R274,
        api::selected::ClientRevision::R289,
    ] {
        let data = api::game_data::for_revision(revision).expect("selected content");
        let world = crate::world::NavWorld::from_parts(
            collision(8, 8, &[]),
            TransportGraph::default().build(),
            Vec::new(),
        );
        world
            .bind_named_bank_facts(&data)
            .expect("bank-only binding");
        assert!(world.named_bank_facts().is_some());
        assert!(world.shop_keeper_facts().is_none());
    }
}

#[test]
fn keeper_placement_cache_is_bound_once_per_world_and_shared_without_per_bot_rows() {
    if !api::test_support::game_data_available() {
        return;
    }
    use std::sync::Arc;

    for revision in [
        api::selected::ClientRevision::R274,
        api::selected::ClientRevision::R289,
    ] {
        let data = api::game_data::for_revision(revision).expect("selected content");
        let world = crate::world::NavWorld::from_parts(
            collision(8, 8, &[]),
            TransportGraph::default().build(),
            Vec::new(),
        );
        assert!(world.shop_keeper_facts().is_none());
        let mut binding = Ok(());
        let bound = allocation_counter::measure(|| {
            binding = world.bind_shop_keeper_facts(&data);
        });
        binding.expect("bind selected shop facts");
        assert!(
            bound.bytes_max <= 64 * 1024,
            "shared shop catalog and keeper binding exceeded 64 KiB: {bound:?}"
        );
        let first = world.shop_keeper_facts().expect("bound shop keepers");
        let expected: usize = api::shop_facts::keepers(&data)
            .expect("generated shop facts")
            .map(|keeper| {
                data.npc_placements()
                    .expect("selected NPC placements")
                    .rows
                    .iter()
                    .filter(|placement| placement.npc_id == keeper.keeper_id)
                    .count()
            })
            .sum();
        assert!(expected > 0);
        assert_eq!(first.rows().len(), expected);
        // At most 35 placements (pinned by api::shop_facts' R289 catalog test)
        // at 112 B each, plus the shared facts and Arc headers: under 4 KiB.
        assert!(
            std::mem::size_of_val(first.rows())
                + std::mem::size_of::<api::service_pick::ShopKeeperFacts>()
                + 2 * std::mem::size_of::<usize>()
                <= 4 * 1024,
            "shared process/profile keeper rows exceeded 4 KiB"
        );
        // This remains a per-placement bound, not a per-bot allocation.
        assert!(
            std::mem::size_of::<api::service_pick::ResolvedShopKeeper>() <= 112,
            "a shared keeper placement row exceeded 112 B"
        );
        let rows = first.rows().as_ptr();
        let measured = allocation_counter::measure(|| {
            for _ in 0..1_000 {
                let shared = Arc::clone(world.shop_keeper_facts().expect("cached"));
                assert!(Arc::ptr_eq(first, &shared));
                assert_eq!(shared.rows().as_ptr(), rows);
            }
        });
        assert_eq!(measured.count_total, 0);
        assert!(
            std::mem::size_of::<std::sync::OnceLock<Arc<api::service_pick::ShopKeeperFacts>>>()
                <= 16,
            "the shared world keeper cache slot grew"
        );
        assert_eq!(
            world.bind_shop_keeper_facts(&data),
            Err(crate::world::ShopKeeperBindError::AlreadyBound)
        );
        println!(
            "A3 keeper cache {revision:?}: rows={} row_bytes={} retained_bytes={} world_slot_bytes={}",
            first.rows().len(),
            std::mem::size_of::<api::service_pick::ResolvedShopKeeper>(),
            std::mem::size_of_val(first.rows())
                + std::mem::size_of::<api::service_pick::ShopKeeperFacts>()
                + 2 * std::mem::size_of::<usize>(),
            std::mem::size_of::<std::sync::OnceLock<Arc<api::service_pick::ShopKeeperFacts>>>(),
        );
    }
}

#[test]
#[ignore = "requires the reviewed 289 reference pack in all three nav pack variables"]
fn reference_pack_routes_harpoon_to_harry_from_catherby_and_gerrant_from_port_sarim() {
    let pack = std::env::var_os("NAV_PACK").expect("set NAV_PACK to the reviewed reference pack");
    assert_eq!(std::env::var_os("WORLD_NAV_PACK").as_ref(), Some(&pack));
    assert_eq!(std::env::var_os("NAV_ARRIVAL_PACK").as_ref(), Some(&pack));
    let bytes = std::fs::read(&pack).expect("read reviewed reference pack");
    let world = crate::world::NavWorld::from_bytes(&bytes).expect("decode reviewed reference pack");
    let data = api::game_data::for_revision(api::selected::ClientRevision::R289)
        .expect("selected 289 content");
    world
        .bind_shop_keeper_facts(&data)
        .expect("bind selected shop placements");
    let facts = world
        .shop_keeper_facts()
        .expect("shared resolved keeper rows");
    let item = data.item_by_alias("harpoon").expect("harpoon").id;
    let candidates: Vec<_> = facts.candidates_for(&data, item, true).collect();
    assert_eq!(candidates.len(), 2, "the pinned harpoon keeper domain");
    let targets: Vec<_> = candidates
        .iter()
        .flat_map(|candidate| candidate.access.iter().copied())
        .collect();
    // Use the account seed from host-play's real Catherby recovery cells,
    // not the first collision-clear square of a region that includes sea.
    let catherby = tile(2840, 3436);
    assert!(world.collision.standable(catherby), "Catherby live seed");
    let port_sarim = tile(3020, 3230);
    assert!(world.collision.standable(port_sarim), "Port Sarim origin");
    let state = WorldState::empty().with_map_members(true);
    for (label, from, keeper_config) in [
        ("Catherby beach", catherby, "harry"),
        ("Port Sarim", port_sarim, "gerrant"),
    ] {
        let started = std::time::Instant::now();
        let result = nearest_service_routed(
            SearchEnv {
                collision: &world.collision,
                graph: &world.graph,
                state: &state,
                avoid: &[],
            },
            from,
            &targets,
            FindOptions::default(),
            (
                crate::router::BANK_TARGET_BUDGET,
                crate::router::NODE_BUDGET,
            ),
        );
        let route = result.route().unwrap_or_else(|error| {
            panic!("no routed vendor from {label} {from:?} to {targets:?}: {error:?}")
        });
        assert_eq!(
            (route.ticks * 2.0).fract(),
            0.0,
            "{label}: a real route is a whole count of half ticks, got {} ticks",
            route.ticks
        );
        let candidate = candidates
            .iter()
            .find(|candidate| candidate.access.contains(&route.dest))
            .expect("chosen access belongs to the complete eligible domain");
        let keeper = &facts.rows()[usize::from(candidate.index)].keeper;
        assert_eq!(keeper.keeper_config, keeper_config, "{label}");
        println!(
            "A3 reference pack: origin={label} from={from:?} keeper={} npc={} access={:?} ticks={} elapsed_us={} complete_targets={}",
            keeper.keeper_config,
            keeper.keeper_id,
            route.dest,
            route.ticks,
            started.elapsed().as_micros(),
            targets.len(),
        );
    }
}

fn spawn(x: i32, z: i32, plane: i32) -> api::game_data::ObjSpawn {
    api::game_data::ObjSpawn {
        obj_id: 946,
        x,
        z,
        plane,
        count: 1,
        free: true,
    }
}

#[test]
fn rows_outside_the_bake_are_unknown_not_empty() {
    let wc = collision(
        8,
        8,
        &[
            // A walled-in spawn: scenery on the tile, a wall on every shared edge.
            (4, 4, WALK_SCENERY),
            (3, 4, WALL_EAST),
            (5, 4, WALL_WEST),
            (4, 3, WALL_NORTH),
            (4, 5, WALL_SOUTH),
            // A spawn on a scenery tile at the corner of the bake.
            (0, 0, WALK_SCENERY),
        ],
    );
    assert!(wc.covered(tile(0, 0)) && wc.covered(tile(7, 7)));
    assert!(!wc.covered(tile(-1, 0)) && !wc.covered(tile(0, 8)));
    assert!(!wc.covered(WorldTile {
        x: 1,
        z: 1,
        level: 4
    }));
    let spawns = [
        spawn(2, 2, 0),     // 0: open ground
        spawn(4, 4, 0),     // 1: enclosed by walls
        spawn(0, 0, 0),     // 2: on scenery, two neighbours outside the bake
        spawn(100, 100, 0), // 3: outside the bake
        spawn(1, 1, 1),     // 4: open ground on level 1
        spawn(1, 1, 4),     // 5: not a level
    ];
    let stands = resolve_ground_stands(&spawns, &wc);
    assert_eq!(stands.rows(), spawns.len());
    assert_eq!(stands.access(0), [tile(2, 2)]);
    assert_eq!(stands.coverage(0), StandCoverage::Complete);
    assert!(stands.access(1).is_empty());
    assert_eq!(
        stands.coverage(1),
        StandCoverage::Complete,
        "walls that enclose a row prove it has no stand"
    );
    assert_eq!(stands.access(2), [tile(0, 1), tile(1, 0)]);
    assert_eq!(
        stands.coverage(2),
        StandCoverage::Unknown,
        "a neighbour outside the bake may be a stand"
    );
    assert!(stands.access(3).is_empty());
    assert_eq!(stands.coverage(3), StandCoverage::Unknown);
    assert_eq!(
        stands.access(4),
        [WorldTile {
            x: 1,
            z: 1,
            level: 1
        }]
    );
    assert_eq!(stands.coverage(4), StandCoverage::Complete);
    assert!(stands.access(5).is_empty());
    assert_eq!(stands.coverage(5), StandCoverage::Unknown);
    assert_eq!(
        stands.coverage(u16::try_from(spawns.len()).unwrap()),
        StandCoverage::Unknown,
        "a row that the owner lacks is never proof of absence"
    );
}

#[test]
fn a_row_cap_records_the_dropped_stands_as_unknown_coverage() {
    let nine: Vec<_> = (0..9).map(|x| tile(x, 0)).collect();
    let mut builder = RowStandsBuilder::new(4, SITE_ROW_STANDS);
    builder.push_row(nine.iter().copied(), false);
    builder.push_row(nine[..8].iter().copied(), false);
    builder.push_row([], false);
    builder.push_row(nine[..2].iter().copied(), true);
    let stands = builder.finish();
    assert_eq!(stands.access(0), &nine[..8], "the ninth stand is dropped");
    assert_eq!(stands.coverage(0), StandCoverage::Unknown);
    assert_eq!(stands.access(1), &nine[..8]);
    assert_eq!(
        stands.coverage(1),
        StandCoverage::Complete,
        "eight stands fit the cap"
    );
    assert!(stands.access(2).is_empty());
    assert_eq!(stands.coverage(2), StandCoverage::Complete);
    assert_eq!(stands.access(3), &nine[..2]);
    assert_eq!(stands.coverage(3), StandCoverage::Unknown);
    assert_eq!(stands.stands(), 8 + 8 + 2);
    assert_eq!(GROUND_ROW_STANDS, 4);
}

#[test]
fn ground_stands_are_built_once_and_sized() {
    if !api::test_support::embedded_game_data_available() {
        return;
    }
    let Some(world) = crate::world::NavWorld::load_default_pack_or_skip() else {
        return;
    };
    let data = api::game_data::for_revision(api::selected::ClientRevision::R289)
        .expect("selected 289 content");
    let started = std::time::Instant::now();
    let first = world.ground_stands(&data);
    let built = started.elapsed();
    let allocated = allocation_counter::measure(|| {
        let again = world.ground_stands(&data);
        assert!(
            std::sync::Arc::ptr_eq(first, again),
            "two picks borrow one pool"
        );
    });
    assert_eq!(allocated.count_total, 0, "a later pick builds nothing");

    let rows = data.obj_spawns().len();
    assert_eq!(first.rows(), rows);
    let unknown: Vec<_> = (0..rows)
        .filter(|&row| first.coverage(u16::try_from(row).unwrap()) == StandCoverage::Unknown)
        .collect();
    let empty = (0..rows)
        .filter(|&row| first.access(u16::try_from(row).unwrap()).is_empty())
        .count();
    eprintln!(
        "ground stands: {rows} rows, {} stand tiles, {} B heap ({} B spans, {} B pool), {} unknown rows, {empty} rows with no stand, built in {built:?}",
        first.stands(),
        first.heap_bytes(),
        first.heap_bytes() - first.stands() * std::mem::size_of::<WorldTile>(),
        first.stands() * std::mem::size_of::<WorldTile>(),
        unknown.len(),
    );
    assert_eq!(std::mem::size_of::<WorldTile>(), 12);
    assert_eq!(
        first.heap_bytes(),
        rows * 8 + first.stands() * std::mem::size_of::<WorldTile>(),
        "an 8 byte span for each row and 12 bytes for each stand tile"
    );
    assert!(
        first.heap_bytes() <= rows * (8 + GROUND_ROW_STANDS * 12),
        "the design's bound of 4 stands for each row"
    );
    assert!(
        unknown.is_empty(),
        "the real bake covers every ground row: {unknown:?}"
    );
}
