//! The reach capability's rules over a hand-built scene: the operate trigger's
//! stand rule, the approach trigger's range, sight and stand search, the NPC
//! overlap exclusion, and the allocation-free hot path.

use super::*;
use crate::quester::families::tests::local_player;
use api::selected::RunKey;
use api::snapshot::{GameSnapshot, SceneView};
use client::dash3d::CollisionFlag;

const BASE: i32 = 3000;
const SIDE: i32 = 64;

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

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

/// A `SIDE`-square open scene at `BASE` with `blocked` tiles solid.
fn scene(blocked: &[WorldTile]) -> SceneView {
    let mut flags = vec![0; (SIDE * SIDE) as usize];
    for t in blocked {
        flags[((t.x - BASE) * SIDE + t.z - BASE) as usize] = CollisionFlag::SQ_BLOCKED;
    }
    SceneView {
        available: true,
        base_x: BASE,
        base_z: BASE,
        level: 0,
        width: SIDE,
        height: SIDE,
        collision_flags: flags,
    }
}

/// A ready snapshot with the player on `player` in `scene`, and the live flood
/// from that tile.
fn world(player: WorldTile, scene: SceneView) -> (GameSnapshot, ReachQueryView) {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_local_player(local_player(player));
    let flood = api::query::SceneQuery::new(&scene, Some(player)).flood_reach();
    let reach = api::query::pack_reach_query(&scene, flood.as_ref());
    snapshot.seed_scene(scene);
    (snapshot, reach)
}

fn view<'a>(snapshot: &'a GameSnapshot, reach: &'a ReachQueryView) -> SnapshotView<'a> {
    SnapshotView::new(Some(snapshot), stamp()).with_reach(Some(reach))
}

fn loc_at(at: WorldTile, width: i32, length: i32) -> LocView {
    LocView {
        id: 1,
        name: Some("Rock".into()),
        actions: vec![Some("Mine".into())],
        tile: at,
        distance: 0,
        typecode: 0,
        info: 0,
        description: None,
        layer: LocLayer::Wall,
        shape: 10,
        angle: 0,
        width,
        length,
        footprint_width: width,
        footprint_length: length,
        block_walk: true,
        block_range: false,
        active: true,
        animation: -1,
        map_function: -1,
        map_scene: -1,
        force_approach: 0,
    }
}

#[test]
fn serve_follows_the_content_mode_and_reachability() {
    use ApproachMode::{Always, Never, Unreachable};
    assert_eq!(
        Serve::of(Never, true),
        Serve::Stand { reachable: true },
        "no approach script: the stand rule"
    );
    assert_eq!(Serve::of(Never, false), Serve::Stand { reachable: false });
    assert_eq!(Serve::of(Always(3), true), Serve::Range(3));
    assert_eq!(Serve::of(Always(3), false), Serve::Range(3));
    assert_eq!(
        Serve::of(Unreachable(5), true),
        Serve::Stand { reachable: true },
        "both scripts: the operate script serves a reachable stand"
    );
    assert_eq!(Serve::of(Unreachable(5), false), Serve::Range(5));
}

/// A player under an NPC is never within its approach range
/// (`PathingEntity.ts:426-429`): the click is not ready, the stand search never
/// offers the NPC's own tiles, and the walk goes to a tile outside it.
#[test]
fn an_npc_the_player_stands_under_is_not_approach_ready() {
    let at = tile(3020, 3020);
    let (snapshot, reach) = world(at, scene(&[]));
    let snapshot = view(&snapshot, &reach);
    let npc = Target::npc_at(at, 1);
    assert!(!npc.in_range(snapshot, 10));
    assert!(!npc.range_ready(snapshot, 10));
    assert!(!npc.ready(snapshot, Serve::Range(10)));
    let stand = npc.range_stand(snapshot, 10).expect("a legal tile outside");
    assert_ne!(stand, at, "never a tile under the NPC");
    assert_eq!(npc.distance(stand), Some(1), "the nearest tile outside it");
    let request = npc
        .range_walk(snapshot, 10, stamp())
        .expect("the player must step out from under it");
    assert_eq!((request.target, request.radius), (stand, 0));
}

