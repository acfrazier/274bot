//! Frozen `walkToToolVendor` (`api/acquisition/ToolAcquire.ts:631-709`) as the `tool-vendor-walk` machine family.
//!
//! The walk to a tool shopkeeper is up to three `Traversal.walkResilient` legs and, for the underground Nurmof
//! (stand `z > 9000`), the surface trapdoor hop between the first two. Every leg is the `walk-resilient` family
//! itself ([`WalkResilient`], begun and stepped as a child), so its ladder, outcomes, `log` and `sustain` calls
//! are the ones `Traversal.walkResilient` has; this family adds only the decisions `walkToToolVendor` makes
//! between legs and the trapdoor click, which is the native loc op `Loc.interact` sends (as `climb-ladder` and
//! `walk-hops` send it). JavaScript passes the vendor and the caller's `log` and `sustain`.

use crate::compat::reach_entity::find_loc;
use crate::compat::walk::{
    here, set_last_outcome, WalkExecutorOutcome, WalkResilient, WalkResilientArgs,
};
use crate::machine::{Begin, Call, Cx, Family, Reply, Step, Thrown};
use crate::scene::observed::{self, SceneRow};
use api::snapshot::WorldTile;
use script::interact::InteractReq;
use serde::Deserialize;
use serde_json::json;
use std::collections::VecDeque;
use std::fmt;

/// The `log` hook; the walk legs call the same index (`CALLBACKS` is `WalkResilient`'s own list).
const LOG: usize = 0;

/// `z` from which a tile is underground (`ToolAcquire.ts:639,656,667,689,701`).
const UNDERGROUND_Z: i32 = 9000;
/// The surface hop is taken from farther than this many tiles of the stand (`ToolAcquire.ts:644`).
const HOP_DISTANCE: u32 = 20;
/// `{ radius, timeoutMs }` of the walk to the stand (`ToolAcquire.ts:657,668,708`).
const STAND_RADIUS: i32 = 4;
const STAND_MS: u64 = 120_000;
/// `{ radius, timeoutMs }` of the walk to the hop tile (`ToolAcquire.ts:661`).
const HOP_RADIUS: i32 = 2;
const HOP_MS: u64 = 90_000;
/// `{ radius, timeoutMs }` of the last step onto the hop tile when no trapdoor is posted yet (`ToolAcquire.ts:679`).
const CLOSE_IN_RADIUS: i32 = 0;
const CLOSE_IN_MS: u64 = 20_000;
/// Trapdoor clicks (`for (let tryHop = 0; tryHop < 2; ...)`, `ToolAcquire.ts:688`).
const HOP_TRIES: u8 = 2;
/// `delayUntilTicks(entered, 17)` after each click (`ToolAcquire.ts:693`).
const ENTER_TICKS: u32 = 17;

#[derive(Clone, Copy, Deserialize)]
struct Tile {
    x: i32,
    z: i32,
    #[serde(default)]
    level: i32,
}

/// `Tile.toString()`: `(x, z, level)`.
impl fmt::Display for Tile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {}, {})", self.x, self.z, self.level)
    }
}

/// The fields of a `ToolVendor` `walkToToolVendor` reads.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VendorArgs {
    stand: Tile,
    #[serde(default)]
    hop_from: Option<Tile>,
    #[serde(default)]
    hop_loc: Option<String>,
    #[serde(default)]
    hop_action: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct ToolVendorWalkArgs {
    vendor: VendorArgs,
}

/// A whole surface hop: the frozen guard needs `hopFrom`, `hopLoc` and `hopAction` all truthy.
struct Hop {
    from: Tile,
    loc: String,
    action: String,
}

/// Frozen `needsToolVendorSurfaceHop` past its hop-fields guard (`ToolAcquire.ts:639-644`): an underground stand,
/// the player above ground and more than [`HOP_DISTANCE`] tiles from it.
fn needs_surface_hop(stand: Tile, here: WorldTile) -> bool {
    stand.z > UNDERGROUND_Z
        && here.z < UNDERGROUND_Z
        && here.x.abs_diff(stand.x).max(here.z.abs_diff(stand.z)) > HOP_DISTANCE
}

