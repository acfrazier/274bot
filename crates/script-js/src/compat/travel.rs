//! The walk and travel families (fence F09) on the step-machine host: the
//! thin rows.
//!
//! The gameplay policy — the `walkResilient` ladder, `walkOpening`,
//! `DirectNavigator`, `WalkExecutor.probeDest`, `Traversal.walkTo` with the
//! boat-fare recovery, `walkToToolVendor` and return-to-anchor — lives in
//! [`script::travel`], surface-neutral. This module runs each core as a
//! [`crate::machine`] family: it decodes the start arguments, lends the
//! row's [`Cx`] to the core as its [`script::travel::Host`]
//! ([`crate::compat::travel_host`]), and maps each [`Poll`] onto the row's
//! [`Step`]: a `log` or `sustain` hook call, a wait, the result, or the
//! hook's own rejection. JavaScript starts a family and awaits one
//! completion.

use crate::compat::task_host::begin;
use crate::machine::{Begin, Call, Cx, Family, Reply, Step};
use script::interact::InteractReq;
use script::travel::hook::{LOG, SUSTAIN};
use script::travel::{anchor_return, boat_fare, tool_vendor, walk, Poll};
use serde_json::{json, Value};

/// The hooks of a family that logs and pumps `sustain`.
const LOG_SUSTAIN: &[&str] = &["log", "sustain"];

/// A core's poll as the row's step.
fn settle<T>(poll: Poll<T>, thrown: Option<crate::machine::Thrown>) -> Step<T> {
    match poll {
        Poll::Log(line) => Step::Call(Call {
            hook: LOG,
            args: vec![json!(line)],
        }),
        Poll::Sustain => Step::Call(Call {
            hook: SUSTAIN,
            args: Vec::new(),
        }),
        Poll::Wait => Step::Wait,
        Poll::Done(value) => Step::Done(value),
        Poll::Fail => Step::Fail(thrown.expect("a travel core fails only on a thrown reply")),
    }
}

/// Step a core that calls hooks: it is told whether the hook this row last
/// called threw, and fails the row with that rejection.
fn step<T>(cx: &mut Cx<'_>, poll: impl FnOnce(&mut Cx<'_>, bool) -> Poll<T>) -> Step<T> {
    let thrown = match cx.reply() {
        Some(Reply::Threw(thrown)) => Some(thrown),
        _ => None,
    };
    let polled = poll(cx, thrown.is_some());
    settle(polled, thrown)
}

/// Frozen `Traversal.walkResilient(dest, opts)` ([`walk::WalkResilient`]).
pub(crate) struct WalkResilient(walk::WalkResilient);

impl Family for WalkResilient {
    const NAME: &'static str = "walk-resilient";
    const CALLBACKS: &'static [&'static str] = LOG_SUSTAIN;
    /// Frozen `log(...)` is not awaited; `await Sustain.run()` is.
    const SYNC_HOOKS: &'static [usize] = &[LOG];
    /// The first baked walk goes out in the caller's turn.
    const KICK_ON_START: bool = true;
    const WALKING_OPERATION: bool = true;
    type Args = walk::WalkResilientArgs;
    type Output = bool;

    fn begin(args: walk::WalkResilientArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(walk::WalkResilient::begin(args, cx), Self)
    }

    fn release(&self) -> Option<InteractReq> {
        self.0.release()
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        step(cx, |cx, threw| self.0.poll(cx, threw))
    }
}

/// Frozen `walkToToolVendor` ([`tool_vendor::ToolVendorWalk`]).
pub(crate) struct ToolVendorWalk(tool_vendor::ToolVendorWalk);

impl Family for ToolVendorWalk {
    const NAME: &'static str = "tool-vendor-walk";
    /// The walk legs call these hooks by their own indices: `walk-resilient`'s `log` and `sustain`.
    const CALLBACKS: &'static [&'static str] = LOG_SUSTAIN;
    /// Frozen `log(...)` is not awaited; `await Sustain.run()` is.
    const SYNC_HOOKS: &'static [usize] = &[LOG];
    /// The first walk goes out in the caller's turn.
    const KICK_ON_START: bool = true;
    const WALKING_OPERATION: bool = true;
    type Args = tool_vendor::ToolVendorWalkArgs;
    type Output = bool;

    fn begin(args: tool_vendor::ToolVendorWalkArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self(tool_vendor::ToolVendorWalk::begin(args)))
    }

    /// A superseded or ended row stops the walk leg it armed.
    fn release(&self) -> Option<InteractReq> {
        self.0.release()
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        step(cx, |cx, threw| self.0.poll(cx, threw))
    }
}