#[test]
fn a_large_npc_is_not_approach_ready_from_any_of_its_tiles() {
    let origin = tile(3020, 3020);
    let (snapshot, reach) = world(tile(3021, 3021), scene(&[]));
    let snapshot = view(&snapshot, &reach);
    let npc = Target::npc_at(origin, 2);
    assert!(
        !npc.range_ready(snapshot, 10),
        "the far corner is inside it"
    );
    let stand = npc.range_stand(snapshot, 10).unwrap();
    assert!(!npc.footprint().contains(stand));
}

#[test]
fn an_npc_with_a_legal_outside_tile_is_approach_ready() {
    let (snapshot, reach) = world(tile(3021, 3020), scene(&[]));
    let snapshot = view(&snapshot, &reach);
    let npc = Target::npc_at(tile(3020, 3020), 1);
    assert!(npc.in_range(snapshot, 10));
    assert!(npc.range_ready(snapshot, 10));
    assert_eq!(
        npc.range_walk(snapshot, 10, stamp()).map(|r| r.target),
        None
    );
    // Range three at distance five: out of range; the walk goes to the nearest tile
    // inside it.
    let (snapshot, reach) = world(tile(3025, 3020), scene(&[]));
    let snapshot = view(&snapshot, &reach);
    assert!(!npc.range_ready(snapshot, 3));
    let request = npc.range_walk(snapshot, 3, stamp()).unwrap();
    assert_eq!(npc.distance(request.target), Some(3));
}

/// Ground keeps its own same-tile rule: one tile, approached from its own tile
/// (`[apobjt,…]`, no pathing-entity overlap rule) and operated only on it.
#[test]
fn a_ground_item_is_ready_from_its_own_tile() {
    let at = tile(3020, 3020);
    let (snapshot, reach) = world(at, scene(&[]));
    let snapshot = view(&snapshot, &reach);
    let item = Target::ground(at);
    assert!(item.in_range(snapshot, 10));
    assert!(item.range_ready(snapshot, 10));
    assert!(item.operable(snapshot));
    assert!(item.ready(snapshot, Serve::Stand { reachable: true }));
    let (snapshot, reach) = world(tile(3021, 3020), scene(&[]));
    let snapshot = view(&snapshot, &reach);
    assert!(!item.operable(snapshot), "beside it is not on it");
    assert!(item.range_ready(snapshot, 10));
}

#[test]
fn a_loc_can_be_approached_from_inside_its_footprint() {
    let at = tile(3020, 3020);
    let (snapshot, reach) = world(at, scene(&[]));
    let snapshot = view(&snapshot, &reach);
    let rock = loc_at(at, 2, 2);
    assert!(Target::loc(&rock).range_ready(snapshot, 10));
}

#[test]
fn an_npc_is_operated_only_beside_it_across_an_open_edge() {
    let npc = tile(3020, 3020);
    let operable = |player: WorldTile, size: i32| {
        let (snapshot, reach) = world(player, scene(&[]));
        Target::npc_at(npc, size).operable(view(&snapshot, &reach))
    };
    assert!(operable(tile(3021, 3020), 1), "orthogonally beside");
    assert!(operable(tile(3020, 3019), 1));
    assert!(
        !operable(tile(3021, 3021), 1),
        "a diagonal is not beside it"
    );
    assert!(!operable(tile(3022, 3020), 1), "two tiles away");
    assert!(!operable(npc, 1), "under it");
    assert!(operable(tile(3022, 3021), 2), "beside the far side of 2x2");
    assert!(!operable(tile(3021, 3021), 2), "inside the 2x2");
}

