//! Scene-driven Maze random-event graph, route BFS, and tick-driven solve state.
//!
//! Walls, one-way doors, and the Strange shrine are read live from the loaded
//! `GameSnapshot` locs rather than a static hardcoded coordinate table.

use std::collections::{HashMap, HashSet, VecDeque};

use api::snapshot::GameSnapshot;

/// Default SW corner of the 3x3 Strange shrine (`macro_maze_complete`, loc 3634).
pub const MAZE_SHRINE: (i32, i32) = (2911, 4575);
const MAZE_SHRINE_SIZE: i32 = 3;
/// West door into the shrine chamber (local 30,32).
pub const MAZE_SHRINE_DOOR: (i32, i32) = (2910, 4576);
const WALL_ID: i32 = 3626;
/// Maze door loc ids (`macro_maze_walllow*`, op Open).
pub const MAZE_DOOR_IDS: [i32; 5] = [3628, 3629, 3630, 3631, 3632];
/// Shrine loc id (`macro_maze_complete`, op Touch).
pub const MAZE_SHRINE_LOC: i32 = 3634;
/// Step-backs allowed before a pass gives up.
pub const MAX_RESYNCS: u32 = 3;
/// Consecutive `try_move` sends without a tile change before declaring a door walled off.
pub const WALK_LIMIT: u32 = 12;
/// Chat continues per mesbox/briefing opening.
pub const MESBOX_LIMIT: u32 = 6;
/// Ticks spent waiting for an Open to move the player through a door.
pub const OPEN_WAIT: u32 = 12;
/// Ticks spent waiting for a Touch to leave the maze square.
pub const TOUCH_WAIT: u32 = 20;
/// Touch passes before the pass gives up.
pub const TOUCH_LIMIT: u32 = 6;
const REWARD_TICKS: u32 = 100 * 5;
/// Maximum game ticks spent solving one Maze visit before releasing the slot.
pub const SOLVE_TICKS: u32 = 2 * REWARD_TICKS;
/// Candidate stand tiles adjacent to the Strange shrine.
pub const TOUCH_STANDS: [(i32, i32); 3] = [
    MAZE_SHRINE_DOOR,
    (MAZE_SHRINE.0, MAZE_SHRINE.1 + 1),
    (MAZE_SHRINE.0 - 1, MAZE_SHRINE.1 + 2),
];

fn door_dir(id: i32) -> Option<i32> {
    match id {
        3628 => Some(0),
        3629 => Some(1),
        3630 | 3631 => Some(2),
        3632 => Some(1),
        _ => None,
    }
}

const WALL_L_ANGLES: [[i32; 2]; 4] = [[1, 0], [1, 2], [3, 2], [3, 0]];
const CARDINAL: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

/// Canonical unordered edge key for a cardinal tile pair.
pub fn edge_key(ax: i32, az: i32, bx: i32, bz: i32) -> (i32, i32, i32, i32) {
    if ax < bx || az < bz {
        (ax, az, bx, bz)
    } else {
        (bx, bz, ax, az)
    }
}

fn straight_edge(wx: i32, wz: i32, angle: i32) -> (i32, i32, i32, i32) {
    match angle {
        0 => (wx, wz, wx - 1, wz),
        1 => (wx, wz, wx, wz + 1),
        2 => (wx, wz, wx + 1, wz),
        _ => (wx, wz, wx, wz - 1),
    }
}

/// One observed maze door: world tile, loc id, and orientation angle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DoorInfo {
    pub tile: (i32, i32),
    pub id: i32,
    pub angle: i32,
}

/// Collision and door graph constructed from live scene locs.
#[derive(Debug, Clone)]
pub struct MazeGraph {
    pub wall_edge: HashSet<(i32, i32, i32, i32)>,
    pub door: HashMap<(i32, i32, i32, i32), DoorInfo>,
    pub door_id: HashMap<(i32, i32), i32>,
    pub shrine: (i32, i32),
    pub minx: Option<i32>,
    pub maxx: Option<i32>,
    pub minz: Option<i32>,
    pub maxz: Option<i32>,
}

