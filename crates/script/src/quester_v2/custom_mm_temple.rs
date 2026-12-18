//! Ape Atoll Temple trapdoor handler (`custom: "mm_temple_trapdoor"`).
//!
//! Three `mm_religious_trapdoor_guard` (`id = 1460`, `size = 2`, `blockwalk = all`)
//! stand around `mm_temple_trapdoor` (`4879` -> `4880` at `[2807, 2785, 0]`,
//! `forceapproach = west`). Static client walk paths ignore dynamic NPC blocking,
//! so this handler plans live cardinal steps around the guards' current `2x2`
//! footprints, lures a guard west when both lanes onto `x = 2806` are plugged,
//! and opens / climbs down the trapdoor once on `[2806, 2785, 0]`.

use super::emit::PendingEmit;
use super::exec::{idle, StepPoll};
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick};
use api::snapshot::SnapshotView;
use api::WorldTile;
use std::collections::VecDeque;

/// Only `mm_religious_trapdoor_guard` (`id = 1460`, `quest_mm.npc:1148`) has
/// `blockwalk=all`; `mm_religious_guard` (`id = 1459`) does not block player movement.
const TRAPDOOR_GUARD_ID: usize = 1460;
const TRAPDOOR_CLOSED_ID: i32 = 4879;
const TRAPDOOR_OPEN_ID: i32 = 4880;
const BASEMENT_VINE_ID: i32 = 4881;
const TRAPDOOR_TILE: WorldTile = tile(2807, 2785);
const BASEMENT_VINE_TILE: WorldTile = tile(2808, 9201);
const APPROACH_TILE: WorldTile = tile(2806, 2785);
const LADDER_TILE: WorldTile = tile(2805, 2785);
const ENTRY_TILE: WorldTile = tile(2802, 2783);
const LURE_TILES: [WorldTile; 4] = [
    tile(2803, 2781),
    tile(2803, 2789),
    tile(2802, 2780),
    tile(2802, 2790),
];
/// `(2800, 2782)` sits south of the central temple water pool (`x=2798..2799, z=2784..2788`)
/// and west of all three `1460` trapdoor guards, so `Walk to (2783, 2787, 0)` never clips the pool.
const EXIT_TILES: [WorldTile; 1] = [tile(2800, 2782)];
const EXIT_LURE_TILES: [WorldTile; 5] = [
    tile(2806, 2782),
    tile(2806, 2788),
    tile(2804, 2782),
    tile(2804, 2788),
    APPROACH_TILE,
];

const GRID_MIN_X: i32 = 2800;
const GRID_MAX_X: i32 = 2807;
/// `m43_43.jm2`: `x=2800..=2803` is open floor across `z=2779..=2791` (13 tiles tall,
/// wider than all three 2x2 guards combined), while `x=2804..=2807` narrows to
/// `z=2782..=2788` between the two 4x4 firepits `4767` at `(2804,2778)` and `(2804,2789)`.
const GRID_MIN_Z: i32 = 2779;
const GRID_MAX_Z: i32 = 2791;
const GRID_W: usize = (GRID_MAX_X - GRID_MIN_X + 1) as usize;
const GRID_H: usize = (GRID_MAX_Z - GRID_MIN_Z + 1) as usize;

const BASEMENT_MIN_Z: i32 = 9170;
const TRAPDOOR_RESEND_TICKS: u64 = 3;
const WALK_RESEND_TICKS: u64 = 2;
const LURE_SWITCH_TICKS: u64 = 10;
const TIMEOUT_TICKS: u64 = 400;

/// `mm_monkeys_aunt` (`npc.pack` id 1454, `quest_mm.npc:955`).
/// Garden zone in `mm_monkeys_aunt.rs2:15` is `x=2740..=2746, z=2792..=2798`.
/// Waiting until she is south of the garden (`z <= 2789`, `patrol3..5`) or west
/// inside her house (`x <= 2736`, `patrol6..7`) gives 25-60 uninterrupted ticks
/// in the garden with zero jail knockouts.
const MONKEY_AUNT_ID: usize = 1454;
const AUNT_WAIT_TIMEOUT_TICKS: u64 = 260;

const fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

#[derive(Default)]
pub struct MmTempleTrapdoorExec {
    emit: PendingEmit,
    started: Option<u64>,
    last_trapdoor_tick: Option<u64>,
    last_walk: Option<(WorldTile, u64)>,
    blocked_since: Option<u64>,
    lure_index: usize,
}