#[test]
fn an_npc_behind_a_wall_edge_is_not_operable() {
    let npc = tile(3020, 3020);
    // A wall between the two tiles: east side of the NPC's tile and west side of
    // the player's.
    let mut walled = scene(&[]);
    walled.collision_flags[((3020 - BASE) * SIDE + 3020 - BASE) as usize] = CollisionFlag::W_E;
    walled.collision_flags[((3021 - BASE) * SIDE + 3020 - BASE) as usize] = CollisionFlag::W_W;
    let (snapshot, reach) = world(tile(3021, 3020), walled);
    assert!(!Target::npc_at(npc, 1).operable(view(&snapshot, &reach)));
}

#[test]
fn no_live_flood_falls_back_to_the_straight_line() {
    let npc = Target::npc_at(tile(3020, 3020), 1);
    let beside = |player: WorldTile| {
        let (snapshot, _) = world(player, scene(&[]));
        let snapshot = SnapshotView::new(Some(&snapshot), stamp());
        (npc.operable(snapshot), npc.reachable(snapshot))
    };
    assert_eq!(
        beside(tile(3021, 3020)),
        (true, None),
        "orthogonally beside; reachability is unknown, not unreachable"
    );
    assert!(!beside(tile(3021, 3021)).0, "a diagonal is not beside it");
    assert!(!beside(tile(3020, 3020)).0, "under it");
    assert!(!beside(tile(3022, 3020)).0, "two tiles away");
    let (snapshot, _) = world(tile(3021, 3020), scene(&[]));
    let snapshot = SnapshotView::new(Some(&snapshot), stamp());
    assert_eq!(npc.range_stand(snapshot, 10), None, "no flood, no stand");
}

#[test]
fn an_enclosed_target_has_no_stand_and_is_unreachable() {
    let at = tile(3020, 3020);
    let ring: Vec<WorldTile> = (-1..=1)
        .flat_map(|dx| (-1..=1).map(move |dz| (dx, dz)))
        .filter(|&(dx, dz)| (dx, dz) != (0, 0))
        .map(|(dx, dz)| tile(at.x + dx, at.z + dz))
        .collect();
    let (snapshot, reach) = world(tile(3030, 3030), scene(&ring));
    let snapshot = view(&snapshot, &reach);
    let npc = Target::npc_at(at, 1);
    assert_eq!(npc.reachable(snapshot), Some(false));
    assert_eq!(npc.steps(snapshot), None);
    assert!(!npc.ready(snapshot, Serve::Stand { reachable: false }));
    // Served from range the cage still has a stand: a tile outside the ring.
    let stand = npc.range_stand(snapshot, 10).expect("sight over the cage");
    assert!(npc.distance(stand).unwrap() >= 2);
}

#[test]
fn wall_operable_follows_the_facing_side_of_a_straight_wall() {
    let door = tile(3020, 3020);
    let (snapshot, reach) = world(tile(3010, 3010), scene(&[]));
    let _ = snapshot;
    // Angle 0 faces west: the tile west of the door is its operating side.
    assert!(wall_operable(Some(&reach), tile(3019, 3020), door, 0, 0));
    assert!(
        wall_operable(Some(&reach), door, door, 0, 0),
        "its own tile"
    );
    assert!(
        !wall_operable(Some(&reach), tile(3021, 3020), door, 0, 0),
        "across the wall from the facing side"
    );
    assert!(
        wall_operable(None, tile(3019, 3020), door, 0, 0),
        "the facing side needs no step mask"
    );
    assert!(
        !wall_operable(None, tile(3020, 3021), door, 0, 0),
        "along the wall needs an open step"
    );
    assert!(!wall_operable(Some(&reach), tile(3019, 3020), door, -1, 0));
}

