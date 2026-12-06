//! The per-frame drive: slot inputs, Start pumps, and script-failure reads.
use std::time::Instant;

use super::{RunnerHandle, RunnerState, StartedRuns};

/// The borrowed frame state of one driven slot, under the runner lock.
struct DrivenSlot<'a, 'b, C> {
    runner: &'a mut scenario::ScenarioRunner,
    client: &'b mut C,
    name: &'a str,
    input: host_play::SlotFrameInput,
    pending: &'a mut Vec<host_play::live_start::PendingCatalogStart>,
    started_runs: &'a StartedRuns,
    start_handle: &'a mut Option<host_play::ScriptStartHandle>,
    catalog: &'a mut Option<host_play::catalog_core::CoreWatch>,
    pair: &'a mut Option<host_play::paired_core::PairWatch>,
    live_timing: &'a mut Option<host_play::live_gate::LiveTiming>,
    login_requests: &'a mut Vec<String>,
}

impl RunnerHandle {
    pub(crate) fn frame<C, T, U>(
        &self,
        client: &mut C,
        name: &str,
        frame: host_play::SlotFrameInput,
        tick_with_hold: T,
        companion_tick: U,
    ) where
        T: Fn(&mut scenario::ScenarioRunner, &mut C, bool),
        U: Fn(&mut scenario::ScenarioRunner, usize, &mut C) -> bool,
    {
        let mut state = self.0.lock().expect("live harness state lock poisoned");
        let RunnerState {
            runner: runner_slot,
            pending,
            started_runs,
            start_handle,
            catalog,
            pair,
            live_timing,
            login_requests,
            ..
        } = &mut *state;
        let Some(runner) = runner_slot.as_mut() else {
            return;
        };
        if runner.drives(name) {
            let mut slot = DrivenSlot {
                runner,
                client,
                name,
                input: frame,
                pending,
                started_runs,
                start_handle,
                catalog,
                pair,
                live_timing,
                login_requests,
            };
            drive_slot(&mut slot, tick_with_hold);
        } else if let Some(index) = runner.companion_for(name) {
            let mut slot = DrivenSlot {
                runner,
                client,
                name,
                input: frame,
                pending,
                started_runs,
                start_handle,
                catalog,
                pair,
                live_timing,
                login_requests,
            };
            slot_companion(&mut slot, index, companion_tick);
        }
    }
}

/// Drive one slot the scenario owns: inputs, Start pump, observation, and the
/// script-failure reads around the tick.
fn drive_slot<C, T>(slot: &mut DrivenSlot<'_, '_, C>, tick_with_hold: T)
where
    T: Fn(&mut scenario::ScenarioRunner, &mut C, bool),
{
    feed_slot_inputs(slot);
    let on_start_script = slot.runner.on_start_script();
    let pump = fire_slot_start(slot, on_start_script);
    observe_table_slots(slot.runner, slot.start_handle.as_ref(), slot.pending);
    continue_slot(slot, pump, tick_with_hold);
}

/// Feed the driven slot its native key input and script paint lines.
fn feed_slot_inputs<C>(slot: &mut DrivenSlot<'_, '_, C>) {
    if slot.runner.needs_key_input() {
        if let Some(input) = slot
            .start_handle
            .as_ref()
            .and_then(|handle| handle.native_input(slot.name))
        {
            slot.runner.set_key_input(input);
        }
    }
    if slot.runner.wants_script_paint() {
        let paint = slot
            .start_handle
            .as_ref()
            .and_then(|handle| handle.paint(slot.name));
        if let Some(paint) = paint {
            slot.runner
                .observe_script_paint(paint.lines.iter().map(String::as_str));
        }
    }
}

/// Fire the driven slot's pending Start, holding when the pair-fixture setup
/// deadline already expired.
fn fire_slot_start<C>(
    slot: &mut DrivenSlot<'_, '_, C>,
    on_start_script: bool,
) -> host_play::live_start::StartScriptPump {
    if pair_setup_expired(slot.live_timing) {
        slot.runner
            .fail_start("paired fixture setup deadline expired before Start");
        return host_play::live_start::StartScriptPump::Hold;
    }
    let table_plan_id = slot.runner.table_plan_id();
    let table_step_ordinal = slot.runner.table_step_ordinal();
    let table_stop_ordinal = slot.runner.table_stop_ordinal();
    host_play::live_start::fire_pending_catalog_start(
        slot.pending,
        host_play::live_start::ScriptPhase {
            on_start_script,
            on_stop_script: slot.runner.on_stop_script(),
        },
        || {
            start_arming(
                slot.start_handle.as_ref(),
                slot.catalog.as_ref(),
                slot.pair.as_ref(),
                table_plan_id,
                table_step_ordinal,
                table_stop_ordinal,
            )
        },
    )
}

