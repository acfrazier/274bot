//! Route memory of the Underground Pass grid: the lanes ruled out per
//! column, the traps taken, and the safe route through the learned cells.
use super::*;

/// What the step has learned about this player's route. Three digits (0 =
/// unknown), the lanes ruled out per column and the traps taken. Seven bytes.
/// The route and the lanes ruled out are also saved per account
/// (`upass_store.rs`, the cross-run copy); the trap count belongs to one run,
/// so that its bound holds per run and not per account.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GridMemory {
    lane: [u8; COLUMNS],
    /// Bit `lane - 1` set: that lane trapped in that column.
    ruled_out: [u8; COLUMNS],
    traps: u8,
}

/// The run's copy of the route (`QuesterRetained::upass_grid`): the memory and
/// the run's saved-route state, boxed once per run so the slot's retained cell
/// grows by one pointer (8 bytes). The runner drops a step for survival and
/// builds it again in the same run, so the step takes this copy first and does
/// not read the account's fact again:
///
/// - the route it learned and the traps it took survive the recreation (the
///   bound of [`MAX_TRAPS`] holds across the run), with no state capability and
///   with a store the service refuses;
/// - the write in flight is followed by the new step, not sent again against
///   an older version;
/// - an unsaved change keeps the version it replaces and its observed stamp,
///   so a store that changed elsewhere refuses it;
/// - a version conflict stops saving for the rest of the run.
///
/// A new run starts from the default value: no traps, and the route comes from
/// the account's saved fact.
#[derive(Debug, Default)]
pub struct GridRun(Option<Box<RunRoute>>);

/// What one run knows of its route and of the route's saved fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::quester::handlers) struct RunRoute {
    pub(in crate::quester::handlers) memory: GridMemory,
    pub(in crate::quester::handlers) store: RouteStore,
}

impl GridRun {
    /// The run's route and saved-route state, once a step of the run has read
    /// the route.
    pub(in crate::quester::handlers) fn kept(&self) -> Option<RunRoute> {
        self.0.as_deref().copied()
    }

    /// Keep `route` for the run. The first call of a run allocates the box;
    /// later calls overwrite it in place, and an unchanged route writes nothing.
    pub(in crate::quester::handlers) fn keep(&mut self, route: RunRoute) {
        match self.0.as_deref_mut() {
            Some(kept) if *kept == route => {}
            Some(kept) => *kept = route,
            None => self.0 = Some(Box::new(route)),
        }
    }
}

/// One lane to try in one column (0-based column, lane 1 to 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::quester::handlers) struct Probe {
    pub(super) col: u8,
    pub(super) lane: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::quester::handlers) enum Next {
    Probe(Probe),
    /// All three columns are confirmed.
    Known,
    /// Every lane content allows here has trapped: the stored route is not the
    /// route being tested (the route was drawn again), so learning starts over.
    Inconsistent,
}

/// Bytes of a saved route: three lanes, then three ruled-out lane masks.
pub(in crate::quester::handlers) const PAYLOAD_LEN: usize = COLUMNS * 2;

impl GridMemory {
    pub(in crate::quester::handlers) fn traps(&self) -> u8 {
        self.traps
    }

    /// Columns whose lane is confirmed.
    pub(in crate::quester::handlers) fn confirmed(&self) -> usize {
        self.confirmed_columns()
    }

    /// Nothing learned: no lane confirmed and no lane ruled out.
    pub(in crate::quester::handlers) fn is_empty(&self) -> bool {
        self.lane == [0; COLUMNS] && self.ruled_out == [0; COLUMNS]
    }

    /// What is saved: the lanes and the lanes ruled out (not the trap count).
    pub(in crate::quester::handlers) fn to_payload(self) -> [u8; PAYLOAD_LEN] {
        let mut out = [0; PAYLOAD_LEN];
        out[..COLUMNS].copy_from_slice(&self.lane);
        out[COLUMNS..].copy_from_slice(&self.ruled_out);
        out
    }