/// The ops a posted loc offers, without empty and `hidden` slots (the frozen `actions()`).
fn present_ops(loc: &SceneRow) -> impl Iterator<Item = &str> {
    loc.actions
        .iter()
        .map(|op| &**op)
        .filter(|op| !op.is_empty() && *op != "hidden")
}

/// Frozen `trap.actions().includes(hopAction) ? hopAction : (trap.actions().find(a => /climb-down|enter|open/i
/// .test(a)) ?? hopAction)` (`ToolAcquire.ts:683-686`).
fn hop_op(trap: &SceneRow, hop_action: &str) -> String {
    if present_ops(trap).any(|op| op == hop_action) {
        return hop_action.to_owned();
    }
    present_ops(trap)
        .find(|op| {
            let op = op.to_ascii_lowercase();
            ["climb-down", "enter", "open"]
                .iter()
                .any(|word| op.contains(word))
        })
        .unwrap_or(hop_action)
        .to_owned()
}

/// Frozen `findHop` (`ToolAcquire.ts:672-674`): the nearest loc named `hopLoc` offering `hopAction`, else the
/// nearest named `hopLoc` (the action list can lag the scene).
fn find_hop(hop: &Hop) -> Option<SceneRow> {
    find_loc(&hop.loc, &hop.action, f64::MAX, None).or_else(|| {
        let name = hop.loc.trim().to_lowercase();
        observed::with(|scene| {
            scene
                .since_login()
                .locs()?
                .iter()
                .filter(|loc| {
                    loc.name
                        .as_deref()
                        .is_some_and(|have| have.trim().to_lowercase() == name)
                })
                .min_by_key(|loc| loc.distance)
                .cloned()
        })
    })
}

/// One `Traversal.walkResilient` leg: a child `walk-resilient` row, or the answer it settled on at begin.
enum Walk {
    Running(Box<WalkResilient>),
    Settled(bool),
}

/// What driving a leg one step produced.
enum Leg {
    Wait(Walk),
    Call(Walk, Call),
    Done(bool),
    Fail(Thrown),
}

/// `walkResilient(dest, { radius, timeoutMs })`, begun the way `Traversal.walkResilient` starts the family.
fn begin_walk(dest: Tile, radius: i32, timeout_ms: u64, cx: &mut Cx<'_>) -> Result<Walk, Thrown> {
    let args: WalkResilientArgs = serde_json::from_value(json!({
        "tile": { "x": dest.x, "z": dest.z, "level": dest.level },
        "opts": { "radius": radius, "timeoutMs": timeout_ms },
    }))
    .map_err(|error| Thrown::not_implemented(format!("tool-vendor-walk: walk leg: {error}")))?;
    match WalkResilient::begin(args, cx) {
        Begin::Run(walk) => Ok(Walk::Running(Box::new(walk))),
        Begin::Done(result) => Ok(Walk::Settled(result)),
        Begin::Refuse(reason) => Err(Thrown::not_implemented(reason)),
    }
}

fn drive(walk: Walk, cx: &mut Cx<'_>) -> Leg {
    match walk {
        Walk::Settled(result) => Leg::Done(result),
        Walk::Running(mut running) => match Family::step(&mut *running, cx) {
            Step::Wait => Leg::Wait(Walk::Running(running)),
            Step::Call(call) => Leg::Call(Walk::Running(running), call),
            Step::Done(result) => Leg::Done(result),
            Step::Fail(thrown) => Leg::Fail(thrown),
        },
    }
}