/// The arming receipt the Start pump clones for one frame's Start.
fn start_arming(
    handle: Option<&host_play::ScriptStartHandle>,
    catalog: Option<&host_play::catalog_core::CoreWatch>,
    pair: Option<&host_play::paired_core::PairWatch>,
    table_plan_id: u64,
    table_step_ordinal: u64,
    table_stop_ordinal: u64,
) -> host_play::live_start::StartArming {
    host_play::live_start::StartArming {
        handle: handle.cloned(),
        catalog: catalog.cloned(),
        pair: pair.cloned(),
        table_plan_id,
        table_step_ordinal,
        table_stop_ordinal,
    }
}

/// Continue the driven slot after its Start pump: script observation, the
/// pass gate, the tick, and the scenario's own Start-script step.
fn continue_slot<C, T>(
    slot: &mut DrivenSlot<'_, '_, C>,
    pump: host_play::live_start::StartScriptPump,
    tick_with_hold: T,
) where
    T: Fn(&mut scenario::ScenarioRunner, &mut C, bool),
{
    match pump {
        host_play::live_start::StartScriptPump::Hold => {}
        host_play::live_start::StartScriptPump::Failed(error) => {
            slot.runner.fail_start(&error);
        }
        host_play::live_start::StartScriptPump::Continue
        | host_play::live_start::StartScriptPump::CompiledRunning => {
            if pump == host_play::live_start::StartScriptPump::CompiledRunning {
                slot.runner.observe_script_running();
            }
            if slot.runner.on_stop_script() {
                let idle = slot
                    .start_handle
                    .as_ref()
                    .is_some_and(|handle| handle.idle(slot.name));
                slot.runner.observe_script_idle(idle);
            }
            // A script that already failed must not end the run in PASS:
            // read every started script's receipt before the runner decides.
            forward_script_failures(
                slot.runner,
                slot.start_handle.as_ref(),
                slot.pending,
                slot.started_runs,
                None,
            );
            // The runner asks this gate again just before it publishes a
            // PASS: a script that fails after the read above still cannot
            // end the run in PASS.
            if !slot.runner.has_pass_gate() {
                if let Some(handle) = slot.start_handle.as_ref() {
                    let gate = script_failure_gate(handle, slot.started_runs);
                    slot.runner.set_pass_gate(Some(gate));
                }
            }
            #[cfg(feature = "live-probe")]
            slot.runner.set_random_event_diagnostics(
                slot.input.guardian_fight_outcome,
                slot.input.guardian_no_progress_ticks,
            );
            tick_with_hold(slot.runner, slot.client, slot.input.hold);
            if slot.runner.take_relog_login() {
                // The Relog step logged a scriptless bot out: post the
                // operator Login for it on the next front-end poll.
                slot.login_requests.push(slot.name.to_owned());
            }
            if slot.runner.on_start_script() {
                drive_start_script(slot);
            }
        }
    }
}

/// Drive the scenario's own Start-script step: its pump, the timing mark,
/// and the post-Start failure read.
fn drive_start_script<C>(slot: &mut DrivenSlot<'_, '_, C>) {
    let table_plan_id = slot.runner.table_plan_id();
    let table_step_ordinal = slot.runner.table_step_ordinal();
    let table_stop_ordinal = slot.runner.table_stop_ordinal();
    let pump = if pair_setup_expired(slot.live_timing) {
        slot.runner
            .fail_start("paired fixture setup deadline expired before Start");
        host_play::live_start::StartScriptPump::Hold
    } else {
        host_play::live_start::fire_pending_catalog_start(
            slot.pending,
            host_play::live_start::ScriptPhase {
                on_start_script: true,
                on_stop_script: false,
            },
            || {
                start_arming(
                    slot.start_handle.as_ref(),
                    slot.catalog.as_ref(),
                    slot.pair.as_ref(),
                    table_plan_id,
                    table_step_ordinal,
                    table_stop_ordinal,
                )
            },
        )
    };
    observe_table_slots(slot.runner, slot.start_handle.as_ref(), slot.pending);
    mark_live_script_start(slot.live_timing, slot.pending, true, &pump, Instant::now());
    match pump {
        host_play::live_start::StartScriptPump::CompiledRunning => {
            slot.runner.observe_script_running();
        }
        host_play::live_start::StartScriptPump::Failed(error) => {
            slot.runner.fail_start(&error);
        }
        _ => {}
    }
    // Note the generation of the Start this pump accepted.
    forward_script_failures(
        slot.runner,
        slot.start_handle.as_ref(),
        slot.pending,
        slot.started_runs,
        None,
    );
}

/// Tick one companion slot and read its script failures.
fn slot_companion<C, U>(slot: &mut DrivenSlot<'_, '_, C>, index: usize, companion_tick: U)
where
    U: Fn(&mut scenario::ScenarioRunner, usize, &mut C) -> bool,
{
    if companion_tick(slot.runner, index, slot.client) {
        // The companion's prep relog wants the operator Login.
        slot.login_requests.push(slot.name.to_owned());
    }
    forward_script_failures(
        slot.runner,
        slot.start_handle.as_ref(),
        slot.pending,
        slot.started_runs,
        Some(slot.name),
    );
}