/// Frozen `WalkExecutor.probeDest` ([`walk::ProbeDest`]).
pub(crate) struct ProbeDest(walk::ProbeDest);

impl Family for ProbeDest {
    const NAME: &'static str = "walk-probe-dest";
    type Args = walk::ProbeDestArgs;
    type Output = Value;

    fn begin(args: walk::ProbeDestArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(walk::ProbeDest::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        settle(self.0.poll(cx), None)
    }
}

/// Frozen `walkOpening` ([`walk::WalkOpening`]).
pub(crate) struct WalkOpening(walk::WalkOpening);

impl Family for WalkOpening {
    const NAME: &'static str = "walk-opening";
    const CALLBACKS: &'static [&'static str] = &["log"];
    const SYNC_HOOKS: &'static [usize] = &[LOG];
    const KICK_ON_START: bool = true;
    const WALKING_OPERATION: bool = true;
    type Args = walk::WalkOpeningArgs;
    type Output = bool;

    fn begin(args: walk::WalkOpeningArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(walk::WalkOpening::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        step(cx, |cx, threw| self.0.poll(cx, threw))
    }
}

/// Frozen synchronous `DirectNavigator.walk(dest)`: settles in its begin.
pub(crate) struct DirectClick;

impl Family for DirectClick {
    const NAME: &'static str = "direct-walk-click";
    type Args = walk::DirectClickArgs;
    type Output = bool;

    fn begin(args: walk::DirectClickArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Done(walk::direct_click(args, cx))
    }

    fn step(&mut self, _cx: &mut Cx<'_>) -> Step<bool> {
        Step::Done(false)
    }
}

/// Frozen `DirectNavigator.walkTo(dest, radius, timeoutMs)`
/// ([`walk::DirectWalk`]).
pub(crate) struct DirectWalk(walk::DirectWalk);

impl Family for DirectWalk {
    const NAME: &'static str = "direct-walk";
    const WALKING_OPERATION: bool = true;
    type Args = walk::DirectWalkArgs;
    type Output = bool;

    fn begin(args: walk::DirectWalkArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(walk::DirectWalk::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        settle(self.0.poll(cx), None)
    }
}

/// Frozen `Traversal.walkTo(dest, opts)` ([`boat_fare::WalkTo`]).
pub(crate) struct WalkTo(boat_fare::WalkTo);

impl Family for WalkTo {
    const NAME: &'static str = "walk-to";
    const WALKING_OPERATION: bool = true;
    const CALLBACKS: &'static [&'static str] = LOG_SUSTAIN;
    /// Frozen `log(...)` is not awaited; `await Sustain.run()` is.
    const SYNC_HOOKS: &'static [usize] = &[LOG];
    type Args = boat_fare::WalkToArgs;
    type Output = bool;

    fn begin(args: boat_fare::WalkToArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(boat_fare::WalkTo::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        step(cx, |cx, threw| self.0.poll(cx, threw))
    }

    fn release(&self) -> Option<InteractReq> {
        self.0.release()
    }
}

/// Frozen `createReturnToAnchorTask(...).execute`
/// ([`anchor_return::ReturnToAnchor`]).
pub(crate) struct ReturnToAnchor(anchor_return::ReturnToAnchor);

impl Family for ReturnToAnchor {
    const NAME: &'static str = "return-to-anchor";
    const CALLBACKS: &'static [&'static str] = LOG_SUSTAIN;
    /// Frozen `host.log?.(m)` is not awaited; `await Sustain.run()` is.
    const SYNC_HOOKS: &'static [usize] = &[LOG];
    /// The first walk goes out in the caller's turn.
    const KICK_ON_START: bool = true;
    const WALKING_OPERATION: bool = true;
    type Args = anchor_return::ReturnToAnchorArgs;
    type Output = ();

    fn begin(args: anchor_return::ReturnToAnchorArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        begin(anchor_return::ReturnToAnchor::begin(args), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<()> {
        step(cx, |cx, threw| self.0.poll(cx, threw))
    }
}
