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
//!   its one re-walk: [`super::boat_fare::Recover`] after a baked pass that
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

mod doors;
mod opening;
mod outcome;
mod policy;
mod probe;
mod resilient;
mod resilient_walk;
mod single;
use doors::*;
pub use opening::*;
pub use outcome::*;
pub use policy::*;
pub use probe::*;
pub use resilient::*;
pub use resilient_walk::*;
pub use single::*;

use super::hook::{LOG, SUSTAIN};
use super::{with_reach_view, Host, Poll, TileArg};
use crate::hunt::scene::{with_scene, LocRef, Tile};
use crate::task::Start;
use api::line_of_sight::CollisionQuery;
use api::query::SceneQuery;
use api::snapshot::{SceneView, WorldTile};
use script::interact::{InspectAvoidWire, InteractReq};
use script::reach_rules;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

thread_local! {
    static LAST_OUTCOME: std::cell::Cell<Option<WalkExecutorOutcome>> =
        const { std::cell::Cell::new(None) };
}

/// Frozen `opts.timeoutMs ?? 90000` (`Traversal.ts:107`).
pub const BAKED_TIMEOUT_MS: u64 = 90_000;
/// Frozen `SCENE_TIMEOUT_MS` (`Traversal.ts:37,176–178`).
const SCENE_TIMEOUT_MS: u64 = 6_000;
/// Frozen direct-scene re-click interval (`DirectNavigator.ts:43–47`).
const SCENE_RECLICK_MS: u64 = 2_400;
const SCENE_CHECK_TICKS: u8 = 2;
const SCENE_CLAMP_TILES: i32 = 48;
/// Frozen `walkWithHops` / hop approach `attempts: 3`.
pub const HOP_ATTEMPTS: u32 = 3;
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

/// The most avoid rectangles one request may carry (the host inspect
/// bound, `route_inspect::MAX_AVOID`).
const MAX_AVOID: usize = 16;

/// Frozen ids accepted for compat `avoidZones`; their geometry is resolved
/// by host-play once the walk's endpoints and combat level are known.
const MAX_SAFE_JS_INTEGER: f64 = 9_007_199_254_740_991.0;