/// The stand search for a caller that tries one stand per attempt: the nearest
/// reachable tile beside the NPC across an open edge that the caller has not
/// tried, from a flood that starts on the player.
#[test]
fn the_next_stand_beside_an_npc_is_the_nearest_untried_one_across_an_open_edge() {
    let npc = tile(3020, 3020);
    let player = tile(3015, 3020);
    let target = Target::npc_at(npc, 1);
    let (_, reach) = world(player, scene(&[]));
    assert_eq!(
        target.next_stand_in(Some(&reach), player, |_| false),
        StandSearch::Found(tile(3019, 3020)),
        "the side the player is on is the nearest"
    );
    let beside = [
        tile(3019, 3020),
        tile(3021, 3020),
        tile(3020, 3019),
        tile(3020, 3021),
    ];
    let StandSearch::Found(second) =
        target.next_stand_in(Some(&reach), player, |stand| stand == tile(3019, 3020))
    else {
        panic!("three stands are left");
    };
    assert!(beside.contains(&second) && second != tile(3019, 3020));
    assert_eq!(
        target.next_stand_in(Some(&reach), player, |stand| beside.contains(&stand)),
        StandSearch::Exhausted
    );

    // A wall on the edge between the NPC and its west side: the west tile is
    // reachable but is not a stand.
    let mut walled = scene(&[]);
    walled.collision_flags[((3020 - BASE) * SIDE + 3020 - BASE) as usize] = CollisionFlag::W_W;
    walled.collision_flags[((3019 - BASE) * SIDE + 3020 - BASE) as usize] = CollisionFlag::W_E;
    let (_, reach) = world(player, walled);
    let StandSearch::Found(stand) = target.next_stand_in(Some(&reach), player, |_| false) else {
        panic!("the other sides are open");
    };
    assert_ne!(stand, tile(3019, 3020), "across a wall from the NPC");

    // A tile in a cage of blocked squares is no stand.
    let (_, reach) = world(player, scene(&beside));
    assert_eq!(
        target.next_stand_in(Some(&reach), player, |_| false),
        StandSearch::Exhausted,
        "every side is blocked"
    );
}

#[test]
fn the_next_stand_beside_an_npc_needs_a_flood_from_the_player() {
    let npc = Target::npc_at(tile(3020, 3020), 1);
    let (_, from_elsewhere) = world(tile(3010, 3010), scene(&[]));
    assert_eq!(
        npc.next_stand_in(Some(&from_elsewhere), tile(3015, 3020), |_| false),
        StandSearch::Unknown,
        "a flood that starts on another tile knows nothing about this player"
    );
    assert_eq!(
        npc.next_stand_in(None, tile(3015, 3020), |_| false),
        StandSearch::Unknown
    );
}

#[test]
fn the_next_stand_beside_a_large_npc_is_outside_its_whole_rectangle() {
    let origin = tile(3020, 3020);
    let player = tile(3015, 3021);
    let target = Target::npc_at(origin, 2);
    let (_, reach) = world(player, scene(&[]));
    let mut tried = Vec::new();
    while let StandSearch::Found(stand) =
        target.next_stand_in(Some(&reach), player, |stand| tried.contains(&stand))
    {
        assert!(
            !target.footprint().contains(stand) && target.beside(stand),
            "{stand:?} is outside the 2x2 and beside it"
        );
        tried.push(stand);
    }
    assert_eq!(tried.len(), 8, "two stands on each of the four sides");
}

/// An NPC's stand walk ends where the NPC is operable: from under the NPC and
/// from its diagonal (both within radius one of its tile, so a walk to that
/// tile has already arrived) the walk goes to a tile beside it at radius 0,
/// and a player on that tile is ready. Without a live flood the router gets
/// the NPC's tile at radius one.
#[test]
fn an_npc_stand_walk_ends_where_the_npc_is_operable() {
    let npc_at = tile(3020, 3020);
    let npc = Target::npc_at(npc_at, 1);
    let serve = Serve::Stand { reachable: true };
    for start in [npc_at, tile(3021, 3021), tile(3019, 3019)] {
        let (snapshot, reach) = world(start, scene(&[]));
        let snapshot = view(&snapshot, &reach);
        assert!(!npc.ready(snapshot, serve), "{start:?} is not ready");
        let approach = npc.walk(snapshot, serve, stamp()).expect("a stand walk");
        assert_eq!(approach.request.radius, 0, "from {start:?}");
        assert_eq!(approach.steps, Some(1), "one step from {start:?}");
        let stand = approach.request.target;
        let (arrived, reach) = world(stand, scene(&[]));
        assert!(
            npc.ready(view(&arrived, &reach), serve),
            "the walk from {start:?} ends on {stand:?}, beside the NPC"
        );
    }
    let (snapshot, _) = world(tile(3021, 3021), scene(&[]));
    let approach = npc
        .walk(SnapshotView::new(Some(&snapshot), stamp()), serve, stamp())
        .expect("a walk");
    assert_eq!(
        (
            approach.request.target,
            approach.request.radius,
            approach.steps
        ),
        (npc_at, 1, None),
        "no flood: the router plans to the NPC"
    );
}

