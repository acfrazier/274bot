//! `Reach.entityOp`, `Reach.locOp` and the quest `walkWithHops`, ported
//! from frozen `Reach.ts` (`reachThroughDoors`, `clearBlockingDoor`) and
//! `primitives.ts` (`crossHops`, `hopLadder`) as [`crate::machine`]
//! families: `reach-entity-op`, `reach-loc-op` and `walk-hops`.
//!
//! For `entityOp` JavaScript passes the caller's `expect`, the frozen
//! attempt's `find` → `interact(op)` as one `interact` hook,
//! `find()?.tile()` as `target`, and `log`. For `locOp` it passes the
//! loc name/op/stand and the caller's `expect`, refusal predicate,
//! `log` and `sustain`. Rust owns the eight-round loop, the scene probe,
//! the "I can't reach that" check, opening closed barriers and walking
//! through open passages, ladder hops and every wait. Game actions are
//! the native loc and walk ops.

use crate::compat::walk::{Resilient, BAKED_TIMEOUT_MS, HOP_ATTEMPTS};
use crate::machine::{Begin, Call, Cx, Family, Reply, Step};
use crate::scene::observed::{self, SceneRow};
use script::interact::InteractReq;

use api::snapshot::WorldTile;
use script::reach_rules::{self, Target};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;

/// Frozen `REACH_DOOR_ATTEMPTS`.
const DOOR_ATTEMPTS: u32 = 8;
/// Frozen `PROBE_RADIUS`.
const PROBE_RADIUS: i32 = 10;
/// Frozen `towardDest` slack.
const TOWARD_SLACK: i32 = 4;
/// Door-open settle wait.
const DOOR_WAIT_MS: u64 = 5_000;
/// Frozen `openBlockingDoor` walk budget: `walkResilient(t, { attempts: 3,
/// timeoutMs: 30_000 })` (`Reach.ts:112–114`). The goal and radius come from
/// the shared `door_walk`, not the frozen fixed radius 1.
const DOOR_WALK_MS: u64 = 30_000;
const DOOR_WALK_ATTEMPTS: u32 = 3;
/// Frozen `Traversal.walkResilient` default baked timeout (`Traversal.ts:107`).
const WALK_MS: u64 = BAKED_TIMEOUT_MS;

/// Frozen `hopLadder` arrival wait.
const CLIMB_MS: u64 = 8_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
struct Tile {
    x: i32,
    z: i32,
    #[serde(default)]
    level: i32,
}

/// Frozen `isUnderground` / `needsHop` (`primitives.ts:51-56`), shared with
/// the native walk-hops tile rule below.
const UNDERGROUND_Z_MIN: f64 = 5_000.0;

pub(crate) fn is_underground_z(z: f64) -> bool {
    z >= UNDERGROUND_Z_MIN
}

pub(crate) fn needs_hop_z(here_z: f64, anchor_z: f64) -> bool {
    is_underground_z(here_z) != is_underground_z(anchor_z)
}
impl Tile {
    fn world(self) -> WorldTile {
        WorldTile {
            x: self.x,
            z: self.z,
            level: self.level,
        }
    }

    fn cheb(self, other: Tile) -> i32 {
        (self.x - other.x).abs().max((self.z - other.z).abs())
    }

    /// Frozen `Tile.distanceTo`: Chebyshev, far off another level.
    fn distance_to(self, other: Tile) -> i32 {
        let xz = self.cheb(other);
        if self.level != other.level {
            1_000_000 + xz
        } else {
            xz
        }
    }

    /// Frozen `isUnderground`.
    fn underground(self) -> bool {
        is_underground_z(f64::from(self.z))
    }
}

impl From<observed::Tile> for Tile {
    fn from(tile: observed::Tile) -> Self {
        Self {
            x: tile.x,
            z: tile.z,
            level: tile.level,
        }
    }
}

impl From<Tile> for observed::Tile {
    fn from(tile: Tile) -> Self {
        Self {
            x: tile.x,
            z: tile.z,
            level: tile.level,
        }
    }
}

/// The NPC footprint's nearest tile, measured from the local server tile.
fn footprint_tile(here: Tile, origin: Tile, size: i32) -> Option<Tile> {
    if size <= 0 || here.level != origin.level {
        return None;
    }
    let last = size - 1;
    Some(Tile {
        x: here.x.clamp(origin.x, origin.x.saturating_add(last)),
        z: here.z.clamp(origin.z, origin.z.saturating_add(last)),
        level: origin.level,
    })
}

fn footprint_distance(here: Tile, origin: Tile, size: i32) -> Option<i32> {
    npc_network_distance(here.world(), origin.world(), size)
}

/// Distance from the local server tile to the nearest tile in an NPC footprint.
pub(crate) fn npc_network_distance(here: WorldTile, origin: WorldTile, size: i32) -> Option<i32> {
    api::query::npc_footprint_distance(here, origin, size)
}

fn here() -> Option<Tile> {
    observed::with(|scene| {
        scene.since_login().here().map(|t| Tile {
            x: t.x,
            z: t.z,
            level: t.level,
        })
    })
}

fn locs() -> Vec<SceneRow> {
    observed::with(|scene| scene.since_login().locs().cloned().unwrap_or_default())
}

fn loc_tile(loc: &SceneRow) -> Tile {
    Tile {
        x: loc.x,
        z: loc.z,
        level: loc.level,
    }
}

/// The posted ops, without empty and `hidden` slots (frozen `actions()`).
fn ops(loc: &SceneRow) -> impl Iterator<Item = &str> {
    loc.actions
        .iter()
        .map(|op| &**op)
        .filter(|op| !op.is_empty() && *op != "hidden")
}

fn op_starting(loc: &SceneRow, prefix: &str) -> Option<String> {
    ops(loc)
        .find(|op| op.len() >= prefix.len() && op[..prefix.len()].eq_ignore_ascii_case(prefix))
        .map(str::to_string)
}

fn door_named(loc: &SceneRow) -> bool {
    let name = loc.name_or_empty().to_ascii_lowercase();
    name.contains("door") || name.contains("gate")
}

/// Frozen `isOpenableBarrier`.
fn openable_barrier(loc: &SceneRow) -> bool {
    door_named(loc) && !api::query::door_is_open(ops(loc)) && op_starting(loc, "open").is_some()
}

/// Frozen `isOpenBarrierLeaf`.
fn open_leaf(loc: &SceneRow) -> bool {
    door_named(loc) && api::query::door_is_open(ops(loc))
}

/// The nearest posted loc passing `keep` (frozen `.nearest()`).
fn nearest(keep: impl Fn(&SceneRow) -> bool) -> Option<SceneRow> {
    locs()
        .into_iter()
        .filter(|loc| keep(loc))
        .min_by_key(|loc| loc.distance)
}

/// Frozen `Loc.interact(op)`: the loc op on this exact row.
fn interact(loc: &SceneRow, op: &str, cx: &mut Cx<'_>) -> bool {
    if !ops(loc).any(|have| have.eq_ignore_ascii_case(op)) {
        return false;
    }
    cx.emit(InteractReq::Loc {
        x: loc.x,
        z: loc.z,
        level: loc.level,
        action: op.to_string(),
        id: Some(loc.id),
    });
    true
}

/// The entity of `size` on `tile` has no legal stand in the posted flood: the
/// engine's NPC operate rule finds none beside its rectangle
/// (`script::reach_rules::Target::reachable_in`). A flood that does not start
/// on the player's tile knows nothing, so nothing is blocked.
fn has_no_stand(tile: Tile, size: i32) -> bool {
    here().is_some_and(|here| {
        crate::materialize::reach_query::with_view(|view| {
            Target::npc_at(tile.world(), size).reachable_in(Some(view), here.world()) == Some(false)
        })
    })
}

/// Frozen `doorApproachable`: the door has a legal operating tile in the posted
/// flood (`script::reach_rules::wall_stand_reachable`).
pub(crate) fn door_approachable(door: &SceneRow) -> bool {
    crate::materialize::reach_query::with_view(|view| {
        reach_rules::wall_stand_reachable(
            view,
            loc_tile(door).world(),
            i32::from(door.shape),
            i32::from(door.angle),
        )
    })
}

/// The capability's door rule from the player's posted tile
/// (`script::reach_rules::door_walk`): `None` when the player operates the door
/// now, else the tile and radius to walk to first. A straight wall is operated
/// only from the sides the engine accepts, so a refused side walks to the
/// operating tile however near it is. With no posted tile nothing is
/// operable, and the walk goes to the door at radius one.
pub(crate) fn door_walk(door: &SceneRow) -> Option<(WorldTile, i32)> {
    let tile = loc_tile(door).world();
    let Some(here) = here() else {
        return Some((tile, 1));
    };
    crate::materialize::reach_query::with_view(|view| {
        reach_rules::door_walk(
            Some(view),
            here.world(),
            tile,
            i32::from(door.shape),
            i32::from(door.angle),
        )
    })
    .map(|(stand, radius)| (stand, i32::from(radius)))
}

/// Frozen `towardDest`.
fn toward_dest(door: Tile, here: Tile, dest: Tile) -> bool {
    door.cheb(dest) <= here.cheb(dest) + TOWARD_SLACK
}

