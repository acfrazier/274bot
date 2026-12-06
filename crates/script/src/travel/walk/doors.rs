//! Door and barrier discovery, the scene flood score and the unstick search.

use super::*;
use crate::hunt::scene::Scene;

pub(in crate::travel) fn loc_world(loc: &LocRef<'_>) -> WorldTile {
    WorldTile {
        x: loc.x,
        z: loc.z,
        level: loc.level,
    }
}

/// Posted ops, without empty and `hidden` slots (frozen `actions()`).
pub(in crate::travel) fn loc_ops<'a>(loc: &LocRef<'a>) -> impl Iterator<Item = &'a str> {
    loc.actions
        .iter()
        .map(|op| &**op)
        .filter(|op| !op.is_empty() && *op != "hidden")
}

pub(in crate::travel) fn op_starting<'a>(loc: &LocRef<'a>, prefix: &str) -> Option<&'a str> {
    loc_ops(loc).find(|op| starts_with_ignore_case(op, prefix))
}

fn starts_with_ignore_case(op: &str, prefix: &str) -> bool {
    op.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

/// Frozen `isOpenableBarrier` (`doorCrossing.ts:190–192`).
pub(in crate::travel) fn openable_barrier(loc: &LocRef<'_>) -> bool {
    let name = loc.name_or_empty();
    (contains_ignore_ascii_case(name, "door") || contains_ignore_ascii_case(name, "gate"))
        && op_starting(loc, "open").is_some()
}

/// Whether `haystack` contains `needle` with ASCII case folded (frozen
/// `toLowerCase().includes`), without a lowered copy of either.
pub(in crate::travel) fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let (haystack, needle) = (haystack.as_bytes(), needle.as_bytes());
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// A posted door or gate the ladder may open: the row's own copy, taken
/// once when the door is chosen.
pub(in crate::travel) struct Door {
    pub(in crate::travel) id: i32,
    pub(in crate::travel) name: String,
    pub(in crate::travel) tile: WorldTile,
    pub(in crate::travel) shape: u8,
    pub(in crate::travel) angle: u8,
    /// The first posted op starting `Open`.
    pub(in crate::travel) open: Option<String>,
}

impl Door {
    pub(in crate::travel) fn of(loc: &LocRef<'_>) -> Self {
        Self {
            id: loc.id,
            name: loc.name_or_empty().to_string(),
            tile: loc_world(loc),
            shape: loc.shape,
            angle: loc.angle,
            open: op_starting(loc, "open").map(str::to_string),
        }
    }
}

/// The posted locs `keep` selects, each as its own [`Door`] copy, in page
/// order.
pub(in crate::travel) fn doors(keep: impl Fn(&LocRef<'_>) -> bool) -> Vec<Door> {
    with_scene(|scene| collect_doors(scene, keep))
}

fn collect_doors(scene: &dyn Scene, keep: impl Fn(&LocRef<'_>) -> bool) -> Vec<Door> {
    let mut doors = Vec::new();
    scan_locs(scene, |loc| {
        if keep(&loc) {
            doors.push(Door::of(&loc));
        }
        ControlFlow::Continue(())
    });
    doors
}

/// Visit each posted loc since login until `visit` breaks.
fn scan_locs(scene: &dyn Scene, mut visit: impl FnMut(LocRef<'_>) -> ControlFlow<()>) {
    scene.since_login().for_each_loc(&mut visit);
}

/// Whether any posted loc since login satisfies `pred`.
fn any_loc(scene: &dyn Scene, pred: impl Fn(&LocRef<'_>) -> bool) -> bool {
    let mut found = false;
    scan_locs(scene, |loc| {
        found |= pred(&loc);
        if found {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    found
}

pub(in crate::travel) fn posted_collision() -> Option<CollisionQuery> {
    with_scene(|scene| scene.since_login().collision())
}

pub(in crate::travel) fn scene_from_collision(c: &CollisionQuery) -> Option<SceneView> {
    if !c.available || c.width <= 0 || c.height <= 0 {
        return None;
    }
    Some(SceneView {
        available: true,
        base_x: c.base_x,
        base_z: c.base_z,
        level: c.level,
        width: c.width,
        height: c.height,
        collision_flags: c.flags.to_vec(),
    })
}

pub(in crate::travel) fn clear_collision_bits(scene: &mut SceneView, x: i32, z: i32, bits: i32) {
    let lx = x - scene.base_x;
    let lz = z - scene.base_z;
    if lx < 0 || lz < 0 || lx >= scene.width || lz >= scene.height {
        return;
    }
    let i = lx as usize * scene.height as usize + lz as usize;
    if let Some(slot) = scene.collision_flags.get_mut(i) {
        *slot &= !bits;
    }
}

pub(in crate::travel) fn clear_door_tile(scene: &mut SceneView, door: &Door) {
    if door.tile.level != scene.level {
        return;
    }
    let (x, z) = (door.tile.x, door.tile.z);
    match wall_clears(i32::from(door.shape), i32::from(door.angle)) {
        Some(clears) => {
            for &(dx, dz, bits) in clears {
                clear_collision_bits(scene, x + dx, z + dz, bits);
            }
        }
        None => clear_flag_at(scene, x, z),
    }
}

// Client `CollisionMap.add_wall` / `del_wall` and `LocShape` /
// `LocAngle` (`collision_map.rs:186–232,283–329`).
/// The `(dx, dz, bits)` edges a wall door of `shape` and `angle` clears, each
/// relative to the door tile, in the order the client clears them. `None` for
/// any other shape or angle, which clears the door tile's own flag.
fn wall_clears(shape: i32, angle: i32) -> Option<&'static [(i32, i32, i32)]> {
    const WALL_STRAIGHT: i32 = 0;
    const WALL_DIAGONAL_CORNER: i32 = 1;
    const WALL_L: i32 = 2;
    const WALL_SQUARE_CORNER: i32 = 3;
    const NORTH_WEST: i32 = 0x1;
    const NORTH_EDGE: i32 = 0x2;
    const NORTH_EAST: i32 = 0x4;
    const EAST_EDGE: i32 = 0x8;
    const SOUTH_EAST: i32 = 0x10;
    const SOUTH_EDGE: i32 = 0x20;
    const SOUTH_WEST: i32 = 0x40;
    const WEST_EDGE: i32 = 0x80;

    // One row per angle, in `WEST, NORTH, EAST, SOUTH` order.
    let by_angle: [&'static [(i32, i32, i32)]; 4] = match shape {
        WALL_STRAIGHT => [
            &[(0, 0, WEST_EDGE), (-1, 0, EAST_EDGE)],
            &[(0, 0, NORTH_EDGE), (0, 1, SOUTH_EDGE)],
            &[(0, 0, EAST_EDGE), (1, 0, WEST_EDGE)],
            &[(0, 0, SOUTH_EDGE), (0, -1, NORTH_EDGE)],
        ],
        WALL_DIAGONAL_CORNER | WALL_SQUARE_CORNER => [
            &[(0, 0, NORTH_WEST), (-1, 1, SOUTH_EAST)],
            &[(0, 0, NORTH_EAST), (1, 1, SOUTH_WEST)],
            &[(0, 0, SOUTH_EAST), (1, -1, NORTH_WEST)],
            &[(0, 0, SOUTH_WEST), (-1, -1, NORTH_EAST)],
        ],
        WALL_L => [
            &[
                (0, 0, NORTH_EDGE | WEST_EDGE),
                (-1, 0, EAST_EDGE),
                (0, 1, SOUTH_EDGE),
            ],
            &[
                (0, 0, NORTH_EDGE | EAST_EDGE),
                (0, 1, SOUTH_EDGE),
                (1, 0, WEST_EDGE),
            ],
            &[
                (0, 0, SOUTH_EDGE | EAST_EDGE),
                (1, 0, WEST_EDGE),
                (0, -1, NORTH_EDGE),
            ],
            &[
                (0, 0, SOUTH_EDGE | WEST_EDGE),
                (0, -1, NORTH_EDGE),
                (-1, 0, EAST_EDGE),
            ],
        ],
        _ => return None,
    };
    by_angle.get(usize::try_from(angle).ok()?).copied()
}

/// Clear the collision flag of the tile at `(x, z)` when it is in the scene.
fn clear_flag_at(scene: &mut SceneView, x: i32, z: i32) {
    let lx = x - scene.base_x;
    let lz = z - scene.base_z;
    if lx >= 0 && lz >= 0 && lx < scene.width && lz < scene.height {
        let i = lx as usize * scene.height as usize + lz as usize;
        if let Some(slot) = scene.collision_flags.get_mut(i) {
            *slot = 0;
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::travel) struct FloodScore {
    pub(in crate::travel) routable: bool,
    pub(in crate::travel) route_depth: u16,
    pub(in crate::travel) best_cheb: i32,
    pub(in crate::travel) best_depth: u16,
}

pub(in crate::travel) fn flood_score(
    scene: &SceneView,
    me: WorldTile,
    dest: WorldTile,
    radius: i32,
) -> Option<FloodScore> {
    if !scene.available || me.level != scene.level || dest.level != scene.level {
        return None;
    }
    let width = usize::try_from(scene.width).ok()?;
    let height = usize::try_from(scene.height).ok()?;
    let count = width.checked_mul(height)?;
    if count == 0 || !in_scene(scene, me) {
        return None;
    }

    let mut flood = Flood::new(scene, me, count, height);
    flood.run(dest, radius);
    let arrival_reachable = if flood.query.walkable(dest) {
        flood.reached(dest)
    } else {
        flood
            .query
            .arrival_stands(dest)
            .any(|tile| flood.reached(tile))
    };
    let route_depth = if arrival_reachable {
        flood.route_depth
    } else {
        u16::MAX
    };
    Some(FloodScore {
        routable: route_depth != u16::MAX,
        route_depth,
        best_cheb: flood.best_cheb,
        best_depth: flood.best_depth,
    })
}

/// The unstick BFS over the scene grid from the posted tile: per-cell depths
/// plus the running route and Chebyshev-nearest measures.
struct Flood<'a> {
    scene: &'a SceneView,
    query: SceneQuery<'a>,
    height: usize,
    depths: Vec<u16>,
    queue: VecDeque<WorldTile>,
    route_depth: u16,
    best_cheb: i32,
    best_depth: u16,
}

impl<'a> Flood<'a> {
    fn new(scene: &'a SceneView, me: WorldTile, count: usize, height: usize) -> Self {
        let mut depths = vec![u16::MAX; count];
        depths[cell_index(scene, height, me)] = 0;
        Self {
            scene,
            query: SceneQuery::new(scene, Some(me)),
            height,
            depths,
            queue: VecDeque::from([me]),
            route_depth: u16::MAX,
            best_cheb: i32::MAX,
            best_depth: u16::MAX,
        }
    }

    fn run(&mut self, dest: WorldTile, radius: i32) {
        while let Some(tile) = self.queue.pop_front() {
            let depth = self.depths[self.cell(tile)];
            self.record(tile, dest, radius, depth);
            self.expand(tile, depth);
        }
    }

    fn record(&mut self, tile: WorldTile, dest: WorldTile, radius: i32, depth: u16) {
        let cheb = walk_chebyshev(tile, dest);
        if cheb <= radius {
            self.route_depth = self.route_depth.min(depth);
        }
        if cheb < self.best_cheb {
            self.best_cheb = cheb;
            self.best_depth = depth;
        } else if cheb == self.best_cheb {
            self.best_depth = self.best_depth.min(depth);
        }
    }

    fn expand(&mut self, tile: WorldTile, depth: u16) {
        for (dx, dz) in UNSTICK_DIRS {
            let next = WorldTile {
                x: tile.x + dx,
                z: tile.z + dz,
                level: tile.level,
            };
            if !in_scene(self.scene, next) {
                continue;
            }
            let ni = self.cell(next);
            if self.depths[ni] != u16::MAX || !self.query.can_step(tile, next) {
                continue;
            }
            self.depths[ni] = depth.saturating_add(1);
            self.queue.push_back(next);
        }
    }

    fn cell(&self, tile: WorldTile) -> usize {
        cell_index(self.scene, self.height, tile)
    }

    fn reached(&self, tile: WorldTile) -> bool {
        in_scene(self.scene, tile) && self.depths[self.cell(tile)] != u16::MAX
    }
}

/// Whether `tile` lies inside the scene's grid.
fn in_scene(scene: &SceneView, tile: WorldTile) -> bool {
    let lx = tile.x - scene.base_x;
    let lz = tile.z - scene.base_z;
    lx >= 0 && lz >= 0 && lx < scene.width && lz < scene.height
}

/// The flat grid index of `tile`; the caller has checked it is in the scene.
fn cell_index(scene: &SceneView, height: usize, tile: WorldTile) -> usize {
    let lx = tile.x - scene.base_x;
    let lz = tile.z - scene.base_z;
    lx as usize * height + lz as usize
}

/// Operator refinement: only a door whose opening helps this walk.
pub(in crate::travel) fn pick_helpful_door(
    me: WorldTile,
    dest: WorldTile,
    radius: i32,
    candidates: Vec<Door>,
) -> Option<Door> {
    if candidates.is_empty() {
        return None;
    }
    let collision = posted_collision()?;
    let base_scene = scene_from_collision(&collision)?;
    let base = flood_score(&base_scene, me, dest, radius)?;
    let mut best: Option<(Door, bool, i32, u16, i32)> = None;
    for door in candidates {
        let tile = door.tile;
        let mut opened = base_scene.clone();
        clear_door_tile(&mut opened, &door);
        let Some(score) = flood_score(&opened, me, dest, radius) else {
            continue;
        };
        let helps = if score.routable {
            !base.routable || score.route_depth < base.route_depth
        } else {
            !base.routable && score.best_cheb < base.best_cheb
        };
        if !helps {
            continue;
        }
        let nearest = walk_chebyshev(me, tile);
        let distance = if score.routable { 0 } else { score.best_cheb };
        let depth = if score.routable {
            score.route_depth
        } else {
            score.best_depth
        };
        let better =
            best.as_ref()
                .is_none_or(|(_, was_routable, was_distance, was_depth, was_near)| {
                    (
                        score.routable,
                        std::cmp::Reverse(distance),
                        std::cmp::Reverse(depth),
                        std::cmp::Reverse(nearest),
                    ) > (
                        *was_routable,
                        std::cmp::Reverse(*was_distance),
                        std::cmp::Reverse(*was_depth),
                        std::cmp::Reverse(*was_near),
                    )
                });
        if better {
            best = Some((door, score.routable, distance, depth, nearest));
        }
    }
    best.map(|(door, _, _, _, _)| door)
}

pub(in crate::travel) fn unstick_candidates(me: WorldTile) -> Vec<Door> {
    doors(|loc| {
        !DESERT_MINING_CAMP_SCRIPTED_DOOR_IDS.contains(&loc.id)
            && openable_barrier(loc)
            && walk_chebyshev(me, loc_world(loc)) <= UNSTICK_RADIUS
    })
}

pub(in crate::travel) fn barrier_still_shut(tile: WorldTile, name: &str) -> bool {
    let on_barrier = |loc: &LocRef<'_>| {
        loc.x == tile.x && loc.z == tile.z && loc.name_or_empty() == name && openable_barrier(loc)
    };
    with_scene(|scene| any_loc(scene, on_barrier))
}

pub(in crate::travel) fn can_step(host: &dyn Host, from: WorldTile, to: WorldTile) -> bool {
    with_reach_view(host, |view| view.can_step(from, to))
}

/// Frozen `pickUnstickStep` (`walkLadder.ts:96–104`).
pub(in crate::travel) fn pick_unstick_step(
    host: &dyn Host,
    me: WorldTile,
    start_dir: u8,
) -> Option<(i32, i32)> {
    for i in 0..UNSTICK_DIRS.len() {
        let (dx, dz) = UNSTICK_DIRS[(usize::from(start_dir) + i) % UNSTICK_DIRS.len()];
        let to = WorldTile {
            x: me.x + dx,
            z: me.z + dz,
            level: me.level,
        };
        if can_step(host, me, to) {
            return Some((dx, dz));
        }
    }
    None
}

pub(in crate::travel) fn emit_loc_open(door: &Door, op: &str, host: &mut dyn Host) {
    host.emit(InteractReq::Loc {
        x: door.tile.x,
        z: door.tile.z,
        level: door.tile.level,
        action: op.to_string(),
        id: Some(door.id),
    });
}

/// Whether the player can stand where the engine operates the wall `door`
/// (`script::reach_rules::wall_stand_reachable`).
pub(in crate::travel) fn door_approachable(host: &dyn Host, door: &Door) -> bool {
    with_reach_view(host, |view| {
        reach_rules::wall_stand_reachable(
            view,
            door.tile,
            i32::from(door.shape),
            i32::from(door.angle),
        )
    })
}

/// The capability's door rule from the player's posted tile
/// (`script::reach_rules::door_walk`): `None` when the player operates the door
/// now, else the tile and radius to walk to first. With no posted tile
/// nothing is operable, and the walk goes to the door at radius one.
pub(in crate::travel) fn door_walk(host: &dyn Host, door: &Door) -> Option<(WorldTile, i32)> {
    let Some(here) = here() else {
        return Some((door.tile, 1));
    };
    with_reach_view(host, |view| {
        reach_rules::door_walk(
            Some(view),
            here,
            door.tile,
            i32::from(door.shape),
            i32::from(door.angle),
        )
    })
    .map(|(stand, radius)| (stand, i32::from(radius)))
}

/// Frozen `isOpenableObstacle` (`walkOpening.ts:79–82`).
pub(in crate::travel) fn openable_obstacle(loc: &LocRef<'_>, obstacles: &[String]) -> bool {
    let name = loc.name_or_empty();
    obstacles
        .iter()
        .any(|key| !key.is_empty() && contains_ignore_ascii_case(name, key))
        && op_starting(loc, "open").is_some()
}

pub(in crate::travel) fn pick_opening_door(
    host: &dyn Host,
    me: WorldTile,
    dest: WorldTile,
    radius: i32,
    obstacles: &[String],
) -> Option<Door> {
    let mut in_range = doors(|loc| {
        openable_obstacle(loc, obstacles) && walk_chebyshev(me, loc_world(loc)) <= ESCAPE_RADIUS
    });
    in_range.retain(|door| door_approachable(host, door));
    pick_helpful_door(me, dest, radius, in_range)
}

/// The nearest posted shut obstacle on `door`'s tile.
pub(in crate::travel) fn shut_obstacle_at(door: WorldTile, obstacles: &[String]) -> Option<Door> {
    let on_tile =
        |loc: &LocRef<'_>| loc.x == door.x && loc.z == door.z && openable_obstacle(loc, obstacles);
    with_scene(|scene| nearest_door(scene, on_tile))
}

/// The nearest posted loc satisfying `pred`; the first of equal distance wins.
fn nearest_door(scene: &dyn Scene, pred: impl Fn(&LocRef<'_>) -> bool) -> Option<Door> {
    let mut nearest: Option<(i32, Door)> = None;
    scan_locs(scene, |loc| {
        let closer = match &nearest {
            None => true,
            Some((distance, _)) => loc.distance < *distance,
        };
        if pred(&loc) && closer {
            nearest = Some((loc.distance, Door::of(&loc)));
        }
        ControlFlow::Continue(())
    });
    nearest.map(|(_, door)| door)
}

/// Whether any posted obstacle on `door`'s tile is still shut.
pub(in crate::travel) fn obstacle_still_shut(door: WorldTile, obstacles: &[String]) -> bool {
    let on_tile =
        |loc: &LocRef<'_>| loc.x == door.x && loc.z == door.z && openable_obstacle(loc, obstacles);
    with_scene(|scene| any_loc(scene, on_tile))
}