/// A straight wall at 3020,3020, shape 0, angle 0 (facing west): the wall bit is
/// on its tile and the matching bit on the tile west of it. `extra` adds flags
/// to the wall tile.
fn west_wall_scene(extra: i32) -> SceneView {
    let mut walled = scene(&[]);
    let at = |x: i32, z: i32| ((x - BASE) * SIDE + z - BASE) as usize;
    walled.collision_flags[at(3020, 3020)] = CollisionFlag::W_W | extra;
    walled.collision_flags[at(3019, 3020)] = CollisionFlag::W_E;
    walled
}

fn straight_wall(shape: i32) -> LocView {
    let mut wall = loc_at(tile(3020, 3020), 1, 1);
    wall.layer = LocLayer::Wall;
    wall.shape = shape;
    wall.angle = 0;
    wall
}

/// The engine's west-facing straight-wall rule operates a wall from its own tile,
/// the tile west of it, and the tiles north and south of it through an open
/// step, and not from the east (`ReachStrategy.ts:98-128`). A refusal from that
/// rule is final: reaching the tile east of the wall is not operating it.
#[test]
fn a_wall_side_the_engine_refuses_is_not_overridden_by_tile_arrival() {
    let wall = straight_wall(0);
    assert_eq!(loc_walk_id(&wall), None, "a wall has no footprint model");
    assert!(straight_wall_known(wall.shape, wall.angle));
    let east = tile(3021, 3020);
    let (snapshot, reach) = world(east, west_wall_scene(0));
    let snapshot = view(&snapshot, &reach);
    assert!(!wall_operable(
        Some(&reach),
        east,
        wall.tile,
        wall.shape,
        wall.angle
    ));
    let target = Target::loc(&wall);
    assert!(!target.operable(snapshot), "east of a west-facing wall");
    assert!(!target.ready(snapshot, Serve::Stand { reachable: true }));
    let approach = target
        .walk(snapshot, Serve::Stand { reachable: true }, stamp())
        .expect("the player is on the refused side, so it must walk");
    assert_eq!(
        (approach.request.target, approach.request.radius),
        (wall.tile, 0),
        "the engine operates the wall from its own tile"
    );
    // With no scene posted the wall rule still answers: the east side stays
    // refused (the straight line would accept it), the wall's own tile operates.
    let bare = |player: WorldTile| {
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_local_player(local_player(player));
        snapshot
    };
    let east_bare = bare(east);
    assert!(!target.operable(SnapshotView::new(Some(&east_bare), stamp())));
    let on_wall = bare(wall.tile);
    assert!(target.operable(SnapshotView::new(Some(&on_wall), stamp())));
}

#[test]
fn the_legal_sides_of_a_straight_wall_operate_it() {
    let wall = straight_wall(0);
    let target = Target::loc(&wall);
    let operable = |player: WorldTile, extra: i32| {
        let (snapshot, reach) = world(player, west_wall_scene(extra));
        let snapshot = view(&snapshot, &reach);
        let operable = target.operable(snapshot);
        assert_eq!(
            target
                .walk(snapshot, Serve::Stand { reachable: true }, stamp())
                .is_none(),
            operable,
            "the click is ready exactly when the wall is operable"
        );
        operable
    };
    assert!(operable(tile(3019, 3020), 0), "the facing side");
    assert!(operable(tile(3020, 3020), 0), "its own tile");
    assert!(operable(tile(3020, 3021), 0), "north, through an open step");
    assert!(operable(tile(3020, 3019), 0), "south, through an open step");
    assert!(
        !operable(tile(3020, 3021), CollisionFlag::W_N),
        "north behind a wall on the wall tile's north edge"
    );
    assert!(
        !operable(tile(3020, 3019), CollisionFlag::W_S),
        "south behind a wall on the wall tile's south edge"
    );
}

