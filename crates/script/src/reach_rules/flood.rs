//! The flood readers of the reach capability ([`super`]): walking depth to a
//! target rectangle and the stands beside it, from the posted reach view.
//!
//! The host floods the live scene's collision from the player's tile
//! ([`api::query::SceneQuery::flood_reach`], packed by
//! [`api::query::pack_reach_query`]) and posts the dequeue ranks with the
//! step masks. A closed door is a wall in that collision, so an entity behind
//! one has no stand. [`route_steps`] reads the flood without running a
//! second one (the target choosers); [`bounded_steps`] walks the posted step
//! masks inside a fixed box (`Shop.open`). Nothing here allocates except
//! [`bounded_steps`].

use api::query::ReachQueryView;
use api::WorldTile;
use std::collections::VecDeque;

#[cfg(test)]
pub(crate) mod raw_walk_tests;

/// The engine sends an NPC in a player's NPC info only while its south-west
/// tile is within this Chebyshev distance of the player
/// (`BuildArea.PREFERRED_VIEW_DISTANCE = 15`, `src/network/rsbuf/build.ts:57`;
/// checked by `CoordGrid.withinDistanceSw` at `build.ts:259` and
/// `info.ts:310`). Any NPC a script can see is inside this box.
pub const NPC_VIEW_DISTANCE: i32 = 15;

/// An entity's tiles: `width` × `length` from its south-west `tile`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Footprint {
    pub tile: WorldTile,
    pub width: i32,
    pub length: i32,
}

impl Footprint {
    pub fn tiles(self) -> impl Iterator<Item = WorldTile> {
        (0..self.width).flat_map(move |dx| {
            (0..self.length).map(move |dz| WorldTile {
                x: self.tile.x + dx,
                z: self.tile.z + dz,
                level: self.tile.level,
            })
        })
    }

    /// Whether `tile` is one of the footprint's tiles.
    pub fn contains(self, tile: WorldTile) -> bool {
        tile.level == self.tile.level
            && (self.tile.x..self.tile.x + self.width).contains(&tile.x)
            && (self.tile.z..self.tile.z + self.length).contains(&tile.z)
    }
}

/// The posted reach view when its flood starts on the live player tile.
/// A missing or stale flood leaves reachability unknown.
pub fn live(view: Option<&ReachQueryView>, here: Option<WorldTile>) -> Option<&ReachQueryView> {
    let view = view?;
    (exact_rank_at(view, here?) == Some(0)).then_some(view)
}

pub fn local_index(view: &ReachQueryView, tile: WorldTile) -> Option<usize> {
    let lx = tile.x - view.base_x;
    let lz = tile.z - view.base_z;
    (tile.level == view.level && lx >= 0 && lz >= 0 && lx < view.width && lz < view.height)
        .then(|| (lx as usize) * (view.height as usize) + (lz as usize))
}

pub fn reach_bit(view: &ReachQueryView, words: &[u32], tile: WorldTile) -> bool {
    ReachQueryView::bit_at(
        words,
        view.width,
        view.height,
        view.base_x,
        view.base_z,
        view.level,
        tile,
    )
}

pub fn exact_rank_at(view: &ReachQueryView, tile: WorldTile) -> Option<u16> {
    if !reach_bit(view, &view.reachable, tile) {
        return None;
    }
    let rank = *view.exact_rank.get(local_index(view, tile)?)?;
    (rank != u16::MAX).then_some(rank)
}

/// A legal stand from the posted flood, with its walking depth and dequeue rank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteStand {
    pub tile: WorldTile,
    pub steps: u32,
    pub rank: u16,
}