    /// The memory a saved payload holds, or `None` when the step could not
    /// have written it. The step tries the lanes of a column in the order of
    /// [`Self::candidates`], so what a column holds is fixed by that order:
    /// a confirmed column's lane is allowed by the previous lane
    /// (`upass_grid.rs2:53-56`) and every lane before it was ruled out; the
    /// next column holds a leading run of its candidates ruled out; a column
    /// after it holds nothing. A wrong length, a lane outside 1 to 5, a gap in
    /// the confirmed columns or any other mask is refused.
    pub(in crate::quester::handlers) fn from_payload(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; PAYLOAD_LEN] = bytes.try_into().ok()?;
        let memory = Self {
            lane: bytes[..COLUMNS].try_into().ok()?,
            ruled_out: bytes[COLUMNS..].try_into().ok()?,
            traps: 0,
        };
        if memory.lane.iter().any(|lane| *lane > LANES) {
            return None;
        }
        let confirmed = memory.confirmed_columns();
        if memory.lane[confirmed..].iter().any(|lane| *lane != 0) {
            return None;
        }
        for col in 0..COLUMNS {
            let mask = memory.ruled_out[col];
            if col > confirmed {
                if mask != 0 {
                    return None;
                }
                continue;
            }
            let (allowed, len) = memory.candidates(col);
            let allowed = &allowed[..len];
            let consistent = if col < confirmed {
                allowed
                    .iter()
                    .position(|lane| *lane == memory.lane[col])
                    .is_some_and(|at| mask == ruled_out_before(allowed, at))
            } else {
                (0..=len).any(|count| mask == ruled_out_before(allowed, count))
            };
            if !consistent {
                return None;
            }
        }
        Some(memory)
    }

    pub(in crate::quester::handlers) fn confirmed_columns(&self) -> usize {
        self.lane.iter().take_while(|lane| **lane != 0).count()
    }

    /// The lanes content allows in `col`, in the order they are tried: column 1
    /// takes all five, nearest the entrance first; a later column takes the
    /// previous lane first, then its neighbours (`upass_grid.rs2:51`).
    pub(in crate::quester::handlers) fn candidates(&self, col: usize) -> ([u8; LANES as usize], usize) {
        let mut out = [0; LANES as usize];
        if col == 0 {
            return (FIRST_COLUMN_ORDER, FIRST_COLUMN_ORDER.len());
        }
        let prev = self.lane[col - 1];
        let mut len = 0;
        for lane in [prev, prev.wrapping_sub(1), prev + 1] {
            if (1..=LANES).contains(&lane) {
                out[len] = lane;
                len += 1;
            }
        }
        (out, len)
    }

    pub(in crate::quester::handlers) fn next(&self) -> Next {
        let col = self.confirmed_columns();
        if col == COLUMNS {
            return Next::Known;
        }
        let (lanes, len) = self.candidates(col);
        lanes[..len]
            .iter()
            .copied()
            .find(|lane| self.ruled_out[col] & (1 << (lane - 1)) == 0)
            .map_or(Next::Inconsistent, |lane| {
                Next::Probe(Probe {
                    col: col as u8,
                    lane,
                })
            })
    }

    pub(in crate::quester::handlers) fn confirm(&mut self, probe: Probe) {
        self.lane[usize::from(probe.col)] = probe.lane;
    }

    pub(in crate::quester::handlers) fn rule_out(&mut self, probe: Probe) {
        self.ruled_out[usize::from(probe.col)] |= 1 << (probe.lane - 1);
    }

    pub(in crate::quester::handlers) fn count_trap(&mut self) {
        self.traps = self.traps.saturating_add(1);
    }

    /// Forget the route, keep the trap count so the bound still holds.
    pub(in crate::quester::handlers) fn clear_route(&mut self) {
        self.lane = [0; COLUMNS];
        self.ruled_out = [0; COLUMNS];
    }

    /// A tile the confirmed lanes prove safe: outside the timer's area, or
    /// inside a confirmed column's block on that column's lane
    /// (`upass_grid.rs2:63-81`: the trap needs every column's block to miss).
    pub(in crate::quester::handlers) fn proves_safe(&self, x: i32, z: i32) -> bool {
        if !(WIN_X.0..=WIN_X.1).contains(&x) || !(WIN_Z.0..=WIN_Z.1).contains(&z) {
            return false;
        }
        if x < AREA_X.0 || x > AREA_X.1 {
            return true;
        }
        let lane = lane_of(z);
        (0..COLUMNS)
            .any(|col| self.lane[col] == lane && (BLOCK_X[col].0..=BLOCK_X[col].1).contains(&x))
    }
}