enum Phase {
    Start,
    /// `walkResilient(hopFrom, { radius: 2, timeoutMs: 90_000 })`.
    HopWalk(Walk),
    /// `walkResilient(hopFrom, { radius: 0, timeoutMs: 20_000 })` after no trapdoor was posted; its result is ignored.
    CloseIn(Walk),
    /// `delayUntilTicks(entered, 17)` after a trapdoor click.
    Entering {
        ticks_left: u32,
    },
    /// The last `walkResilient(stand, { radius: 4, timeoutMs: 120_000 })`.
    Stand(Walk),
    Over,
}

/// What a decision between legs hands back to the stepping loop.
enum Transition {
    /// `phase` is set to the next thing to run this tick.
    Continue,
    Wait,
    Fail(Thrown),
}

enum Advance {
    Wait,
    Call(Call),
    Done(bool),
    Fail(Thrown),
}

/// One `walkToToolVendor(vendor, log)`.
pub(crate) struct ToolVendorWalk {
    stand: Tile,
    hop: Option<Hop>,
    phase: Phase,
    /// The trapdoor the clicks use, as found (the frozen `trap`).
    trap: Option<SceneRow>,
    /// The op the clicks use (the frozen `op`).
    op: String,
    /// The click in progress (the frozen `tryHop`).
    try_hop: u8,
    logs: VecDeque<String>,
    /// A call the next step makes once the queued logs were written.
    call: Option<Call>,
    result: Option<bool>,
    /// This tick's advance ended waiting (logs were written after).
    waiting: bool,
}

impl Family for ToolVendorWalk {
    const NAME: &'static str = "tool-vendor-walk";
    /// The walk legs call these hooks by their own indices: [`WalkResilient`]'s `log` and `sustain`.
    const CALLBACKS: &'static [&'static str] = &["log", "sustain"];
    /// Frozen `log(...)` is not awaited; `await Sustain.run()` is.
    const SYNC_HOOKS: &'static [usize] = &[LOG];
    /// The first walk goes out in the caller's turn.
    const KICK_ON_START: bool = true;
    const WALKING_OPERATION: bool = true;
    type Args = ToolVendorWalkArgs;
    type Output = bool;

    fn begin(args: ToolVendorWalkArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        let vendor = args.vendor;
        let hop = match (vendor.hop_from, vendor.hop_loc, vendor.hop_action) {
            (Some(from), Some(loc), Some(action)) if !loc.is_empty() && !action.is_empty() => {
                Some(Hop { from, loc, action })
            }
            _ => None,
        };
        Begin::Run(Self {
            stand: vendor.stand,
            hop,
            phase: Phase::Start,
            trap: None,
            op: String::new(),
            try_hop: 0,
            logs: VecDeque::new(),
            call: None,
            result: None,
            waiting: false,
        })
    }

    /// A superseded or ended row stops the walk leg it armed.
    fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            Phase::HopWalk(Walk::Running(walk))
            | Phase::CloseIn(Walk::Running(walk))
            | Phase::Stand(Walk::Running(walk)) => Family::release(&**walk),
            _ => None,
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        if cx.user_move_intent_interrupted() {
            set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
            if let Some(stop) = self.release() {
                cx.emit(stop);
            }
            return Step::Done(false);
        }
        if let Some(Reply::Threw(thrown)) = cx.reply() {
            set_last_outcome(Some(WalkExecutorOutcome::Failed));
            return Step::Fail(thrown);
        }
        loop {
            if let Some(line) = self.logs.pop_front() {
                if cx.has(LOG) {
                    return Step::Call(Call {
                        hook: LOG,
                        args: vec![json!(line)],
                    });
                }
                continue;
            }
            if let Some(call) = self.call.take() {
                return Step::Call(call);
            }
            if let Some(result) = self.result {
                return Step::Done(result);
            }
            if std::mem::take(&mut self.waiting) {
                return Step::Wait;
            }
            match self.advance(cx) {
                Advance::Wait => self.waiting = true,
                Advance::Call(call) => self.call = Some(call),
                Advance::Done(result) => self.result = Some(result),
                Advance::Fail(thrown) => return Step::Fail(thrown),
            }
        }
    }
}