/// Best stand on, or wall-valid orthogonally beside, the footprint.
/// This reads the posted flood. It does not create another search.
pub fn route_stand(view: &ReachQueryView, fp: Footprint) -> Option<RouteStand> {
    let (rank, stand) = fp
        .tiles()
        .filter_map(|tile| {
            if !reach_bit(view, &view.reachable_adj, tile) {
                return None;
            }
            let rank = *view.adjacent_rank.get(local_index(view, tile)?)?;
            (rank != u16::MAX).then(|| (rank, stand_for(view, tile, rank)))
        })
        .min_by_key(|(rank, _)| *rank)?;
    Some(RouteStand {
        tile: stand,
        steps: flood_depth(view, stand, rank).unwrap_or(u32::from(rank)),
        rank,
    })
}

/// Walking depth and rank of the footprint's best legal stand.
pub fn route_steps(view: &ReachQueryView, fp: Footprint) -> Option<(u32, u16)> {
    route_stand(view, fp).map(|stand| (stand.steps, stand.rank))
}

/// Whether the player can walk onto `tile`: it is exactly reachable in the posted
/// flood, within the flood's own 400-step bound. This is the stand rule of a
/// ground item, which the engine serves only to a player on its tile
/// (`reachedObj`, `GameMap.ts:436-438`).
pub fn walkable_onto(view: &ReachQueryView, tile: WorldTile) -> bool {
    view.can_reach(tile, &api::query::SceneReachOptions::default())
}

/// Walking depth, in steps, of the nearest of `goals` in the posted flood.
/// It reads the flood without a second search. `None` when no goal lies in
/// the flood: off the posted window, walled off, or on another level.
pub fn nearest_depth(view: &ReachQueryView, goals: &[WorldTile]) -> Option<u32> {
    let (rank, tile) = goals
        .iter()
        .filter_map(|&goal| Some((exact_rank_at(view, goal)?, goal)))
        .min_by_key(|(rank, _)| *rank)?;
    Some(flood_depth(view, tile, rank).unwrap_or(u32::from(rank)))
}

/// The most waypoints one movement packet carries. The client sends the first
/// 25 corners of its route and no more (`client.rs:5523-5524`, "max number of
/// turns in a single pf request"), the engine decodes at most 25 of them
/// (`MoveClickDecoder.ts:21`) and queues at most 25 (`PathingEntity.ts:42`,
/// `queueWaypoints` at `:268-275`). It queues the waypoints it received and
/// no route of its own (`MoveClickHandler.ts:42-48`; `clientRoutefinder` is on
/// in `WorldConfig.ts:103`), and walks them a step a tick
/// (`PathingEntity.ts:135-149`). A route with more corners walks to the 25th
/// and stops there.
pub(crate) const MOVE_PACKET_WAYPOINTS: u32 = 25;

/// The route the client's own pathfinder walks to a flooded tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Route {
    /// Its length, in steps.
    pub steps: u32,
    /// The waypoints its movement packet needs: the tile it ends on and every
    /// tile where its direction changes (`client.rs:5497-5521`).
    pub waypoints: u32,
}

impl Route {
    /// Whether one movement packet carries the whole route, so that the walk
    /// ends on its last tile and not on a corner short of it.
    pub(crate) fn in_one_packet(self) -> bool {
        self.waypoints <= MOVE_PACKET_WAYPOINTS
    }
}

/// The route the client's own pathfinder walks to the exact tile `goal`, read
/// from the posted flood without a second search. The flood is the live
/// scene's collision, so a closed door is a wall. `None` when the tile lies
/// off the posted window, is walled off, or is on another level, and when the
/// posted step masks cannot reproduce the chain that reached it: a route whose
/// shape is unknown is not a route that can be priced.
pub(crate) fn route_to(view: &ReachQueryView, goal: WorldTile) -> Option<Route> {
    let rank = exact_rank_at(view, goal)?;
    flood_route(view, goal, rank)
}