impl MmTempleTrapdoorExec {
    pub fn poll(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return Ok(idle());
        }
        let now = tick.cx.evidence().tick;
        let started = *self.started.get_or_insert(now);
        if now.saturating_sub(started) > TIMEOUT_TICKS {
            return Err(ActionError::Blocked(
                "mm_temple_trapdoor did not reach the basement".into(),
            ));
        }
        let req = {
            let snapshot = tick.cx.snapshot();
            let Some(here) = snapshot.here().map(|h| h.value) else {
                return Ok(idle());
            };
            if here.level == 0 && here.z >= BASEMENT_MIN_Z {
                return Ok(StepPoll::Done);
            }
            if here == APPROACH_TILE {
                self.blocked_since = None;
                self.interact_trapdoor(&snapshot, now)
            } else {
                self.step_around_guards(&snapshot, here, now)
            }
        };
        if let Some(req) = req {
            self.emit.send(tick.actions, &mut tick.cx, req);
        }
        Ok(idle())
    }

    fn interact_trapdoor(&mut self, snapshot: &SnapshotView<'_>, now: u64) -> Option<InteractReq> {
        if self
            .last_trapdoor_tick
            .is_some_and(|t| now.saturating_sub(t) < TRAPDOOR_RESEND_TICKS)
        {
            return None;
        }
        self.last_trapdoor_tick = Some(now);
        let open = trapdoor_is_open(snapshot);
        Some(InteractReq::Loc {
            x: TRAPDOOR_TILE.x,
            z: TRAPDOOR_TILE.z,
            level: TRAPDOOR_TILE.level,
            action: if open { "Climb-down" } else { "Open" }.to_owned(),
            id: Some(if open {
                TRAPDOOR_OPEN_ID
            } else {
                TRAPDOOR_CLOSED_ID
            }),
        })
    }

    fn step_around_guards(
        &mut self,
        snapshot: &SnapshotView<'_>,
        here: WorldTile,
        now: u64,
    ) -> Option<InteractReq> {
        if !in_grid(here) {
            return self.emit_walk(here, ENTRY_TILE, now);
        }
        let guards = guard_sw_tiles(snapshot);
        if let Some(step) = next_live_step(here, APPROACH_TILE, &guards, true) {
            if here.x >= 2805 {
                self.blocked_since = None;
            }
            return self.emit_walk(here, step, now);
        }
        let since = *self.blocked_since.get_or_insert(now);
        if now.saturating_sub(since) >= LURE_SWITCH_TICKS {
            self.lure_index = (self.lure_index + 1) % LURE_TILES.len();
            self.blocked_since = Some(now);
        }
        let lure = LURE_TILES[self.lure_index];
        if here == lure {
            return None;
        }
        if let Some(target) = next_live_step(here, lure, &guards, true) {
            return self.emit_walk(here, target, now);
        }
        for offset in 1..LURE_TILES.len() {
            let idx = (self.lure_index + offset) % LURE_TILES.len();
            if let Some(target) = next_live_step(here, LURE_TILES[idx], &guards, true) {
                self.lure_index = idx;
                self.blocked_since = Some(now);
                return self.emit_walk(here, target, now);
            }
        }
        let target = open_cardinal_neighbor(here, &guards, true)?;
        self.emit_walk(here, target, now)
    }

    fn emit_walk(&mut self, here: WorldTile, target: WorldTile, now: u64) -> Option<InteractReq> {
        emit_throttled_walk(&mut self.last_walk, here, target, now)
    }
}

fn trapdoor_is_open(snapshot: &SnapshotView<'_>) -> bool {
    snapshot.locs().is_some_and(|locs| {
        locs.value
            .iter()
            .any(|loc| loc.id == TRAPDOOR_OPEN_ID && loc.tile == TRAPDOOR_TILE)
    })
}

