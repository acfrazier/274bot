//! Frozen `Traversal.walkResilient` as a step machine, and the one native
//! walk both this family and `walk-hops` issue.
//!
//! Frozen (`Traversal.ts` 102–209, `walkLadder.ts` 47–86):
//! - `await Sustain.run()` at the start of each loop (`Traversal.ts:130`).
//! - `EventSignal.pending()` for an owned random (`ours`) returns false
//!   (`Traversal.ts:131–134`, `walkLadder.ts:48–52`). Guardian `hold` does
//!   not abort: `machine::on_hold` freezes the row and the walk pauses.
//! - `timeoutMs` is each baked `walkTo` bound, default 90_000 (`Traversal.ts:107`).
//! - `attempts` is `maxPasses` (`Traversal.ts:108`); the bound applies only
//!   when set (`Traversal.ts:149`).
//! - A closer Chebyshev rebakes and resets no-progress (`walkLadder.ts:55–59`).
//! - Frozen WalkExecutor returns true at `'closest'` (`WalkExecutor.ts:316-321`)
//!   even when `isArrived` is false. The resilient layer does not promote that
//!   low-level settlement to arrival; it continues `walkLadder`.
//! - No-progress after baked goes to the same-scene `DirectNavigator` step
//!   (`Traversal.ts:176–178`, `walkLadder.ts:73–77`). Its scene click clamps
//!   to 48 tiles, accepts the client's nearest reachable stand, and is
//!   reconsidered every two ticks / reissued after 2400 ms or a stall
//!   (`DirectNavigator.ts:15–25,28–51`; `ClientAdapter.ts:1739–1745`).
//! - No-progress after scene is the frozen unstick (`Traversal.ts:179–189`,
//!   `walkLadder.ts:79–86`): `tryNearbyDoor` then one `pickUnstickStep`.
//!   The posted loc page supplies candidates (`isOpenableBarrier`: name
//!   `/(door|gate)/i` and an `^Open` op, Chebyshev 3), excluding the frozen
//!   Desert Mining Camp scripted-door ids. Frozen path-scoped hints
//!   (`doorCrossing.ts:241–256, 264–321`) only keep hop/corridor doors when
//!   a `PathDoorHint` with tiles is supplied; off-path house doors are
//!   skipped. `walkResilient` calls `tryNearbyDoor(log)` with no path
//!   (`Traversal.ts:179`), so that filter does not apply here.
//!   Operator refinement (2026-09-25): only path-relevant doors — among
//!   those candidates, open the one whose cleared footprint makes `dest`
//!   reachable under the walk arrival rule (else strictly reduces the
//!   best reachable Chebyshev), tie-break shortest route then nearest.
//!   An irrelevant door is not opened, but the frozen one-tile unstick
//!   step still runs before the pass is counted. Unlike frozen, the native
//!   wait does not dismiss a quest-lock mesbox, and a locked door remains
//!   shut for the full 5-second bound.
//! - `UNREACHABLE_PASSES` (3) then verify (`walkLadder.ts:33, 83–84`):
//!   frozen `WalkExecutor.probeDest` (`WalkExecutor.ts:799–816`) is one
//!   host `inspect-route` from here to `dest` with the default policy (no
//!   teleports: the frozen global `navTeleports` default, no bank leg) and
//!   the frozen 30 s path-request bound (`WalkExecutor.ts:95`).
//!   `judgeProbe` (`walkLadder.ts:111–119`): no route is dead; a route whose
//!   terminal repeats the previous probe's is dead; otherwise fresh, which
//!   resets the passes and backs off `backoffTicks(1)` (`walkLadder.ts:
//!   66–70`). The host router settles on `dest` itself, so a routed
//!   probe's terminal is `dest`. Dead is `unreachable` (`Traversal.ts:
//!   201–204`), which [`Resilient::unreachable`] reports to callers that
//!   branch on it (`Reach.ts:61–68`).
//! - Backoff 2–16 ticks (`walkLadder.ts:30–31, 39–40`).
//! - The baked leg is frozen `Traversal.walkTo` (`Traversal.ts:160–170`),
//!   whose failed walk runs `recoverBoatFare` (`Traversal.ts:80–95`) before
//!   its one re-walk: [`crate::compat::boat_fare::Recover`] after a baked pass that
//!   did not arrive, then the ladder goes on as frozen does.
//! - Options (`Traversal.ts:19–35, 102–112, 160–170`): `sceneRadius`
//!   (default `radius + 1`) bounds the scene step; the teleport choice is
//!   frozen `resolveWalkUseTeleports` (`WalkExecutor.ts:165–177`: an
//!   explicit false wins, then an explicit true; the host has no global
//!   `navTeleports` toggle, whose frozen default is off), and
//!   `policy.distanceBeforeTeleport` admits teleports only when the planar
//!   Chebyshev span from here to `dest` reaches it (`policy.ts:61–67,
//!   72–74`; the span is fixed per search, so it gates the whole baked
//!   walk). `avoidZones` rectangles ride the walk request and the verify
//!   probe, and every host search of the walk keeps out of them; a catalog
//!   zone id (not a host table) is refused loud, not dropped. `bankItemCounts` is only the bank-plan input; the
//!   host bank fetch reads the bank itself (FENCE 2026-09-18).
//!   `maxBudget` remains part of the caller contract, but compat does not run
//!   the upstream `PathFinder`. Verify probes leave `max_expansions` unset so
//!   the Rust router uses its own `NODE_BUDGET`.

//! - Frozen `WalkExecutor.lastOutcome === 'blocked'` returns true
//!   (`Traversal.ts:171–174`): the host follow ends `EndBlocked` next to a
//!   route end the live scene refuses and publishes a settled, blocked
//!   outcome, which ends the ladder true. Any other settle is re-checked
//!   with `isArrived`.

use crate::machine::{Begin, Call, Cx, Family, Reply, Step};
use crate::scene::observed::{self, SceneRow};
use crate::scene::walk_wait;
use api::line_of_sight::CollisionQuery;
use api::query::SceneQuery;
use api::snapshot::{SceneView, WorldTile};
use script::interact::{InspectAvoidWire, InteractReq};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WalkExecutorOutcome {
    Arrived,
    Closest,
    Blocked,
    Budget,
    Interrupted,
    Failed,
    Unreachable,
}

impl WalkExecutorOutcome {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Arrived => "arrived",
            Self::Closest => "closest",
            Self::Blocked => "blocked",
            Self::Budget => "budget",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
            Self::Unreachable => "unreachable",
        }
    }
}

thread_local! {
    static LAST_OUTCOME: std::cell::Cell<Option<WalkExecutorOutcome>> =
        const { std::cell::Cell::new(None) };
}

pub(crate) fn last_outcome() -> Option<&'static str> {
    LAST_OUTCOME.with(|outcome| outcome.get().map(WalkExecutorOutcome::as_str))
}

pub(crate) fn set_last_outcome(outcome: Option<WalkExecutorOutcome>) {
    LAST_OUTCOME.with(|last| last.set(outcome));
}

pub(crate) fn reset_executor_status() {
    set_last_outcome(None);
}

pub(crate) fn outcome_for_walk(
    result: bool,
    blocked: bool,
    no_path: bool,
    dest: WorldTile,
    radius: i32,
) -> WalkExecutorOutcome {
    if blocked {
        WalkExecutorOutcome::Blocked
    } else if !result {
        if no_path {
            WalkExecutorOutcome::Unreachable
        } else {
            WalkExecutorOutcome::Failed
        }
    } else if crate::materialize::reach_query::arrived(dest, radius) {
        WalkExecutorOutcome::Arrived
    } else {
        WalkExecutorOutcome::Closest
    }
}

/// Frozen `opts.timeoutMs ?? 90000` (`Traversal.ts:107`).
pub(crate) const BAKED_TIMEOUT_MS: u64 = 90_000;
/// Frozen `SCENE_TIMEOUT_MS` (`Traversal.ts:37,176–178`).
const SCENE_TIMEOUT_MS: u64 = 6_000;
/// Frozen direct-scene re-click interval (`DirectNavigator.ts:43–47`).
const SCENE_RECLICK_MS: u64 = 2_400;
const SCENE_CHECK_TICKS: u8 = 2;
const SCENE_CLAMP_TILES: i32 = 48;
/// Frozen `walkWithHops` / hop approach `attempts: 3`.
pub(crate) const HOP_ATTEMPTS: u32 = 3;
/// Frozen `UNREACHABLE_PASSES` (`walkLadder.ts:33`).
const UNREACHABLE_PASSES: u32 = 3;
/// Frozen `PATH_REQUEST_TIMEOUT_MS` (`WalkExecutor.ts:95`), the bound of
/// the verify probe's path request.
const PROBE_TIMEOUT_MS: u64 = 30_000;
const BACKOFF_MIN: u32 = 2;
const BACKOFF_MAX: u32 = 16;
/// Frozen `tryNearbyDoor` wait (`doorCrossing.ts:369–380`).
const UNSTICK_DOOR_MS: u64 = 5_000;
/// Frozen `pickUnstickStep` DirectNavigator bound (`Traversal.ts:186`).
const UNSTICK_STEP_MS: u64 = 3_000;
/// Frozen `Locs.query().within(3)` (`doorCrossing.ts:316–322`).
const UNSTICK_RADIUS: i32 = 3;
/// Frozen `DESERT_MINING_CAMP_SCRIPTED_DOOR_IDS`
/// (`doorCrossing.ts:330–333`, `desertMiningCampDoors.ts:1–3`).
const DESERT_MINING_CAMP_SCRIPTED_DOOR_IDS: [i32; 8] =
    [2673, 2674, 2675, 2676, 2687, 2688, 2690, 2691];