/// Whether a player on `here` operates an NPC occupying `fp` right now: beside
/// the NPC's whole rectangle across a wall-valid edge, never inside it (engine
/// `reachedEntity`, the exclusive rectangle strategy, shape `-2`:
/// `GameMap.ts:428-430`, `ReachStrategy.ts:16-35`, `:49-58` and `:61-63`,
/// `RectangleBoundary.ts:15-27`). A flood that does not start on `here` knows
/// nothing and answers `None`.
pub fn npc_operable(view: &ReachQueryView, here: WorldTile, fp: Footprint) -> Option<bool> {
    live(Some(view), Some(here))?;
    Some(
        !fp.contains(here)
            && fp.tiles().any(|tile| {
                reach_bit(view, &view.reachable_adj, tile)
                    && local_index(view, tile).and_then(|i| view.adjacent_rank.get(i)) == Some(&0)
            }),
    )
}

/// The nearest legal stand beside the NPC rectangle `fp` that `skip` does not
/// rule out: a tile outside the rectangle, orthogonally against it, exactly
/// reachable in the flood, whose edge to the rectangle is open (the step from
/// the rectangle's tile onto it, [`reaches_npc_from`]: neither the wall facing the
/// NPC nor a blocked square). Dequeue ranks are unique, so the lowest rank is
/// the nearest by walking depth. Allocates nothing.
pub fn stand_beside(
    view: &ReachQueryView,
    fp: Footprint,
    skip: impl Fn(WorldTile) -> bool,
) -> Option<WorldTile> {
    const SIDES: [(i32, i32); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];
    fp.tiles()
        .flat_map(|edge| {
            SIDES.into_iter().map(move |(dx, dz)| {
                (
                    edge,
                    WorldTile {
                        x: edge.x + dx,
                        z: edge.z + dz,
                        level: edge.level,
                    },
                )
            })
        })
        .filter(|&(edge, stand)| {
            !fp.contains(stand) && !skip(stand) && reaches_npc_from(view, stand, edge)
        })
        .filter_map(|(_, stand)| Some((exact_rank_at(view, stand)?, stand)))
        .min_by_key(|&(rank, _)| rank)
        .map(|(_, stand)| stand)
}

/// The tile whose exact rank produced `rank`: the tile itself or one of its
/// orthogonal neighbours.
fn stand_for(view: &ReachQueryView, tile: WorldTile, rank: u16) -> WorldTile {
    [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)]
        .into_iter()
        .map(|(dx, dz)| WorldTile {
            x: tile.x + dx,
            z: tile.z + dz,
            level: tile.level,
        })
        .find(|stand| exact_rank_at(view, *stand) == Some(rank))
        .unwrap_or(tile)
}

/// Walking depth of a flooded tile, recovered from dequeue ranks: the steps of
/// [`flood_route`]. `None` when the posted step masks cannot reproduce the
/// chain.
fn flood_depth(view: &ReachQueryView, tile: WorldTile, rank: u16) -> Option<u32> {
    flood_route(view, tile, rank).map(|route| route.steps)
}

/// The route to a flooded tile, recovered from dequeue ranks: each BFS tile
/// was discovered by its lowest-ranked neighbour able to step into it, so the
/// chain of discoverers from the tile back to the player is the route the
/// client's breadth-first search walks, tile for tile (the flood expands its
/// neighbours in the client's own order, `client.rs:5329-5453`). Its
/// waypoints are the tile itself and every tile of the chain where the
/// direction changes, as the client collects them (`client.rs:5497-5521`).
/// `None` when the posted step masks cannot reproduce the chain.
fn flood_route(view: &ReachQueryView, mut tile: WorldTile, mut rank: u16) -> Option<Route> {
    let mut steps = 0u32;
    let mut waypoints = 1u32;
    let mut heading = None;
    while rank != 0 {
        let (parent_rank, parent) = (-1..=1)
            .flat_map(|dx| (-1..=1).map(move |dz| (dx, dz)))
            .filter(|&(dx, dz)| dx != 0 || dz != 0)
            .filter_map(|(dx, dz)| {
                let from = WorldTile {
                    x: tile.x + dx,
                    z: tile.z + dz,
                    level: tile.level,
                };
                let from_rank = exact_rank_at(view, from)?;
                (from_rank < rank && view.can_step(from, tile)).then_some((from_rank, from))
            })
            .min_by_key(|(from_rank, _)| *from_rank)?;
        // The chain runs from the end back to the start: a step that does not
        // go the way of the one after it is a corner.
        let step = (tile.x - parent.x, tile.z - parent.z);
        if heading.is_some_and(|heading| heading != step) {
            waypoints += 1;
        }
        heading = Some(step);
        tile = parent;
        rank = parent_rank;
        steps += 1;
    }
    Some(Route { steps, waypoints })
}