/// Clear a closed barrier, or walk through an already-open passage.
struct Clear {
    toward: Tile,
    phase: ClearPhase,
}

enum ClearPhase {
    Start,
    PassageWalk { walk: Box<Resilient> },
    DoorWalk { door: Tile, walk: Box<Resilient> },
    DoorOpen { door: Tile },
    DoorWait { door: Tile },
}

impl Clear {
    fn new(toward: Tile) -> Self {
        Self {
            toward,
            phase: ClearPhase::Start,
        }
    }

    /// `Some(cleared)` once done; log lines go to `says`.
    fn step(&mut self, cx: &mut Cx<'_>, says: &mut VecDeque<String>) -> Option<bool> {
        loop {
            match std::mem::replace(&mut self.phase, ClearPhase::Start) {
                ClearPhase::Start => {
                    if let Some(done) = self.find_door(cx) {
                        return done;
                    }
                }
                ClearPhase::PassageWalk { mut walk } => {
                    let result = walk.step(cx);
                    while let Some(line) = walk.pop_log() {
                        says.push_back(line);
                    }
                    if let Some(ok) = result {
                        return Some(ok);
                    }
                    self.phase = ClearPhase::PassageWalk { walk };
                    return None;
                }
                ClearPhase::DoorWalk { door, mut walk } => {
                    let out = walk.step(cx);
                    while let Some(line) = walk.pop_log() {
                        says.push_back(line);
                    }
                    match out {
                        None => {
                            self.phase = ClearPhase::DoorWalk { door, walk };
                            return None;
                        }
                        Some(true) => self.phase = ClearPhase::DoorOpen { door },
                        Some(false) => return Some(false),
                    }
                }
                ClearPhase::DoorOpen { door } => {
                    let Some(shut) = shut_at(door) else {
                        return Some(true);
                    };
                    if door_walk(&shut).is_some() {
                        return Some(false);
                    }
                    let Some(op) = op_starting(&shut, "open") else {
                        return Some(false);
                    };
                    says.push_back(format!(
                        "reach: opening blocking '{}' at ({},{})",
                        shut.name_or_empty(),
                        door.x,
                        door.z
                    ));
                    if !interact(&shut, &op, cx) {
                        return Some(false);
                    }
                    cx.clock().arm(DOOR_WAIT_MS);
                    self.phase = ClearPhase::DoorWait { door };
                    return None;
                }
                ClearPhase::DoorWait { door } => {
                    if shut_at(door).is_none() {
                        return Some(true);
                    }
                    if cx.clock().bound_reached() {
                        return Some(false);
                    }
                    self.phase = ClearPhase::DoorWait { door };
                    return None;
                }
            }
        }
    }

    /// The door-approach walk this clear has armed ([`Resilient::release`]).
    fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            ClearPhase::DoorWalk { walk, .. } | ClearPhase::PassageWalk { walk } => walk.release(),
            _ => None,
        }
    }

    /// Frozen `openBlockingDoor` up to its walk. `Some` is the step's
    /// answer (no door: `Some(Some(false))`; walking: `Some(None)`); `None`
    /// goes straight on to the open click.
    fn find_door(&mut self, cx: &mut Cx<'_>) -> Option<Option<bool>> {
        let Some(here) = here() else {
            return Some(Some(false));
        };
        let toward = self.toward;
        let Some(door) = nearest(|loc| {
            openable_barrier(loc)
                && loc.distance <= 6
                && toward_dest(loc_tile(loc), here, toward)
                && door_approachable(loc)
        }) else {
            if nearest(|loc| {
                open_leaf(loc) && loc.distance <= 6 && toward_dest(loc_tile(loc), here, toward)
            })
            .is_none()
            {
                return Some(Some(false));
            }
            let walk = Resilient::new(
                toward.world(),
                1,
                DOOR_WALK_MS,
                Some(DOOR_WALK_ATTEMPTS),
                false,
            );
            return match walk.start(cx) {
                Ok(walk) => {
                    self.phase = ClearPhase::PassageWalk {
                        walk: Box::new(walk),
                    };
                    Some(None)
                }
                Err(_) => Some(Some(false)),
            };
        };
        // The shared capability's approach: its tile and radius, and no walk
        // when the player already operates the door from where it stands.
        let walk_goal = door_walk(&door);
        let door = loc_tile(&door);
        let Some((stand, radius)) = walk_goal else {
            self.phase = ClearPhase::DoorOpen { door };
            return None;
        };
        match Resilient::new(stand, radius, DOOR_WALK_MS, Some(DOOR_WALK_ATTEMPTS), false).start(cx)
        {
            Ok(walk) => {
                self.phase = ClearPhase::DoorWalk {
                    door,
                    walk: Box::new(walk),
                };
                return Some(None);
            }
            Err(false) => return Some(Some(false)),
            Err(true) => {}
        }

        self.phase = ClearPhase::DoorOpen { door };
        None
    }
}

/// The shut barrier on `door`'s x/z (frozen compares x and z only).
fn shut_at(door: Tile) -> Option<SceneRow> {
    nearest(|loc| loc.x == door.x && loc.z == door.z && openable_barrier(loc))
}

/// A `{x, z, level}` a callback returned.
fn tile_of(value: &Value) -> Option<Tile> {
    serde_json::from_value(value.clone()).ok()
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// The last posted chat line's seq (frozen `GameMessages.mark()`).
pub(crate) fn chat_mark() -> i32 {
    observed::with(|scene| {
        scene
            .since_login()
            .chat_lines()
            .and_then(|lines| lines.iter().map(|line| line.seq).max())
            .unwrap_or(0)
    })
}

/// Frozen `sawSince(mark, CANT_REACH)` ([`crate::shop_open::is_cant_reach`]).
fn saw_cant_reach(mark: i32) -> bool {
    observed::with(|scene| {
        scene.since_login().chat_lines().is_some_and(|lines| {
            lines
                .iter()
                .any(|line| line.seq > mark && script::shop_open::is_cant_reach(&line.text))
        })
    })
}

/// What one advance decided (the same shape as partner-trade's).
enum Next {
    Continue,
    Wait,
    Done(&'static str),
    Call(usize, Vec<Value>),
}

/// Queued `log` lines, written in order before the state goes on.
#[derive(Default)]
struct Logger {
    lines: VecDeque<String>,
    writing: bool,
}

const EXPECT: usize = 0;
const INTERACT: usize = 1;
const TARGET: usize = 2;
const LOG: usize = 3;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EntityOpArgs {
    #[serde(default)]
    expect_ms: Option<u64>,
    #[serde(default)]
    what: String,
    #[serde(default)]
    open_when_unreachable: bool,
}

enum Phase {
    Top,
    ProbeExpect,
    ProbeTarget,
    AttemptExpect,
    AttemptInteract,
    Watch,
    WatchExpect,
    AfterExpect,
    CantReachTarget,
    Clearing { clear: Clear, cant_reach: bool },
    RetryTick,
}

/// One frozen `Reach.entityOp` (`reachThroughDoors` with
/// `retryAfterTimeout` false).
pub(crate) struct EntityOp {
    phase: Phase,
    round: u32,
    mark: i32,
    expect_ms: u64,
    what: String,
    probe: bool,
    logger: Logger,
    after: Option<Next>,
}

impl Family for EntityOp {
    const NAME: &'static str = "reach-entity-op";
    const CALLBACKS: &'static [&'static str] = &["expect", "interact", "target", "log"];
    /// Frozen calls `expect()`, the target closure and `log` without
    /// `await` (a promise from `expect` is truthy); only
    /// `await entity.interact(op)` is awaited.
    const SYNC_HOOKS: &'static [usize] = &[EXPECT, TARGET, LOG];
    /// The first `expect()` and click run in the caller's turn.
    const KICK_ON_START: bool = true;
    type Args = EntityOpArgs;
    /// `done`, `retry` or `unreachable`.
    type Output = &'static str;

    fn begin(args: EntityOpArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            phase: Phase::Top,
            round: 0,
            mark: 0,
            expect_ms: args.expect_ms.unwrap_or(5_000),
            what: args.what,
            probe: args.open_when_unreachable,
            logger: Logger::default(),
            after: None,
        })
    }

    /// A superseded reach stops the door approach it armed.
    fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            Phase::Clearing { clear, .. } => clear.release(),
            _ => None,
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<&'static str> {
        let mut reply = match cx.reply() {
            Some(Reply::Threw(thrown)) => return Step::Fail(thrown),
            Some(Reply::Value(value)) => Some(value),
            None => None,
        };
        if std::mem::take(&mut self.logger.writing) {
            reply = None;
        }
        loop {
            if let Some(line) = self.logger.lines.pop_front() {
                if !cx.has(LOG) {
                    continue;
                }
                self.logger.writing = true;
                return Step::Call(Call {
                    hook: LOG,
                    args: vec![json!(line)],
                });
            }
            let next = match self.after.take() {
                Some(next) => next,
                None => self.advance(reply.take(), cx),
            };
            if !self.logger.lines.is_empty() && !matches!(next, Next::Continue) {
                self.after = Some(next);
                continue;
            }
            match next {
                Next::Continue => {}
                Next::Wait => return Step::Wait,
                Next::Done(status) => return Step::Done(status),
                Next::Call(hook, args) => return Step::Call(Call { hook, args }),
            }
        }
    }
}