/// The lanes ruled out by the first `count` candidates of a column, as bits.
fn ruled_out_before(allowed: &[u8], count: usize) -> u8 {
    allowed[..count]
        .iter()
        .fold(0u8, |bits, lane| bits | 1 << (lane - 1))
}

/// The lane of row `z` (1 to 5); 0 outside the five lanes.
pub(super) fn lane_of(z: i32) -> u8 {
    if !(WIN_Z.0..=WIN_Z.1).contains(&z) {
        return 0;
    }
    ((z - GRID_Z) / LANE_HEIGHT + 1) as u8
}

/// The first row of a lane.
pub(super) fn lane_z(lane: u8) -> i32 {
    GRID_Z + (i32::from(lane) - 1) * LANE_HEIGHT
}

pub(in crate::quester::handlers) type Pt = (i16, i16);

pub(super) fn pt(x: i32, z: i32) -> Pt {
    (x as i16, z as i16)
}

/// Straight segments, each end a tile to walk to exactly. A straight segment
/// between two tiles has one shortest path, so the walker cannot cut a corner
/// through a tile the route did not prove.
pub(in crate::quester::handlers) const MAX_CORNERS: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::quester::handlers) struct Route {
    len: u8,
    pts: [Pt; MAX_CORNERS],
}

impl Route {
    pub(in crate::quester::handlers) fn empty() -> Self {
        Self {
            len: 0,
            pts: [(0, 0); MAX_CORNERS],
        }
    }

    pub(in crate::quester::handlers) fn push(&mut self, point: Pt) -> bool {
        if usize::from(self.len) == MAX_CORNERS {
            return false;
        }
        self.pts[usize::from(self.len)] = point;
        self.len += 1;
        true
    }

    pub(in crate::quester::handlers) fn corners(&self) -> &[Pt] {
        &self.pts[..usize::from(self.len)]
    }
}

pub(super) fn cell(x: i32, z: i32) -> usize {
    (z - WIN_Z.0) as usize * WIDTH + (x - WIN_X.0) as usize
}

/// The shortest 4-neighbour route from `from` to `to` over tiles `memory`
/// proves safe (`from` itself may be unproven), as straight segments. `None`
/// when `to` is not proven, or no proven route reaches it.
pub(super) fn safe_route(memory: &GridMemory, from: (i32, i32), to: (i32, i32)) -> Option<Route> {
    if !inside(from) || !inside(to) || !memory.proves_safe(to.0, to.1) {
        return None;
    }
    if from == to {
        return Some(Route::empty());
    }
    let start = cell(from.0, from.1);
    let goal = cell(to.0, to.1);
    let mut parent = [u8::MAX; CELLS];
    if !reaches(memory, start, goal, &mut parent) {
        return None;
    }
    segments(from, start, goal, &parent)
}

/// Whether a point lies in the grid window.
fn inside(point: (i32, i32)) -> bool {
    (WIN_X.0..=WIN_X.1).contains(&point.0) && (WIN_Z.0..=WIN_Z.1).contains(&point.1)
}

