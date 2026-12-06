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
        (0..self.width).flat_map(move |dx| self.column(dx))
    }

    /// The footprint's tiles in the column `dx` tiles east of its south-west tile.
    fn column(self, dx: i32) -> impl Iterator<Item = WorldTile> {
        (0..self.length).map(move |dz| WorldTile {
            x: self.tile.x + dx,
            z: self.tile.z + dz,
            level: self.tile.level,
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
            let rank = adjacent_rank_at(view, tile)?;
            Some((rank, stand_for(view, tile, rank)))
        })
        .min_by_key(|(rank, _)| *rank)?;
    Some(RouteStand {
        tile: stand,
        steps: flood_depth(view, stand, rank).unwrap_or(u32::from(rank)),
        rank,
    })
}

/// The dequeue rank of `tile` in the posted flood of its orthogonal reach, when
/// `tile` is reachable there and the rank is not the unreached sentinel.
fn adjacent_rank_at(view: &ReachQueryView, tile: WorldTile) -> Option<u16> {
    if !reach_bit(view, &view.reachable_adj, tile) {
        return None;
    }
    let rank = *view.adjacent_rank.get(local_index(view, tile)?)?;
    (rank != u16::MAX).then_some(rank)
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

/// The eight neighbours of a tile, in the flood's own scan order.
const NEIGHBOURS: [(i32, i32); 8] = [
    (-1, -1),
    (-1, 0),
    (-1, 1),
    (0, -1),
    (0, 1),
    (1, -1),
    (1, 0),
    (1, 1),
];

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
            && fp
                .tiles()
                .any(|tile| adjacent_rank_at(view, tile) == Some(0)),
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
    fp.tiles()
        .flat_map(beside_edge)
        .filter(|&(edge, stand)| {
            !fp.contains(stand) && !skip(stand) && reaches_npc_from(view, stand, edge)
        })
        .filter_map(|(_, stand)| Some((exact_rank_at(view, stand)?, stand)))
        .min_by_key(|&(rank, _)| rank)
        .map(|(_, stand)| stand)
}

/// The four orthogonal stands around one footprint edge tile, each paired with its edge.
fn beside_edge(edge: WorldTile) -> impl Iterator<Item = (WorldTile, WorldTile)> {
    const SIDES: [(i32, i32); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];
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
        let (parent_rank, parent) = NEIGHBOURS
            .into_iter()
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
    let window = Window {
        here,
        radius,
        side: (2 * radius + 1) as usize,
    };
    let mut seen = vec![false; window.side * window.side];
    let mut queue = VecDeque::new();
    let mut out = Bounded {
        steps: None,
        expanded: 0,
        farthest: 0,
    };
    if let Some(start) = window.slot(here) {
        seen[start] = true;
        queue.push_back((here, 0u32));
    }
    while let Some((tile, depth)) = queue.pop_front() {
        out.expanded += 1;
        out.farthest = out
            .farthest
            .max((tile.x - here.x).abs().max((tile.z - here.z).abs()));
        if is_stand(view, fp, tile) {
            out.steps = Some(depth);
            return out;
        }
        for (dx, dz) in DIRS {
            let next = WorldTile {
                x: tile.x + dx,
                z: tile.z + dz,
                level: tile.level,
            };
            let Some(i) = window.slot(next) else {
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

/// The square window a bounded search may dequeue from, centred on `here`.
struct Window {
    here: WorldTile,
    radius: i32,
    side: usize,
}

impl Window {
    /// The window index of `tile`, or `None` outside the window or on another level.
    fn slot(&self, tile: WorldTile) -> Option<usize> {
        let dx = tile.x - self.here.x + self.radius;
        let dz = tile.z - self.here.z + self.radius;
        if tile.level == self.here.level
            && (0..=2 * self.radius).contains(&dx)
            && (0..=2 * self.radius).contains(&dz)
        {
            Some(dx as usize * self.side + dz as usize)
        } else {
            None
        }
    }
}

/// Whether `tile` is inside the footprint's rectangle, on its level.
fn in_footprint(fp: Footprint, tile: WorldTile) -> bool {
    tile.level == fp.tile.level
        && (fp.tile.x..fp.tile.x + fp.width).contains(&tile.x)
        && (fp.tile.z..fp.tile.z + fp.length).contains(&tile.z)
}

/// Whether a bounded search may stop on `tile`: outside the footprint, with a
/// cardinal neighbour inside it that the stand rule accepts.
fn is_stand(view: &ReachQueryView, fp: Footprint, tile: WorldTile) -> bool {
    const CARDINALS: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
    !in_footprint(fp, tile)
        && CARDINALS.iter().any(|&(dx, dz)| {
            let npc = WorldTile {
                x: tile.x + dx,
                z: tile.z + dz,
                level: tile.level,
            };
            in_footprint(fp, npc) && reaches_npc_from(view, tile, npc)
        })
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