impl EntityOp {
    fn call(&mut self, phase: Phase, hook: usize) -> Next {
        self.phase = phase;
        Next::Call(hook, Vec::new())
    }

    fn advance(&mut self, reply: Option<Value>, cx: &mut Cx<'_>) -> Next {
        let value = reply.unwrap_or(Value::Null);
        match std::mem::replace(&mut self.phase, Phase::Top) {
            Phase::Top => {
                if self.round >= DOOR_ATTEMPTS {
                    return Next::Done("retry");
                }
                if self.probe {
                    return self.call(Phase::ProbeExpect, EXPECT);
                }
                self.attempt()
            }
            Phase::ProbeExpect => {
                if truthy(&value) {
                    return self.attempt();
                }
                self.call(Phase::ProbeTarget, TARGET)
            }
            Phase::ProbeTarget => {
                let blocked = tile_of(&value).filter(|blocked| {
                    here().is_some_and(|here| {
                        blocked.level == here.level
                            && here.cheb(*blocked) <= PROBE_RADIUS
                            && has_no_stand(*blocked, 1)
                    })
                });
                match blocked {
                    Some(blocked) => {
                        self.phase = Phase::Clearing {
                            clear: Clear::new(blocked),
                            cant_reach: false,
                        };
                        Next::Continue
                    }
                    None => self.attempt(),
                }
            }
            Phase::AttemptExpect => {
                if truthy(&value) {
                    return self.dispatched(cx);
                }
                self.call(Phase::AttemptInteract, INTERACT)
            }
            Phase::AttemptInteract => {
                if truthy(&value) {
                    return self.dispatched(cx);
                }
                // Not dispatched: one tick, then the caller decides.
                self.phase = Phase::RetryTick;
                Next::Wait
            }
            Phase::Watch => self.call(Phase::WatchExpect, EXPECT),
            Phase::WatchExpect => {
                if truthy(&value) || saw_cant_reach(self.mark) || cx.clock().bound_reached() {
                    return self.call(Phase::AfterExpect, EXPECT);
                }
                self.phase = Phase::Watch;
                Next::Wait
            }
            Phase::AfterExpect => {
                if truthy(&value) {
                    return Next::Done("done");
                }
                if saw_cant_reach(self.mark) {
                    return self.call(Phase::CantReachTarget, TARGET);
                }
                Next::Done("retry")
            }
            Phase::CantReachTarget => match tile_of(&value) {
                Some(toward) => {
                    self.phase = Phase::Clearing {
                        clear: Clear::new(toward),
                        cant_reach: true,
                    };
                    Next::Continue
                }
                None => self.unreachable(None),
            },
            Phase::Clearing {
                mut clear,
                cant_reach,
            } => match clear.step(cx, &mut self.logger.lines) {
                None => {
                    self.phase = Phase::Clearing { clear, cant_reach };
                    Next::Wait
                }
                Some(true) => {
                    self.round += 1;
                    Next::Continue
                }
                Some(false) if cant_reach => self.unreachable(Some(clear.toward)),
                Some(false) => self.attempt(),
            },
            Phase::RetryTick => Next::Done("retry"),
        }
    }

    fn attempt(&mut self) -> Next {
        self.mark = chat_mark();
        self.call(Phase::AttemptExpect, EXPECT)
    }

    fn dispatched(&mut self, cx: &mut Cx<'_>) -> Next {
        cx.clock().arm(self.expect_ms);
        self.phase = Phase::Watch;
        Next::Wait
    }

    fn unreachable(&mut self, toward: Option<Tile>) -> Next {
        self.logger
            .lines
            .push_back(unreachable_line(&self.what, toward));
        Next::Done("unreachable")
    }
}

const LOC_EXPECT: usize = 0;
const LOC_REFUSED: usize = 1;
const LOC_LOG: usize = 2;
const LOC_SUSTAIN: usize = 3;

/// Frozen `LOC_SCENE_MS` (`Reach.ts:71`).
const LOC_SCENE_MS: u64 = 3_000;
/// Frozen close-in / stand walk bound (`Reach.ts:62, 247`).
const LOC_WALK_MS: u64 = 90_000;
/// Frozen close-in and stand `walkResilient` `attempts` (`Reach.ts:62, 247`).
const LOC_WALK_ATTEMPTS: u32 = 4;
const LOC_CLOSE_IN_RADIUS: i32 = 2;
const LOC_STAND_RADIUS: i32 = 1;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LocOpArgs {
    #[serde(default)]
    name: String,
    #[serde(default)]
    op: String,
    near: Tile,
    #[serde(default)]
    within: Option<f64>,
    #[serde(default)]
    id: Option<i32>,
    /// Any JSON value: frozen `delayUntil(cond, expectMs)` arms a bound only
    /// for `expectMs > 0` (`Execution.ts:19-21`), so zero, a negative or a
    /// non-number waits without one, and a fractional value is kept.
    #[serde(default = "loc_expect_ms_default")]
    expect_ms: Value,
}

/// Frozen `opts.expectMs ?? 12_000` (`Reach.ts:258`).
fn loc_expect_ms_default() -> Value {
    json!(12_000)
}

/// The watch window in whole milliseconds, rounded up so a positive window
/// stays positive; `None` waits without a bound.
fn loc_expect_window(expect_ms: &Value) -> Option<u64> {
    expect_ms
        .as_f64()
        .filter(|ms| *ms > 0.0)
        .map(|ms| ms.ceil() as u64)
}

enum LocPhase {
    /// Frozen `sceneSettled` wait (`Reach.ts:76–82, 244`).
    SceneSettle,
    /// Frozen `closeIn` (`Reach.ts:61–68`).
    CloseIn(Box<Resilient>),
    /// Frozen stand walk before the op (`Reach.ts:247–251`).
    WalkStand(Box<Resilient>),
    Top,
    Watch,
    WatchExpect,
    WatchRefused,
    AfterExpect,
    AfterRefused,
    Clearing {
        clear: Clear,
    },
    /// Frozen `delayTicks(1)` before the next round.
    NextRound,
}

/// One frozen `Reach.locOp` (`Reach.ts:236–266`): walk to the stand, then
/// `reachThroughDoors` with retry after a timeout and the caller's refusal
/// pattern. JavaScript passes the caller's `expect`, a `refused(mark)`
/// predicate over its own game-message pattern, `log` and `sustain`; Rust
/// owns the loc find, both walks, the click, the eight rounds and every
/// wait. Game actions are the native loc and walk ops.
pub(crate) struct LocOp {
    phase: LocPhase,
    name: String,
    op: String,
    near: Tile,
    within: f64,
    id: Option<i32>,
    /// `None`: frozen `delayUntil` without a timeout.
    expect_ms: Option<u64>,
    round: u32,
    /// Host chat-line `seq` at the click, for [`saw_cant_reach`].
    mark: i32,
    /// Native `GameMessages` mark at the click, for the script's own
    /// `refused(mark)` (`GameMessages.sawSince`). The two sequences differ:
    /// the native one counts only recorded game messages from 1.
    messages_mark: f64,
    logger: Logger,
    after: Option<Next>,
    /// `Sustain.run()` already ran for this ladder pass.
    pumped: bool,
    /// The pending reply settles a sustain call, not a decision.
    sustained: bool,
}

/// Frozen `locOp`'s `find()` (`Reach.ts:238–243`): the nearest posted loc
/// row with this name, this op among its actions, within reach, and the
/// exact id when one was given.
fn find_loc(name: &str, op: &str, within: f64, id: Option<i32>) -> Option<SceneRow> {
    let want_name = name.trim().to_lowercase();
    let want_op = op.to_lowercase();
    nearest(|loc| {
        f64::from(loc.distance) <= within
            && id.is_none_or(|id| loc.id == id)
            && loc
                .name
                .as_deref()
                .is_some_and(|have| have.trim().to_lowercase() == want_name)
            && ops(loc).any(|have| have.to_lowercase() == want_op)
    })
}

impl Family for LocOp {
    const NAME: &'static str = "reach-loc-op";
    /// A new reach replaces the one in flight.
    const EXCLUSIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &["expect", "refused", "log", "sustain"];
    /// Frozen calls `expect()`, the refusal check and `log` without
    /// `await`; only `await Sustain.run()` inside the walk ladder is
    /// awaited (`Traversal.ts:130`).
    const SYNC_HOOKS: &'static [usize] = &[LOC_EXPECT, LOC_REFUSED, LOC_LOG];
    type Args = LocOpArgs;
    /// `done`, `retry` or `unreachable`.
    type Output = &'static str;

    fn begin(args: LocOpArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        let mut reach = Self {
            // Replaced by `start` before the row runs.
            phase: LocPhase::Top,
            name: args.name,
            op: args.op,
            near: args.near,
            within: args.within.unwrap_or(10.0),
            id: args.id,
            expect_ms: loc_expect_window(&args.expect_ms),
            round: 0,
            mark: 0,
            messages_mark: 0.0,
            logger: Logger::default(),
            after: None,
            pumped: false,
            sustained: false,
        };
        match reach.start(cx) {
            Some(status) => Begin::Done(status),
            None => Begin::Run(reach),
        }
    }