impl ToolVendorWalk {
    /// Run decisions and legs until one needs a tick, asks for a hook call or the walk ends.
    fn advance(&mut self, cx: &mut Cx<'_>) -> Advance {
        loop {
            let next = match std::mem::replace(&mut self.phase, Phase::Over) {
                Phase::Start => self.start(cx),
                Phase::HopWalk(walk) => match drive(walk, cx) {
                    Leg::Wait(walk) => return self.keep(Phase::HopWalk(walk), Advance::Wait),
                    Leg::Call(walk, call) => {
                        return self.keep(Phase::HopWalk(walk), Advance::Call(call))
                    }
                    Leg::Fail(thrown) => return Advance::Fail(thrown),
                    // `if (!(await walkResilient(hopFrom, ...))) return false;`
                    Leg::Done(false) => return Advance::Done(false),
                    Leg::Done(true) => self.after_hop_walk(cx),
                },
                Phase::CloseIn(walk) => match drive(walk, cx) {
                    Leg::Wait(walk) => return self.keep(Phase::CloseIn(walk), Advance::Wait),
                    Leg::Call(walk, call) => {
                        return self.keep(Phase::CloseIn(walk), Advance::Call(call))
                    }
                    Leg::Fail(thrown) => return Advance::Fail(thrown),
                    Leg::Done(_) => self.after_close_in(cx),
                },
                Phase::Entering { ticks_left } => self.entering(ticks_left, cx),
                Phase::Stand(walk) => match drive(walk, cx) {
                    Leg::Wait(walk) => return self.keep(Phase::Stand(walk), Advance::Wait),
                    Leg::Call(walk, call) => {
                        return self.keep(Phase::Stand(walk), Advance::Call(call))
                    }
                    Leg::Fail(thrown) => return Advance::Fail(thrown),
                    Leg::Done(result) => return Advance::Done(result),
                },
                Phase::Over => return Advance::Done(false),
            };
            match next {
                Transition::Continue => {}
                Transition::Wait => return Advance::Wait,
                Transition::Fail(thrown) => return Advance::Fail(thrown),
            }
        }
    }

    fn keep(&mut self, phase: Phase, advance: Advance) -> Advance {
        self.phase = phase;
        advance
    }

    /// Begin a leg and make it the phase `wrap` names; its first step runs this tick.
    fn go(
        &mut self,
        wrap: fn(Walk) -> Phase,
        dest: Tile,
        radius: i32,
        timeout_ms: u64,
        cx: &mut Cx<'_>,
    ) -> Transition {
        match begin_walk(dest, radius, timeout_ms, cx) {
            Ok(walk) => {
                self.phase = wrap(walk);
                Transition::Continue
            }
            Err(thrown) => Transition::Fail(thrown),
        }
    }

    fn walk_to_stand(&mut self, cx: &mut Cx<'_>) -> Transition {
        self.go(Phase::Stand, self.stand, STAND_RADIUS, STAND_MS, cx)
    }

    /// The top of `walkToToolVendor`: underground already, the surface hop, or straight to the stand.
    fn start(&mut self, cx: &mut Cx<'_>) -> Transition {
        let here = here();
        // Already underground (Nurmof stand plane), skip the surface hop.
        if here.is_some_and(|here| self.stand.z > UNDERGROUND_Z && here.z > UNDERGROUND_Z) {
            return self.walk_to_stand(cx);
        }
        let hop = self
            .hop
            .as_ref()
            .zip(here)
            .filter(|(_, here)| needs_surface_hop(self.stand, *here))
            .map(|(hop, _)| (hop.from, hop.loc.clone()));
        let Some((from, loc)) = hop else {
            return self.walk_to_stand(cx);
        };
        self.logs.push_back(format!("acquire: hop {loc} @ {from}"));
        self.go(Phase::HopWalk, from, HOP_RADIUS, HOP_MS, cx)
    }