impl Default for MazeGraph {
    fn default() -> Self {
        Self {
            wall_edge: HashSet::new(),
            door: HashMap::new(),
            door_id: HashMap::new(),
            shrine: MAZE_SHRINE,
            minx: None,
            maxx: None,
            minz: None,
            maxz: None,
        }
    }
}

impl MazeGraph {
    /// Build the maze wall/door graph from the current scene's loaded locs.
    pub fn from_snapshot(snap: &GameSnapshot) -> Self {
        let level = snap.tile().map_or(0, |(_, _, l)| l);
        let mut g = Self::default();
        for loc in snap.locs() {
            if loc.tile.level != level {
                continue;
            }
            add_maze_loc(&mut g, loc.tile.x, loc.tile.z, loc.id, loc.shape, loc.angle);
        }
        g
    }
}

#[cfg(test)]
pub fn build_maze_world(locs: &[(i32, i32, i32, i32, i32)]) -> MazeGraph {
    let mut g = MazeGraph::default();
    for &(wx, wz, id, shape, angle) in locs {
        add_maze_loc(&mut g, wx, wz, id, shape, angle);
    }
    g
}

fn add_maze_loc(g: &mut MazeGraph, wx: i32, wz: i32, id: i32, shape: i32, angle: i32) {
    if id == WALL_ID {
        add_wall(g, wx, wz, shape, angle);
    } else if door_dir(id).is_some() {
        add_door(g, wx, wz, id, angle);
    } else if id == MAZE_SHRINE_LOC {
        g.shrine = (wx, wz);
    }
}

fn add_wall(g: &mut MazeGraph, wx: i32, wz: i32, shape: i32, angle: i32) {
    g.minx = Some(g.minx.map_or(wx, |m| m.min(wx)));
    g.maxx = Some(g.maxx.map_or(wx, |m| m.max(wx)));
    g.minz = Some(g.minz.map_or(wz, |m| m.min(wz)));
    g.maxz = Some(g.maxz.map_or(wz, |m| m.max(wz)));
    if shape == 0 {
        g.wall_edge.insert(edge_key_t(straight_edge(wx, wz, angle)));
    } else if shape == 2 {
        let idx = usize::try_from(angle.rem_euclid(4)).unwrap_or(0);
        for a in WALL_L_ANGLES[idx] {
            g.wall_edge.insert(edge_key_t(straight_edge(wx, wz, a)));
        }
    }
}

fn add_door(g: &mut MazeGraph, wx: i32, wz: i32, id: i32, angle: i32) {
    g.minx = Some(g.minx.map_or(wx, |m| m.min(wx)));
    g.maxx = Some(g.maxx.map_or(wx, |m| m.max(wx)));
    g.minz = Some(g.minz.map_or(wz, |m| m.min(wz)));
    g.maxz = Some(g.maxz.map_or(wz, |m| m.max(wz)));
    g.door_id.insert((wx, wz), id);
    g.door.insert(
        edge_key_t(straight_edge(wx, wz, angle)),
        DoorInfo {
            tile: (wx, wz),
            id,
            angle,
        },
    );
}