    /// A superseded reach stops the walk it armed.
    fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            LocPhase::CloseIn(walk) | LocPhase::WalkStand(walk) => walk.release(),
            LocPhase::Clearing { clear } => clear.release(),
            _ => None,
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<&'static str> {
        let mut reply = match cx.reply() {
            Some(Reply::Threw(thrown)) => return Step::Fail(thrown),
            Some(Reply::Value(value)) => Some(value),
            None => None,
        };
        if std::mem::take(&mut self.logger.writing) || std::mem::take(&mut self.sustained) {
            reply = None;
        }
        loop {
            if let Some(line) = self.logger.lines.pop_front() {
                if !cx.has(LOC_LOG) {
                    continue;
                }
                self.logger.writing = true;
                return Step::Call(Call {
                    hook: LOC_LOG,
                    args: vec![json!(line)],
                });
            }
            let walking = matches!(self.phase, LocPhase::CloseIn(_) | LocPhase::WalkStand(_));
            if walking && !self.pumped && self.after.is_none() && cx.has(LOC_SUSTAIN) {
                self.pumped = true;
                self.sustained = true;
                return Step::Call(Call {
                    hook: LOC_SUSTAIN,
                    args: Vec::new(),
                });
            }
            let next = match self.after.take() {
                Some(next) => next,
                None => self.advance(reply.take(), cx),
            };
            if !self.logger.lines.is_empty() && !matches!(next, Next::Continue) {
                self.after = Some(next);
                continue;
            }
            match next {
                Next::Continue => {}
                Next::Wait => {
                    self.pumped = false;
                    return Step::Wait;
                }
                Next::Done(status) => return Step::Done(status),
                Next::Call(hook, args) => return Step::Call(Call { hook, args }),
            }
        }
    }
}

impl LocOp {
    fn find(&self) -> Option<SceneRow> {
        find_loc(&self.name, &self.op, self.within, self.id)
    }

    /// Frozen `Traversal.walkResilient(near, { radius, attempts: 4,
    /// timeoutMs: 90_000, log })` (`Reach.ts:62, 247`). `Err` when it ended
    /// before a walk (arrived, or no posted tile).
    fn ladder(&self, radius: i32, cx: &mut Cx<'_>) -> Result<Resilient, bool> {
        Resilient::new(
            self.near.world(),
            radius,
            LOC_WALK_MS,
            Some(LOC_WALK_ATTEMPTS),
            false,
        )
        .start(cx)
    }

    /// `Some(status)` when the reach settled before any wait.
    fn start(&mut self, cx: &mut Cx<'_>) -> Option<&'static str> {
        if self.find().is_some() {
            return self.stand(cx);
        }
        // Frozen `sceneSettled`: only a stand already reached re-asks the
        // scene; anything else closes in at once (`Reach.ts:76–82`).
        let settled_stand = here().is_some_and(|here| {
            here.level == self.near.level && f64::from(here.cheb(self.near)) <= self.within
        });
        if settled_stand {
            cx.clock().arm(LOC_SCENE_MS);
            self.phase = LocPhase::SceneSettle;
            return None;
        }
        self.close_in(cx)
    }

    fn close_in(&mut self, cx: &mut Cx<'_>) -> Option<&'static str> {
        match self.ladder(LOC_CLOSE_IN_RADIUS, cx) {
            Ok(walk) => {
                self.phase = LocPhase::CloseIn(Box::new(walk));
                None
            }
            // `closeIn` is `retry` unless the ladder said unreachable,
            // which a walk that never started cannot.
            Err(_) => Some("retry"),
        }
    }

    /// The frozen stand walk, then the doors loop (`Reach.ts:247–266`).
    fn stand(&mut self, cx: &mut Cx<'_>) -> Option<&'static str> {
        let at_stand = here().is_some_and(|here| {
            here.level == self.near.level && here.cheb(self.near) <= LOC_STAND_RADIUS
        });
        if !at_stand {
            if let Ok(walk) = self.ladder(LOC_STAND_RADIUS, cx) {
                self.phase = LocPhase::WalkStand(Box::new(walk));
                return None;
            }
        }
        self.phase = LocPhase::Top;
        None
    }

    fn call(&mut self, phase: LocPhase, hook: usize, args: Vec<Value>) -> Next {
        self.phase = phase;
        Next::Call(hook, args)
    }

    fn advance(&mut self, reply: Option<Value>, cx: &mut Cx<'_>) -> Next {
        let value = reply.unwrap_or(Value::Null);
        match std::mem::replace(&mut self.phase, LocPhase::Top) {
            LocPhase::SceneSettle => {
                if self.find().is_some() {
                    if let Some(status) = self.stand(cx) {
                        return Next::Done(status);
                    }
                    return Next::Continue;
                }
                if cx.clock().bound_reached() {
                    if let Some(status) = self.close_in(cx) {
                        return Next::Done(status);
                    }
                    return Next::Continue;
                }
                self.phase = LocPhase::SceneSettle;
                Next::Wait
            }
            LocPhase::CloseIn(mut walk) => {
                let out = walk.step(cx);
                let unreachable = walk.unreachable();
                while let Some(line) = walk.pop_log() {
                    self.logger.lines.push_back(line);
                }
                match out {
                    None => {
                        self.phase = LocPhase::CloseIn(walk);
                        Next::Wait
                    }
                    Some(false) if unreachable => {
                        self.logger.lines.push_back(format!(
                            "reach: hint ({},{},{}) is unreachable",
                            self.near.x, self.near.z, self.near.level
                        ));
                        Next::Done("unreachable")
                    }
                    Some(_) => Next::Done("retry"),
                }
            }
            LocPhase::WalkStand(mut walk) => {
                let out = walk.step(cx);
                let unreachable = walk.unreachable();
                while let Some(line) = walk.pop_log() {
                    self.logger.lines.push_back(line);
                }
                match out {
                    None => {
                        self.phase = LocPhase::WalkStand(walk);
                        Next::Wait
                    }
                    Some(false) if unreachable => {
                        self.logger.lines.push_back(format!(
                            "reach: stand ({},{},{}) unreachable",
                            self.near.x, self.near.z, self.near.level
                        ));
                        Next::Done("unreachable")
                    }
                    Some(_) => {
                        self.phase = LocPhase::Top;
                        Next::Continue
                    }
                }
            }
            LocPhase::Top => {
                if self.round >= DOOR_ATTEMPTS {
                    return Next::Done("retry");
                }
                self.attempt(cx)
            }
            LocPhase::Watch => self.call(LocPhase::WatchExpect, LOC_EXPECT, Vec::new()),
            LocPhase::WatchExpect => {
                if truthy(&value) || saw_cant_reach(self.mark) || cx.clock().bound_reached() {
                    return self.call(LocPhase::AfterExpect, LOC_EXPECT, Vec::new());
                }
                if cx.has(LOC_REFUSED) {
                    return self.call(
                        LocPhase::WatchRefused,
                        LOC_REFUSED,
                        vec![json!(self.messages_mark)],
                    );
                }
                self.phase = LocPhase::Watch;
                Next::Wait
            }
            LocPhase::WatchRefused => {
                if truthy(&value) {
                    return self.call(LocPhase::AfterExpect, LOC_EXPECT, Vec::new());
                }
                self.phase = LocPhase::Watch;
                Next::Wait
            }
            LocPhase::AfterExpect => {
                if truthy(&value) {
                    return Next::Done("done");
                }
                if cx.has(LOC_REFUSED) {
                    return self.call(
                        LocPhase::AfterRefused,
                        LOC_REFUSED,
                        vec![json!(self.messages_mark)],
                    );
                }
                self.after_refusal()
            }
            LocPhase::AfterRefused => {
                if truthy(&value) {
                    // The script said no, and re-sending the same click
                    // can't change the gate it is keyed on (`Reach.ts:189–191`).
                    self.logger.lines.push_back(format!(
                        "reach: '{}' refused the op \u{2014} not retrying",
                        self.name
                    ));
                    return Next::Done("retry");
                }
                self.after_refusal()
            }
            LocPhase::Clearing { mut clear } => match clear.step(cx, &mut self.logger.lines) {
                None => {
                    self.phase = LocPhase::Clearing { clear };
                    Next::Wait
                }
                Some(true) => {
                    self.round += 1;
                    Next::Continue
                }
                Some(false) => {
                    self.logger
                        .lines
                        .push_back(unreachable_line(&self.name, Some(clear.toward)));
                    Next::Done("unreachable")
                }
            },
            LocPhase::NextRound => {
                self.round += 1;
                Next::Continue
            }
        }
    }

    /// Frozen `mark` + the loc attempt (`Reach.ts:179–186, 252–256`). Each
    /// check reads the sequence its own mark came from.
    fn attempt(&mut self, cx: &mut Cx<'_>) -> Next {
        self.mark = chat_mark();
        self.messages_mark = cx.game_messages_mark();
        let dispatched = match self.find() {
            Some(loc) => interact(&loc, &self.op, cx),
            None => false,
        };
        if dispatched {
            // A window past any representable instant never ends either.
            let clock = cx.clock();
            clock.deadline = self.expect_ms.and_then(|ms| {
                clock
                    .now()
                    .checked_add(std::time::Duration::from_millis(ms))
            });
            self.phase = LocPhase::Watch;
            return Next::Wait;
        }
        // Not dispatched: one tick, then the next round.
        self.phase = LocPhase::NextRound;
        Next::Wait
    }

    /// After the refusal check: a can't-reach clears its door, anything
    /// else ends the round (`Reach.ts:193–208`).
    fn after_refusal(&mut self) -> Next {
        if saw_cant_reach(self.mark) {
            return match self.find() {
                Some(loc) => {
                    self.phase = LocPhase::Clearing {
                        clear: Clear::new(loc_tile(&loc)),
                    };
                    Next::Continue
                }
                None => {
                    self.logger
                        .lines
                        .push_back(unreachable_line(&self.name, None));
                    Next::Done("unreachable")
                }
            };
        }
        self.phase = LocPhase::NextRound;
        Next::Wait
    }
}

/// Frozen `reachThroughDoors`' unreachable log (`Reach.ts:195`).
fn unreachable_line(what: &str, toward: Option<Tile>) -> String {
    let (x, z) = toward.map_or(("undefined".into(), "undefined".into()), |t| {
        (t.x.to_string(), t.z.to_string())
    });
    format!(
        "reach: '{what}' at ({x},{z}): server can't reach it and no door in front to open or walk through (unreachable)"
    )
}

/// What an [`NpcReach`] waits for after its Talk click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TalkExpect {
    /// Frozen `ChatDialog.isOpen() || ChatDialog.canContinue()`
    /// (`primitives.ts:228`, `Reach.ts:295`).
    DialogReady,
    /// A dialogue the click produced: ready, and the chat modal differs from
    /// the one posted at the click, or opened from none, or Continue
    /// appeared. Armed at every click (reach-npc-dialog's `fresh_ready`).
    FreshDialog,
}

/// Frozen `reachThroughDoors` parameters (`Reach.ts:156–166`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct NpcReachOpts {
    pub(crate) expect: TalkExpect,
    pub(crate) expect_ms: u64,
    /// Frozen `retryAfterTimeout`: `Reach.entityOp` passes false,
    /// `Reach.npcDialog` true.
    pub(crate) retry_after_timeout: bool,
    /// Frozen `probeUnreachable` (`openWhenUnreachable`).
    pub(crate) probe_unreachable: bool,
    /// Frozen `Reach.entityOp`'s attempt answers dispatched without a click
    /// when `expect()` already holds (`Reach.ts:218–220`); `npcDialog`'s
    /// attempt always clicks (`Reach.ts:289–292`).
    pub(crate) skip_click_when_expected: bool,
}

enum NpcReachPhase {
    Top,
    Watch,
    Clearing {
        clear: Clear,
        cant_reach: bool,
    },
    /// Frozen `delayTicks(1)` before the next round (`retryAfterTimeout`).
    NextRound,
    /// Frozen `delayTicks(1)` after an undispatched attempt, then `retry`.
    RetryTick,
}

/// One NPC's Talk op through frozen `reachThroughDoors` (`Reach.ts:156–211`):
/// up to [`DOOR_ATTEMPTS`] rounds of the optional scene probe (a target
/// within [`PROBE_RADIUS`] the scene cannot reach clears a blocking door
/// first), the click on the nearest `npc` row with a talk op, the expect /
/// "I can't reach that" wait, and the door clear after a can't-reach.
/// Embeddable: `step` once per tick until it answers `done`, `retry` or
/// `unreachable`; log lines queue for [`NpcReach::pop_log`].
pub(crate) struct NpcReach {
    npc: String,
    opts: NpcReachOpts,
    phase: NpcReachPhase,
    round: u32,
    mark: i32,
    armed_modal: i32,
    armed_continue: bool,
    logs: VecDeque<String>,
}

/// The nearest posted talkable NPC, selected by its nearest network-footprint tile.
pub(crate) struct TalkRow {
    name: String,
    action: String,
    index: i32,
    tile: Tile,
    size: i32,
}

impl TalkRow {
    /// The network-footprint tile nearest the current local server tile.
    pub(crate) fn world_tile(&self) -> WorldTile {
        here()
            .and_then(|here| footprint_tile(here, self.tile, self.size))
            .unwrap_or(self.tile)
            .world()
    }