/// One [`bounded_steps`] search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bounded {
    /// Steps to the nearest stand, `None` when no stand is reachable inside
    /// the box.
    pub steps: Option<u32>,
    /// Tiles dequeued.
    pub expanded: usize,
    /// Largest Chebyshev distance from the start of a dequeued tile.
    pub farthest: i32,
}

/// Breadth-first search over the posted step masks
/// ([`ReachQueryView::can_step`]: the same per-tile collision the host
/// flood used, eight directions, diagonals only with both legs open) from
/// `here`, never leaving the Chebyshev box of `radius` around it, to the
/// nearest stand ([`reaches_npc_from`]). At most `(2 * radius + 1)^2` tiles
/// are dequeued.
pub(crate) fn bounded_steps(
    view: &ReachQueryView,
    here: WorldTile,
    fp: Footprint,
    radius: i32,
) -> Bounded {
    const DIRS: [(i32, i32); 8] = [
        (-1, 0),
        (1, 0),
        (0, -1),
        (0, 1),
        (-1, -1),
        (1, -1),
        (-1, 1),
        (1, 1),
    ];
    let radius = radius.max(0);
    let side = (2 * radius + 1) as usize;
    let slot = |tile: WorldTile| -> Option<usize> {
        let dx = tile.x - here.x + radius;
        let dz = tile.z - here.z + radius;
        (tile.level == here.level
            && (0..=2 * radius).contains(&dx)
            && (0..=2 * radius).contains(&dz))
        .then(|| dx as usize * side + dz as usize)
    };
    let inside = |tile: WorldTile| {
        tile.level == fp.tile.level
            && (fp.tile.x..fp.tile.x + fp.width).contains(&tile.x)
            && (fp.tile.z..fp.tile.z + fp.length).contains(&tile.z)
    };
    let mut seen = vec![false; side * side];
    let mut queue = VecDeque::new();
    let mut out = Bounded {
        steps: None,
        expanded: 0,
        farthest: 0,
    };
    if let Some(start) = slot(here) {
        seen[start] = true;
        queue.push_back((here, 0u32));
    }
    while let Some((tile, depth)) = queue.pop_front() {
        out.expanded += 1;
        out.farthest = out
            .farthest
            .max((tile.x - here.x).abs().max((tile.z - here.z).abs()));
        let stand = !inside(tile)
            && DIRS[..4].iter().any(|&(dx, dz)| {
                let npc = WorldTile {
                    x: tile.x + dx,
                    z: tile.z + dz,
                    level: tile.level,
                };
                inside(npc) && reaches_npc_from(view, tile, npc)
            });
        if stand {
            out.steps = Some(depth);
            return out;
        }
        for (dx, dz) in DIRS {
            let next = WorldTile {
                x: tile.x + dx,
                z: tile.z + dz,
                level: tile.level,
            };
            let Some(i) = slot(next) else {
                continue;
            };
            if !seen[i] && view.can_step(tile, next) {
                seen[i] = true;
                queue.push_back((next, depth + 1));
            }
        }
    }
    out
}