fn observe_table_slots(
    runner: &mut scenario::ScenarioRunner,
    handle: Option<&host_play::ScriptStartHandle>,
    pending: &[host_play::live_start::PendingCatalogStart],
) {
    let Some(handle) = handle else {
        if pending.iter().any(|card| !card.table_executions.is_empty()) {
            runner.fail_start("table execution observation has no script slot handle");
        }
        return;
    };
    for card in pending
        .iter()
        .filter(|card| !card.table_executions.is_empty())
    {
        let Some(current) = handle.table_slot_observation(&card.slot) else {
            runner.fail_start(&format!(
                "{}: table execution observation is unavailable",
                card.slot
            ));
            return;
        };
        runner.observe_table_slot(&card.slot, &card.table_executions, current);
    }
}

/// Fail the scenario when a script it started ended Failed, with the script's
/// own reason. The scenario's steps watch the game, not the slot, so a script
/// that blocked or crashed would otherwise leave them waiting out the whole
/// deadline. `only` limits the check to one slot; the driven slot reads every
/// started script, so a failed companion cannot end in PASS either. The
/// runner's pass gate ([`script_failure_gate`]) is the last look before a PASS.
fn forward_script_failures(
    runner: &mut scenario::ScenarioRunner,
    handle: Option<&host_play::ScriptStartHandle>,
    pending: &[host_play::live_start::PendingCatalogStart],
    started_runs: &StartedRuns,
    only: Option<&str>,
) {
    let mut started_runs = started_runs.lock().expect("started runs lock poisoned");
    started_runs.retain(|(slot, _)| pending_slot(pending, slot));
    let Some(handle) = handle.filter(|_| runner.wants_script_failure()) else {
        return;
    };
    for card in pending
        .iter()
        .filter(|card| card.started && card_matches_only(card, only))
    {
        let generation = match started_runs.iter().find(|(slot, _)| *slot == card.slot) {
            Some((_, generation)) => *generation,
            None => {
                let Some(generation) = handle.started_generation(&card.slot) else {
                    continue;
                };
                started_runs.push((card.slot.clone(), generation));
                generation
            }
        };
        if let Some(reason) = handle.failure_since(&card.slot, generation) {
            // The pass gate locks the list too: let go of it first.
            drop(started_runs);
            runner.fail_script(&card.slot, &reason);
            return;
        }
    }
}

/// Whether a started-run slot still belongs to a pending Start.
fn pending_slot(pending: &[host_play::live_start::PendingCatalogStart], slot: &String) -> bool {
    pending
        .iter()
        .any(|card| card.started && card.slot == *slot)
}

/// Whether `card`'s slot passes the `only` filter.
fn card_matches_only(
    card: &host_play::live_start::PendingCatalogStart,
    only: Option<&str>,
) -> bool {
    only.is_none_or(|slot| card.slot == slot)
}

/// The pass gate of a live runner, its last look before it publishes a PASS.
/// It reads the lifecycle receipt of every started script again, so a script
/// that failed after the frame's first read cannot end the run in PASS. A
/// failure that a script publishes after this read happened after the proof.
fn script_failure_gate(
    handle: &host_play::ScriptStartHandle,
    started_runs: &StartedRuns,
) -> scenario::PassGate {
    let handle = handle.clone();
    let started_runs = std::sync::Arc::clone(started_runs);
    Box::new(move || started_script_failure(&handle, &started_runs))
}

/// The first started script's failure receipt, if one published.
fn started_script_failure(
    handle: &host_play::ScriptStartHandle,
    started_runs: &StartedRuns,
) -> Option<(String, String)> {
    let started_runs = started_runs.lock().expect("started runs lock poisoned");
    started_runs
        .iter()
        .find_map(|(slot, generation)| run_failure_receipt(handle, slot, generation))
}

/// The failure receipt of one started run, if it published one.
fn run_failure_receipt(
    handle: &host_play::ScriptStartHandle,
    slot: &str,
    generation: &u64,
) -> Option<(String, String)> {
    handle
        .failure_since(slot, *generation)
        .map(|reason| (slot.to_owned(), reason))
}

fn pair_setup_expired(timing: &Option<host_play::live_gate::LiveTiming>) -> bool {
    timing.as_ref().is_some_and(|timing| {
        timing.setup_expired(
            host_play::live_gate::PAIR_FIXTURE_SETUP_DEADLINE,
            Instant::now(),
        )
    })
}

fn mark_live_script_start(
    timing: &mut Option<host_play::live_gate::LiveTiming>,
    pending: &[host_play::live_start::PendingCatalogStart],
    on_start_script: bool,
    pump: &host_play::live_start::StartScriptPump,
    now: Instant,
) {
    if !on_start_script
        || !matches!(
            pump,
            host_play::live_start::StartScriptPump::Continue
                | host_play::live_start::StartScriptPump::CompiledRunning
        )
        || pending.is_empty()
        || pending.iter().any(|card| !card.started)
    {
        return;
    }
    if let Some(timing) = timing {
        timing.mark_script_started(now);
    }
}