    /// The hop walk arrived: the trapdoor, or the stand when the walk already went underground.
    fn after_hop_walk(&mut self, cx: &mut Cx<'_>) -> Transition {
        // The walk may already have pathed underground; go straight to the stand.
        if here().is_some_and(|here| here.z > UNDERGROUND_Z) {
            self.logs.push_back(
                "acquire: already underground after hop walk — skipping trapdoor".into(),
            );
            return self.walk_to_stand(cx);
        }
        self.trap = self.hop.as_ref().and_then(find_hop);
        if self.trap.is_some() {
            return self.begin_clicks(cx);
        }
        // Close in one more step on the hop pin, then re-query.
        let Some(from) = self.hop.as_ref().map(|hop| hop.from) else {
            return self.walk_to_stand(cx);
        };
        self.go(Phase::CloseIn, from, CLOSE_IN_RADIUS, CLOSE_IN_MS, cx)
    }

    fn after_close_in(&mut self, cx: &mut Cx<'_>) -> Transition {
        self.trap = self.hop.as_ref().and_then(find_hop);
        if self.trap.is_some() {
            return self.begin_clicks(cx);
        }
        if let Some(hop) = &self.hop {
            self.logs.push_back(format!(
                "acquire: no {} in scene at hop — pathing to stand",
                hop.loc
            ));
        }
        self.walk_to_stand(cx)
    }

    /// The trapdoor is posted: pick the op once, then click.
    fn begin_clicks(&mut self, cx: &mut Cx<'_>) -> Transition {
        let (Some(trap), Some(hop)) = (&self.trap, &self.hop) else {
            return self.walk_to_stand(cx);
        };
        self.op = hop_op(trap, &hop.action);
        self.try_hop = 0;
        self.click(cx)
    }

    /// One pass of the `tryHop` loop: log, `await trap.interact(op)`, then the 17-tick entry wait.
    fn click(&mut self, cx: &mut Cx<'_>) -> Transition {
        let (Some(trap), Some(hop)) = (&self.trap, &self.hop) else {
            return self.walk_to_stand(cx);
        };
        let retry = if self.try_hop > 0 { " (retry)" } else { "" };
        let name = trap.name.as_deref().unwrap_or(&hop.loc);
        self.logs
            .push_back(format!("acquire: {} {name}{retry}", self.op));
        // `Loc.interact(op)` sends nothing when the posted loc does not offer the op.
        let offered = present_ops(trap).any(|have| have.to_lowercase() == self.op.to_lowercase());
        if offered {
            cx.emit(InteractReq::Loc {
                x: trap.x,
                z: trap.z,
                level: trap.level,
                action: self.op.clone(),
                id: Some(trap.id),
            });
        }
        self.phase = Phase::Entering {
            ticks_left: ENTER_TICKS,
        };
        Transition::Wait
    }

    /// One tick of `delayUntilTicks(() => Game.tile()?.z >= 9000, 17)`: a check each tick, the last on the 17th.
    fn entering(&mut self, ticks_left: u32, cx: &mut Cx<'_>) -> Transition {
        if here().is_some_and(|here| here.z >= UNDERGROUND_Z) {
            return self.after_clicks(cx);
        }
        let ticks_left = ticks_left.saturating_sub(1);
        if ticks_left > 0 {
            self.phase = Phase::Entering { ticks_left };
            return Transition::Wait;
        }
        // Not entered: `trap = findHop() ?? trap`, then the next click, if any.
        self.try_hop += 1;
        if self.try_hop >= HOP_TRIES {
            return self.after_clicks(cx);
        }
        if let Some(found) = self.hop.as_ref().and_then(find_hop) {
            self.trap = Some(found);
        }
        self.click(cx)
    }

