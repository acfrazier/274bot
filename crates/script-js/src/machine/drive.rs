//! Drive one row's steps and callbacks within a pass.

use script::native;
use serde_json::Value;
use std::cell::Cell;

use super::cx::{Called, Cx, Ending, Js};
use super::family::{AbortReason, Call, Outcome, Reply, Step, CALLS_PER_TICK};
#[cfg(feature = "test-hooks")]
use super::host::TEST_STEPS;
use super::host::{HOST, SESSION_HELD, TERMINATED};
use super::lifecycle::release_op;
use super::row::Row;
use super::walking::{observed_user_move_intent_seq, with_walk_baseline};

pub(super) fn settle(row: &Row, outcome: Outcome, at: usize) {
    HOST.with(|host| host.borrow_mut().finish_row(row, outcome, at));
}

/// One row's steps for this pass; `Some` when it ended. Stops, leaving
/// the row as it is, once join has claimed the tick.
pub(super) fn drive(row: &mut Row, js: &mut impl Js, at: &mut usize) -> Option<Outcome> {
    drive_in_pass(row, js, at, false)
}

pub(super) fn drive_snapshot(row: &mut Row, js: &mut impl Js, at: &mut usize) -> Option<Outcome> {
    drive_in_pass(row, js, at, true)
}

pub(super) fn drive_in_pass(
    row: &mut Row,
    js: &mut impl Js,
    at: &mut usize,
    snapshot: bool,
) -> Option<Outcome> {
    if row.rebaseline_on_resume {
        // Pause and reconnect holds produce no runnable observations. Refresh
        // on the first eligible resumed step, after its Running snapshot.
        // An actual post-hold takeover (including its early atomic notice)
        // must never be absorbed into the carried operation's baseline.
        if !SESSION_HELD.with(Cell::get)
            && HOST.with(|host| host.borrow().takeover_seq()) <= row.intent_baseline
        {
            row.intent_baseline = observed_user_move_intent_seq();
        }
        row.rebaseline_on_resume = false;
    }
    let baseline = row.carries_walk_baseline.then_some(row.intent_baseline);
    with_walk_baseline(baseline, || drive_inner(row, js, at, snapshot))
}

pub(super) fn drive_inner(
    row: &mut Row,
    js: &mut impl Js,
    at: &mut usize,
    snapshot: bool,
) -> Option<Outcome> {
    loop {
        if js.claimed() || TERMINATED.with(Cell::get) {
            return None;
        }
        if let Some(pending) = &row.pending {
            row.reply = Some(js.poll(pending)?);
            row.pending = None;
        }
        if row.calls == CALLS_PER_TICK {
            return None;
        }
        // A pass that steps a row has read what a seat page left for it. A
        // row that the callback budget halts was not stepped and keeps it.
        row.seat_changed = false;
        #[cfg(feature = "test-hooks")]
        TEST_STEPS.with(|steps| *steps.borrow_mut().entry(row.handle).or_insert(0) += 1);
        if let Turn::Finish(outcome) = take_turn(row, js, at, snapshot) {
            return outcome;
        }
    }
}

/// What one step leaves the drive loop to do: step again, or end with this result (`None`: wait).
enum Turn {
    Again,
    Finish(Option<Outcome>),
}

/// One step of the row, then the ops and ending it leaves behind.
fn take_turn(row: &mut Row, js: &mut impl Js, at: &mut usize, snapshot: bool) -> Turn {
    let mut ops = Vec::new();
    let context = row.start_context();
    let mut cx = Cx {
        ops: &mut ops,
        clock: &mut row.clock,
        reply: row.reply.take(),
        hooks: &row.hooks,
        handle: row.handle,
        context,
        js: Some(&mut *js),
        asks: 0,
        intent_baseline: row.intent_baseline,
        ending: None,
        callback_path: None,
    };
    // Callback continuations belong to the same pass: a snapshot-only
    // pass must not fall back to the normal tick step after a JS call.
    let step = if snapshot {
        row.machine.snapshot_step(&mut cx)
    } else {
        row.machine.step(&mut cx)
    };
    let callback_path = cx.callback_path.take();
    let asked = cx.asks > 0;
    // An ask that failed ends the row whatever the step returned; the
    // ops of that step are dropped with it.
    if let Some(ending) = cx.ending.take() {
        return Turn::Finish(Some(ended_by_ask(row, ending, *at)));
    }
    // An ask started a newer row of this exclusive family: that row
    // owns the tick, so this step's decision and ops are dropped.
    if asked && HOST.with(|host| host.borrow().superseded(row)) {
        place_release(row, *at);
        row.machine.abort(AbortReason::Superseded);
        return Turn::Finish(Some(Outcome::Aborted(AbortReason::Superseded)));
    }
    HOST.with(|host| host.borrow_mut().place(*at, ops, row.capture()));
    apply_step(row, js, at, step, callback_path)
}

