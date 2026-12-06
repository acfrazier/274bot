//! Frozen `walkToToolVendor` (`api/acquisition/ToolAcquire.ts:631-709`): the `tool-vendor-walk` family's core.
//!
//! The walk to a tool shopkeeper is up to three `Traversal.walkResilient` legs and, for the underground Nurmof
//! (stand `z > 9000`), the surface trapdoor hop between the first two. Every leg is the `walk-resilient` core
//! itself ([`WalkResilient`], begun and stepped as a leg), so its ladder, outcomes, `log` and `sustain` calls
//! are the ones `Traversal.walkResilient` has; this core adds only the decisions `walkToToolVendor` makes
//! between legs and the trapdoor click, which is the native loc op `Loc.interact` sends (as `climb-ladder` and
//! `walk-hops` send it). JavaScript passes the vendor and the caller's `log` and `sustain`.

use super::hook::LOG;
use super::walk::{here, set_last_outcome, WalkExecutorOutcome, WalkResilient};
use super::{Host, Poll, TileArg};
use crate::hunt::scene::{with_scene, LocRef, Scene};
use crate::interact::InteractReq;
use api::snapshot::WorldTile;
use serde::Deserialize;
use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::rc::Rc;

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

/// The fields of a `ToolVendor` `walkToToolVendor` reads.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VendorArgs {
    stand: TileArg,
    #[serde(default)]
    hop_from: Option<TileArg>,
    #[serde(default)]
    hop_loc: Option<String>,
    #[serde(default)]
    hop_action: Option<String>,
}

#[derive(Deserialize)]
pub struct ToolVendorWalkArgs {
    vendor: VendorArgs,
}

/// A whole surface hop: the frozen guard needs `hopFrom`, `hopLoc` and `hopAction` all truthy.
struct Hop {
    from: TileArg,
    loc: String,
    action: String,
}

/// Frozen `needsToolVendorSurfaceHop` past its hop-fields guard (`ToolAcquire.ts:639-644`): an underground stand,
/// the player above ground and more than [`HOP_DISTANCE`] tiles from it.
fn needs_surface_hop(stand: TileArg, here: WorldTile) -> bool {
    stand.z > UNDERGROUND_Z
        && here.z < UNDERGROUND_Z
        && here.x.abs_diff(stand.x).max(here.z.abs_diff(stand.z)) > HOP_DISTANCE
}

/// The posted trapdoor the clicks use: the row's own copy, taken when found.
struct Trap {
    id: i32,
    name: Option<String>,
    x: i32,
    z: i32,
    level: i32,
    actions: Vec<Rc<str>>,
}

impl Trap {
    fn of(loc: &LocRef<'_>) -> Self {
        Self {
            id: loc.id,
            name: loc.name.map(str::to_string),
            x: loc.x,
            z: loc.z,
            level: loc.level,
            actions: loc.actions.to_vec(),
        }
    }

    /// The ops the loc offers, without empty and `hidden` slots (the frozen `actions()`).
    fn present_ops(&self) -> impl Iterator<Item = &str> {
        self.actions
            .iter()
            .map(|op| &**op)
            .filter(|op| !op.is_empty() && *op != "hidden")
    }
}

/// Frozen `trap.actions().includes(hopAction) ? hopAction : (trap.actions().find(a => /climb-down|enter|open/i
/// .test(a)) ?? hopAction)` (`ToolAcquire.ts:683-686`).
fn hop_op(trap: &Trap, hop_action: &str) -> String {
    if trap.present_ops().any(|op| op == hop_action) {
        return hop_action.to_owned();
    }
    trap.present_ops()
        .find(|op| is_climb_op(op))
        .unwrap_or(hop_action)
        .to_owned()
}

/// The ops a climb-down, enter or open action names, ignoring ASCII case.
fn is_climb_op(op: &str) -> bool {
    let op = op.to_ascii_lowercase();
    ["climb-down", "enter", "open"]
        .iter()
        .any(|word| op.contains(word))
}

/// Frozen `findHop` (`ToolAcquire.ts:672-674`): the nearest loc named `hopLoc` offering `hopAction`, else the
/// nearest named `hopLoc` (the action list can lag the scene).
fn find_hop(hop: &Hop) -> Option<Trap> {
    let name = hop.loc.trim().to_lowercase();
    let op = hop.action.to_lowercase();
    with_scene(|scene| nearest_hop(scene, &name, &op))
}