/// Whether a player on `stand` has reached the NPC tile `npc` cardinally
/// beside it: the engine's NPC op reach, rectangle-exclusive with wall flags
/// only (`PathingEntity.ts:408-435` -> `GameMap.ts:428-429` shape -2 ->
/// `ReachStrategy.ts:48-61` -> `RectangleBoundary.ts:15-27`). The stand must
/// have no wall on its side facing the NPC; the NPC's own ground does not
/// matter, and the NPC's tile is never a stand (the caller checks that).
///
/// The posted step masks hold that wall: the step from `npc` back onto
/// `stand` is open exactly when `stand` has neither the wall facing `npc`
/// nor a blocked square (`can_step_local`, `PL_WALK_*` = wall bit plus
/// `SQ_BLOCKED`), and it ignores `npc`'s own flags. Every stand the search
/// stepped onto has an open square, so for those this is the wall test. On
/// the start tile the client's flags may mark the square blocked; this then
/// answers false and the search looks for another stand: a longer route,
/// never a shorter one.
fn reaches_npc_from(view: &ReachQueryView, stand: WorldTile, npc: WorldTile) -> bool {
    view.can_step(npc, stand)
}

#[cfg(test)]
mod tests {
    use super::*;
    use raw_walk_tests::{self as raw_walk, corners, maze, scattered, Prng};

    const SIDE: i32 = 80;

    /// An open field: every step from every tile is clear.
    fn field() -> ReachQueryView {
        let n = (SIDE * SIDE) as usize;
        ReachQueryView {
            available: true,
            base_x: 0,
            base_z: 0,
            level: 0,
            width: SIDE,
            height: SIDE,
            walkable: vec![u32::MAX; n.div_ceil(32)],
            reachable: vec![u32::MAX; n.div_ceil(32)],
            reachable_adj: vec![u32::MAX; n.div_ceil(32)],
            exact_rank: vec![0; n],
            adjacent_rank: vec![0; n],
            step: vec![u8::MAX; n],
            canlight: Vec::new(),
        }
    }

    fn tile(x: i32, z: i32) -> WorldTile {
        WorldTile { x, z, level: 0 }
    }

    fn npc(x: i32, z: i32) -> Footprint {
        Footprint {
            tile: tile(x, z),
            width: 1,
            length: 1,
        }
    }

    #[test]
    fn a_visible_keeper_in_the_open_is_its_walk_away() {
        let view = field();
        let here = tile(40, 40);
        // Ten tiles east: the stand west of it is nine steps away.
        let found = bounded_steps(&view, here, npc(50, 40), NPC_VIEW_DISTANCE);
        assert_eq!(found.steps, Some(9));
        // Diagonal: Chebyshev steps to the nearest cardinal stand (46, 47).
        let found = bounded_steps(&view, here, npc(47, 47), NPC_VIEW_DISTANCE);
        assert_eq!(found.steps, Some(7));
        // Already beside it.
        let found = bounded_steps(&view, here, npc(41, 40), NPC_VIEW_DISTANCE);
        assert_eq!(found.steps, Some(0));
    }

    #[test]
    fn the_search_never_expands_past_the_npc_view_box() {
        let view = field();
        let here = tile(40, 40);
        // A keeper the box cannot reach: every box tile is dequeued once,
        // none beyond the engine's NPC view distance.
        let found = bounded_steps(&view, here, npc(40 + 30, 40), NPC_VIEW_DISTANCE);
        let side = (2 * NPC_VIEW_DISTANCE + 1) as usize;
        assert_eq!(found.steps, None);
        assert_eq!(found.expanded, side * side);
        assert_eq!(found.farthest, NPC_VIEW_DISTANCE);
    }

    #[test]
    fn a_wall_with_no_way_round_inside_the_box_is_unreachable() {
        let mut view = field();
        // Close every step into or out of column x = 45 (a long wall).
        for z in 0..SIDE {
            for x in [44, 45, 46] {
                let i = (x * SIDE + z) as usize;
                view.step[i] = 0;
            }
        }
        let here = tile(40, 40);
        let found = bounded_steps(&view, here, npc(48, 40), NPC_VIEW_DISTANCE);
        assert_eq!(found.steps, None);
        assert!(found.farthest <= NPC_VIEW_DISTANCE);
    }