/// Frozen `DIRS` (`walkLadder.ts:90–93`): N, NE, E, SE, S, SW, W, NW.
const UNSTICK_DIRS: [(i32, i32); 8] = [
    (0, 1),
    (1, 1),
    (1, 0),
    (1, -1),
    (0, -1),
    (-1, -1),
    (-1, 0),
    (-1, 1),
];
/// Frozen `walkOpening` segment cap (`walkOpening.ts:104`).
const OPENING_SEGMENTS: u32 = 8;
/// Frozen `ESCAPE_RADIUS` (`walkOpening.ts:15`).
const ESCAPE_RADIUS: i32 = 14;
/// Frozen `OPEN_WAIT_MS` (`walkOpening.ts:18`).
const OPEN_WAIT_MS: u64 = 4_000;
/// Frozen approach `walkTo` bound (`walkOpening.ts:136`).
const OPENING_DOOR_WALK_MS: u64 = 45_000;

#[cfg(test)]
thread_local! {
    static SCENE_TEST_CLOCK: std::cell::Cell<Option<(Instant, Instant)>> =
        const { std::cell::Cell::new(None) };
}

fn scene_now(cx: &mut Cx<'_>) -> Instant {
    #[cfg(test)]
    if let Some((_, now)) = SCENE_TEST_CLOCK.with(std::cell::Cell::get) {
        return now;
    }
    cx.clock().now()
}

#[cfg(test)]
fn reset_scene_time() {
    let now = Instant::now();
    SCENE_TEST_CLOCK.with(|clock| clock.set(Some((now, now))));
}

#[derive(Clone, Copy, Debug, Deserialize)]
struct Tile {
    x: i32,
    z: i32,
    #[serde(default)]
    level: i32,
}

impl Tile {
    fn world(self) -> WorldTile {
        WorldTile {
            x: self.x,
            z: self.z,
            level: self.level,
        }
    }
}

/// Frozen `WalkOptions.policy` fields the host walk reads (`types.ts:154`).
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WalkPolicy {
    #[serde(default)]
    use_teleports: Option<bool>,
    #[serde(default)]
    distance_before_teleport: Option<i32>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WalkResilientOpts {
    #[serde(default)]
    radius: i32,
    #[serde(default)]
    attempts: Option<u32>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    /// Retained for the caller API; compat does not apply PathFinder's budget
    /// to Rust routing.
    #[expect(
        dead_code,
        reason = "the accepted caller budget is not applied under F1"
    )]
    #[serde(default)]
    max_budget: Option<u64>,
    #[serde(default)]
    scene_radius: Option<i32>,
    #[serde(default)]
    use_teleport_catalog: Option<bool>,
    #[serde(default)]
    policy: WalkPolicy,
    /// Frozen `avoidZones`: rectangles and the known frozen catalog ids are
    /// resolved by the host at the walk's arm-time endpoints.
    #[serde(default)]
    avoid_zones: Vec<InspectAvoidWire>,
    /// Per-walk named danger-zone exemptions.
    #[serde(default)]
    cross_zones: Vec<String>,
    /// Additive prerequisite grants; an explicit false narrows global allow.
    #[serde(default)]
    allow_prereq_dialogue: Option<bool>,
    #[serde(default)]
    allow_quest_start: Option<bool>,
}

#[derive(Deserialize)]
pub(crate) struct WalkResilientArgs {
    tile: Tile,
    #[serde(default)]
    opts: WalkResilientOpts,
}

/// The most avoid rectangles one request may carry (the host inspect
/// bound, `route_inspect::MAX_AVOID`).
const MAX_AVOID: usize = 16;

/// Frozen ids accepted for compat `avoidZones`; their geometry is resolved
/// by host-play once the walk's endpoints and combat level are known.
pub(crate) fn known_avoid_catalog_id(id: &str) -> bool {
    script::native::AVOID_CATALOG_IDS.contains(&id)
}

/// Why `avoid` cannot route, if it cannot: an unknown catalog id, a
/// rectangle with inverted bounds or a level off 0–3, or more than
/// [`MAX_AVOID`] raw entries. The host rechecks the expanded rectangle bound.
pub(crate) fn avoid_refusal(avoid: &[InspectAvoidWire]) -> Option<String> {
    if avoid.len() > MAX_AVOID {
        return Some("avoidZones: more than 16 entries".into());
    }
    avoid.iter().find_map(|zone| match zone {
        InspectAvoidWire::Unsupported => {
            Some("avoidZones: expected a rectangle or a known catalog zone id".into())
        }
        InspectAvoidWire::Catalog(id) if !known_avoid_catalog_id(id) => {
            Some(format!("avoidZones: unknown zone {id:?}"))
        }
        InspectAvoidWire::Catalog(_) => None,
        InspectAvoidWire::Rect {
            min_x,
            max_x,
            min_z,
            max_z,
            level,
        } => {
            (min_x > max_x || min_z > max_z || level.is_some_and(|level| !(0..=3).contains(&level)))
                .then(|| "avoidZones: a rectangle with inverted bounds or a level off 0-3".into())
        }
    })
}

/// Frozen `resolveWalkUseTeleports` (`WalkExecutor.ts:165–177`): an explicit
/// false wins, then an explicit true. Unset falls to the global
/// `navTeleports` toggle, which the host does not have; its frozen default
/// is off.
pub(crate) fn resolve_teleports(catalog: Option<bool>, policy: Option<bool>) -> bool {
    if catalog == Some(false) || policy == Some(false) {
        return false;
    }
    catalog == Some(true) || policy == Some(true)
}

/// Frozen `teleportAllowedByPolicy`'s span gate (`policy.ts:61–67`) with
/// `routeSpanChebyshev` (`policy.ts:72–74`, levels ignored).
pub(crate) fn teleport_span_allows(min_span: i32, from: WorldTile, to: WorldTile) -> bool {
    min_span <= 0 || (from.x - to.x).abs().max((from.z - to.z).abs()) >= min_span
}

/// Frozen `walkChebyshev`: Chebyshev on the plane, never close across a floor.
fn walk_chebyshev(a: WorldTile, b: WorldTile) -> i32 {
    let xz = (a.x - b.x).abs().max((a.z - b.z).abs());
    if a.level == b.level {
        xz
    } else {
        1_000_000 + xz
    }
}

pub(crate) fn here() -> Option<WorldTile> {
    observed::with(|scene| {
        scene.since_login().here().map(|t| WorldTile {
            x: t.x,
            z: t.z,
            level: t.level,
        })
    })
}

/// Whether this walking operation has a runtime event or user-movement
/// intent pending. Guardian `hold` freezes the row rather than interrupting.
pub(crate) fn interrupted(cx: &Cx<'_>) -> bool {
    crate::scene::event_signal::pending()
        || observed::with(|scene| scene.since_login().ours().unwrap_or(false))
        || cx.user_move_intent_interrupted()
}

/// Frozen `isArrived` over the cached reach view — the compatibility ladder
/// has no loc identity, so its arrival gate intentionally remains tile-anchored.
/// This is the same helper `walk_wait` uses (`posted_here` + flood origin +
/// `canReachAdjacent`).
fn arrived(dest: WorldTile, radius: i32) -> bool {
    crate::materialize::reach_query::arrived(dest, radius)
}

/// Frozen `backoffTicks` (`walkLadder.ts:39–40`).
fn backoff_ticks(no_progress_passes: u32) -> u32 {
    BACKOFF_MAX.min(BACKOFF_MIN + 2 * no_progress_passes.saturating_sub(1))
}

fn locs() -> Vec<SceneRow> {
    observed::with(|scene| scene.since_login().locs().cloned().unwrap_or_default())
}

fn loc_world(loc: &SceneRow) -> WorldTile {
    WorldTile {
        x: loc.x,
        z: loc.z,
        level: loc.level,
    }
}

/// Posted ops, without empty and `hidden` slots (frozen `actions()`).
fn loc_ops(loc: &SceneRow) -> impl Iterator<Item = &str> {
    loc.actions
        .iter()
        .map(|op| &**op)
        .filter(|op| !op.is_empty() && *op != "hidden")
}

fn op_starting(loc: &SceneRow, prefix: &str) -> Option<String> {
    loc_ops(loc)
        .find(|op| {
            op.get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        })
        .map(str::to_string)
}

/// Frozen `isOpenableBarrier` (`doorCrossing.ts:190–192`).
fn openable_barrier(loc: &SceneRow) -> bool {
    let name = loc.name_or_empty().to_ascii_lowercase();
    (name.contains("door") || name.contains("gate")) && op_starting(loc, "open").is_some()
}

fn posted_collision() -> Option<CollisionQuery> {
    observed::with(|scene| scene.since_login().collision().cloned())
}