/// The nearest loc named `name` that offers `op`, else the nearest loc named `name`.
fn nearest_hop(scene: &dyn Scene, name: &str, op: &str) -> Option<Trap> {
    let mut offering: Option<(i32, Trap)> = None;
    let mut named: Option<(i32, Trap)> = None;
    scene.since_login().for_each_loc(&mut |loc| {
        let named_here = match &loc.name {
            Some(have) => have.trim().to_lowercase() == name,
            None => false,
        };
        if !named_here {
            return ControlFlow::Continue(());
        }
        if offers_op(loc.actions, op) && closer(&offering, loc.distance) {
            offering = Some((loc.distance, Trap::of(&loc)));
        }
        if closer(&named, loc.distance) {
            named = Some((loc.distance, Trap::of(&loc)));
        }
        ControlFlow::Continue(())
    });
    offering.or(named).map(|(_, trap)| trap)
}

/// Whether a loc's present actions include `op` (lower-cased), skipping empty
/// and `hidden` slots.
fn offers_op<S: AsRef<str>>(actions: &[S], op: &str) -> bool {
    actions.iter().any(|have| {
        let have = have.as_ref();
        !have.is_empty() && have != "hidden" && have.to_lowercase() == op
    })
}

/// Whether a loc at `distance` beats the held `best` candidate: the nearest
/// wins, and any candidate loses to a missing one.
fn closer(best: &Option<(i32, Trap)>, distance: i32) -> bool {
    best.as_ref()
        .is_none_or(|(best_distance, _)| distance < *best_distance)
}

/// One `Traversal.walkResilient` leg: a running `walk-resilient` core, or the answer it settled on at begin.
enum Walk {
    Running(Box<WalkResilient>),
    Settled(bool),
}

/// A hook call a step hands the script.
enum HookCall {
    Log(String),
    Sustain,
}

/// What driving a leg one step produced.
enum Leg {
    Wait(Walk),
    Call(Walk, HookCall),
    Done(bool),
}

/// `walkResilient(dest, { radius, timeoutMs })`, begun the way `Traversal.walkResilient` starts the family.
fn begin_walk(dest: TileArg, radius: i32, timeout_ms: u64, host: &mut dyn Host) -> Walk {
    match WalkResilient::leg(dest.world(), radius, timeout_ms, host) {
        Ok(walk) => Walk::Running(Box::new(walk)),
        Err(result) => Walk::Settled(result),
    }
}