fn edge_key_t((ax, az, bx, bz): (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    edge_key(ax, az, bx, bz)
}

/// Whether `door` opens when approached from `from`.
pub fn door_passable(door: &DoorInfo, from: (i32, i32)) -> bool {
    let dir = door_dir(door.id).expect("door map only holds door ids");
    if dir == 0 {
        return true;
    }
    let axis_true = if door.angle == 1 || door.angle == 3 {
        from.1 == door.tile.1
    } else {
        from.0 == door.tile.0
    };
    if dir == 1 {
        axis_true
    } else {
        !axis_true
    }
}

fn is_shrine_touch_stand(g: &MazeGraph, x: i32, z: i32) -> bool {
    let x1 = g.shrine.0 + MAZE_SHRINE_SIZE - 1;
    let z1 = g.shrine.1 + MAZE_SHRINE_SIZE - 1;
    if x >= g.shrine.0 && x <= x1 && z >= g.shrine.1 && z <= z1 {
        return false;
    }
    for (dx, dz) in CARDINAL {
        let nx = x + dx;
        let nz = z + dz;
        if nx < g.shrine.0 || nx > x1 || nz < g.shrine.1 || nz > z1 {
            continue;
        }
        if g.wall_edge.contains(&edge_key(x, z, nx, nz)) {
            continue;
        }
        return true;
    }
    false
}

type MazePrev = HashMap<(i32, i32), Option<((i32, i32), Option<DoorInfo>)>>;

struct MazeBfs {
    prev: MazePrev,
    queue: VecDeque<(i32, i32)>,
    lo: (i32, i32),
    hi: (i32, i32),
}

impl MazeBfs {
    fn new(g: &MazeGraph, spawn: (i32, i32)) -> Self {
        let (lo, hi) = route_bounds(g, spawn);
        let mut prev: MazePrev = HashMap::new();
        prev.insert(spawn, None);
        Self {
            prev,
            queue: VecDeque::from([spawn]),
            lo,
            hi,
        }
    }

    fn expand(&mut self, g: &MazeGraph, cur: (i32, i32)) {
        for (dx, dz) in CARDINAL {
            let next = (cur.0 + dx, cur.1 + dz);
            self.push_next(g, cur, next);
        }
    }

    fn push_next(&mut self, g: &MazeGraph, cur: (i32, i32), next: (i32, i32)) {
        if !self.can_visit(g, next) || !edge_open(g, cur, next) {
            return;
        }
        let ek = edge_key(cur.0, cur.1, next.0, next.1);
        let door = g.door.get(&ek).copied();
        self.prev.insert(next, Some((cur, door)));
        self.queue.push_back(next);
    }

    fn can_visit(&self, g: &MazeGraph, next: (i32, i32)) -> bool {
        next.0 >= self.lo.0
            && next.0 <= self.hi.0
            && next.1 >= self.lo.1
            && next.1 <= self.hi.1
            && !in_shrine_footprint(g.shrine, next)
            && !self.prev.contains_key(&next)
    }
}

fn route_bounds(g: &MazeGraph, spawn: (i32, i32)) -> ((i32, i32), (i32, i32)) {
    let lo = (
        g.minx.unwrap_or(spawn.0.min(g.shrine.0)) - 2,
        g.minz.unwrap_or(spawn.1.min(g.shrine.1)) - 2,
    );
    let hi = (
        g.maxx.unwrap_or(spawn.0.max(g.shrine.0)) + 2,
        g.maxz.unwrap_or(spawn.1.max(g.shrine.1)) + 2,
    );
    (lo, hi)
}

fn edge_open(g: &MazeGraph, cur: (i32, i32), next: (i32, i32)) -> bool {
    let ek = edge_key(cur.0, cur.1, next.0, next.1);
    match g.door.get(&ek) {
        Some(d) => door_passable(d, cur),
        None => !g.wall_edge.contains(&ek),
    }
}

fn in_shrine_footprint(shrine: (i32, i32), tile: (i32, i32)) -> bool {
    tile.0 >= shrine.0
        && tile.0 < shrine.0 + MAZE_SHRINE_SIZE
        && tile.1 >= shrine.1
        && tile.1 < shrine.1 + MAZE_SHRINE_SIZE
}

/// BFS from `spawn` to the first shrine touch stand, returning door tiles in route order.
pub fn solve_route(g: &MazeGraph, spawn: (i32, i32)) -> Vec<(i32, i32)> {
    let mut bfs = MazeBfs::new(g, spawn);
    while let Some(cur) = bfs.queue.pop_front() {
        if is_shrine_touch_stand(g, cur.0, cur.1) {
            return route_doors(g, &bfs.prev, cur);
        }
        bfs.expand(g, cur);
    }
    Vec::new()
}

fn route_doors(g: &MazeGraph, prev: &MazePrev, cur: (i32, i32)) -> Vec<(i32, i32)> {
    let mut doors: Vec<(i32, i32)> = Vec::new();
    let mut node = prev.get(&cur).copied().flatten();
    while let Some((prev_tile, door)) = node {
        if let Some(d) = door {
            doors.push(d.tile);
        }
        node = prev.get(&prev_tile).copied().flatten();
    }
    doors.reverse();
    append_chamber_door(g, &mut doors, cur);
    doors
}

fn append_chamber_door(g: &MazeGraph, doors: &mut Vec<(i32, i32)>, cur: (i32, i32)) {
    for (dx, dz) in CARDINAL {
        let next = (cur.0 + dx, cur.1 + dz);
        if !in_shrine_footprint(g.shrine, next) {
            continue;
        }
        if let Some(edge_door) = g.door.get(&edge_key(cur.0, cur.1, next.0, next.1)) {
            if !doors.contains(&edge_door.tile) {
                doors.push(edge_door.tile);
            }
        }
    }
}

/// Solve a door sequence from `me`; `None` when the observed scene cannot reach the shrine.
pub fn select_route(g: &MazeGraph, me: (i32, i32)) -> Option<Vec<(i32, i32)>> {
    let doors = solve_route(g, me);
    if doors.is_empty() {
        None
    } else {
        Some(doors)
    }
}

/// One phase of the maze act machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MazePhase {
    /// Walking to `doors[next]`.
    WalkDoor,
    /// Open sent for `doors[next]` from `from`; waiting for move or refusal.
    OpenDoor { from: (i32, i32) },
    /// Walking back to `doors[next - 1]` after a walled-off door.
    Resync,
    /// Re-open sent for `doors[next - 1]` from `from`.
    OpenResync { from: (i32, i32) },
    /// Walking to the chamber door.
    ShrineDoor,
    /// Open sent for the chamber door from `from`.
    OpenShrine { from: (i32, i32) },
    /// Touch pass `pass`: walk to a stand, then Touch the shrine.
    Touch { pass: u32 },
    /// Touch sent; waiting to leave the maze square.
    TouchWait,
}