/// A wall shape the step masks do not model keeps the plain tile arrival; only a
/// wall the engine rule models has its refusal final.
#[test]
fn a_wall_shape_without_a_model_keeps_the_tile_arrival() {
    let corner = straight_wall(9);
    assert!(!straight_wall_known(corner.shape, corner.angle));
    let east = tile(3021, 3020);
    let (snapshot, reach) = world(east, west_wall_scene(0));
    assert!(Target::loc(&corner).operable(view(&snapshot, &reach)));
}

#[test]
fn a_door_nobody_can_stand_beside_is_not_approachable() {
    let door = tile(3020, 3020);
    let (_, open) = world(tile(3010, 3010), scene(&[]));
    assert!(wall_stand_reachable(&open, door, 0, 0));
    // A shape without a step-mask model counts its five tiles.
    assert!(wall_stand_reachable(&open, door, 9, 0));
    let ring: Vec<WorldTile> = (-2i32..=2)
        .flat_map(|dx| (-2i32..=2).map(move |dz| (dx, dz)))
        .filter(|&(dx, dz)| dx.abs() == 2 || dz.abs() == 2)
        .map(|(dx, dz)| tile(door.x + dx, door.z + dz))
        .collect();
    let (_, sealed) = world(tile(3010, 3010), scene(&ring));
    assert!(!wall_stand_reachable(&sealed, door, 0, 0));
    assert!(!wall_stand_reachable(
        &ReachQueryView::unavailable(),
        door,
        0,
        0
    ));
}

/// The decisions callers repeat every tick allocate nothing once the scene is
/// built (AGENTS.md: a hot path carries a counting-allocator test).
#[test]
fn ready_and_stand_checks_allocate_nothing() {
    let npc_at = tile(3024, 3020);
    let (snapshot, reach) = world(tile(3010, 3020), scene(&[]));
    let snapshot = view(&snapshot, &reach);
    let npc = Target::npc_at(npc_at, 1);
    let ground = Target::ground(tile(3010, 3020));
    let rock = loc_at(tile(3030, 3030), 2, 2);
    let target_rock = Target::loc(&rock);
    // Warm any lazy statics outside the measured region.
    let _ = npc.range_stand(snapshot, 10);
    let allocations = allocation_counter::measure(|| {
        for _ in 0..1_000 {
            assert!(npc.range_ready(snapshot, 20));
            assert!(npc.range_stand(snapshot, 10).is_some());
            assert!(npc.range_walk(snapshot, 3, stamp()).is_some());
            assert!(npc.walk(snapshot, Serve::Range(20), stamp()).is_none());
            assert!(npc.walk(snapshot, Serve::Range(10), stamp()).is_some());
            assert!(!npc.operable(snapshot));
            assert!(npc.steps(snapshot).is_some());
            assert_eq!(npc.reachable(snapshot), Some(true));
            assert!(ground.operable(snapshot));
            assert!(ground
                .walk(snapshot, Serve::Stand { reachable: true }, stamp())
                .is_none());
            assert!(npc
                .walk(snapshot, Serve::Stand { reachable: true }, stamp())
                .is_some_and(|approach| approach.request.radius == 0));
            assert!(target_rock.range_stand(snapshot, 10).is_some());
            assert!(!target_rock.range_ready(snapshot, 5));
            assert!(matches!(
                npc.next_stand_in(Some(&reach), tile(3010, 3020), |_| false),
                StandSearch::Found(_)
            ));
        }
    });
    assert_eq!(allocations, allocation_counter::AllocationInfo::default());
}