/// Breadth-first search over the proven tiles from `start`, recording in
/// `parent` how each reached tile was entered. `false` when `goal` is not reached.
fn reaches(memory: &GridMemory, start: usize, goal: usize, parent: &mut [u8; CELLS]) -> bool {
    let mut seen = [false; CELLS];
    let mut queue = [0u8; CELLS];
    let (mut head, mut tail) = (0, 0);
    seen[start] = true;
    queue[tail] = start as u8;
    tail += 1;
    while head < tail {
        let at = usize::from(queue[head]);
        head += 1;
        if at == goal {
            break;
        }
        let (x, z) = (WIN_X.0 + (at % WIDTH) as i32, WIN_Z.0 + (at / WIDTH) as i32);
        for next in [(x - 1, z), (x + 1, z), (x, z + 1), (x, z - 1)] {
            if !inside(next) || !memory.proves_safe(next.0, next.1) {
                continue;
            }
            let id = cell(next.0, next.1);
            if seen[id] {
                continue;
            }
            seen[id] = true;
            parent[id] = at as u8;
            queue[tail] = id as u8;
            tail += 1;
        }
    }
    seen[goal]
}

/// The straight segments of the parent chain from `start` to `goal`, walked
/// from `from`. `None` when the chain bends more often than a route holds.
fn segments(from: (i32, i32), start: usize, goal: usize, parent: &[u8; CELLS]) -> Option<Route> {
    let mut reversed = [0u8; CELLS];
    let mut count = 0;
    let mut at = goal;
    while at != start {
        reversed[count] = at as u8;
        count += 1;
        at = usize::from(parent[at]);
    }
    let mut route = Route::empty();
    let mut previous = from;
    let mut direction = (0, 0);
    for index in (0..count).rev() {
        let id = usize::from(reversed[index]);
        let tile = (WIN_X.0 + (id % WIDTH) as i32, WIN_Z.0 + (id / WIDTH) as i32);
        let step = (tile.0 - previous.0, tile.1 - previous.1);
        if direction != (0, 0) && step != direction && !route.push(pt(previous.0, previous.1)) {
            return None;
        }
        direction = step;
        previous = tile;
    }
    route.push(pt(previous.0, previous.1)).then_some(route)
}

/// Where a probe starts its unproven part: east of the area for column 1, else
/// the tile both neighbouring blocks cover on the previous column's lane.
pub(super) fn launch_tile(memory: &GridMemory, probe: Probe) -> (i32, i32) {
    let col = usize::from(probe.col);
    if col == 0 {
        (LAUNCH_X[0], lane_z(probe.lane))
    } else {
        (LAUNCH_X[col], lane_z(memory.lane[col - 1]))
    }
}

/// The unproven tiles of a probe, in walking order: a side step to the probed
/// lane when it differs from the previous column's lane, then the probe tile.
pub(super) fn explore_tiles(memory: &GridMemory, probe: Probe) -> ([Pt; 2], usize) {
    let col = usize::from(probe.col);
    let z = lane_z(probe.lane);
    let side_step = col > 0 && memory.lane[col - 1] != probe.lane;
    if side_step {
        ([pt(LAUNCH_X[col], z), pt(PROBE_X[col], z)], 2)
    } else {
        ([pt(PROBE_X[col], z), (0, 0)], 1)
    }
}

/// Whether the next trap cannot kill: the fall deals 15 (`upass_grid.rs2:99`).
pub(super) fn survives_trap(hitpoints: i32) -> bool {
    hitpoints > TRAP_DAMAGE
}

pub(super) fn in_pit(tile: WorldTile) -> bool {
    tile.level == PIT.level
        && (PIT.x..=PIT.x + 1).contains(&tile.x)
        && (PIT.z..=PIT.z + 1).contains(&tile.z)
}

pub(super) fn in_window(tile: WorldTile) -> bool {
    tile.level == 0
        && (WIN_X.0..=WIN_X.1).contains(&tile.x)
        && (WIN_Z.0..=WIN_Z.1).contains(&tile.z)
}

pub(super) fn tile(point: Pt) -> WorldTile {
    WorldTile {
        x: i32::from(point.0),
        z: i32::from(point.1),
        level: 0,
    }
}