    /// The flood ranks one corridor along z = 0 from the player at x = 10:
    /// the walking depth is the step count to the nearest goal in it, and a
    /// goal outside the flood has no depth.
    #[test]
    fn the_nearest_goal_depth_reads_the_posted_flood() {
        let mut view = field();
        view.exact_rank.fill(u16::MAX);
        for x in 10..40 {
            view.exact_rank[(x * SIDE) as usize] = (x - 10) as u16;
        }
        let goals = [tile(30, 0), tile(25, 0), tile(35, 5), tile(70, 0)];
        assert_eq!(nearest_depth(&view, &goals), Some(15));
        assert_eq!(nearest_depth(&view, &goals[2..]), None);
        assert_eq!(nearest_depth(&view, &[]), None);
    }

    // Client collision flags (`dash3d/collision_flag.rs`).
    const W_N: i32 = 0x2;
    const W_E: i32 = 0x8;
    const W_S: i32 = 0x20;
    const W_W: i32 = 0x80;
    /// `WALK_SCENERY` (a blocking loc) plus `WR_GRND` (blocked ground).
    const BLOCKED_GROUND: i32 = 0x100 | 0x200000;
    const ROOM: i32 = 31;

    /// An open scene whose posted view is packed the way the host packs it
    /// (`api::query::pack_step_masks`), so walls and blocked ground land in
    /// the step masks exactly as in a live view.
    struct Scene(api::snapshot::SceneView);

    impl Scene {
        fn open() -> Self {
            Self(api::snapshot::SceneView {
                available: true,
                base_x: 0,
                base_z: 0,
                level: 0,
                width: ROOM,
                height: ROOM,
                collision_flags: vec![0; (ROOM * ROOM) as usize],
            })
        }

        fn flag(&mut self, at: WorldTile, bits: i32) {
            self.0.collision_flags[(at.x * ROOM + at.z) as usize] |= bits;
        }

        /// A wall on the edge between cardinal neighbours `a` and `b`: the
        /// client sets the facing wall bit on both tiles.
        fn wall(&mut self, a: WorldTile, b: WorldTile) {
            let (toward_b, toward_a) = match (b.x - a.x, b.z - a.z) {
                (1, 0) => (W_E, W_W),
                (-1, 0) => (W_W, W_E),
                (0, 1) => (W_N, W_S),
                (0, -1) => (W_S, W_N),
                other => panic!("not cardinal neighbours: {other:?}"),
            };
            self.flag(a, toward_b);
            self.flag(b, toward_a);
        }

        fn view(&self) -> ReachQueryView {
            ReachQueryView {
                available: true,
                base_x: 0,
                base_z: 0,
                level: 0,
                width: ROOM,
                height: ROOM,
                walkable: Vec::new(),
                reachable: Vec::new(),
                reachable_adj: Vec::new(),
                exact_rank: Vec::new(),
                adjacent_rank: Vec::new(),
                step: api::query::pack_step_masks(&self.0),
                canlight: Vec::new(),
            }
        }
    }

    fn steps(view: &ReachQueryView, here: WorldTile, fp: Footprint) -> Option<u32> {
        bounded_steps(view, here, fp, NPC_VIEW_DISTANCE).steps
    }

    /// Review R3: the engine reaches an NPC from a cardinal stand with no
    /// wall facing it, whatever the NPC's own ground. Stepping onto that
    /// ground is closed, so the old step-onto-the-NPC test said unreachable.
    #[test]
    fn a_keeper_on_blocked_ground_is_reached_from_an_open_stand_beside_it() {
        let mut scene = Scene::open();
        let keeper = tile(12, 10);
        scene.flag(keeper, BLOCKED_GROUND);
        let view = scene.view();
        assert!(!view.can_step(tile(11, 10), keeper));
        assert_eq!(steps(&view, tile(11, 10), npc(12, 10)), Some(0));
        assert_eq!(steps(&view, tile(12, 11), npc(12, 10)), Some(0));
        assert_eq!(steps(&view, tile(8, 10), npc(12, 10)), Some(3));
    }