    /// The NPC's rectangle for the reach rules.
    pub(crate) fn target(&self) -> Target<'static> {
        Target::npc_at(self.world_tile(), self.size)
    }
}

fn npc_name_matches(name: Option<&str>, want: &str) -> bool {
    name.is_some_and(|name| name.trim().eq_ignore_ascii_case(want))
}

/// Select a talkable NPC by the distance from the local server tile to its footprint.
pub(crate) fn talk_row(npc: &str) -> Option<TalkRow> {
    let want = npc.trim();
    if want.is_empty() {
        return None;
    }
    observed::with(|scene| {
        let session = scene.since_login();
        let here = Tile::from(session.here()?);
        let rows = session.npcs()?;
        rows.iter()
            .filter_map(|row| {
                let tile = Tile::from(row.network_tile()?);
                let distance = footprint_distance(here, tile, row.size)?;
                let op = crate::compat::dialog::talk_op(&row.actions)?;
                Some((row, op, tile, distance))
            })
            .filter(|(row, _, _, _)| npc_name_matches(row.name.as_deref(), want))
            .min_by_key(|(_, _, _, distance)| *distance)
            .map(|(row, op, tile, _)| TalkRow {
                name: row.name.as_deref().unwrap_or_default().to_string(),
                action: op.to_string(),
                index: row.index,
                tile,
                size: row.size,
            })
    })
}

/// The closest tile in the network footprint for a talkable NPC.
pub(crate) fn nearest_npc_tile(npc: &str) -> Option<WorldTile> {
    talk_row(npc).map(|row| row.world_tile())
}
/// Whether a posted `npc` row has a talk op (frozen `openDialogue`'s `find()`).
pub(crate) fn npc_talkable(npc: &str) -> bool {
    nearest_npc_tile(npc).is_some()
}

/// The posted chat modal id and Continue flag.
pub(crate) fn chat_state() -> (i32, bool) {
    observed::with(|scene| {
        let session = scene.since_login();
        (
            session.chat_modal_id().unwrap_or(-1),
            session.chat_continue().unwrap_or(false),
        )
    })
}

impl NpcReach {
    pub(crate) fn new(npc: &str, opts: NpcReachOpts) -> Self {
        Self {
            npc: npc.to_string(),
            opts,
            phase: NpcReachPhase::Top,
            round: 0,
            mark: 0,
            armed_modal: -1,
            armed_continue: false,
            logs: VecDeque::new(),
        }
    }

    pub(crate) fn pop_log(&mut self) -> Option<String> {
        self.logs.pop_front()
    }