fn scene_from_collision(c: &CollisionQuery) -> Option<SceneView> {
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

fn clear_collision_bits(scene: &mut SceneView, x: i32, z: i32, bits: i32) {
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

fn clear_door_tile(scene: &mut SceneView, door: &SceneRow) {
    // Client `CollisionMap.add_wall` / `del_wall` and `LocShape` /
    // `LocAngle` (`collision_map.rs:186–232,283–329`).
    const WALL_STRAIGHT: i32 = 0;
    const WALL_DIAGONAL_CORNER: i32 = 1;
    const WALL_L: i32 = 2;
    const WALL_SQUARE_CORNER: i32 = 3;
    const WEST: i32 = 0;
    const NORTH: i32 = 1;
    const EAST: i32 = 2;
    const SOUTH: i32 = 3;
    const NORTH_WEST: i32 = 0x1;
    const NORTH_EDGE: i32 = 0x2;
    const NORTH_EAST: i32 = 0x4;
    const EAST_EDGE: i32 = 0x8;
    const SOUTH_EAST: i32 = 0x10;
    const SOUTH_EDGE: i32 = 0x20;
    const SOUTH_WEST: i32 = 0x40;
    const WEST_EDGE: i32 = 0x80;

    if door.level != scene.level {
        return;
    }
    let (x, z) = (door.x, door.z);
    match (i32::from(door.shape), i32::from(door.angle)) {
        (WALL_STRAIGHT, WEST) => {
            clear_collision_bits(scene, x, z, WEST_EDGE);
            clear_collision_bits(scene, x - 1, z, EAST_EDGE);
        }
        (WALL_STRAIGHT, NORTH) => {
            clear_collision_bits(scene, x, z, NORTH_EDGE);
            clear_collision_bits(scene, x, z + 1, SOUTH_EDGE);
        }
        (WALL_STRAIGHT, EAST) => {
            clear_collision_bits(scene, x, z, EAST_EDGE);
            clear_collision_bits(scene, x + 1, z, WEST_EDGE);
        }
        (WALL_STRAIGHT, SOUTH) => {
            clear_collision_bits(scene, x, z, SOUTH_EDGE);
            clear_collision_bits(scene, x, z - 1, NORTH_EDGE);
        }
        (WALL_DIAGONAL_CORNER | WALL_SQUARE_CORNER, WEST) => {
            clear_collision_bits(scene, x, z, NORTH_WEST);
            clear_collision_bits(scene, x - 1, z + 1, SOUTH_EAST);
        }
        (WALL_DIAGONAL_CORNER | WALL_SQUARE_CORNER, NORTH) => {
            clear_collision_bits(scene, x, z, NORTH_EAST);
            clear_collision_bits(scene, x + 1, z + 1, SOUTH_WEST);
        }
        (WALL_DIAGONAL_CORNER | WALL_SQUARE_CORNER, EAST) => {
            clear_collision_bits(scene, x, z, SOUTH_EAST);
            clear_collision_bits(scene, x + 1, z - 1, NORTH_WEST);
        }
        (WALL_DIAGONAL_CORNER | WALL_SQUARE_CORNER, SOUTH) => {
            clear_collision_bits(scene, x, z, SOUTH_WEST);
            clear_collision_bits(scene, x - 1, z - 1, NORTH_EAST);
        }
        (WALL_L, WEST) => {
            clear_collision_bits(scene, x, z, NORTH_EDGE | WEST_EDGE);
            clear_collision_bits(scene, x - 1, z, EAST_EDGE);
            clear_collision_bits(scene, x, z + 1, SOUTH_EDGE);
        }
        (WALL_L, NORTH) => {
            clear_collision_bits(scene, x, z, NORTH_EDGE | EAST_EDGE);
            clear_collision_bits(scene, x, z + 1, SOUTH_EDGE);
            clear_collision_bits(scene, x + 1, z, WEST_EDGE);
        }
        (WALL_L, EAST) => {
            clear_collision_bits(scene, x, z, SOUTH_EDGE | EAST_EDGE);
            clear_collision_bits(scene, x + 1, z, WEST_EDGE);
            clear_collision_bits(scene, x, z - 1, NORTH_EDGE);
        }
        (WALL_L, SOUTH) => {
            clear_collision_bits(scene, x, z, SOUTH_EDGE | WEST_EDGE);
            clear_collision_bits(scene, x, z - 1, NORTH_EDGE);
            clear_collision_bits(scene, x - 1, z, EAST_EDGE);
        }
        _ => {
            let lx = x - scene.base_x;
            let lz = z - scene.base_z;
            if lx >= 0 && lz >= 0 && lx < scene.width && lz < scene.height {
                let i = lx as usize * scene.height as usize + lz as usize;
                if let Some(slot) = scene.collision_flags.get_mut(i) {
                    *slot = 0;
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct FloodScore {
    routable: bool,
    route_depth: u16,
    best_cheb: i32,
    best_depth: u16,
}

fn flood_score(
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
    if count == 0 {
        return None;
    }
    let start_x = me.x - scene.base_x;
    let start_z = me.z - scene.base_z;
    if start_x < 0 || start_z < 0 || start_x >= scene.width || start_z >= scene.height {
        return None;
    }

    let query = SceneQuery::new(scene, Some(me));
    let mut depths = vec![u16::MAX; count];
    let start = start_x as usize * height + start_z as usize;
    depths[start] = 0;
    let mut queue = VecDeque::from([me]);
    let mut route_depth = u16::MAX;
    let mut best_cheb = i32::MAX;
    let mut best_depth = u16::MAX;
    while let Some(tile) = queue.pop_front() {
        let lx = tile.x - scene.base_x;
        let lz = tile.z - scene.base_z;
        let i = lx as usize * height + lz as usize;
        let depth = depths[i];
        let cheb = walk_chebyshev(tile, dest);
        if cheb <= radius {
            route_depth = route_depth.min(depth);
        }
        if cheb < best_cheb {
            best_cheb = cheb;
            best_depth = depth;
        } else if cheb == best_cheb {
            best_depth = best_depth.min(depth);
        }

        for (dx, dz) in UNSTICK_DIRS {
            let next = WorldTile {
                x: tile.x + dx,
                z: tile.z + dz,
                level: tile.level,
            };
            let nx = next.x - scene.base_x;
            let nz = next.z - scene.base_z;
            if nx < 0 || nz < 0 || nx >= scene.width || nz >= scene.height {
                continue;
            }
            let ni = nx as usize * height + nz as usize;
            if depths[ni] != u16::MAX || !query.can_step(tile, next) {
                continue;
            }
            depths[ni] = depth.saturating_add(1);
            queue.push_back(next);
        }
    }
    let reached = |tile: WorldTile| {
        let lx = tile.x - scene.base_x;
        let lz = tile.z - scene.base_z;
        lx >= 0
            && lz >= 0
            && lx < scene.width
            && lz < scene.height
            && depths[lx as usize * height + lz as usize] != u16::MAX
    };
    let arrival_reachable = if query.walkable(dest) {
        reached(dest)
    } else {
        query.arrival_stands(dest).any(reached)
    };
    if !arrival_reachable {
        route_depth = u16::MAX;
    }
    Some(FloodScore {
        routable: route_depth != u16::MAX,
        route_depth,
        best_cheb,
        best_depth,
    })
}

/// Operator refinement: only a door whose opening helps this walk.
fn pick_helpful_door(
    me: WorldTile,
    dest: WorldTile,
    radius: i32,
    candidates: Vec<SceneRow>,
) -> Option<SceneRow> {
    if candidates.is_empty() {
        return None;
    }
    let collision = posted_collision()?;
    let base_scene = scene_from_collision(&collision)?;
    let base = flood_score(&base_scene, me, dest, radius)?;
    let mut best: Option<(SceneRow, bool, i32, u16, i32)> = None;
    for door in candidates {
        let tile = loc_world(&door);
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

fn unstick_candidates(me: WorldTile) -> Vec<SceneRow> {
    locs()
        .into_iter()
        .filter(|loc| {
            !DESERT_MINING_CAMP_SCRIPTED_DOOR_IDS.contains(&loc.id)
                && openable_barrier(loc)
                && walk_chebyshev(me, loc_world(loc)) <= UNSTICK_RADIUS
        })
        .collect()
}

fn barrier_still_shut(tile: WorldTile, name: &str) -> bool {
    locs().into_iter().any(|loc| {
        loc.x == tile.x && loc.z == tile.z && loc.name_or_empty() == name && openable_barrier(&loc)
    })
}

fn can_step(from: WorldTile, to: WorldTile) -> bool {
    crate::materialize::reach_query::with_view(|view| view.can_step(from, to))
}

/// Frozen `pickUnstickStep` (`walkLadder.ts:96–104`).
fn pick_unstick_step(me: WorldTile, start_dir: u8) -> Option<(i32, i32)> {
    for i in 0..UNSTICK_DIRS.len() {
        let (dx, dz) = UNSTICK_DIRS[(usize::from(start_dir) + i) % UNSTICK_DIRS.len()];
        let to = WorldTile {
            x: me.x + dx,
            z: me.z + dz,
            level: me.level,
        };
        if can_step(me, to) {
            return Some((dx, dz));
        }
    }
    None
}

fn emit_loc_open(loc: &SceneRow, op: &str, cx: &mut Cx<'_>) {
    cx.emit(InteractReq::Loc {
        x: loc.x,
        z: loc.z,
        level: loc.level,
        action: op.to_string(),
        id: Some(loc.id),
    });
}

/// Frozen `isOpenableObstacle` (`walkOpening.ts:79–82`).
fn openable_obstacle(loc: &SceneRow, obstacles: &[String]) -> bool {
    let name = loc.name_or_empty().to_ascii_lowercase();
    obstacles
        .iter()
        .any(|key| !key.is_empty() && name.contains(&key.to_ascii_lowercase()))
        && op_starting(loc, "open").is_some()
}

fn pick_opening_door(
    me: WorldTile,
    dest: WorldTile,
    radius: i32,
    obstacles: &[String],
) -> Option<SceneRow> {
    let in_range: Vec<SceneRow> = locs()
        .into_iter()
        .filter(|loc| {
            openable_obstacle(loc, obstacles)
                && walk_chebyshev(me, loc_world(loc)) <= ESCAPE_RADIUS
                && crate::compat::reach_entity::door_approachable(loc)
        })
        .collect();
    pick_helpful_door(me, dest, radius, in_range)
}

fn shut_obstacle_at(door: WorldTile, obstacles: &[String]) -> Option<SceneRow> {
    locs()
        .into_iter()
        .filter(|loc| loc.x == door.x && loc.z == door.z && openable_obstacle(loc, obstacles))
        .min_by_key(|loc| loc.distance)
}

struct WalkOptions {
    avoid: Vec<InspectAvoidWire>,
    cross: Vec<String>,
    allow_prereq_dialogue: Option<bool>,
    allow_quest_start: Option<bool>,
}

/// One native walk: arrival check, then the settled outcome. Frozen
/// `walkResilient`'s baked `walkTo`; `walk-hops` and `walk-resilient` share it.
pub(crate) struct Walk {
    token: u64,
    dest: WorldTile,
    radius: i32,
    allow_teleports: bool,
    options: Option<Box<WalkOptions>>,
    compat_tile_intent: bool,
    track_door_crossing: bool,
}

impl Walk {
    /// Compat `Traversal` walks preserve a walkable requested tile as route end.
    #[expect(
        clippy::too_many_arguments,
        reason = "Preserve the original routing policy and both request-level consent overrides"
    )]
    pub(crate) fn begin_compat_avoiding(
        dest: WorldTile,
        radius: i32,
        timeout_ms: u64,
        allow_teleports: bool,
        avoid: Vec<InspectAvoidWire>,
        cross: Vec<String>,
        allow_prereq_dialogue: Option<bool>,
        allow_quest_start: Option<bool>,
        cx: &mut Cx<'_>,
    ) -> Result<Self, bool> {
        Self::begin_with_intent(
            dest,
            radius,
            timeout_ms,
            allow_teleports,
            avoid,
            cross,
            allow_prereq_dialogue,
            allow_quest_start,
            true,
            false,
            cx,
        )
    }

    fn begin_opening_segment(
        dest: WorldTile,
        radius: i32,
        timeout_ms: u64,
        compat_tile_intent: bool,
        cx: &mut Cx<'_>,
    ) -> Result<Self, bool> {
        Self::begin_with_intent(
            dest,
            radius,
            timeout_ms,
            false,
            Vec::new(),
            Vec::new(),
            None,
            None,
            compat_tile_intent,
            cx.has(LOG),
            cx,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the walk request fields explicit at the compatibility boundary"
    )]
    fn begin_with_intent(
        dest: WorldTile,
        radius: i32,
        timeout_ms: u64,
        allow_teleports: bool,
        avoid: Vec<InspectAvoidWire>,
        cross: Vec<String>,
        allow_prereq_dialogue: Option<bool>,
        allow_quest_start: Option<bool>,
        compat_tile_intent: bool,
        track_door_crossing: bool,
        cx: &mut Cx<'_>,
    ) -> Result<Self, bool> {
        walk_wait::take_repath();
        if here().is_none() {
            return Err(false);
        }

        if crate::materialize::reach_query::arrived(dest, radius) {
            return Err(true);
        }

        let token = walk_wait::dispatch(&json!({
            "op": "begin",
            "x": dest.x,
            "z": dest.z,
            "level": dest.level,
            "radius": radius,
            "allow_teleports": allow_teleports,
            "intent_baseline": cx.user_move_intent_baseline(),
        }))
        .as_u64()
        .unwrap_or(0);
        let options = if avoid.is_empty()
            && cross.is_empty()
            && allow_prereq_dialogue.is_none()
            && allow_quest_start.is_none()
        {
            None
        } else {
            Some(Box::new(WalkOptions {
                avoid,
                cross,
                allow_prereq_dialogue,
                allow_quest_start,
            }))
        };
        let walk = Self {
            token,
            dest,
            radius,
            allow_teleports,
            options,
            compat_tile_intent,
            track_door_crossing,
        };
        cx.emit(walk.request());
        cx.clock().arm(timeout_ms);
        Ok(walk)
    }
    /// Stop the old follow and submit a fresh route request while preserving
    /// the walk's overall deadline.
    pub(crate) fn repath(&mut self, cx: &mut Cx<'_>) -> bool {
        if here().is_none() {
            return false;
        }
        let WorldTile { x, z, level } = self.dest;
        let token = walk_wait::dispatch(&json!({
            "op": "begin",
            "x": x,
            "z": z,
            "level": level,
            "radius": self.radius,
            "allow_teleports": self.allow_teleports,
            "intent_baseline": cx.user_move_intent_baseline(),
        }))
        .as_u64()
        .unwrap_or(0);
        if token == 0 {
            return false;
        }
        let previous = self.token;
        self.token = token;
        cx.emit(InteractReq::AbortWalk {
            request_id: previous,
        });
        cx.emit(self.request());
        true
    }

    /// `Some(settled)` once the walk wait settled or timed out. A timeout
    /// stops the host follow (as a returned frozen `walkResilient` has
    /// stopped its walker). The bool is the wait's value, not `isArrived`:
    /// a closest terminal is true here and the ladder re-checks arrival.
    pub(crate) fn step(&self, cx: &mut Cx<'_>) -> Option<bool> {
        walk_wait::update_baseline(self.token, cx.user_move_intent_baseline());
        let settled = walk_wait::dispatch(&json!({ "op": "settled", "token": self.token }))
            .as_bool()
            .unwrap_or(false);
        if settled {
            return Some(
                walk_wait::dispatch(&json!({ "op": "value", "token": self.token }))
                    .as_bool()
                    .unwrap_or(false),
            );
        }
        if walk_wait::take_rearm(self.token) {
            cx.emit(self.request());
        }
        if !cx.clock().bound_reached() {
            return None;
        }
        self.abort(cx);
        Some(false)
    }

    pub(crate) fn abort(&self, cx: &mut Cx<'_>) {
        cx.emit(self.release());
    }

    /// The host walk this wait is for.
    fn request(&self) -> InteractReq {
        let WorldTile { x, z, level } = self.dest;
        let (avoid, cross, allow_prereq_dialogue, allow_quest_start) =
            self.options.as_ref().map_or_else(
                || (Vec::new(), Vec::new(), None, None),
                |options| {
                    (
                        options.avoid.clone(),
                        options.cross.clone(),
                        options.allow_prereq_dialogue,
                        options.allow_quest_start,
                    )
                },
            );
        if self.radius > 0 {
            InteractReq::WalkNear {
                x,
                z,
                level,
                radius: self.radius,
                compat_tile_intent: self.compat_tile_intent,
                allow_teleports: self.allow_teleports,
                allow_wilderness: true,
                allow_bank_fetch: true,
                request_id: self.token,
                track_door_crossing: self.track_door_crossing,
                cross,
                avoid,
                allow_prereq_dialogue,
                allow_quest_start,
            }
        } else {
            InteractReq::Walk {
                x,
                z,
                level,
                allow_teleports: self.allow_teleports,
                allow_wilderness: true,
                allow_bank_fetch: true,
                request_id: self.token,
                track_door_crossing: self.track_door_crossing,
                avoid,
                cross,
                allow_prereq_dialogue,
                allow_quest_start,
            }
        }
    }

    /// The op that stops this walk's host follow.
    pub(crate) fn release(&self) -> InteractReq {
        InteractReq::AbortWalk {
            request_id: self.token,
        }
    }

    pub(crate) fn no_path(&self) -> bool {
        walk_wait::dispatch(&json!({ "op": "no-path", "token": self.token }))
            .as_bool()
            .unwrap_or(false)
    }
    /// The settled walk ended frozen `'blocked'`: the host follow stood next
    /// to a route end the live scene refuses (`WalkExecutor.ts:1092–1094`).
    pub(crate) fn blocked(&self) -> bool {
        walk_wait::dispatch(&json!({ "op": "blocked", "token": self.token }))
            .as_bool()
            .unwrap_or(false)
    }
}

struct SceneStep {
    last_issued: Instant,
    last_tile: WorldTile,
    delay_left: u8,
}

struct UnstickStep {
    target: WorldTile,
    last_issued: Instant,
    last_tile: WorldTile,
    delay_left: u8,
}

impl SceneStep {
    fn should_reclick(&self, current: WorldTile, now: Instant) -> bool {
        current == self.last_tile
            || now.saturating_duration_since(self.last_issued)
                >= Duration::from_millis(SCENE_RECLICK_MS)
    }
}

enum Phase {
    NeedWalk,
    Walking(Walk),
    Scene(SceneStep),
    UnstickDoor {
        tile: WorldTile,
        name: String,
    },
    UnstickStep(UnstickStep),
    Backoff,
    /// The verify probe's `inspect-route` token.
    Verify {
        token: u64,
    },
    /// Frozen `Traversal.walkTo`'s `recoverBoatFare` (`Traversal.ts:89`)
    /// after a failed baked walk.
    BoatFare(Box<crate::compat::boat_fare::Recover>),
}

/// Frozen walkResilient ladder over baked [`Walk`]s. Shared by `walk-hops`.
pub(crate) struct Resilient {
    dest: WorldTile,
    radius: i32,
    scene_radius: i32,
    timeout_ms: u64,
    attempts: Option<u32>,
    allow_teleports: bool,
    teleport_min_span: i32,
    phase: Phase,
    best_dist: i32,
    no_progress: u32,
    delay_left: u32,
    unstick_dir: u8,
    /// Frozen `lastProbeTerminal` (`Traversal.ts:126, 196–198`).
    last_probe_terminal: Option<WorldTile>,
    /// The ladder ended on the frozen `unreachable` action.
    unreachable: bool,
    /// The baked leg may run the boat-fare recovery (frozen
    /// `Traversal.walkTo`); the recovery's own legs may not.
    recover: bool,
    /// Frozen `avoidZones` rectangles: every baked walk and the verify
    /// probe keep out of them (`WalkExecutor.ts:245, 701`).
    avoid: Vec<InspectAvoidWire>,
    /// Per-walk zone names are preserved across repaths, but apply only to
    /// this request.
    cross: Box<[String]>,
    allow_prereq_dialogue: Option<bool>,
    allow_quest_start: Option<bool>,
    logs: VecDeque<String>,
}

impl Resilient {
    pub(crate) fn new(
        dest: WorldTile,
        radius: i32,
        timeout_ms: u64,
        attempts: Option<u32>,
        allow_teleports: bool,
    ) -> Self {
        let best_dist = here().map(|h| walk_chebyshev(h, dest)).unwrap_or(i32::MAX);
        Self {
            dest,
            radius,
            scene_radius: radius.saturating_add(1),
            timeout_ms,
            attempts,
            allow_teleports,
            teleport_min_span: 0,
            phase: Phase::NeedWalk,
            best_dist,
            no_progress: 0,
            delay_left: 0,
            unstick_dir: 0,
            last_probe_terminal: None,
            unreachable: false,
            recover: true,
            avoid: Vec::new(),
            logs: VecDeque::new(),
            cross: Box::default(),
            allow_prereq_dialogue: None,
            allow_quest_start: None,
        }
    }

    /// The recovery's own legs: frozen `recovering` makes a nested
    /// `recoverBoatFare` answer false (`karamjaRecovery.ts:26`).
    pub(crate) fn without_boat_fare(mut self) -> Self {
        self.recover = false;
        self
    }

    /// Frozen `opts.avoidZones` (`Traversal.ts:34, 166`).
    pub(crate) fn with_avoid(mut self, avoid: Vec<InspectAvoidWire>) -> Self {
        self.avoid = avoid;
        self
    }
    pub(crate) fn with_cross(mut self, cross: Vec<String>) -> Self {
        self.cross = cross.into_boxed_slice();
        self
    }
    pub(crate) fn with_prereq_permissions(
        mut self,
        allow_prereq_dialogue: Option<bool>,
        allow_quest_start: Option<bool>,
    ) -> Self {
        self.allow_prereq_dialogue = allow_prereq_dialogue;
        self.allow_quest_start = allow_quest_start;
        self
    }

    /// Frozen `opts.sceneRadius` (`Traversal.ts:105`).
    fn with_scene_radius(mut self, scene_radius: i32) -> Self {
        self.scene_radius = scene_radius;
        self
    }

    /// Frozen `policy.distanceBeforeTeleport` (`policy.ts:61–67`).
    fn with_teleport_min_span(mut self, min_span: i32) -> Self {
        self.teleport_min_span = min_span;
        self
    }

    /// The host walk this ladder has armed, as the op that stops it: an
    /// owner that ends or is dropped before the ladder does sends it, so
    /// the host follow does not resume after a hold (as a returned frozen
    /// walk has stopped its walker).
    pub(crate) fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            Phase::Walking(walk) => Some(walk.release()),
            Phase::BoatFare(recover) => recover.release(),
            _ => None,
        }
    }

    /// Whether the ladder ended as frozen `WalkExecutor.lastOutcome ===
    /// 'unreachable'` (`Traversal.ts:201–204`): a dead verify probe.
    pub(crate) fn unreachable(&self) -> bool {
        self.unreachable
    }

    /// Issue the first baked walk. `Err(done)` if no walk was needed.
    pub(crate) fn start(mut self, cx: &mut Cx<'_>) -> Result<Self, bool> {
        if interrupted(cx) {
            self.logs
                .push_back("walk interrupted by a runtime event — yielding to the runtime".into());
            return Err(false);
        }
        let Some(_) = here() else {
            return Err(false);
        };
        if arrived(self.dest, self.radius) {
            return Err(true);
        }
        match self.kick_walk(cx) {
            None => Ok(self),
            Some(done) => Err(done),
        }
    }

    pub(crate) fn pop_log(&mut self) -> Option<String> {
        self.logs.pop_front()
    }

    /// `Some(result)` once the ladder ended; `None` waits.
    pub(crate) fn step(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        // Frozen: EventSignal.pending before isArrived (Traversal.ts:131,
        // walkLadder.ts:48–52).
        if interrupted(cx) {
            set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
            if let Some(stop) = self.release() {
                cx.emit(stop);
            }
            self.logs
                .push_back("walk interrupted by a runtime event — yielding to the runtime".into());
            return Some(false);
        }
        if arrived(self.dest, self.radius) {
            set_last_outcome(Some(WalkExecutorOutcome::Arrived));
            return Some(true);
        }
        if let Some(max) = self.attempts {
            if self.no_progress >= max {
                set_last_outcome(Some(WalkExecutorOutcome::Budget));
                self.logs.push_back(format!(
                    "walkResilient: {max} passes made no progress — stopping (bounded caller)"
                ));
                return Some(false);
            }
        }
        match std::mem::replace(&mut self.phase, Phase::NeedWalk) {
            Phase::NeedWalk => self.kick_walk(cx),
            Phase::Scene(mut scene) => {
                if arrived(self.dest, self.scene_radius) || cx.clock().bound_reached() {
                    self.after_scene(cx)
                } else if scene.delay_left > 1 {
                    scene.delay_left -= 1;
                    self.phase = Phase::Scene(scene);
                    None
                } else {
                    let Some(current) = here() else {
                        return Some(false);
                    };
                    let now = scene_now(cx);
                    if scene.should_reclick(current, now) {
                        self.emit_scene_walk(current, cx);
                        scene.last_issued = now;
                    }
                    scene.last_tile = current;
                    scene.delay_left = SCENE_CHECK_TICKS;
                    self.phase = Phase::Scene(scene);
                    None
                }
            }
            Phase::UnstickDoor { tile, name } => {
                // Frozen ORs `canReach adjacent` (`doorCrossing.ts:369–380`).
                // A closed door the player already stands next to is adjacent-
                // reachable, so that clause would skip the wait and the Open
                // would not land. Wait for the shut leaf to leave, else the
                // 5000 ms bound.
                if !barrier_still_shut(tile, &name) || cx.clock().bound_reached() {
                    self.kick_unstick_step(cx)
                } else {
                    self.phase = Phase::UnstickDoor { tile, name };
                    None
                }
            }
            Phase::UnstickStep(mut step) => {
                let Some(current) = here() else {
                    return Some(false);
                };
                if current == step.target || cx.clock().bound_reached() {
                    self.after_unstick_step(cx)
                } else if step.delay_left > 1 {
                    step.delay_left -= 1;
                    self.phase = Phase::UnstickStep(step);
                    None
                } else {
                    let now = scene_now(cx);
                    if current == step.last_tile
                        || now.saturating_duration_since(step.last_issued)
                            >= Duration::from_millis(SCENE_RECLICK_MS)
                    {
                        cx.emit(InteractReq::WalkTo {
                            x: step.target.x,
                            z: step.target.z,
                            level: step.target.level,
                        });
                        step.last_issued = now;
                    }
                    step.last_tile = current;
                    step.delay_left = SCENE_CHECK_TICKS;
                    self.phase = Phase::UnstickStep(step);
                    None
                }
            }
            Phase::Backoff => {
                if self.delay_left > 1 {
                    self.delay_left -= 1;
                    self.phase = Phase::Backoff;
                    None
                } else {
                    self.delay_left = 0;
                    self.kick_walk(cx)
                }
            }
            Phase::Walking(mut walk) => {
                if walk_wait::take_repath() && !walk.repath(cx) {
                    walk_wait::request_repath();
                }
                let owns_wait = walk_wait::owns(walk.token);
                match walk.step(cx) {
                    None => {
                        self.phase = Phase::Walking(walk);
                        None
                    }
                    Some(value) if owns_wait => {
                        let blocked = walk.blocked();
                        let no_path = walk.no_path();
                        set_last_outcome(Some(outcome_for_walk(
                            value,
                            blocked,
                            no_path,
                            self.dest,
                            self.radius,
                        )));
                        if blocked {
                            Some(true)
                        } else {
                            self.after_baked(cx)
                        }
                    }
                    Some(_) => self.after_displaced_walk(cx),
                }
            }
            Phase::Verify { token } => {
                let settled = crate::scene::inspect_wait::dispatch(&json!({
                    "op": "settled",
                    "token": token,
                }))
                .as_bool()
                .unwrap_or(false);
                if !settled {
                    self.phase = Phase::Verify { token };
                    return None;
                }
                let routed = crate::scene::inspect_wait::dispatch(&json!({
                    "op": "value",
                    "token": token,
                }))
                .get("ok")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
                self.after_verify(routed, cx)
            }
            Phase::BoatFare(mut recover) => match recover.step(cx, &mut self.logs) {
                None => {
                    self.phase = Phase::BoatFare(recover);
                    None
                }
                // Frozen `return WalkExecutor.walkTo(dest, opts)`.
                Some(true) => self.kick_walk(cx),
                Some(false) => self.after_baked_ladder(cx),
            },
        }
    }

    fn kick_walk(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        let allow_teleports = self.allow_teleports
            && here().is_some_and(|me| teleport_span_allows(self.teleport_min_span, me, self.dest));
        match Walk::begin_compat_avoiding(
            self.dest,
            self.radius,
            self.timeout_ms,
            allow_teleports,
            self.avoid.clone(),
            self.cross.to_vec(),
            self.allow_prereq_dialogue,
            self.allow_quest_start,
            cx,
        ) {
            Ok(walk) => {
                self.phase = Phase::Walking(walk);
                None
            }
            Err(done) => {
                set_last_outcome(Some(if done {
                    WalkExecutorOutcome::Arrived
                } else {
                    WalkExecutorOutcome::Failed
                }));
                Some(done)
            }
        }
    }

    fn scene_walk_target(&self, current: WorldTile) -> WorldTile {
        let clamp = |value: i32, around: i32| {
            value.clamp(
                around.saturating_sub(SCENE_CLAMP_TILES),
                around.saturating_add(SCENE_CLAMP_TILES),
            )
        };
        WorldTile {
            x: clamp(self.dest.x, current.x),
            z: clamp(self.dest.z, current.z),
            level: current.level,
        }
    }

    fn emit_scene_walk(&self, current: WorldTile, cx: &mut Cx<'_>) {
        let target = self.scene_walk_target(current);
        cx.emit(InteractReq::WalkTo {
            x: target.x,
            z: target.z,
            level: target.level,
        });
    }

    fn kick_scene(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        if arrived(self.dest, self.scene_radius) {
            return self.after_scene(cx);
        }
        let Some(current) = here() else {
            return Some(false);
        };
        self.emit_scene_walk(current, cx);
        let last_issued = scene_now(cx);
        cx.clock().arm(SCENE_TIMEOUT_MS);
        self.phase = Phase::Scene(SceneStep {
            last_issued,
            last_tile: current,
            delay_left: SCENE_CHECK_TICKS,
        });
        None
    }

    fn after_baked(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        // Frozen next-loop order: pending, then withinRadius (N5/N6).
        if interrupted(cx) {
            set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
            self.logs
                .push_back("walk interrupted by a runtime event — yielding to the runtime".into());
            return Some(false);
        }
        if arrived(self.dest, self.radius) {
            set_last_outcome(Some(WalkExecutorOutcome::Arrived));
            return Some(true);
        }
        if self.recover {
            if let Ok(recover) =
                crate::compat::boat_fare::Recover::start(self.dest, cx, &mut self.logs)
            {
                self.phase = Phase::BoatFare(Box::new(recover));
                return None;
            }
        }
        self.after_baked_ladder(cx)
    }

    /// The ladder's next action after a baked pass that did not arrive.
    fn after_baked_ladder(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        let Some(here) = here() else {
            return Some(false);
        };
        let cur = walk_chebyshev(here, self.dest);
        if cur < self.best_dist {
            self.best_dist = cur;
            self.no_progress = 0;
            return self.kick_walk(cx);
        }
        // A low-level settled route may be frozen `'closest'`
        // (`WalkExecutor.ts:316–325`), but frozen resilient arrival is only
        // `isArrived` (`Traversal.ts:118–142`). With no progress,
        // `walkLadder.ts:73–77` advances baked → scene.
        self.kick_scene(cx)
    }

    fn after_scene(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        let Some(here) = here() else {
            return Some(false);
        };
        let cur = walk_chebyshev(here, self.dest);
        if cur < self.best_dist {
            self.best_dist = cur;
            self.no_progress = 0;
            return self.kick_walk(cx);
        }

        // Frozen follows scene with a door / nearby-step unstick
        // (`Traversal.ts:179–189`, `walkLadder.ts:79–86`).
        self.kick_unstick(cx)
    }

    fn kick_unstick(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        let Some(me) = here() else {
            return Some(false);
        };
        if let Some(door) = pick_helpful_door(me, self.dest, self.radius, unstick_candidates(me)) {
            let Some(op) = op_starting(&door, "open") else {
                return self.kick_unstick_step(cx);
            };
            self.logs.push_back(format!(
                "stalled next to closed '{}' at ({},{}) — opening it",
                door.name_or_empty(),
                door.x,
                door.z
            ));
            emit_loc_open(&door, &op, cx);
            cx.clock().arm(UNSTICK_DOOR_MS);
            self.phase = Phase::UnstickDoor {
                tile: loc_world(&door),
                name: door.name_or_empty().to_string(),
            };
            return None;
        }
        self.kick_unstick_step(cx)
    }

    fn kick_unstick_step(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        let Some(me) = here() else {
            return self.after_no_progress_pass(cx);
        };
        let step = pick_unstick_step(me, self.unstick_dir);
        self.unstick_dir = (self.unstick_dir + 3) % 8;
        if let Some((dx, dz)) = step {
            let target = WorldTile {
                x: me.x + dx,
                z: me.z + dz,
                level: me.level,
            };
            cx.emit(InteractReq::WalkTo {
                x: target.x,
                z: target.z,
                level: target.level,
            });
            let last_issued = scene_now(cx);
            cx.clock().arm(UNSTICK_STEP_MS);
            self.phase = Phase::UnstickStep(UnstickStep {
                target,
                last_issued,
                last_tile: me,
                delay_left: SCENE_CHECK_TICKS,
            });
            return None;
        }
        self.after_unstick_step(cx)
    }

    fn after_unstick_step(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        let Some(current) = here() else {
            return Some(false);
        };
        let distance = walk_chebyshev(current, self.dest);
        if distance < self.best_dist {
            self.best_dist = distance;
            self.no_progress = 0;
            self.kick_walk(cx)
        } else {
            self.after_no_progress_pass(cx)
        }
    }

    fn after_displaced_walk(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        // Another native walk replaced this wait before its deadline. The
        // timed-out Walk emitted only its fenced AbortWalk; skip the unfenced
        // scene click for this pass. The legacy pass/backoff behavior below
        // may later re-arm, exactly as it did before this scene phase existed.
        self.after_no_progress_pass(cx)
    }

    fn after_no_progress_pass(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        self.no_progress += 1;
        if let Some(max) = self.attempts {
            if self.no_progress >= max {
                self.logs.push_back(format!(
                    "walkResilient: {max} passes made no progress — stopping (bounded caller)"
                ));
                return Some(false);
            }
        }
        if self.no_progress >= UNREACHABLE_PASSES {
            return self.kick_verify(cx);
        }
        self.delay_left = backoff_ticks(self.no_progress);
        self.phase = Phase::Backoff;
        None
    }

    /// Frozen `WalkExecutor.probeDest(dest, maxBudget)`
    /// (`Traversal.ts:193–194`, `WalkExecutor.ts:799–816`): one path request
    /// from here with the default policy.
    fn kick_verify(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        let Some(me) = here() else {
            return self.after_verify(false, cx);
        };
        let token = crate::scene::inspect_wait::dispatch(&json!({
            "op": "begin",
            "from": { "x": me.x, "z": me.z, "level": me.level },
            "to": { "x": self.dest.x, "z": self.dest.z, "level": self.dest.level },
            "allow_teleports": false,
            "allow_wilderness": true,
            "allow_bank_fetch": false,
            "avoid": self.avoid,
            "cross": self.cross.as_ref(),
            "timeout_ms": PROBE_TIMEOUT_MS,
        }))
        .as_u64()
        .unwrap_or(0);
        cx.emit(InteractReq::InspectRoute {
            x: self.dest.x,
            z: self.dest.z,
            level: self.dest.level,
            from_x: me.x,
            from_z: me.z,
            from_level: me.level,
            allow_teleports: false,
            allow_wilderness: true,
            allow_bank_fetch: false,
            max_expansions: None,
            avoid: self.avoid.clone(),
            cross: self.cross.to_vec(),
            request_id: token,
        });
        self.phase = Phase::Verify { token };
        None
    }

    /// Frozen `judgeProbe` (`walkLadder.ts:111–119`), its log
    /// (`Traversal.ts:195–200`), then the next `advance` (`walkLadder.ts:
    /// 55–59, 66–70`): progress rebakes, a dead probe is unreachable, a
    /// fresh one backs off `backoffTicks(1)` with the passes reset.
    fn after_verify(&mut self, routed: bool, cx: &mut Cx<'_>) -> Option<bool> {
        // The host router settles on `dest` itself: a routed probe's
        // terminal is `dest`.
        let terminal = routed.then_some(self.dest);
        let fresh = terminal.is_some() && terminal != self.last_probe_terminal;
        if let Some(terminal) = terminal {
            self.last_probe_terminal = Some(terminal);
        }
        self.logs.push_back(match terminal {
            Some(terminal) if fresh => format!(
                "walkResilient: verify probe fresh (terminal {},{})",
                terminal.x, terminal.z
            ),
            _ => "walkResilient: verify probe dead".to_string(),
        });
        if let Some(me) = here() {
            let cur = walk_chebyshev(me, self.dest);
            if cur < self.best_dist {
                self.best_dist = cur;
                self.no_progress = 0;
                return self.kick_walk(cx);
            }
        }
        if !fresh {
            self.logs.push_back(format!(
                "walkResilient: ({},{},{}) unreachable from here — stopping (best {} tiles)",
                self.dest.x, self.dest.z, self.dest.level, self.best_dist
            ));
            set_last_outcome(Some(WalkExecutorOutcome::Unreachable));
            self.unreachable = true;
            return Some(false);
        }
        self.no_progress = 0;
        self.delay_left = backoff_ticks(1);
        self.phase = Phase::Backoff;
        None
    }
}

/// Frozen `Traversal.walkResilient(dest, opts)`.
pub(crate) struct WalkResilient {
    drive: Resilient,
    pumped: bool,
    result: Option<bool>,
    waiting: bool,
}

impl Family for WalkResilient {
    const NAME: &'static str = "walk-resilient";
    const CALLBACKS: &'static [&'static str] = &["log", "sustain"];
    /// Frozen `log(...)` is not awaited; `await Sustain.run()` is.
    const SYNC_HOOKS: &'static [usize] = &[LOG];
    /// The first baked walk goes out in the caller's turn.
    const KICK_ON_START: bool = true;
    const WALKING_OPERATION: bool = true;
    type Args = WalkResilientArgs;
    type Output = bool;

    fn begin(args: WalkResilientArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        reset_executor_status();
        let opts = args.opts;
        if let Some(reason) = avoid_refusal(&opts.avoid_zones) {
            set_last_outcome(Some(WalkExecutorOutcome::Failed));
            return Begin::Refuse(reason);
        }
        if interrupted(cx) {
            set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
            return Begin::Done(false);
        }
        let dest = args.tile.world();
        let radius = opts.radius;
        if here().is_none() {
            set_last_outcome(Some(WalkExecutorOutcome::Failed));
            return Begin::Done(false);
        }
        if arrived(dest, radius) {
            set_last_outcome(Some(WalkExecutorOutcome::Arrived));
            return Begin::Done(true);
        }
        let drive = Resilient::new(
            dest,
            radius,
            opts.timeout_ms.unwrap_or(BAKED_TIMEOUT_MS),
            opts.attempts,
            resolve_teleports(opts.use_teleport_catalog, opts.policy.use_teleports),
        )
        .with_scene_radius(opts.scene_radius.unwrap_or(radius.saturating_add(1)))
        .with_teleport_min_span(opts.policy.distance_before_teleport.unwrap_or(0))
        .with_cross(opts.cross_zones)
        .with_prereq_permissions(opts.allow_prereq_dialogue, opts.allow_quest_start)
        .with_avoid(opts.avoid_zones);
        Begin::Run(Self {
            drive,
            pumped: false,
            result: None,
            waiting: false,
        })
    }

    fn release(&self) -> Option<InteractReq> {
        self.drive.release()
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        if cx.user_move_intent_interrupted() {
            set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
            if let Some(stop) = self.drive.release() {
                cx.emit(stop);
            }
            return Step::Done(false);
        }
        if let Some(Reply::Threw(thrown)) = cx.reply() {
            set_last_outcome(Some(WalkExecutorOutcome::Failed));
            return Step::Fail(thrown);
        }
        loop {
            if let Some(line) = self.drive.pop_log() {
                if cx.has(LOG) {
                    return Step::Call(Call {
                        hook: LOG,
                        args: vec![json!(line)],
                    });
                }
                continue;
            }
            if let Some(result) = self.result {
                return Step::Done(result);
            }
            if std::mem::take(&mut self.waiting) {
                self.pumped = false;
                return Step::Wait;
            }
            // Frozen `await Sustain.run()` (`Traversal.ts:130`); hunt-wait-fed
            // pumps the same hook so cards that eat during walks keep eating.
            if !self.pumped && cx.has(SUSTAIN) {
                self.pumped = true;
                return Step::Call(Call {
                    hook: SUSTAIN,
                    args: Vec::new(),
                });
            }
            match self.drive.step(cx) {
                Some(result) => {
                    if result {
                        if last_outcome() != Some("blocked") {
                            set_last_outcome(Some(
                                if crate::materialize::reach_query::arrived(
                                    self.drive.dest,
                                    self.drive.radius,
                                ) {
                                    WalkExecutorOutcome::Arrived
                                } else {
                                    WalkExecutorOutcome::Closest
                                },
                            ));
                        }
                    } else if self.drive.unreachable {
                        set_last_outcome(Some(WalkExecutorOutcome::Unreachable));
                    } else if !matches!(last_outcome(), Some("interrupted" | "budget")) {
                        set_last_outcome(Some(WalkExecutorOutcome::Failed));
                    }
                    self.result = Some(result);
                }
                None if self.drive.logs.is_empty() => {
                    self.pumped = false;
                    return Step::Wait;
                }
                None => self.waiting = true,
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProbeDestArgs {
    #[serde(default)]
    dest: Value,
    #[serde(default)]
    max_expansions: Value,
}

const MAX_SAFE_JS_INTEGER: f64 = 9_007_199_254_740_991.0;

fn probe_dest_integer(value: &Value) -> Option<i32> {
    let number = value.as_f64()?;
    (number.is_finite()
        && number.fract() == 0.0
        && (i32::MIN as f64..=i32::MAX as f64).contains(&number))
    .then_some(number as i32)
}

fn probe_dest_tile(value: &Value) -> Option<WorldTile> {
    let fields = value.as_object()?;
    let x = probe_dest_integer(fields.get("x")?)?;
    let z = probe_dest_integer(fields.get("z")?)?;
    let level = fields
        .get("level")
        .filter(|value| !value.is_null())
        .map_or(Some(0), probe_dest_integer)?;
    Some(WorldTile { x, z, level })
}

fn probe_dest_max_expansions(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    (number.is_finite() && number.fract() == 0.0 && (1.0..=MAX_SAFE_JS_INTEGER).contains(&number))
        .then_some(number as u64)
}

pub(crate) struct ProbeDest {
    token: u64,
}

impl Family for ProbeDest {
    const NAME: &'static str = "walk-probe-dest";
    type Args = ProbeDestArgs;
    type Output = Value;

    fn begin(args: ProbeDestArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        let (Some(dest), Some(_), Some(from)) = (
            probe_dest_tile(&args.dest),
            probe_dest_max_expansions(&args.max_expansions),
            here(),
        ) else {
            return Begin::Done(json!({"ok": false, "terminal": null}));
        };
        // The count is accepted at the API boundary, but native routing uses
        // NODE_BUDGET just like the walk verifier.
        let token = crate::scene::inspect_wait::dispatch(&json!({
            "op": "begin",
            "from": { "x": from.x, "z": from.z, "level": from.level },
            "to": { "x": dest.x, "z": dest.z, "level": dest.level },
            "allow_teleports": false,
            "allow_wilderness": true,
            "allow_bank_fetch": false,
            "timeout_ms": PROBE_TIMEOUT_MS,
        }))
        .as_u64()
        .unwrap_or(0);
        if token == 0 {
            return Begin::Done(json!({"ok": false, "terminal": null}));
        }
        cx.emit(InteractReq::InspectRoute {
            x: dest.x,
            z: dest.z,
            level: dest.level,
            from_x: from.x,
            from_z: from.z,
            from_level: from.level,
            allow_teleports: false,
            allow_wilderness: true,
            allow_bank_fetch: false,
            max_expansions: None,
            avoid: Vec::new(),
            cross: Vec::new(),
            request_id: token,
        });
        Begin::Run(Self { token })
    }

    fn step(&mut self, _cx: &mut Cx<'_>) -> Step<Value> {
        let settled = crate::scene::inspect_wait::dispatch(&json!({
            "op": "settled",
            "token": self.token,
        }))
        .as_bool()
        .unwrap_or(false);
        if !settled {
            return Step::Wait;
        }
        let route = crate::scene::inspect_wait::dispatch(&json!({
            "op": "value",
            "token": self.token,
        }));
        let ok = route.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let terminal = if ok {
            route.get("terminal").cloned().unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        Step::Done(json!({"ok": ok, "terminal": terminal}))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WalkOpeningArgs {
    dest: Tile,
    #[serde(default)]
    radius: i32,
    #[serde(default)]
    obstacles: Vec<String>,
    opts: Option<WalkOpeningOptions>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WalkOpeningOptions {
    door_step_ticks: Option<f64>,
}

enum OpeningPhase {
    NeedWalk,
    Walking(Walk),
    Approach { door: WorldTile, walk: Walk },
    Open { door: WorldTile },
    Wait { door: WorldTile },
}

/// Frozen `walkOpening` (`walkOpening.ts:101–161`): eight baked segments,
/// then an openable obstacle within 14. Frozen prefers toward-dest
/// (`walkOpening.ts:127–136`); operator refinement uses the same
/// path-relevant counterfactual as unstick (toward-dest is weaker).
/// The route-less fallback leaves the opened passage to the next segment.
/// Positive `doorStepTicks` requests are refused: the native traveller does not delay the step.
pub(crate) struct WalkOpening {
    dest: WorldTile,
    radius: i32,
    obstacles: Vec<String>,
    segment: u32,
    phase: OpeningPhase,
    logs: VecDeque<String>,
    last_crossing: Option<(u64, u64)>,
    result: Option<bool>,
    waiting: bool,
}

impl WalkOpening {
    /// A walk-opening leg another family drives (frozen `Anchor.ts:121–124`).
    pub(crate) fn new(dest: WorldTile, radius: i32, obstacles: Vec<String>) -> Self {
        Self {
            dest,
            radius,
            obstacles,
            segment: 0,
            phase: OpeningPhase::NeedWalk,
            logs: VecDeque::new(),
            last_crossing: None,
            result: None,
            waiting: false,
        }
    }

    pub(crate) fn abort_walk(&self, cx: &mut Cx<'_>) {
        match &self.phase {
            OpeningPhase::Walking(walk) | OpeningPhase::Approach { walk, .. } => walk.abort(cx),
            _ => {}
        }
    }

    pub(crate) fn pop_log(&mut self) -> Option<String> {
        self.logs.pop_front()
    }

    fn queue_measured_crossing(&mut self) {
        let token = match &self.phase {
            OpeningPhase::Walking(walk) | OpeningPhase::Approach { walk, .. } => walk.token,
            _ => return,
        };
        observed::with(|scene| {
            let lens = scene.since_login();
            let Some(row) = lens.door_crossing() else {
                return;
            };
            let key = (row.request_id, row.open_sent);
            if row.request_id != token || self.last_crossing == Some(key) {
                return;
            }
            let (Some(opened), Some(stepped), Some(crossed)) = (
                row.opened.checked_sub(row.open_sent),
                row.stepped.checked_sub(row.open_sent),
                row.crossed.checked_sub(row.open_sent),
            ) else {
                return;
            };
            self.last_crossing = Some(key);
            self.logs.push_back(format!(
                "  crossed '{}' at ({},{}) (Open sent tick {}, open +{opened}, stepped +{stepped}, crossed +{crossed})",
                row.name, row.tile.x, row.tile.z, row.open_sent,
            ));
        });
    }

    /// `Some(result)` once the frozen `walkOpening` returned; `None` waits.
    pub(crate) fn advance(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        if interrupted(cx) {
            self.abort_walk(cx);
            self.logs
                .push_back("walk interrupted by a runtime event — yielding to the runtime".into());
            return Some(false);
        }
        // The arrival page can also carry the crossing that finished this segment.
        if cx.has(LOG) {
            self.queue_measured_crossing();
        }
        if arrived(self.dest, self.radius) {
            return Some(true);
        }
        loop {
            match std::mem::replace(&mut self.phase, OpeningPhase::NeedWalk) {
                OpeningPhase::NeedWalk => {
                    if self.segment >= OPENING_SEGMENTS {
                        return Some(arrived(self.dest, self.radius));
                    }
                    match Walk::begin_opening_segment(
                        self.dest,
                        self.radius,
                        BAKED_TIMEOUT_MS,
                        true,
                        cx,
                    ) {
                        Ok(walk) => {
                            self.phase = OpeningPhase::Walking(walk);
                            return None;
                        }
                        Err(done) => return Some(done),
                    }
                }
                OpeningPhase::Walking(walk) => match walk.step(cx) {
                    None => {
                        self.phase = OpeningPhase::Walking(walk);
                        return None;
                    }
                    Some(_) => {
                        if arrived(self.dest, self.radius) {
                            return Some(true);
                        }
                        let Some(me) = here() else {
                            return Some(false);
                        };
                        let Some(door) =
                            pick_opening_door(me, self.dest, self.radius, &self.obstacles)
                        else {
                            return Some(false);
                        };
                        let tile = loc_world(&door);
                        if let Some((stand, radius)) = crate::compat::reach_entity::door_walk(&door)
                        {
                            self.logs.push_back(format!(
                                "walking to {} at {},{} to open it",
                                door.name_or_empty(),
                                tile.x,
                                tile.z
                            ));
                            match Walk::begin_opening_segment(
                                stand,
                                radius,
                                OPENING_DOOR_WALK_MS,
                                false,
                                cx,
                            ) {
                                Ok(walk) => {
                                    self.phase = OpeningPhase::Approach { door: tile, walk };
                                    return None;
                                }
                                Err(true) => {
                                    self.phase = OpeningPhase::Open { door: tile };
                                }
                                Err(false) => return Some(false),
                            }
                        } else {
                            self.phase = OpeningPhase::Open { door: tile };
                        }
                    }
                },
                OpeningPhase::Approach { door, walk } => match walk.step(cx) {
                    None => {
                        self.phase = OpeningPhase::Approach { door, walk };
                        return None;
                    }
                    Some(_) => self.phase = OpeningPhase::Open { door },
                },
                OpeningPhase::Open { door } => {
                    let Some(shut) = shut_obstacle_at(door, &self.obstacles) else {
                        self.segment += 1;
                        continue;
                    };
                    let Some(op) = op_starting(&shut, "open") else {
                        self.segment += 1;
                        continue;
                    };
                    self.logs.push_back(format!(
                        "opening {} at {},{}",
                        shut.name_or_empty(),
                        door.x,
                        door.z
                    ));
                    emit_loc_open(&shut, &op, cx);
                    cx.clock().arm(OPEN_WAIT_MS);
                    self.phase = OpeningPhase::Wait { door };
                    return None;
                }
                OpeningPhase::Wait { door } => {
                    if shut_obstacle_at(door, &self.obstacles).is_none()
                        || cx.clock().bound_reached()
                    {
                        self.segment += 1;
                        continue;
                    }
                    self.phase = OpeningPhase::Wait { door };
                    return None;
                }
            }
        }
    }
}

impl Family for WalkOpening {
    const NAME: &'static str = "walk-opening";
    const CALLBACKS: &'static [&'static str] = &["log"];
    const SYNC_HOOKS: &'static [usize] = &[LOG];
    const KICK_ON_START: bool = true;
    const WALKING_OPERATION: bool = true;
    type Args = WalkOpeningArgs;
    type Output = bool;

    fn begin(args: WalkOpeningArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        if args
            .opts
            .and_then(|opts| opts.door_step_ticks)
            .is_some_and(|ticks| ticks > 0.0)
        {
            return Begin::Refuse(
                "positive doorStepTicks is not supported by the native traveller".into(),
            );
        }
        if interrupted(_cx) {
            return Begin::Done(false);
        }
        let dest = args.dest.world();
        let Some(_) = here() else {
            return Begin::Done(false);
        };
        if arrived(dest, args.radius) {
            return Begin::Done(true);
        }
        Begin::Run(Self::new(dest, args.radius, args.obstacles))
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        if cx.user_move_intent_interrupted() {
            self.abort_walk(cx);
            return Step::Done(false);
        }
        if let Some(Reply::Threw(thrown)) = cx.reply() {
            return Step::Fail(thrown);
        }
        loop {
            if let Some(line) = self.pop_log() {
                if cx.has(LOG) {
                    return Step::Call(Call {
                        hook: LOG,
                        args: vec![json!(line)],
                    });
                }
                continue;
            }
            if let Some(result) = self.result {
                return Step::Done(result);
            }
            if std::mem::take(&mut self.waiting) {
                return Step::Wait;
            }
            match self.advance(cx) {
                Some(result) => self.result = Some(result),
                None if self.logs.is_empty() => return Step::Wait,
                None => self.waiting = true,
            }
        }
    }
}

/// Frozen `DirectNavigator.walk` (`DirectNavigator.ts:9–26`): clamp the
/// target to 48 tiles around the player, `toLocal` it against the posted
/// scene window (false when there is no player tile or it falls outside),
/// and one scene click on the player's plane (`Input.walk(lx, lz)`).
fn scene_click(dest: WorldTile, cx: &mut Cx<'_>) -> bool {
    let Some(me) = here() else {
        return false;
    };
    let clamp = |value: i32, around: i32| {
        value.clamp(
            around.saturating_sub(SCENE_CLAMP_TILES),
            around.saturating_add(SCENE_CLAMP_TILES),
        )
    };
    let target = WorldTile {
        x: clamp(dest.x, me.x),
        z: clamp(dest.z, me.z),
        level: me.level,
    };
    let in_scene = crate::materialize::reach_query::with_view(|view| {
        let lx = target.x - view.base_x;
        let lz = target.z - view.base_z;
        view.available && lx >= 0 && lz >= 0 && lx < view.width && lz < view.height
    });
    if !in_scene {
        return false;
    }
    cx.emit(InteractReq::WalkTo {
        x: target.x,
        z: target.z,
        level: target.level,
    });
    true
}

#[derive(Deserialize)]
pub(crate) struct DirectClickArgs {
    dest: Tile,
}

/// Frozen synchronous `DirectNavigator.walk(dest)`: settles in its begin.
pub(crate) struct DirectClick;

impl Family for DirectClick {
    const NAME: &'static str = "direct-walk-click";
    type Args = DirectClickArgs;
    type Output = bool;

    fn begin(args: DirectClickArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Done(scene_click(args.dest.world(), cx))
    }

    fn step(&mut self, _cx: &mut Cx<'_>) -> Step<bool> {
        Step::Done(false)
    }
}

/// Frozen `DirectNavigator.walkTo` positional defaults (`DirectNavigator.ts:28`).
fn direct_radius() -> i32 {
    2
}

fn direct_timeout_ms() -> u64 {
    45_000
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DirectWalkArgs {
    dest: Tile,
    #[serde(default = "direct_radius")]
    radius: i32,
    #[serde(default = "direct_timeout_ms")]
    timeout_ms: u64,
}

/// Frozen `DirectNavigator.walkTo(dest, radius, timeoutMs)`
/// (`DirectNavigator.ts:28–54`): until the deadline, every two ticks,
/// arrival (`isArrived`) ends true; otherwise the scene click is reissued
/// when 2400 ms passed or the player did not move.
pub(crate) struct DirectWalk {
    dest: WorldTile,
    radius: i32,
    last_issued: Option<Instant>,
    last_tile: Option<WorldTile>,
    delay_left: u8,
}

impl DirectWalk {
    /// One frozen loop body after the deadline check.
    fn iterate(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        let Some(me) = here() else {
            return Some(false);
        };
        if arrived(self.dest, self.radius) {
            return Some(true);
        }
        let now = scene_now(cx);
        let stalled = self
            .last_tile
            .is_some_and(|last| last.x == me.x && last.z == me.z);
        let due = self.last_issued.is_none_or(|at| {
            now.saturating_duration_since(at) > Duration::from_millis(SCENE_RECLICK_MS)
        });
        if due || stalled {
            scene_click(self.dest, cx);
            self.last_issued = Some(now);
        }
        self.last_tile = Some(me);
        self.delay_left = SCENE_CHECK_TICKS;
        None
    }
}

impl Family for DirectWalk {
    const NAME: &'static str = "direct-walk";
    const WALKING_OPERATION: bool = true;
    type Args = DirectWalkArgs;
    type Output = bool;

    fn begin(args: DirectWalkArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        if interrupted(cx) {
            return Begin::Done(false);
        }
        // `while (performance.now() < deadline)` never runs a zero bound.
        if args.timeout_ms == 0 {
            return Begin::Done(false);
        }
        cx.clock().arm(args.timeout_ms);
        let mut walk = Self {
            dest: args.dest.world(),
            radius: args.radius,
            last_issued: None,
            last_tile: here(),
            delay_left: 0,
        };
        match walk.iterate(cx) {
            Some(done) => Begin::Done(done),
            None => Begin::Run(walk),
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        if interrupted(cx) {
            return Step::Done(false);
        }
        if self.delay_left > 1 {
            self.delay_left -= 1;
            return Step::Wait;
        }
        if cx.clock().bound_reached() {
            return Step::Done(false);
        }
        match self.iterate(cx) {
            Some(done) => Step::Done(done),
            None => Step::Wait,
        }
    }
}

const LOG: usize = 0;
const SUSTAIN: usize = 1;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::machine::{self, Called, Pending};
    use crate::materialize::callback_v8::HeldCallback;
    use crate::scene::observed::{self, WalkOutcome};
    use crate::scene::walk_wait;
    use serde_json::Value;

    pub(crate) struct NoJs;

    impl machine::Js for NoJs {
        fn queue_len(&mut self) -> usize {
            0
        }

        fn call(&mut self, _hook: Option<&HeldCallback>, _args: &[Value]) -> Called {
            panic!("no hook is held");
        }

        fn poll(&mut self, _pending: &Pending) -> Option<Reply> {
            panic!("no hook is held");
        }

        fn claimed(&mut self) -> bool {
            false
        }
    }

    pub(crate) fn reset() {
        observed::on_reset();
        machine::on_reset();
        walk_wait::on_reset();
        crate::scene::inspect_wait::on_reset();
        crate::materialize::reach_query::on_reset();
        machine::on_hold(false);
        reset_scene_time();
    }

    pub(crate) fn post_walk_outcome(
        seq: u64,
        token: u64,
        here: WorldTile,
        dest: WorldTile,
        radius: i32,
        failed: bool,
    ) {
        observed::post(seq, |post| {
            post.session(true)
                .local_player_motion(crate::wire::LOCAL_PLAYER_MOTION_STATIONARY)
                .here(observed::Tile {
                    x: here.x,
                    z: here.z,
                    level: here.level,
                })
                .walk_outcome(WalkOutcome {
                    seq,
                    generation: 0,
                    request_id: token,
                    failed,
                    tile: observed::Tile {
                        x: dest.x,
                        z: dest.z,
                        level: dest.level,
                    },
                    radius,
                    allow_teleports: false,
                    blocked: false,
                    ..WalkOutcome::default()
                });
        });
    }
}