    /// A wall between the stand and the keeper (also a closed door: the
    /// client flags it as a wall) is no stand; the walk goes round to an
    /// open side. A closed room has no stand at all.
    #[test]
    fn a_separating_wall_or_closed_door_is_not_a_stand() {
        let mut scene = Scene::open();
        let keeper = tile(12, 10);
        scene.flag(keeper, BLOCKED_GROUND);
        scene.wall(tile(11, 10), keeper);
        let view = scene.view();
        // Beside it but walled off: round the corner to (12, 11). The
        // diagonal shortcut needs the walled leg, so it is two steps.
        assert_eq!(steps(&view, tile(11, 10), npc(12, 10)), Some(2));

        // A 3x3 room round the keeper, its door at (10, 10)-(11, 10) shut.
        let mut scene = Scene::open();
        scene.flag(keeper, BLOCKED_GROUND);
        for z in 9..=11 {
            scene.wall(tile(10, z), tile(11, z));
            scene.wall(tile(13, z), tile(14, z));
        }
        for x in 11..=13 {
            scene.wall(tile(x, 8), tile(x, 9));
            scene.wall(tile(x, 11), tile(x, 12));
        }
        let shut = scene.view();
        assert_eq!(steps(&shut, tile(8, 10), npc(12, 10)), None);
        // The door open: through it to the stand inside.
        let flags = &mut scene.0.collision_flags;
        flags[(10 * ROOM + 10) as usize] &= !W_E;
        flags[(11 * ROOM + 10) as usize] &= !W_W;
        assert_eq!(steps(&scene.view(), tile(8, 10), npc(12, 10)), Some(3));
    }

    /// The engine's reach is cardinal only: a diagonal tile is never a
    /// stand, even with no wall in the way.
    #[test]
    fn a_diagonal_tile_is_not_a_stand() {
        let mut scene = Scene::open();
        let keeper = tile(12, 10);
        scene.flag(keeper, BLOCKED_GROUND);
        let view = scene.view();
        assert_eq!(steps(&view, tile(11, 11), npc(12, 10)), Some(1));
        assert_eq!(steps(&view, tile(13, 9), npc(12, 10)), Some(1));
        // Every cardinal side walled, every diagonal open: no stand.
        for side in [tile(11, 10), tile(13, 10), tile(12, 9), tile(12, 11)] {
            scene.wall(side, keeper);
        }
        assert_eq!(steps(&scene.view(), tile(11, 11), npc(12, 10)), None);
    }

    /// The reach is exclusive: standing on the keeper (overlap) is not
    /// arrival, whether or not its ground is blocked; one step off is.
    #[test]
    fn standing_on_the_keeper_is_not_a_stand() {
        let view = Scene::open().view();
        assert_eq!(steps(&view, tile(12, 10), npc(12, 10)), Some(1));
        let mut scene = Scene::open();
        scene.flag(tile(12, 10), BLOCKED_GROUND);
        assert_eq!(steps(&scene.view(), tile(12, 10), npc(12, 10)), Some(1));
        // Inside a 2x2 keeper: one step out of its footprint.
        let big = Footprint {
            tile: tile(12, 10),
            width: 2,
            length: 2,
        };
        assert_eq!(steps(&view, tile(13, 11), big), Some(1));
        assert_eq!(steps(&view, tile(14, 11), big), Some(0));
        assert_eq!(steps(&view, tile(14, 12), big), Some(1));
    }