    /// The host walk a door clear of this reach has armed, as the op that
    /// stops it ([`Resilient::release`]).
    pub(crate) fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            NpcReachPhase::Clearing { clear, .. } => clear.release(),
            _ => None,
        }
    }

    fn expect(&self) -> bool {
        let (modal, cont) = chat_state();
        let ready = modal != -1 || cont;
        match self.opts.expect {
            TalkExpect::DialogReady => ready,
            TalkExpect::FreshDialog => {
                ready
                    && (modal != self.armed_modal
                        || (modal != -1 && self.armed_modal == -1)
                        || (cont && !self.armed_continue))
            }
        }
    }

    /// `Some(status)` once done: `done`, `retry` or `unreachable`.
    pub(crate) fn step(&mut self, cx: &mut Cx<'_>) -> Option<&'static str> {
        loop {
            match std::mem::replace(&mut self.phase, NpcReachPhase::Top) {
                NpcReachPhase::Top => {
                    if self.round >= DOOR_ATTEMPTS {
                        return Some("retry");
                    }
                    if self.opts.probe_unreachable && !self.expect() {
                        let blocked = talk_row(&self.npc).and_then(|row| {
                            let here = here()?;
                            let distance = footprint_distance(here, row.tile, row.size)?;
                            let target = footprint_tile(here, row.tile, row.size)?;
                            (distance <= PROBE_RADIUS && has_no_stand(row.tile, row.size))
                                .then_some(target)
                        });
                        if let Some(blocked) = blocked {
                            self.phase = NpcReachPhase::Clearing {
                                clear: Clear::new(blocked),
                                cant_reach: false,
                            };
                            continue;
                        }
                    }
                    return self.attempt(cx);
                }
                NpcReachPhase::Clearing {
                    mut clear,
                    cant_reach,
                } => match clear.step(cx, &mut self.logs) {
                    None => {
                        self.phase = NpcReachPhase::Clearing { clear, cant_reach };
                        return None;
                    }
                    Some(true) => self.round += 1,
                    Some(false) if cant_reach => {
                        self.logs
                            .push_back(unreachable_line(&self.npc, Some(clear.toward)));
                        return Some("unreachable");
                    }
                    Some(false) => return self.attempt(cx),
                },
                NpcReachPhase::Watch => {
                    let cant_reach = saw_cant_reach(self.mark);
                    if !(self.expect() || cant_reach || cx.clock().bound_reached()) {
                        self.phase = NpcReachPhase::Watch;
                        return None;
                    }
                    if self.expect() {
                        return Some("done");
                    }
                    if cant_reach {
                        let Some(toward) = talk_row(&self.npc).and_then(|row| {
                            here().and_then(|here| footprint_tile(here, row.tile, row.size))
                        }) else {
                            self.logs.push_back(unreachable_line(&self.npc, None));
                            return Some("unreachable");
                        };
                        self.phase = NpcReachPhase::Clearing {
                            clear: Clear::new(toward),
                            cant_reach: true,
                        };
                        continue;
                    }
                    return self.after_round(true);
                }
                NpcReachPhase::NextRound => self.round += 1,
                NpcReachPhase::RetryTick => return Some("retry"),
            }
        }
    }

    /// Frozen `mark` + `attempt()` + the dispatched wait's arm.
    fn attempt(&mut self, cx: &mut Cx<'_>) -> Option<&'static str> {
        self.mark = chat_mark();
        if self.opts.skip_click_when_expected && self.expect() {
            return Some("done");
        }
        let Some(row) = talk_row(&self.npc) else {
            return self.after_round(false);
        };
        (self.armed_modal, self.armed_continue) = chat_state();
        cx.emit(InteractReq::Npc {
            name: row.name,
            action: row.action,
            index: Some(row.index),
        });
        cx.clock().arm(self.opts.expect_ms);
        self.phase = NpcReachPhase::Watch;
        None
    }

    /// The end of a round that neither answered nor hit a can't-reach.
    fn after_round(&mut self, dispatched: bool) -> Option<&'static str> {
        if !self.opts.retry_after_timeout {
            if dispatched {
                return Some("retry");
            }
            self.phase = NpcReachPhase::RetryTick;
            return None;
        }
        self.phase = NpcReachPhase::NextRound;
        None
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hop {
    stand: Tile,
    loc_name: String,
    op: String,
    arrive: Tile,
    #[serde(default)]
    open: Option<String>,
    #[serde(default)]
    walk: Option<Tile>,
}

#[derive(Deserialize)]
pub(crate) struct WalkHopsArgs {
    dest: Tile,
    #[serde(default)]
    radius: i32,
    #[serde(default)]
    hops: Vec<Hop>,
}

enum HopPhase {
    Start,
    HopWalk {
        hop: usize,
        walk: Resilient,
    },
    Opened {
        hop: usize,
        ticks: u32,
        retried: bool,
    },
    Climb {
        hop: usize,
    },
    FinalWalk {
        walk: Resilient,
    },
}

/// One frozen quest `walkWithHops(dest, radius, hops, log)`.
pub(crate) struct WalkHops {
    dest: Tile,
    radius: i32,
    hops: Vec<Hop>,
    phase: HopPhase,
    logger: Logger,
    result: Option<bool>,
    /// This tick's advance already ended waiting (a log was written after).
    waiting: bool,
    pumped: bool,
}

impl Family for WalkHops {
    const NAME: &'static str = "walk-hops";
    const CALLBACKS: &'static [&'static str] = &["log", "sustain"];
    /// Frozen `log(...)` is not awaited; `await Sustain.run()` is.
    const SYNC_HOOKS: &'static [usize] = &[LOG_HOP];
    /// The first walk or ladder click goes out in the caller's turn.
    const KICK_ON_START: bool = true;
    type Args = WalkHopsArgs;
    type Output = bool;

    fn begin(args: WalkHopsArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            dest: args.dest,
            radius: args.radius,
            hops: args.hops,
            phase: HopPhase::Start,
            logger: Logger::default(),
            result: None,
            waiting: false,
            pumped: false,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        if let Some(Reply::Threw(thrown)) = cx.reply() {
            return Step::Fail(thrown);
        }
        loop {
            if let Some(line) = self.logger.lines.pop_front() {
                if cx.has(LOG_HOP) {
                    return Step::Call(Call {
                        hook: LOG_HOP,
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
            if !self.pumped && cx.has(SUSTAIN_HOP) {
                self.pumped = true;
                return Step::Call(Call {
                    hook: SUSTAIN_HOP,
                    args: Vec::new(),
                });
            }
            match self.advance(cx) {
                Some(result) => self.result = Some(result),
                None if self.logger.lines.is_empty() => {
                    self.pumped = false;
                    return Step::Wait;
                }
                None => self.waiting = true,
            }
        }
    }
}

const LOG_HOP: usize = 0;
const SUSTAIN_HOP: usize = 1;

impl WalkHops {
    /// `Some(result)` once the walk ended; `None` waits (or writes a log).
    fn advance(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        match std::mem::replace(&mut self.phase, HopPhase::Start) {
            HopPhase::Start => match here() {
                Some(here) => self.cross(here, cx),
                None => Some(false),
            },
            HopPhase::HopWalk { hop, mut walk } => {
                let out = walk.step(cx);
                while let Some(line) = walk.pop_log() {
                    self.logger.lines.push_back(line);
                }
                match out {
                    None => {
                        self.phase = HopPhase::HopWalk { hop, walk };
                        None
                    }
                    Some(false) => Some(false),
                    Some(true) => self.ladder(hop, cx),
                }
            }

            HopPhase::Opened {
                hop,
                ticks,
                retried,
            } => {
                if ticks > 1 {
                    self.phase = HopPhase::Opened {
                        hop,
                        ticks: ticks - 1,
                        retried,
                    };
                    return None;
                }
                if let Some(ladder) = self.find(hop, &self.hops[hop].op) {
                    return self.climb(hop, &ladder, cx);
                }
                if !retried {
                    self.phase = HopPhase::Opened {
                        hop,
                        ticks: 2,
                        retried: true,
                    };
                    return None;
                }
                self.no_ladder(hop)
            }
            HopPhase::Climb { hop } => {
                let arrive = self.hops[hop].arrive;
                let arrived =
                    here().filter(|t| t.level == arrive.level && arrive.distance_to(*t) <= 5);
                if arrived.is_some() {
                    // `return Game.tile()`, then the final leg.
                    return self.finish(cx);
                }
                if cx.clock().bound_reached() {
                    return Some(false);
                }
                self.phase = HopPhase::Climb { hop };
                None
            }
            HopPhase::FinalWalk { mut walk } => {
                let out = walk.step(cx);
                while let Some(line) = walk.pop_log() {
                    self.logger.lines.push_back(line);
                }
                match out {
                    None => {
                        self.phase = HopPhase::FinalWalk { walk };
                        None
                    }
                    done => done,
                }
            }
        }
    }

    /// Frozen `crossHops`.
    fn cross(&mut self, here: Tile, cx: &mut Cx<'_>) -> Option<bool> {
        if here.underground() == self.dest.underground() {
            return self.finish(cx);
        }
        let hop = self
            .hops
            .iter()
            .enumerate()
            .filter(|(_, hop)| hop.stand.underground() == here.underground())
            .min_by_key(|(_, hop)| hop.stand.distance_to(here))
            .map(|(i, _)| i);
        let Some(hop) = hop else {
            self.logger.lines.push_back(format!(
                "no hop from ({},{}) toward z {} — trying the baked graph",
                here.x, here.z, self.dest.z
            ));
            return self.finish(cx);
        };
        let stand = self.hops[hop].stand;
        if stand.distance_to(here) > 2 {
            let to = self.hops[hop].walk.unwrap_or(stand);
            match Resilient::new(to.world(), 2, WALK_MS, Some(HOP_ATTEMPTS), false).start(cx) {
                Ok(walk) => {
                    self.phase = HopPhase::HopWalk { hop, walk };
                    return None;
                }
                Err(false) => return Some(false),
                Err(true) => {}
            }
        }
        self.ladder(hop, cx)
    }

    /// `Locs.query().name(locName).action(op)` within 3 of the stand.
    fn find(&self, hop: usize, op: &str) -> Option<SceneRow> {
        let hop = &self.hops[hop];
        let name = hop.loc_name.trim().to_lowercase();
        nearest(|loc| {
            loc.name_or_empty().trim().to_lowercase() == name
                && ops(loc).any(|have| have.eq_ignore_ascii_case(op))
                && loc_tile(loc).distance_to(hop.stand) <= 3
        })
    }

    /// Frozen `hopLadder` up to its climb click.
    fn ladder(&mut self, hop: usize, cx: &mut Cx<'_>) -> Option<bool> {
        let op = self.hops[hop].op.clone();
        if let Some(ladder) = self.find(hop, &op) {
            return self.climb(hop, &ladder, cx);
        }
        if let Some(open) = self.hops[hop].open.clone() {
            if let Some(closed) = self.find(hop, &open) {
                if interact(&closed, &open, cx) {
                    self.phase = HopPhase::Opened {
                        hop,
                        ticks: 2,
                        retried: false,
                    };
                    return None;
                }
            }
        }
        self.no_ladder(hop)
    }

    fn no_ladder(&mut self, hop: usize) -> Option<bool> {
        let hop = &self.hops[hop];
        self.logger.lines.push_back(format!(
            "no '{}' offering '{}' near ({},{})",
            hop.loc_name, hop.op, hop.stand.x, hop.stand.z
        ));
        Some(false)
    }

    fn climb(&mut self, hop: usize, ladder: &SceneRow, cx: &mut Cx<'_>) -> Option<bool> {
        let op = self.hops[hop].op.clone();
        if !interact(ladder, &op, cx) {
            return Some(false);
        }
        cx.clock().arm(CLIMB_MS);
        self.phase = HopPhase::Climb { hop };
        None
    }

    /// The final leg uses the shared wall-aware resilient arrival rule.
    fn finish(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        match Resilient::new(
            self.dest.world(),
            self.radius,
            WALK_MS,
            Some(HOP_ATTEMPTS),
            false,
        )
        .start(cx)
        {
            Ok(walk) => {
                self.phase = HopPhase::FinalWalk { walk };
                None
            }
            Err(arrived) => Some(arrived),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{self, Called, Pending, Started, Take};
    use crate::materialize::callback_v8::HeldCallback;
    use crate::scene::walk_wait;

    /// No script callbacks are held here.
    struct NoJs;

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

    #[test]
    fn a_timed_out_walk_stops_the_host_follow_and_fails() {
        observed::on_reset();
        machine::on_reset();
        walk_wait::on_reset();
        observed::post(1, |post| {
            post.session(true).here(observed::Tile {
                x: 0,
                z: 0,
                level: 0,
            });
        });
        let args = json!({ "dest": { "x": 10, "z": 0, "level": 0 }, "radius": 0, "hops": [] });
        let Started::Running(h) = machine::start("walk-hops", args, Vec::new(), 0) else {
            panic!("walk-hops runs");
        };
        machine::step(&mut NoJs);
        let walk_token = match machine::merge_ops(Vec::new()).as_slice() {
            [InteractReq::Walk {
                x: 10,
                z: 0,
                request_id,
                ..
            }] => *request_id,
            other => panic!("expected the walk, got {other:?}"),
        };
        assert_ne!(walk_token, 0);
        machine::step(&mut NoJs);
        assert!(machine::merge_ops(Vec::new()).is_empty(), "still walking");
        // A script walk starts while the machine waits: it takes the wait
        // slot and the host's armed walk, under its own token.
        let script_token = walk_wait::dispatch(&json!({
            "op": "begin", "x": 3, "z": 3, "level": 0, "radius": 0,
        }))
        .as_u64()
        .unwrap();
        assert_ne!(script_token, walk_token);
        machine::tests::expire_deadlines();
        machine::step(&mut NoJs);
        assert_eq!(
            machine::merge_ops(Vec::new()),
            vec![InteractReq::AbortWalk {
                request_id: walk_token
            }],
            "a timed-out wait stops only its own follow (the host keeps the \
             script's walk, whose token differs)"
        );
        assert_eq!(machine::take(h), Take::Pending);
    }

    /// Posts `player` as the player's tile and a flood from it over a 32-square
    /// open scene at the origin, with the `blocked` tiles solid.
    fn post_flood(player: Tile, blocked: &[Tile]) {
        use client::dash3d::CollisionFlag;
        observed::on_reset();
        observed::post(1, |post| {
            post.session(true).here(observed::Tile {
                x: player.x,
                z: player.z,
                level: 0,
            });
        });
        let mut scene = api::snapshot::SceneView {
            available: true,
            base_x: 0,
            base_z: 0,
            level: 0,
            width: 32,
            height: 32,
            collision_flags: vec![0; 32 * 32],
        };
        for tile in blocked {
            scene.collision_flags[(tile.x * 32 + tile.z) as usize] = CollisionFlag::SQ_BLOCKED;
        }
        let flood = api::query::SceneQuery::new(&scene, Some(player.world())).flood_reach();
        crate::materialize::reach_query::set_view_for_tests(api::query::pack_reach_query(
            &scene,
            flood.as_ref(),
        ));
    }

    fn tile(x: i32, z: i32) -> Tile {
        Tile { x, z, level: 0 }
    }

    /// The scene probe clears a door for an entity with no legal stand, and
    /// leaves one beside the player alone (`reachedEntity`, shape `-2`).
    #[test]
    fn an_entity_is_blocked_only_when_the_flood_finds_no_stand_beside_it() {
        let ring: Vec<Tile> = (-1..=1)
            .flat_map(|dx| (-1..=1).map(move |dz| (dx, dz)))
            .filter(|&(dx, dz)| (dx, dz) != (0, 0))
            .map(|(dx, dz)| tile(20 + dx, 20 + dz))
            .collect();
        post_flood(tile(10, 10), &ring);
        assert!(has_no_stand(tile(20, 20), 1), "walled in");
        assert!(!has_no_stand(tile(14, 10), 1), "open ground");
        assert!(!has_no_stand(tile(11, 10), 2), "a 2x2 beside the player");
        // A flood that does not start on the player says nothing.
        post_flood(tile(10, 10), &[]);
        observed::post(2, |post| {
            post.session(true).here(observed::Tile {
                x: 3,
                z: 3,
                level: 0,
            });
        });
        assert!(!has_no_stand(tile(20, 20), 1), "unknown is not blocked");
    }

    /// A door is worth approaching only when the flood reaches a side the
    /// engine operates it from (`ReachStrategy.reachWall1`).
    #[test]
    fn a_door_with_no_reachable_operating_side_is_not_approachable() {
        let door = SceneRow {
            id: 1530,
            name: Some("Door".into()),
            x: 20,
            z: 20,
            level: 0,
            distance: 10,
            actions: Default::default(),
            in_combat: false,
            shape: 0,
            angle: 0,
        };
        post_flood(tile(10, 10), &[]);
        assert!(door_approachable(&door));
        let sealed: Vec<Tile> = (-2i32..=2)
            .flat_map(|dx| (-2i32..=2).map(move |dz| (dx, dz)))
            .filter(|&(dx, dz)| dx.abs() == 2 || dz.abs() == 2)
            .map(|(dx, dz)| tile(20 + dx, 20 + dz))
            .collect();
        post_flood(tile(10, 10), &sealed);
        assert!(!door_approachable(&door));
    }

    #[test]
    fn toward_dest_allows_the_frozen_slack() {
        let t = |x| Tile { x, z: 0, level: 0 };
        assert!(toward_dest(t(10), t(0), t(10)));
        assert!(toward_dest(t(4), t(0), t(0)), "within 4 of here's distance");
        assert!(!toward_dest(t(5), t(0), t(0)));
    }

    #[test]
    fn distance_to_and_underground_are_frozen_tile_rules() {
        let a = Tile {
            x: 0,
            z: 4999,
            level: 0,
        };
        let b = Tile {
            x: 3,
            z: 5000,
            level: 1,
        };
        assert!(!a.underground());
        assert!(b.underground());
        assert_eq!(
            a.distance_to(b),
            1_000_003,
            "Chebyshev 3 plus the level penalty"
        );
    }

    fn reach_opts(
        expect: TalkExpect,
        retry_after_timeout: bool,
        skip_click_when_expected: bool,
    ) -> NpcReachOpts {
        NpcReachOpts {
            expect,
            expect_ms: 8_000,
            retry_after_timeout,
            probe_unreachable: true,
            skip_click_when_expected,
        }
    }

    /// A fresh session at (0,0) with Luthas (Talk-to) one tile away, chat as
    /// given. No reach view: the probe finds no door to clear and clicks.
    fn post_talk(tick: u64, modal: i32, cont: bool, lines: &[(i32, &str)]) {
        observed::post(tick, |post| {
            post.session(true)
                .here(observed::Tile {
                    x: 0,
                    z: 0,
                    level: 0,
                })
                .chat_modal_id(modal)
                .chat_continue(cont)
                .chat_lines(
                    lines
                        .iter()
                        .map(|(seq, text)| observed::ChatLine {
                            seq: *seq,
                            text: (*text).into(),
                        })
                        .collect(),
                )
                .npcs(vec![observed::EntityRow {
                    index: 7,
                    name: Some("Luthas".into()),
                    x: 1,
                    z: 0,
                    level: 0,
                    size: 1,
                    nx: 1,
                    nz: 0,
                    actions: vec!["Talk-to".into(), "Examine".into()].into(),
                    ..observed::EntityRow::default()
                }]);
        });
    }

    fn fresh() {
        observed::on_reset();
        crate::materialize::reach_query::on_reset();
    }

    #[test]
    fn loc_op_fractional_expect_ms_stays_pending_before_its_rounded_deadline() {
        let mut clock = crate::scene::task_clock::InstantTaskClock::new();
        clock.set_freeze(true, false);
        let window = loc_expect_window(&json!(0.5)).expect("positive fraction has a window");
        assert_eq!(window, 1);

        clock.arm(window);
        assert!(
            !clock.bound_reached(),
            "fractional timeout stays pending before its one-millisecond deadline"
        );

        clock.deadline = clock.frozen_at;
        assert!(clock.bound_reached(), "timeout is ready at its deadline");
    }

    struct Driver {
        reach: NpcReach,
        clock: crate::scene::task_clock::InstantTaskClock,
    }

    impl Driver {
        fn new(opts: NpcReachOpts) -> Self {
            Self {
                reach: NpcReach::new("Luthas", opts),
                clock: crate::scene::task_clock::InstantTaskClock::new(),
            }
        }

        fn step(&mut self) -> (Option<&'static str>, Vec<InteractReq>) {
            let mut ops = Vec::new();
            let out = {
                let mut cx = Cx::test(&mut ops, &mut self.clock, None);
                self.reach.step(&mut cx)
            };
            (out, ops)
        }

        fn expire(&mut self) {
            self.clock.deadline = Some(
                std::time::Instant::now()
                    .checked_sub(std::time::Duration::from_millis(1))
                    .expect("test deadline is in the past"),
            );
        }
    }

    fn talk_click() -> InteractReq {
        InteractReq::Npc {
            name: "Luthas".into(),
            action: "Talk-to".into(),
            index: Some(7),
        }
    }

    #[test]
    fn entity_op_reach_clicks_once_and_is_done_when_the_dialogue_opens() {
        fresh();
        post_talk(1, -1, false, &[]);
        let mut d = Driver::new(reach_opts(TalkExpect::DialogReady, false, true));
        assert_eq!(d.step(), (None, vec![talk_click()]));
        assert_eq!(d.step(), (None, vec![]), "no second click while waiting");
        post_talk(2, 4882, true, &[]);
        assert_eq!(d.step(), (Some("done"), vec![]));
    }

    #[test]
    fn entity_op_reach_is_retry_after_one_timed_out_click() {
        fresh();
        post_talk(1, -1, false, &[]);
        let mut d = Driver::new(reach_opts(TalkExpect::DialogReady, false, true));
        assert_eq!(d.step(), (None, vec![talk_click()]));
        d.expire();
        assert_eq!(
            d.step(),
            (Some("retry"), vec![]),
            "retryAfterTimeout false: the caller decides after one click"
        );
    }

    #[test]
    fn npc_dialog_reach_reclicks_each_tick_after_a_timeout_for_eight_rounds() {
        fresh();
        post_talk(1, -1, false, &[]);
        let mut d = Driver::new(reach_opts(TalkExpect::FreshDialog, true, false));
        for round in 0..DOOR_ATTEMPTS {
            assert_eq!(d.step(), (None, vec![talk_click()]), "round {round} clicks");
            d.expire();
            assert_eq!(
                d.step(),
                (None, vec![]),
                "frozen delayTicks(1) after a timeout"
            );
        }
        assert_eq!(d.step(), (Some("retry"), vec![]));
    }

    #[test]
    fn fresh_dialog_expect_ignores_the_dialogue_already_up_at_the_click() {
        fresh();
        post_talk(1, 100, false, &[]);
        let mut d = Driver::new(reach_opts(TalkExpect::FreshDialog, true, false));
        assert_eq!(
            d.step(),
            (None, vec![talk_click()]),
            "npcDialog's attempt clicks even with a dialogue up"
        );
        assert_eq!(d.step(), (None, vec![]), "the armed modal is not fresh");
        post_talk(2, 200, false, &[]);
        assert_eq!(d.step(), (Some("done"), vec![]));

        fresh();
        post_talk(1, 100, false, &[]);
        let mut ready = Driver::new(reach_opts(TalkExpect::DialogReady, false, true));
        assert_eq!(
            ready.step(),
            (Some("done"), vec![]),
            "entityOp answers an expect that already holds without a click"
        );
    }

    #[test]
    fn cant_reach_with_no_door_to_clear_is_unreachable() {
        fresh();
        post_talk(1, -1, false, &[(3, "Welcome")]);
        let mut d = Driver::new(reach_opts(TalkExpect::DialogReady, true, false));
        assert_eq!(d.step(), (None, vec![talk_click()]));
        post_talk(2, -1, false, &[(3, "Welcome"), (4, "I can't reach that!")]);
        assert_eq!(d.step(), (Some("unreachable"), vec![]));
    }

    #[test]
    fn network_coords_cant_reach_clear_targets_the_current_npc_footprint() {
        fresh();
        let post_target = |tick, lines: &[(i32, &str)]| {
            observed::post(tick, |post| {
                post.session(true)
                    .here(observed::Tile {
                        x: 0,
                        z: 0,
                        level: 0,
                    })
                    .chat_lines(
                        lines
                            .iter()
                            .map(|(seq, text)| observed::ChatLine {
                                seq: *seq,
                                text: (*text).into(),
                            })
                            .collect(),
                    )
                    .npcs(vec![observed::EntityRow {
                        index: 7,
                        name: Some("Luthas".into()),
                        x: -20,
                        z: 0,
                        level: 0,
                        distance: 0,
                        size: 3,
                        nx: 10,
                        nz: 0,
                        actions: vec!["Talk-to".into()].into(),
                        ..observed::EntityRow::default()
                    }]);
            });
        };
        post_target(1, &[]);
        let mut d = Driver::new(reach_opts(TalkExpect::DialogReady, true, false));
        assert_eq!(d.step(), (None, vec![talk_click()]));

        post_target(2, &[(1, "I can't reach that!")]);
        assert_eq!(d.step(), (Some("unreachable"), vec![]));
        let line = d.reach.pop_log().expect("the unreachable detail");
        assert!(
            line.contains("(10,0)"),
            "clear uses the nearest tile in the current network footprint: {line}"
        );
    }

    #[test]
    fn network_coords_talk_row_ranks_by_nearest_server_footprint_tile() {
        fresh();
        observed::post(1, |post| {
            post.session(true)
                .here(observed::Tile {
                    x: 5,
                    z: 0,
                    level: 0,
                })
                .npcs(vec![
                    observed::EntityRow {
                        index: 8,
                        name: Some("Luthas".into()),
                        x: 5,
                        z: 0,
                        level: 0,
                        distance: 0,
                        size: 1,
                        nx: 4,
                        nz: 0,
                        actions: vec!["Talk-to".into()].into(),
                        ..observed::EntityRow::default()
                    },
                    observed::EntityRow {
                        index: 7,
                        name: Some("Luthas".into()),
                        x: 200,
                        z: 0,
                        level: 0,
                        distance: 10,
                        size: 6,
                        nx: 0,
                        nz: 0,
                        actions: vec!["Talk-to".into()].into(),
                        ..observed::EntityRow::default()
                    },
                ]);
        });
        let row = talk_row("Luthas").expect("a talkable NPC with a network footprint");
        assert_eq!(
            row.index, 7,
            "the local tile is inside this NPC's footprint"
        );
        let target = nearest_npc_tile("Luthas").expect("the nearest footprint tile");
        assert_eq!((target.x, target.z, target.level), (5, 0, 0));
    }

    #[test]
    fn network_coords_talk_row_rejects_missing_origin_and_zero_size() {
        let row = || observed::EntityRow {
            index: 7,
            name: Some("Luthas".into()),
            size: 1,
            nx: 10,
            nz: 0,
            actions: vec!["Talk-to".into()].into(),
            ..observed::EntityRow::default()
        };

        fresh();
        observed::post(1, |post| {
            post.session(true).npcs(vec![row()]);
        });
        assert!(talk_row("Luthas").is_none(), "local origin is required");

        fresh();
        observed::post(1, |post| {
            post.session(true)
                .here(observed::Tile {
                    x: 0,
                    z: 0,
                    level: 0,
                })
                .npcs(vec![observed::EntityRow { size: 0, ..row() }]);
        });
        assert!(talk_row("Luthas").is_none(), "size zero has no footprint");
    }

    #[test]
    fn an_absent_npc_waits_one_tick_then_retries_without_a_click() {
        fresh();
        observed::post(1, |post| {
            post.session(true).here(observed::Tile {
                x: 0,
                z: 0,
                level: 0,
            });
        });
        let mut d = Driver::new(reach_opts(TalkExpect::DialogReady, false, true));
        assert_eq!(d.step(), (None, vec![]));
        assert_eq!(d.step(), (Some("retry"), vec![]));
    }

    /// Frozen `locOp` (`Reach.ts:247-251`): a stand walk whose ladder ends on
    /// a dead verify probe is `'unreachable'`, without a click.
    #[test]
    fn loc_op_stand_walk_that_cannot_reach_is_unreachable() {
        crate::compat::walk::tests::reset();
        observed::post(1, |post| {
            post.session(true)
                .here(observed::Tile {
                    x: 0,
                    z: 0,
                    level: 0,
                })
                .locs(vec![SceneRow {
                    id: 7000,
                    name: Some("Barrel of flour".into()),
                    x: 9,
                    z: 0,
                    distance: 9,
                    actions: observed::ops_of(&["Take From".to_string()]),
                    ..SceneRow::default()
                }]);
        });
        let args = json!({
            "name": "Barrel of flour",
            "op": "Take From",
            "near": { "x": 10, "z": 0, "level": 0 },
        });
        let Started::Running(h) = machine::start("reach-loc-op", args, Vec::new(), 0) else {
            panic!("reach-loc-op runs");
        };
        crate::compat::walk::tests::ladder_to_a_dead_probe(h, LOC_STAND_RADIUS);
        machine::step(&mut NoJs);
        assert!(
            machine::merge_ops(Vec::new()).is_empty(),
            "no click after an unreachable stand"
        );
        assert_eq!(
            machine::take(h),
            Take::Settled(machine::Outcome::Done(json!("unreachable")))
        );
    }

    #[test]
    fn network_coords_native_talk_row_layout_has_headroom() {
        let size = std::mem::size_of::<TalkRow>();
        println!("Native talk layout TalkRow={size} limit={}", 72 + 64);
        assert!(size <= 72 + 64);
    }
}
