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
//! the native loc and walk ops; the round, probe and door-wait bounds are
//! the native [`script::reach`] ones.

use crate::bank::compat::truthy;
use crate::machine::{Begin, Call, Cx, Family, Reply, Step};
use crate::scene::observed::{self, SceneRow};
use crate::travel::walk::{Resilient, BAKED_TIMEOUT_MS, HOP_ATTEMPTS};
use script::interact::InteractReq;

use crate::task::ladder::CLIMB_MS;
use api::snapshot::WorldTile;
use script::reach::{DOOR_ATTEMPTS, DOOR_WAIT_MS, PROBE_RADIUS};
use script::reach_rules::{self, Target};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
mod clear;
use clear::{Clear, Cleared};
mod entity_op;
mod loc_op;
mod npc_reach;
mod walk_hops;

pub(crate) use entity_op::EntityOp;
pub(crate) use loc_op::LocOp;
pub(crate) use npc_reach::{
    nearest_named, npc_talkable, talk_row, NpcReach, NpcReachOpts, TalkExpect,
};
pub(crate) use walk_hops::WalkHops;

/// Frozen `towardDest` slack.
const TOWARD_SLACK: i32 = 4;
/// Frozen `openBlockingDoor` walk budget: `walkResilient(t, { attempts: 3,
/// timeoutMs: 30_000 })` (`Reach.ts:112–114`). The goal and radius come from
/// the shared `door_walk`, not the frozen fixed radius 1.
const DOOR_WALK_MS: u64 = 30_000;
const DOOR_WALK_ATTEMPTS: u32 = 3;
/// Frozen `Traversal.walkResilient` default baked timeout (`Traversal.ts:107`).
const WALK_MS: u64 = BAKED_TIMEOUT_MS;
/// Frozen close-in / stand walk bound and `attempts` (`Reach.ts:62, 247, 283`).
const LADDER_MS: u64 = 90_000;
const LADDER_ATTEMPTS: u32 = 4;
const STAND_RADIUS: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) struct Tile {
    pub(in crate::compat) x: i32,
    pub(in crate::compat) z: i32,
    #[serde(default)]
    pub(in crate::compat) level: i32,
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
    pub(in crate::compat) fn world(self) -> WorldTile {
        WorldTile::new(self.x, self.z, self.level)
    }

    fn cheb(self, other: Tile) -> i32 {
        self.world().chebyshev_xz(other.world())
    }

    /// `here` stands on this tile's level within `radius`.
    pub(in crate::compat) fn reached_by(self, here: Option<Tile>, radius: i32) -> bool {
        here.is_some_and(|here| here.level == self.level && here.cheb(self) <= radius)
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

impl From<WorldTile> for Tile {
    fn from(tile: WorldTile) -> Self {
        Self {
            x: tile.x,
            z: tile.z,
            level: tile.level,
        }
    }
}

/// The NPC footprint's nearest tile, measured from the local server tile.
fn footprint_tile(here: Tile, origin: Tile, size: i32) -> Option<Tile> {
    script::reach::npc_footprint_tile(here.world(), origin.world(), size).map(Tile::from)
}

fn footprint_distance(here: Tile, origin: Tile, size: i32) -> Option<i32> {
    api::query::npc_footprint_distance(here.world(), origin.world(), size)
}

fn probe_blocked(tile: Tile, size: i32) -> Option<Tile> {
    let here = here()?;
    let distance = footprint_distance(here, tile, size)?;
    let target = footprint_tile(here, tile, size)?;
    (distance <= PROBE_RADIUS && has_no_stand(tile, size)).then_some(target)
}

fn here() -> Option<Tile> {
    observed::with(|scene| scene.since_login().here()).map(Tile::from)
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

fn offers(loc: &SceneRow, op: &str) -> bool {
    ops(loc).any(|have| have.eq_ignore_ascii_case(op))
}

fn door_named(loc: &SceneRow) -> bool {
    script::reach::is_door_name(loc.name_or_empty())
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
    observed::with(|scene| {
        let locs = scene.since_login().locs()?;
        locs.iter()
            .filter(|loc| keep(loc))
            .min_by_key(|loc| loc.distance)
            .cloned()
    })
}

/// Frozen `Loc.interact(op)`: the loc op on this exact row.
fn interact(loc: &SceneRow, op: &str, cx: &mut Cx<'_>) -> bool {
    if !offers(loc, op) {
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
    let Some(here) = here() else {
        return false;
    };
    crate::materialize::reach_query::with_view(|view| {
        Target::npc_at(tile.world(), size).reachable_in(Some(view), here.world()) == Some(false)
    })
}

/// Frozen `doorApproachable`: the door has a legal operating tile in the posted
/// flood (`script::reach_rules::wall_stand_reachable`).
fn door_approachable(door: &SceneRow) -> bool {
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
fn door_walk(door: &SceneRow) -> Option<(WorldTile, i32)> {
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

/// A `{x, z, level}` a callback returned.
fn tile_of(value: &Value) -> Option<Tile> {
    serde_json::from_value(value.clone()).ok()
}

/// The last posted chat line's seq (frozen `GameMessages.mark()`), or 0
/// when none are posted.
fn chat_mark() -> i32 {
    observed::with(|scene| {
        let lines = scene.since_login().chat_lines()?;
        lines.iter().map(|line| line.seq).max()
    })
    .unwrap_or(0)
}

/// Frozen `sawSince(mark, CANT_REACH)` ([`script::shop_open::is_cant_reach`]).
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

fn into_step(next: Next) -> Option<Step<&'static str>> {
    match next {
        Next::Continue => None,
        Next::Wait => Some(Step::Wait),
        Next::Done(status) => Some(Step::Done(status)),
        Next::Call(hook, args) => Some(Step::Call(Call { hook, args })),
    }
}

/// Queued `log` lines, written in order before the state goes on.
#[derive(Default)]
pub(in crate::compat) struct Logger {
    pub(in crate::compat) lines: VecDeque<String>,
    settling: bool,
    held: Option<Next>,
}

impl Logger {
    /// The next queued line as a `hook` call. Lines without the hook are
    /// dropped, as the frozen log writes nothing without one.
    pub(in crate::compat) fn next_call(&mut self, cx: &Cx<'_>, hook: usize) -> Option<Call> {
        while let Some(line) = self.lines.pop_front() {
            if cx.has(hook) {
                self.settling = true;
                return Some(Call {
                    hook,
                    args: vec![json!(line)],
                });
            }
        }
        None
    }

    fn reply(&mut self, cx: &mut Cx<'_>) -> Result<Option<Value>, Step<&'static str>> {
        let settling = std::mem::take(&mut self.settling);
        match cx.reply() {
            Some(Reply::Threw(thrown)) => Err(Step::Fail(thrown)),
            Some(Reply::Value(value)) if !settling => Ok(Some(value)),
            _ => Ok(None),
        }
    }

    fn hold(&mut self, next: Next) -> Option<Next> {
        if self.lines.is_empty() || matches!(next, Next::Continue) {
            return Some(next);
        }
        self.held = Some(next);
        None
    }
}

fn step_walk(walk: &mut Resilient, cx: &mut Cx<'_>, says: &mut VecDeque<String>) -> Option<bool> {
    let out = walk.step(cx);
    while let Some(line) = walk.pop_log() {
        says.push_back(line);
    }
    out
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

/// Frozen `Traversal.walkResilient(near, { radius, attempts: 4, timeoutMs:
/// 90_000, log })` (`Reach.ts:61–68, 247, 283`): the close-in walk toward the
/// hint, or the stand walk before the op.
pub(in crate::compat) struct Ladder {
    walk: Resilient,
    near: Tile,
    close_in: bool,
}

/// How one [`Ladder`] step ended.
pub(in crate::compat) enum LadderEnd {
    Walking,
    Done(&'static str),
    Stood,
}

impl Ladder {
    /// The close-in walk; `Err` when it ended before a walk (arrived, or no
    /// posted tile).
    pub(in crate::compat) fn close_in(
        near: Tile,
        radius: i32,
        cx: &mut Cx<'_>,
    ) -> Result<Self, bool> {
        Self::start(near, radius, cx).map(|walk| Self {
            walk,
            near,
            close_in: true,
        })
    }

    /// The stand walk, unless `here` already stands within one tile of
    /// `near` or the walk ended before it began.
    pub(in crate::compat) fn stand(
        near: Tile,
        here: Option<Tile>,
        cx: &mut Cx<'_>,
    ) -> Option<Self> {
        if near.reached_by(here, STAND_RADIUS) {
            return None;
        }
        let walk = Self::start(near, STAND_RADIUS, cx).ok()?;
        Some(Self {
            walk,
            near,
            close_in: false,
        })
    }

    fn start(near: Tile, radius: i32, cx: &mut Cx<'_>) -> Result<Resilient, bool> {
        Resilient::new(
            near.world(),
            radius,
            LADDER_MS,
            Some(LADDER_ATTEMPTS),
            false,
        )
        .start(cx)
    }

    /// The host walk this ladder has armed ([`Resilient::release`]).
    pub(in crate::compat) fn release(&self) -> Option<InteractReq> {
        self.walk.release()
    }

    pub(in crate::compat) fn step(
        &mut self,
        cx: &mut Cx<'_>,
        says: &mut VecDeque<String>,
    ) -> LadderEnd {
        let Some(arrived) = step_walk(&mut self.walk, cx, says) else {
            return LadderEnd::Walking;
        };
        let Tile { x, z, level } = self.near;
        if !arrived && self.walk.unreachable() {
            says.push_back(if self.close_in {
                format!("reach: hint ({x},{z},{level}) is unreachable")
            } else {
                format!("reach: stand ({x},{z},{level}) unreachable")
            });
            return LadderEnd::Done("unreachable");
        }
        if self.close_in {
            LadderEnd::Done("retry")
        } else {
            LadderEnd::Stood
        }
    }
}