    /// After the loop: say so when the player is still above ground, then walk to the stand.
    fn after_clicks(&mut self, cx: &mut Cx<'_>) -> Transition {
        if here().is_none_or(|here| here.z < UNDERGROUND_Z) {
            if let Some(hop) = &self.hop {
                self.logs.push_back(format!(
                    "acquire: {} hop did not enter dungeon — will path to stand",
                    hop.loc
                ));
            }
        }
        self.walk_to_stand(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compat::walk::tests::{reset, NoJs};
    use crate::machine::{self, Started};
    use serde_json::Value;

    const STAND: WorldTile = WorldTile {
        x: 2997,
        z: 9844,
        level: 0,
    };
    /// The tile south of the Falador trapdoor (3019, 3450).
    const HOP_FROM: WorldTile = WorldTile {
        x: 3019,
        z: 3449,
        level: 0,
    };
    const UNDERGROUND: WorldTile = WorldTile {
        x: 3019,
        z: 9849,
        level: 0,
    };

    fn nurmof() -> Value {
        json!({ "vendor": {
            "keeper": "Nurmof",
            "stand": { "x": STAND.x, "z": STAND.z, "level": 0 },
            "bankStand": { "x": 3013, "z": 3355, "level": 0 },
            "hopFrom": { "x": HOP_FROM.x, "z": HOP_FROM.z, "level": 0 },
            "hopLoc": "Trapdoor",
            "hopAction": "Climb-down",
        } })
    }

    fn trapdoor(actions: &[&str]) -> SceneRow {
        SceneRow {
            id: 1570,
            name: Some("Trapdoor".into()),
            x: 3019,
            z: 3450,
            level: 0,
            distance: 1,
            actions: actions
                .iter()
                .map(|action| (*action).into())
                .collect::<Vec<_>>()
                .into(),
            ..SceneRow::default()
        }
    }

    fn post(tick: u64, here: WorldTile, locs: Vec<SceneRow>) {
        observed::post(tick, |post| {
            post.session(true)
                .here(observed::Tile {
                    x: here.x,
                    z: here.z,
                    level: here.level,
                })
                .locs(locs);
        });
    }

    fn start(vendor: Value) -> machine::Handle {
        match machine::start("tool-vendor-walk", vendor, Vec::new(), 0) {
            Started::Running(handle) => handle,
            other => panic!("tool-vendor-walk runs, got {other:?}"),
        }
    }

    fn kick(handle: machine::Handle) -> Vec<InteractReq> {
        machine::kick(handle, &mut NoJs);
        machine::merge_ops(Vec::new())
    }

    fn tick() -> Vec<InteractReq> {
        machine::step(&mut NoJs);
        machine::merge_ops(Vec::new())
    }

    fn click(action: &str) -> InteractReq {
        InteractReq::Loc {
            x: 3019,
            z: 3450,
            level: 0,
            action: action.to_owned(),
            id: Some(1570),
        }
    }

    fn is_stand_walk(op: &InteractReq) -> bool {
        matches!(op, InteractReq::WalkNear { x, z, level, radius: 4, .. }
            if (*x, *z, *level) == (STAND.x, STAND.z, STAND.level))
    }

    #[test]
    fn the_hop_is_taken_only_from_above_ground_toward_an_underground_stand() {
        let stand = Tile {
            x: STAND.x,
            z: STAND.z,
            level: 0,
        };
        let at = |x, z| WorldTile { x, z, level: 0 };
        assert!(needs_surface_hop(stand, HOP_FROM));
        assert!(needs_surface_hop(stand, at(3100, 8999)));
        // z 9000 and up is underground, so no hop (the frozen guard is `here.z < 9000`).
        assert!(!needs_surface_hop(stand, at(3019, 9000)));
        assert!(!needs_surface_hop(stand, UNDERGROUND));
        // A surface stand (Bob) never needs the hop.
        assert!(!needs_surface_hop(
            Tile {
                x: 3231,
                z: 3203,
                level: 0
            },
            HOP_FROM
        ));
    }

    #[test]
    fn a_surface_player_at_the_hop_tile_climbs_the_trapdoor_then_walks_to_the_stand() {
        reset();
        post(1, HOP_FROM, vec![trapdoor(&["Climb-down", "Close"])]);
        let handle = start(nurmof());
        assert_eq!(kick(handle), vec![click("Climb-down")]);
        // Nothing more is sent while the lift is awaited.
        for step in 2..=5 {
            post(step, HOP_FROM, vec![trapdoor(&["Climb-down", "Close"])]);
            assert_eq!(tick(), vec![], "tick {step}");
        }
        // Underground: the click is not repeated, the walk to the stand starts.
        post(6, UNDERGROUND, vec![]);
        let ops = tick();
        assert_eq!(ops.len(), 1, "{ops:?}");
        assert!(is_stand_walk(&ops[0]), "{ops:?}");
    }

    #[test]
    fn a_lift_that_never_lands_is_clicked_twice_with_a_seventeen_tick_wait_each() {
        reset();
        let scene = || vec![trapdoor(&["Climb-down", "Close"])];
        post(1, HOP_FROM, scene());
        let handle = start(nurmof());
        assert_eq!(kick(handle), vec![click("Climb-down")]);
        for step in 1..=16u64 {
            post(1 + step, HOP_FROM, scene());
            assert_eq!(tick(), vec![], "wait tick {step}");
        }
        post(18, HOP_FROM, scene());
        assert_eq!(tick(), vec![click("Climb-down")], "the 17th tick retries");
        for step in 1..=16u64 {
            post(18 + step, HOP_FROM, scene());
            assert_eq!(tick(), vec![], "second wait tick {step}");
        }
        post(35, HOP_FROM, scene());
        let ops = tick();
        assert_eq!(ops.len(), 1, "no third click: {ops:?}");
        assert!(is_stand_walk(&ops[0]), "{ops:?}");
    }

    #[test]
    fn a_closed_trapdoor_is_opened_with_the_op_chosen_once_from_its_actions() {
        reset();
        post(1, HOP_FROM, vec![trapdoor(&["Open"])]);
        let handle = start(nurmof());
        assert_eq!(kick(handle), vec![click("Open")]);
        // The opened trapdoor now offers Climb-down, but the op stays the first pick.
        for step in 1..=16u64 {
            post(1 + step, HOP_FROM, vec![trapdoor(&["Climb-down", "Close"])]);
            let _ = tick();
        }
        post(18, HOP_FROM, vec![trapdoor(&["Climb-down", "Close"])]);
        assert_eq!(
            tick(),
            vec![],
            "Open is no longer offered, so nothing is sent"
        );
    }

    #[test]
    fn a_missing_trapdoor_sends_no_click_and_paths_to_the_stand() {
        reset();
        post(1, HOP_FROM, vec![]);
        let handle = start(nurmof());
        let ops = kick(handle);
        assert_eq!(ops.len(), 1, "{ops:?}");
        assert!(is_stand_walk(&ops[0]), "{ops:?}");
    }

    #[test]
    fn an_underground_player_walks_straight_to_the_stand() {
        reset();
        post(1, UNDERGROUND, vec![trapdoor(&["Climb-down"])]);
        let handle = start(nurmof());
        let ops = kick(handle);
        assert_eq!(ops.len(), 1, "{ops:?}");
        assert!(is_stand_walk(&ops[0]), "{ops:?}");
    }

    #[test]
    fn the_op_is_the_hop_action_when_offered_else_the_first_climb_enter_or_open_action() {
        let op = |actions: &[&str]| hop_op(&trapdoor(actions), "Climb-down");
        assert_eq!(op(&["Open", "Climb-down"]), "Climb-down");
        assert_eq!(op(&["Examine", "Climb-Down"]), "Climb-Down");
        assert_eq!(op(&["Examine", "Enter", "Open"]), "Enter");
        assert_eq!(op(&["Examine", "Search"]), "Climb-down");
    }
}