/// One active tick-driven maze solve with observed door IDs from the live scene.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MazeSolve {
    pub doors: Vec<(i32, i32)>,
    pub door_ids: HashMap<(i32, i32), i32>,
    pub shrine: (i32, i32),
    pub next: usize,
    pub resyncs: u32,
    pub phase: MazePhase,
    pub walk_from: Option<(i32, i32)>,
    pub walk_sends: u32,
    pub wait_ticks: u32,
    pub continues: u32,
    pub refused: bool,
    pub touch_pass: u32,
}

impl MazeSolve {
    pub fn new(
        doors: Vec<(i32, i32)>,
        door_ids: HashMap<(i32, i32), i32>,
        shrine: (i32, i32),
    ) -> Self {
        Self {
            doors,
            door_ids,
            shrine,
            next: 0,
            resyncs: 0,
            phase: MazePhase::WalkDoor,
            walk_from: None,
            walk_sends: 0,
            wait_ticks: 0,
            continues: 0,
            refused: false,
            touch_pass: 0,
        }
    }

    /// The door tile the current phase targets.
    pub fn target(&self) -> Option<(i32, i32)> {
        match self.phase {
            MazePhase::WalkDoor | MazePhase::OpenDoor { .. } => self.doors.get(self.next).copied(),
            MazePhase::Resync | MazePhase::OpenResync { .. } => self
                .next
                .checked_sub(1)
                .and_then(|i| self.doors.get(i))
                .copied(),
            MazePhase::ShrineDoor | MazePhase::OpenShrine { .. } => Some(MAZE_SHRINE_DOOR),
            _ => None,
        }
    }

    /// The observed loc id for `tile`, falling back to the primary maze door id.
    pub fn door_loc_id(&self, tile: (i32, i32)) -> i32 {
        self.door_ids
            .get(&tile)
            .copied()
            .unwrap_or(MAZE_DOOR_IDS[0])
    }
}

#[cfg(test)]
#[path = "maze_tests.rs"]
mod tests;