    /// The route to an exact tile in a flooded view: open ground is the
    /// Chebyshev distance, blocked ground has none, a wall adds its detour, and
    /// a tile off the posted window has none.
    #[test]
    fn the_route_to_an_exact_tile_reads_the_posted_flood() {
        let player = tile(5, 5);
        let flooded = |scene: &Scene| {
            let flood = api::query::SceneQuery::new(&scene.0, Some(player)).flood_reach();
            api::query::pack_reach_query(&scene.0, flood.as_ref())
        };
        let depth = |view: &ReachQueryView, goal: WorldTile| route_to(view, goal).map(|r| r.steps);
        let open = flooded(&Scene::open());
        assert_eq!(depth(&open, tile(12, 8)), Some(7));
        assert_eq!(depth(&open, tile(5, 20)), Some(15));
        assert_eq!(depth(&open, tile(200, 5)), None);

        let mut scene = Scene::open();
        for z in 0..=8 {
            scene.flag(tile(8, z), BLOCKED_GROUND);
        }
        let walled = flooded(&scene);
        assert_eq!(depth(&walled, tile(8, 5)), None, "blocked ground");
        let straight = depth(&open, tile(11, 5)).unwrap();
        let round = depth(&walled, tile(11, 5)).unwrap();
        assert!(
            round > straight,
            "{round} steps round the wall, {straight} straight"
        );
        assert!(round <= 12, "the detour is the wall's own length: {round}");
    }

    /// The route the posted flood gives is the route the real client takes,
    /// and the waypoints it counts are the waypoints of the packet the client
    /// writes for it: the whole route in one packet up to 25 waypoints, and
    /// only a walk to the 25th corner beyond them. Mazes (long, winding
    /// routes), thick scattered obstacles (detours, no route at all) and thin
    /// ones (diagonals) are clicked from random tiles to random tiles.
    #[test]
    fn the_flood_route_is_the_route_and_the_packet_the_real_client_sends() {
        let mut walker = raw_walk::RawWalk::new();
        let mut rng = Prng(0x2745_2745_2745_2745);
        let (mut whole, mut cut, mut refused) = (0, 0, 0);
        for scene_index in 0..12 {
            let open = match scene_index % 3 {
                0 => maze(&mut rng),
                1 => scattered(&mut rng, 35),
                _ => scattered(&mut rng, 10),
            };
            walker.open_only(open.iter().copied());
            let scene = walker.scene();
            for _ in 0..6 {
                let src = open[rng.below(open.len())];
                let flood =
                    api::query::SceneQuery::new(&scene, Some(tile(src.0, src.1))).flood_reach();
                let view = api::query::pack_reach_query(&scene, flood.as_ref());
                for _ in 0..16 {
                    let dest = open[rng.below(open.len())];
                    if dest == src {
                        continue;
                    }
                    let label = format!("scene {scene_index}, {src:?} to {dest:?}");
                    let click = walker.click(src, dest);
                    let route = route_to(&view, tile(dest.0, dest.1));
                    assert_eq!(
                        click.is_some(),
                        route.is_some(),
                        "the client and the flood agree on a route: {label}"
                    );
                    let (Some(click), Some(route)) = (click, route) else {
                        refused += 1;
                        continue;
                    };
                    assert_eq!(
                        route.steps as usize,
                        click.route.len() - 1,
                        "the length of the route: {label}"
                    );
                    let mut sent = corners(&click.route);
                    sent.push(dest);
                    assert_eq!(
                        route.waypoints as usize,
                        sent.len(),
                        "the corners of the route and its end: {label}"
                    );
                    sent.truncate(MOVE_PACKET_WAYPOINTS as usize);
                    assert_eq!(click.waypoints, sent, "the packet: {label}");

                    let (walked, stands) = raw_walk::walk(src, &click.waypoints);
                    if route.in_one_packet() {
                        whole += 1;
                        assert_eq!(
                            (walked, stands),
                            (route.steps, dest),
                            "the walk ends on the target: {label}"
                        );
                    } else {
                        cut += 1;
                        assert!(
                            walked < route.steps && stands != dest,
                            "the walk stops short at the 25th corner: {label}"
                        );
                    }
                }
            }
        }
        assert!(
            whole > 100 && cut > 100 && refused > 20,
            "the scenes reach each case: {whole} whole, {cut} cut, {refused} refused"
        );
    }
}