fn guard_sw_tiles(snapshot: &SnapshotView<'_>) -> Vec<WorldTile> {
    let Some(npcs) = snapshot.npcs() else {
        return Vec::new();
    };
    npcs.value
        .iter()
        .filter(|npc| npc.r#type == Some(TRAPDOOR_GUARD_ID))
        .map(|npc| npc.network)
        .collect()
}

fn in_grid(t: WorldTile) -> bool {
    t.level == 0
        && (GRID_MIN_X..=GRID_MAX_X).contains(&t.x)
        && (GRID_MIN_Z..=GRID_MAX_Z).contains(&t.z)
}

fn tile_idx(t: WorldTile) -> usize {
    ((t.z - GRID_MIN_Z) as usize) * GRID_W + ((t.x - GRID_MIN_X) as usize)
}

fn is_firepit(t: WorldTile) -> bool {
    t.x >= 2804 && (t.z <= 2781 || t.z >= 2789)
}

fn is_firepit_pocket(t: WorldTile) -> bool {
    t.x >= 2804 && (t.z == 2782 || t.z == 2788)
}

fn is_blocked(t: WorldTile, guards: &[WorldTile], avoid_pockets: bool) -> bool {
    if !in_grid(t)
        || is_firepit(t)
        || t == LADDER_TILE
        || t == tile(2804, 2785)
        || t == TRAPDOOR_TILE
        || (avoid_pockets && (is_firepit_pocket(t) || t.x == 2807))
    {
        return true;
    }
    guards.iter().any(|g| {
        g.level == t.level && (g.x..=g.x + 1).contains(&t.x) && (g.z..=g.z + 1).contains(&t.z)
    })
}

/// Shortest cardinal BFS step on the temple grid around live 2x2 guards,
/// extending to a 2-tile straight segment when collinear so running covers
/// 2 tiles/tick without cutting corners into an adjacent guard.
fn next_live_step(
    start: WorldTile,
    goal: WorldTile,
    guards: &[WorldTile],
    avoid_pockets: bool,
) -> Option<WorldTile> {
    if start == goal || !in_grid(start) || !in_grid(goal) || is_blocked(goal, guards, avoid_pockets)
    {
        return None;
    }
    let mut parent = [None::<WorldTile>; GRID_W * GRID_H];
    let mut visited = [false; GRID_W * GRID_H];
    let mut queue = VecDeque::new();
    visited[tile_idx(start)] = true;
    queue.push_back(start);

    while let Some(cur) = queue.pop_front() {
        if cur == goal {
            return pick_stride_step(start, goal, &parent);
        }
        for (dx, dz) in [(0, 1), (0, -1), (1, 0), (-1, 0)] {
            let next = tile(cur.x + dx, cur.z + dz);
            if !in_grid(next) || is_blocked(next, guards, avoid_pockets) {
                continue;
            }
            let idx = tile_idx(next);
            if !visited[idx] {
                visited[idx] = true;
                parent[idx] = Some(cur);
                queue.push_back(next);
            }
        }
    }
    None
}

fn pick_stride_step(
    start: WorldTile,
    goal: WorldTile,
    parent: &[Option<WorldTile>; GRID_W * GRID_H],
) -> Option<WorldTile> {
    let mut path = Vec::new();
    let mut cur = goal;
    while cur != start {
        path.push(cur);
        cur = parent[tile_idx(cur)]?;
    }
    path.reverse();
    let first = *path.first()?;
    let dx = first.x - start.x;
    let dz = first.z - start.z;
    let mut best = first;
    for &step in path.iter().skip(1) {
        if step.x - best.x == dx && step.z - best.z == dz {
            best = step;
        } else {
            break;
        }
    }
    Some(best)
}

fn open_cardinal_neighbor(
    here: WorldTile,
    guards: &[WorldTile],
    avoid_pockets: bool,
) -> Option<WorldTile> {
    [(-1, 0), (0, 1), (0, -1), (1, 0)]
        .into_iter()
        .map(|(dx, dz)| tile(here.x + dx, here.z + dz))
        .find(|&t| !is_blocked(t, guards, avoid_pockets))
}

const fn walk_to(t: WorldTile) -> InteractReq {
    InteractReq::WalkTo {
        x: t.x,
        z: t.z,
        level: t.level,
    }
}

#[derive(Default)]
pub struct MmTempleExitExec {
    emit: PendingEmit,
    started: Option<u64>,
    last_walk: Option<(WorldTile, u64)>,
    last_loc_tick: Option<u64>,
    blocked_since: Option<u64>,
    lure_index: usize,
}

impl MmTempleExitExec {
    pub fn poll(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return Ok(idle());
        }
        let now = tick.cx.evidence().tick;
        let started = *self.started.get_or_insert(now);
        if now.saturating_sub(started) > TIMEOUT_TICKS {
            return Err(ActionError::Blocked(
                "mm_temple_exit did not clear the Ape Atoll Temple guards".into(),
            ));
        }
        let req = {
            let snapshot = tick.cx.snapshot();
            let Some(here) = snapshot.here().map(|h| h.value) else {
                return Ok(idle());
            };
            if here.level == 0 && here.z >= BASEMENT_MIN_Z {
                self.climb_basement_vine(now)
            } else if here.level == 0 && (here == EXIT_TILES[0] || here.x < GRID_MIN_X) {
                return Ok(StepPoll::Done);
            } else {
                self.step_out(&snapshot, here, now)
            }
        };
        if let Some(req) = req {
            self.emit.send(tick.actions, &mut tick.cx, req);
        }
        Ok(idle())
    }

    fn climb_basement_vine(&mut self, now: u64) -> Option<InteractReq> {
        if self
            .last_loc_tick
            .is_some_and(|t| now.saturating_sub(t) < TRAPDOOR_RESEND_TICKS)
        {
            return None;
        }
        self.last_loc_tick = Some(now);
        Some(InteractReq::Loc {
            x: BASEMENT_VINE_TILE.x,
            z: BASEMENT_VINE_TILE.z,
            level: BASEMENT_VINE_TILE.level,
            action: "Climb".to_owned(),
            id: Some(BASEMENT_VINE_ID),
        })
    }

    fn reroll_via_trapdoor(
        &mut self,
        snapshot: &SnapshotView<'_>,
        now: u64,
    ) -> Option<InteractReq> {
        if self
            .last_loc_tick
            .is_some_and(|t| now.saturating_sub(t) < TRAPDOOR_RESEND_TICKS)
        {
            return None;
        }
        self.last_loc_tick = Some(now);
        let open = trapdoor_is_open(snapshot);
        Some(InteractReq::Loc {
            x: TRAPDOOR_TILE.x,
            z: TRAPDOOR_TILE.z,
            level: TRAPDOOR_TILE.level,
            action: if open { "Climb-down" } else { "Open" }.to_owned(),
            id: Some(if open {
                TRAPDOOR_OPEN_ID
            } else {
                TRAPDOOR_CLOSED_ID
            }),
        })
    }

    fn step_out(
        &mut self,
        snapshot: &SnapshotView<'_>,
        here: WorldTile,
        now: u64,
    ) -> Option<InteractReq> {
        if !in_grid(here) {
            let target = tile(
                here.x.clamp(GRID_MIN_X, GRID_MAX_X),
                here.z.clamp(GRID_MIN_Z, GRID_MAX_Z),
            );
            return emit_throttled_walk(&mut self.last_walk, here, target, now);
        }
        let guards = guard_sw_tiles(snapshot);
        if let Some(step) = EXIT_TILES
            .iter()
            .find_map(|&goal| next_live_step(here, goal, &guards, false))
        {
            self.blocked_since = None;
            return emit_throttled_walk(&mut self.last_walk, here, step, now);
        }
        let since = *self.blocked_since.get_or_insert(now);
        if here == APPROACH_TILE
            && (open_cardinal_neighbor(here, &guards, false).is_none()
                || now.saturating_sub(since) >= LURE_SWITCH_TICKS)
        {
            self.blocked_since = None;
            return self.reroll_via_trapdoor(snapshot, now);
        }
        if now.saturating_sub(since) >= LURE_SWITCH_TICKS {
            self.lure_index = (self.lure_index + 1) % EXIT_LURE_TILES.len();
            self.blocked_since = Some(now);
        }
        let lure = EXIT_LURE_TILES[self.lure_index];
        if here == lure {
            return None;
        }
        if let Some(step) = next_live_step(here, lure, &guards, false) {
            return emit_throttled_walk(&mut self.last_walk, here, step, now);
        }
        for offset in 1..EXIT_LURE_TILES.len() {
            let idx = (self.lure_index + offset) % EXIT_LURE_TILES.len();
            if let Some(step) = next_live_step(here, EXIT_LURE_TILES[idx], &guards, false) {
                self.lure_index = idx;
                self.blocked_since = Some(now);
                return emit_throttled_walk(&mut self.last_walk, here, step, now);
            }
        }
        let step = open_cardinal_neighbor(here, &guards, false)?;
        emit_throttled_walk(&mut self.last_walk, here, step, now)
    }
}

