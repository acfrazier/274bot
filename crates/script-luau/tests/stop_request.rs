//! The posted Stop request (ADR 0023 item 29, rule X13 of
//! `LUAU-DESIGN-1114/design-r7.md` section 5).
//!
//! A Stop waits for the slot lock, and the dispatch in flight holds it. So
//! the Stop first asks the run to end its entry at the next check. "Stop all"
//! asks every run before it stops the first. The tests drive real slots and
//! real runs. `api.__test.postStop` writes the request at a known point of an
//! entry; the last test posts from a control thread while every slot thread is
//! inside its tick.
#![cfg(feature = "test-hooks")]

pub mod support;

use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use script::ctx::test_support::NullDriver;
use script::native::snapshot_source::NativeFactsInput;
use script::surface::{LentOutcome, StopPost};
use script::{CompiledTick, RunState, ScriptCtx, SlotScript, StartOutcome, StartPoll};
use script_luau::{LuauSurfaceFactory, LuauSurfaceRun};
use support::{snapshot, spawn, start_with_game_data, stop, tick};

fn started_slot(source: &str) -> SlotScript {
    let mut slot = SlotScript::new();
    slot.bind_surface_factory(Arc::new(LuauSurfaceFactory));
    slot.start_surface(start_with_game_data(source, None, None))
        .expect("Luau Start");
    assert_eq!(slot.poll_start(), StartPoll::Settled(StartOutcome::Ready));
    slot.on_is_up(true);
    slot
}

fn slot_tick(slot: &mut SlotScript, tick: u64) -> LentOutcome {
    let input = snapshot(tick);
    let mut driver = NullDriver::default();
    let mut ctx = ScriptCtx {
        driver: &mut driver,
        tick,
        here: None,
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: None,
        obj_names: None,
        compiled: CompiledTick::default(),
    };
    slot.on_game_tick_lent(&mut ctx, false, &input, NativeFactsInput::default())
}

/// The request ends the Tick entry at the call that wrote it. The run keeps
/// no verdict and takes no further dispatch, and the Stop that follows runs
/// `onStop` once.
#[test]
fn a_posted_stop_ends_the_tick_in_flight_and_the_stop_runs_the_hook() {
    let mut slot = started_slot(
        r#"
        return {
            tick = function()
                api.log("before")
                pcall(api.__test.postStop)
                api.log("after")
            end,
            onPaint = function(ctx)
                api.log("paint")
            end,
            onStop = function(reason)
                api.log("hook " .. reason)
            end,
        }
        "#,
    );
    assert_eq!(slot_tick(&mut slot, 1), LentOutcome::Accepted);
    assert_eq!(
        slot.state(),
        RunState::Running,
        "a request is not a receipt: the slot does not end the run"
    );
    assert_eq!(slot.last_error(), None);
    assert_eq!(
        slot_tick(&mut slot, 2),
        LentOutcome::Refused,
        "no script code runs between the request and the Stop"
    );

    slot.stop();
    let logs = slot.take_pending_logs();
    assert_eq!(logs, ["before", "hook stopped"]);
    assert_eq!(slot.state(), RunState::Idle);
    assert_eq!(slot.last_error(), None);
}

/// The first cause of a run keeps the latch. A request after a watchdog trip
/// does not turn the failed run into a stopped one, and a request after a
/// script stop call keeps that call's receipt.
#[test]
fn a_posted_stop_does_not_replace_an_earlier_cause() {
    let mut tripped = spawn(
        r#"
        return {
            tick = function() api.__test.advance(601) end,
            onStop = function() api.log("hook") end,
        }
        "#,
    );
    let LentOutcome::Failed(failure) = tick(&mut *tripped, &snapshot(1)) else {
        panic!("the tick passes its deadline");
    };
    assert_eq!(failure.code.as_ref(), "luau-watchdog");
    tripped
        .stop_request()
        .expect("a Luau run has a handle")
        .post();
    assert!(tripped.stopped(), "the trip still ends the run");
    assert!(
        stop(tripped).logs.is_empty(),
        "a tripped run gets no hook, with or without a request"
    );

    let mut stopped = spawn(
        r#"
        return {
            tick = function() api.stop("mine") end,
            onStop = function(reason) api.log("hook " .. reason) end,
        }
        "#,
    );
    assert_eq!(tick(&mut *stopped, &snapshot(1)), LentOutcome::Accepted);
    stopped
        .stop_request()
        .expect("a Luau run has a handle")
        .post();
    assert_eq!(
        stopped.script_stop_receipt().map(|receipt| receipt.reason),
        Some("mine".to_owned())
    );
    assert_eq!(stop(stopped).logs, ["hook mine"]);
}