/// Apply what a step asked for: wait, end, fail, or run the callback it named.
fn apply_step(
    row: &mut Row,
    js: &mut impl Js,
    at: &mut usize,
    step: Step<Value>,
    callback_path: Option<native::abi::HookPath>,
) -> Turn {
    match step {
        Step::Wait => {
            set_native_phase(row, native::NativePhase::Waiting);
            Turn::Finish(None)
        }
        Step::Done(value) => Turn::Finish(Some(Outcome::Done(value))),
        Step::Fail(thrown) => {
            place_release(row, *at);
            Turn::Finish(Some(Outcome::Failed(thrown)))
        }
        Step::Call(call) => call_turn(row, js, at, call, callback_path),
    }
}

/// An ask ended the row: its release op stays at `at`, and a stop aborts the machine.
fn ended_by_ask(row: &mut Row, ending: Ending, at: usize) -> Outcome {
    place_release(row, at);
    match ending {
        Ending::Stopped => {
            row.machine.abort(AbortReason::Terminated);
            Outcome::Aborted(AbortReason::Terminated)
        }
        Ending::Failed(thrown) => Outcome::Failed(thrown),
    }
}

/// Run the callback a step asked for and record how it settled.
fn call_turn(
    row: &mut Row,
    js: &mut impl Js,
    at: &mut usize,
    call: Call,
    callback_path: Option<native::abi::HookPath>,
) -> Turn {
    let hook = row.hooks.get(call.hook).map(|hook| &hook.callback);
    let called = js.call_for(row.handle, hook, &call.args);
    let synchronous = callback_path.map_or_else(
        || row.sync_hooks.contains(&call.hook),
        |path| path == native::abi::HookPath::CallSync,
    );
    row.calls += 1;
    *at = js.queue_len();
    match called {
        Called::Settled(reply) => {
            row.reply = Some(reply);
            set_native_phase(row, native::NativePhase::Working);
        }
        Called::Pending(pending) if !synchronous => {
            row.pending = Some(pending);
            set_native_phase(row, native::NativePhase::Waiting);
        }
        // A frozen synchronous call sees the promise object.
        Called::Pending(_) => {
            row.reply = Some(Reply::Value(Value::Object(Default::default())));
            set_native_phase(row, native::NativePhase::Working);
        }
        Called::Terminated => {
            TERMINATED.with(|flag| flag.set(true));
            row.machine.abort(AbortReason::Terminated);
            return Turn::Finish(Some(Outcome::Aborted(AbortReason::Terminated)));
        }
    }
    // Local exclusivity still supersedes in the callback turn;
    // native replacement waits for the seat's projected admission.
    if row.native_kind.is_none() && HOST.with(|host| host.borrow().superseded(row)) {
        row.machine.abort(AbortReason::Superseded);
        return Turn::Finish(Some(Outcome::Aborted(AbortReason::Superseded)));
    }
    Turn::Again
}

/// Place the row's release op at `at`, unless a reconnect holds the session.
fn place_release(row: &Row, at: usize) {
    if let Some(op) = release_op(&*row.machine) {
        HOST.with(|host| host.borrow_mut().place(at, vec![op], row.capture()));
    }
}

/// Seat-side phase of a native row; mirror rows carry no phase.
fn set_native_phase(row: &mut Row, phase: native::NativePhase) {
    if row.native_kind.is_some() {
        HOST.with(|host| host.borrow_mut().set_phase(row, phase));
    }
}