fn emit_throttled_walk(
    last_walk: &mut Option<(WorldTile, u64)>,
    here: WorldTile,
    target: WorldTile,
    now: u64,
) -> Option<InteractReq> {
    if here == target {
        return None;
    }
    if last_walk.is_some_and(|(t, at)| t == target && now.saturating_sub(at) < WALK_RESEND_TICKS) {
        return None;
    }
    *last_walk = Some((target, now));
    Some(walk_to(target))
}

#[derive(Default)]
pub struct MmWaitAuntExec {
    started: Option<u64>,
}

impl MmWaitAuntExec {
    pub fn poll(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        let now = tick.cx.evidence().tick;
        let started = *self.started.get_or_insert(now);
        if now.saturating_sub(started) > AUNT_WAIT_TIMEOUT_TICKS {
            return Err(ActionError::Blocked(
                "mm_wait_aunt timed out waiting for Monkey's Aunt to leave the garden".into(),
            ));
        }
        let snapshot = tick.cx.snapshot();
        if aunt_clear_of_garden(&snapshot) {
            return Ok(StepPoll::Done);
        }
        Ok(idle())
    }
}

fn aunt_clear_of_garden(snapshot: &SnapshotView<'_>) -> bool {
    let Some(npcs) = snapshot.npcs() else {
        return false;
    };
    let Some(aunt) = npcs
        .value
        .iter()
        .find(|npc| npc.r#type == Some(MONKEY_AUNT_ID))
    else {
        return true;
    };
    aunt_tile_safe(aunt.network)
}

const fn aunt_tile_safe(t: WorldTile) -> bool {
    t.z <= 2789 || t.x <= 2736
}

#[cfg(test)]
#[path = "custom_mm_temple_tests.rs"]
mod tests;