/// A request that arrives between two dispatches refuses the next one, and
/// it does not end the hook that the Stop runs.
#[test]
fn a_posted_stop_refuses_the_next_dispatch_and_leaves_the_hook_alone() {
    let mut run = spawn(
        r#"
        return {
            tick = function() api.log("tick") end,
            onStop = function()
                api.__test.postStop()
                api.log("hook ran to its end")
            end,
        }
        "#,
    );
    run.stop_request().expect("a Luau run has a handle").post();
    assert!(!run.stopped(), "a request is not a stop of the script");
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Refused);
    let done = stop(run);
    assert_eq!(done.logs, ["hook ran to its end"]);
    assert!(done.hook_failure.is_none(), "{:?}", done.hook_failure);
}

const FLEET: usize = 4;

/// "Stop all" of a fleet whose ticks are all in flight. Each tick loops until
/// something ends it, and its deadline is an hour away, so only the request
/// can end it. The control thread uses the product's order: every request,
/// then each Stop in turn. Then no Stop waits for a tick, no run reaches a
/// watchdog verdict, and each hook runs. The serial form stopped each run in
/// turn, and each later run reached its deadline while the earlier ones
/// stopped.
#[test]
fn stop_all_posts_to_every_run_before_it_waits_for_the_first() {
    let slots: Vec<Arc<Mutex<SlotScript>>> = (0..FLEET)
        .map(|_| {
            let mut slot = started_slot(
                r#"
                return {
                    tick = function()
                        while true do
                            local sum = 0
                            for step = 1, 64 do sum = sum + step end
                        end
                    end,
                    onStop = function() api.log("hook") end,
                }
                "#,
            );
            slot.with_surface_run_for_test(|run| {
                run.as_any_mut()
                    .downcast_mut::<LuauSurfaceRun>()
                    .expect("a Luau run")
                    .set_dispatch_budget_for_test(Duration::from_secs(3600));
            })
            .expect("the slot holds its run");
            Arc::new(Mutex::new(slot))
        })
        .collect();
    let posts: Vec<Arc<StopPost>> = slots
        .iter()
        .map(|slot| slot.lock().expect("slot lock").stop_post())
        .collect();

    let outcomes = std::thread::scope(|scope| {
        let (entered_tx, entered_rx) = mpsc::channel();
        let mut workers = Vec::with_capacity(FLEET);
        for slot in &slots {
            let entered = entered_tx.clone();
            workers.push(scope.spawn(move || {
                let mut slot = slot.lock().expect("slot lock");
                entered.send(()).expect("the control thread waits");
                slot_tick(&mut slot, 1)
            }));
        }
        for _ in 0..FLEET {
            entered_rx.recv().expect("each slot thread holds its slot");
        }
        for post in &posts {
            post.post();
        }
        for slot in &slots {
            slot.lock().expect("slot lock").stop();
        }
        workers
            .into_iter()
            .map(|worker| worker.join().expect("slot thread"))
            .collect::<Vec<_>>()
    });

    for (slot, outcome) in slots.iter().zip(outcomes) {
        let mut slot = slot.lock().expect("slot lock");
        assert!(
            matches!(outcome, LentOutcome::Accepted | LentOutcome::Refused),
            "a tick in flight ends at the request, not at a verdict: {outcome:?}"
        );
        assert_eq!(slot.last_error(), None);
        assert_eq!(slot.take_pending_logs(), ["hook"]);
        assert_eq!(slot.state(), RunState::Idle);
    }
}
