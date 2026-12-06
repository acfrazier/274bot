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

use crate::machine::{Begin, Call, Cx, Family, Reply, Step};
use crate::scene::observed::{self, SceneRow};
use script::interact::InteractReq;
use script::travel::walk::{Resilient, BAKED_TIMEOUT_MS, HOP_ATTEMPTS};

use api::snapshot::WorldTile;
use script::reach_rules::{self, Target};
use script::task::ladder::CLIMB_MS;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
mod clear;
use clear::Clear;
mod entity_op;
mod loc_op;
mod npc_reach;
mod walk_hops;

pub(crate) use entity_op::EntityOp;
pub(crate) use loc_op::LocOp;
pub(crate) use npc_reach::{npc_talkable, talk_row, NpcReach, NpcReachOpts, TalkExpect};
pub(crate) use walk_hops::WalkHops;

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

pub(crate) fn world_tile(x: i32, z: i32, level: i32) -> WorldTile {
    WorldTile { x, z, level }
}
impl Tile {
    fn world(self) -> WorldTile {
        world_tile(self.x, self.z, self.level)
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
    observed::with(|scene| scene.since_login().here()).map(Tile::from)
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
    let Some(here) = here() else {
        return false;
    };
    crate::materialize::reach_query::with_view(|view| {
        Target::npc_at(tile.world(), size).reachable_in(Some(view), here.world()) == Some(false)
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
    observed::with(|scene| last_chat_seq(scene.since_login().chat_lines()))
}

/// The largest seq among the posted chat lines, or 0 when none are posted.
fn last_chat_seq(lines: Option<&Vec<observed::ChatLine>>) -> i32 {
    match lines {
        Some(lines) => lines.iter().map(|line| line.seq).max().unwrap_or(0),
        None => 0,
    }
}

/// Frozen `sawSince(mark, CANT_REACH)` ([`crate::shop_open::is_cant_reach`]).
fn saw_cant_reach(mark: i32) -> bool {
    observed::with(|scene| cant_reach_since(scene.since_login().chat_lines(), mark))
}

fn cant_reach_since(lines: Option<&Vec<observed::ChatLine>>, mark: i32) -> bool {
    match lines {
        Some(lines) => lines
            .iter()
            .any(|line| line.seq > mark && script::shop_open::is_cant_reach(&line.text)),
        None => false,
    }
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
/// Frozen `reachThroughDoors`' unreachable log (`Reach.ts:195`).
fn unreachable_line(what: &str, toward: Option<Tile>) -> String {
    let (x, z) = toward.map_or(("undefined".into(), "undefined".into()), |t| {
        (t.x.to_string(), t.z.to_string())
    });
    format!(
        "reach: '{what}' at ({x},{z}): server can't reach it and no door in front to open or walk through (unreachable)"
    )
}