fn drive(walk: Walk, host: &mut dyn Host) -> Leg {
    match walk {
        Walk::Settled(result) => Leg::Done(result),
        // A leg never sees the reply the row's own step took.
        Walk::Running(mut running) => match running.poll(host, false) {
            Poll::Wait => Leg::Wait(Walk::Running(running)),
            Poll::Log(line) => Leg::Call(Walk::Running(running), HookCall::Log(line)),
            Poll::Sustain => Leg::Call(Walk::Running(running), HookCall::Sustain),
            Poll::Done(result) => Leg::Done(result),
            Poll::Fail => unreachable!("a walk leg is polled without a reply"),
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
}

enum Advance {
    Wait,
    Call(HookCall),
    Done(bool),
}

/// One `walkToToolVendor(vendor, log)`.
pub struct ToolVendorWalk {
    stand: TileArg,
    hop: Option<Hop>,
    phase: Phase,
    /// The trapdoor the clicks use, as found (the frozen `trap`).
    trap: Option<Trap>,
    /// The op the clicks use (the frozen `op`).
    op: String,
    /// The click in progress (the frozen `tryHop`).
    try_hop: u8,
    logs: VecDeque<String>,
    /// A call the next step makes once the queued logs were written.
    call: Option<HookCall>,
    result: Option<bool>,
    /// This tick's advance ended waiting (logs were written after).
    waiting: bool,
}

impl ToolVendorWalk {
    pub fn begin(args: ToolVendorWalkArgs) -> Self {
        let vendor = args.vendor;
        let hop = match (vendor.hop_from, vendor.hop_loc, vendor.hop_action) {
            (Some(from), Some(loc), Some(action)) if !loc.is_empty() && !action.is_empty() => {
                Some(Hop { from, loc, action })
            }
            _ => None,
        };
        Self {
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
        }
    }

    /// A superseded or ended row stops the walk leg it armed.
    pub fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            Phase::HopWalk(Walk::Running(walk))
            | Phase::CloseIn(Walk::Running(walk))
            | Phase::Stand(Walk::Running(walk)) => walk.release(),
            _ => None,
        }
    }

    /// One family step; `threw` is whether the hook this row last called
    /// rejected.
    pub fn poll(&mut self, host: &mut dyn Host, threw: bool) -> Poll<bool> {
        if host.user_move_intent_interrupted() {
            set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
            if let Some(stop) = self.release() {
                host.emit(stop);
            }
            return Poll::Done(false);
        }
        if threw {
            set_last_outcome(Some(WalkExecutorOutcome::Failed));
            return Poll::Fail;
        }
        loop {
            if let Some(poll) = self.next_step(host) {
                return poll;
            }
        }
    }

    /// One pass of the poll loop: `Some` ends this poll with that result, `None`
    /// runs the loop again.
    fn next_step(&mut self, host: &mut dyn Host) -> Option<Poll<bool>> {
        if let Some(line) = self.logs.pop_front() {
            return host.has(LOG).then_some(Poll::Log(line));
        }
        if let Some(call) = self.call.take() {
            return Some(match call {
                HookCall::Log(line) => Poll::Log(line),
                HookCall::Sustain => Poll::Sustain,
            });
        }
        if let Some(result) = self.result {
            return Some(Poll::Done(result));
        }
        if std::mem::take(&mut self.waiting) {
            return Some(Poll::Wait);
        }
        match self.advance(host) {
            Advance::Wait => self.waiting = true,
            Advance::Call(call) => self.call = Some(call),
            Advance::Done(result) => self.result = Some(result),
        }
        None
    }

    /// Run decisions and legs until one needs a tick, asks for a hook call or the walk ends.
    fn advance(&mut self, host: &mut dyn Host) -> Advance {
        loop {
            let phase = std::mem::replace(&mut self.phase, Phase::Over);
            match self.step_phase(phase, host) {
                Ok(Transition::Continue) => {}
                Ok(Transition::Wait) => return Advance::Wait,
                Err(advance) => return advance,
            }
        }
    }

    /// Runs one phase. `Err` ends `advance` with that result; `Ok` is what the
    /// loop does next.
    fn step_phase(&mut self, phase: Phase, host: &mut dyn Host) -> Result<Transition, Advance> {
        match phase {
            Phase::Start => Ok(self.start(host)),
            Phase::HopWalk(walk) => match self.drive_leg(Phase::HopWalk, walk, host)? {
                // `if (!(await walkResilient(hopFrom, ...))) return false;`
                false => Err(Advance::Done(false)),
                true => Ok(self.after_hop_walk(host)),
            },
            Phase::CloseIn(walk) => {
                self.drive_leg(Phase::CloseIn, walk, host)?;
                Ok(self.after_close_in(host))
            }
            Phase::Entering { ticks_left } => Ok(self.entering(ticks_left, host)),
            Phase::Stand(walk) => match self.drive_leg(Phase::Stand, walk, host) {
                Ok(result) => Err(Advance::Done(result)),
                Err(advance) => Err(advance),
            },
            Phase::Over => Err(Advance::Done(false)),
        }
    }

    /// Drives one walk leg. `Err` ends `advance` with the leg's pending outcome,
    /// after the leg is put back in its phase; `Ok` is the leg's result.
    fn drive_leg(
        &mut self,
        wrap: fn(Walk) -> Phase,
        walk: Walk,
        host: &mut dyn Host,
    ) -> Result<bool, Advance> {
        match drive(walk, host) {
            Leg::Wait(walk) => Err(self.keep(wrap(walk), Advance::Wait)),
            Leg::Call(walk, call) => Err(self.keep(wrap(walk), Advance::Call(call))),
            Leg::Done(result) => Ok(result),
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
        dest: TileArg,
        radius: i32,
        timeout_ms: u64,
        host: &mut dyn Host,
    ) -> Transition {
        self.phase = wrap(begin_walk(dest, radius, timeout_ms, host));
        Transition::Continue
    }

    fn walk_to_stand(&mut self, host: &mut dyn Host) -> Transition {
        self.go(Phase::Stand, self.stand, STAND_RADIUS, STAND_MS, host)
    }

    /// The top of `walkToToolVendor`: underground already, the surface hop, or straight to the stand.
    fn start(&mut self, host: &mut dyn Host) -> Transition {
        let here = here();
        // Already underground (Nurmof stand plane), skip the surface hop.
        if here.is_some_and(|here| self.stand.z > UNDERGROUND_Z && here.z > UNDERGROUND_Z) {
            return self.walk_to_stand(host);
        }
        let hop = self
            .hop
            .as_ref()
            .zip(here)
            .filter(|(_, here)| needs_surface_hop(self.stand, *here))
            .map(|(hop, _)| (hop.from, hop.loc.clone()));
        let Some((from, loc)) = hop else {
            return self.walk_to_stand(host);
        };
        self.logs.push_back(format!("acquire: hop {loc} @ {from}"));
        self.go(Phase::HopWalk, from, HOP_RADIUS, HOP_MS, host)
    }

    /// The hop walk arrived: the trapdoor, or the stand when the walk already went underground.
    fn after_hop_walk(&mut self, host: &mut dyn Host) -> Transition {
        // The walk may already have pathed underground; go straight to the stand.
        if here().is_some_and(|here| here.z > UNDERGROUND_Z) {
            self.logs.push_back(
                "acquire: already underground after hop walk — skipping trapdoor".into(),
            );
            return self.walk_to_stand(host);
        }
        self.trap = self.hop.as_ref().and_then(find_hop);
        if self.trap.is_some() {
            return self.begin_clicks(host);
        }
        // Close in one more step on the hop pin, then re-query.
        let Some(from) = self.hop.as_ref().map(|hop| hop.from) else {
            return self.walk_to_stand(host);
        };
        self.go(Phase::CloseIn, from, CLOSE_IN_RADIUS, CLOSE_IN_MS, host)
    }

    fn after_close_in(&mut self, host: &mut dyn Host) -> Transition {
        self.trap = self.hop.as_ref().and_then(find_hop);
        if self.trap.is_some() {
            return self.begin_clicks(host);
        }
        if let Some(hop) = &self.hop {
            self.logs.push_back(format!(
                "acquire: no {} in scene at hop — pathing to stand",
                hop.loc
            ));
        }
        self.walk_to_stand(host)
    }

    /// The trapdoor is posted: pick the op once, then click.
    fn begin_clicks(&mut self, host: &mut dyn Host) -> Transition {
        let (Some(trap), Some(hop)) = (&self.trap, &self.hop) else {
            return self.walk_to_stand(host);
        };
        self.op = hop_op(trap, &hop.action);
        self.try_hop = 0;
        self.click(host)
    }

    /// One pass of the `tryHop` loop: log, `await trap.interact(op)`, then the 17-tick entry wait.
    fn click(&mut self, host: &mut dyn Host) -> Transition {
        let (Some(trap), Some(hop)) = (&self.trap, &self.hop) else {
            return self.walk_to_stand(host);
        };
        let retry = if self.try_hop > 0 { " (retry)" } else { "" };
        let name = trap.name.as_deref().unwrap_or(&hop.loc);
        self.logs
            .push_back(format!("acquire: {} {name}{retry}", self.op));
        // `Loc.interact(op)` sends nothing when the posted loc does not offer the op.
        let offered = trap
            .present_ops()
            .any(|have| have.to_lowercase() == self.op.to_lowercase());
        if offered {
            host.emit(InteractReq::Loc {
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
    fn entering(&mut self, ticks_left: u32, host: &mut dyn Host) -> Transition {
        if here().is_some_and(|here| here.z >= UNDERGROUND_Z) {
            return self.after_clicks(host);
        }
        let ticks_left = ticks_left.saturating_sub(1);
        if ticks_left > 0 {
            self.phase = Phase::Entering { ticks_left };
            return Transition::Wait;
        }
        // Not entered: `trap = findHop() ?? trap`, then the next click, if any.
        self.try_hop += 1;
        if self.try_hop >= HOP_TRIES {
            return self.after_clicks(host);
        }
        if let Some(found) = self.hop.as_ref().and_then(find_hop) {
            self.trap = Some(found);
        }
        self.click(host)
    }

    /// After the loop: say so when the player is still above ground, then walk to the stand.
    fn after_clicks(&mut self, host: &mut dyn Host) -> Transition {
        if here().is_none_or(|here| here.z < UNDERGROUND_Z) {
            if let Some(hop) = &self.hop {
                self.logs.push_back(format!(
                    "acquire: {} hop did not enter dungeon — will path to stand",
                    hop.loc
                ));
            }
        }
        self.walk_to_stand(host)
    }
}
