use std::sync::atomic::Ordering;
use std::sync::Arc;

use mlua::{Error, Lua, Value};

use crate::bindings::{convert, Frame};
use script::native::snapshot_source::{NativeFactsInput, SnapshotInput};
use script::native::ScriptFailure;
use script::surface::client::{Awaited, SeatCompletion};
#[cfg(feature = "scenario-luau")]
use script::surface::extension::{
    ExtensionEnd, ExtensionEndCause, ExtensionEntry, ExtensionFaultCode, ExtensionHookFailure,
    ExtensionPayload,
};
use script::surface::{
    LentOutcome, RouteInspectIdentities, StopCompletion, SurfaceWake, TickOutcome,
};

use super::constants::LATCH_EMPTY;
use super::dispatch::{dispatch_row, DispatchArgs};
use super::execute::{bounded_string, EntryOutcome};
use super::failure::{failure_from_error, internal_failure};
use super::state::{entry_stop, RunState};
use super::support::ActiveVm;
use super::surface::LuauSurfaceRun;
#[cfg(feature = "test-hooks")]
use super::test_hooks::test_completion_table;

struct EntriesPlan {
    snap_tick: u64,
    is_game_tick: bool,
    held: bool,
    resume_ready: bool,
    starts_tick: bool,
    paints: bool,
}

struct WakeFacts {
    release_floor: u64,
    is_game_tick: bool,
    held: bool,
}

impl LuauSurfaceRun {
    pub(super) fn dispatch_inner(
        &mut self,
        wake: SurfaceWake,
        snap_tick: u64,
        _input_identity: u64,
        input: &SnapshotInput<'_>,
        native: &NativeFactsInput<'_>,
    ) -> LentOutcome {
        let Some(mut vm) = self.vm.take() else {
            return LentOutcome::Refused;
        };
        #[cfg(feature = "scenario-luau")]
        if self
            .scenario_extension
            .as_ref()
            .is_some_and(|extension| extension.dock().is_finished())
        {
            self.vm = Some(vm);
            return LentOutcome::Accepted;
        }
        self.begin_dispatch(snap_tick, input, native);
        let facts = wake_facts(wake);
        if !self.deliver_input(input, native, &facts) {
            self.vm = Some(vm);
            return LentOutcome::Failed(self.state.failure());
        }
        let plan = self.entries_plan(&vm, snap_tick, &facts);
        let mut outcome = None;
        if plan.resume_ready || plan.starts_tick || plan.paints {
            let state = std::sync::Arc::clone(&self.state);
            let frame = Frame {
                input,
                native,
                game_data: state.game_data(),
            };
            match self.lend_entries(&mut vm, &frame, &plan) {
                Ok(entered) => outcome = entered,
                Err(()) => {
                    self.vm = None;
                    return LentOutcome::Failed(self.state.failure());
                }
            }
        }
        self.settle_after_entries(vm, outcome)
    }

    pub(super) fn stop_inner(&mut self) -> StopCompletion {
        self.state.stopping.store(true, Ordering::Relaxed);
        let mut hook_failure = self.state.hook_failure();
        let latch = self.state.latch.load(Ordering::Relaxed);
        if self.state.vm_broken_after_self_stop.load(Ordering::Relaxed) {
            hook_failure.get_or_insert_with(internal_failure);
        } else if latch == LATCH_EMPTY || entry_stop(latch) {
            self.run_stop_hook(&mut hook_failure);
        }
        self.vm = None;
        let extension_end = self.close_scenario_dock(hook_failure.as_ref());
        StopCompletion {
            logs: self.state.drain_logs(),
            hook_failure,
            extension_end,
        }
    }

    fn begin_dispatch(
        &mut self,
        snap_tick: u64,
        input: &SnapshotInput<'_>,
        native: &NativeFactsInput<'_>,
    ) {
        self.state.current_tick.store(snap_tick, Ordering::Relaxed);
        #[cfg(feature = "test-hooks")]
        {
            self.state
                .test_clocks
                .user_move_intent_seq
                .store(input.user_move_intent_seq, Ordering::Relaxed);
            self.state
                .test_clocks
                .test_walk_generation
                .store(native.walk_outcome_generation, Ordering::Relaxed);
        }
        self.state.set_dispatch_deadline();
        self.last_snapshot_facts = Some(snapshot_facts(input, native));
    }

    fn deliver_input(
        &self,
        input: &SnapshotInput<'_>,
        native: &NativeFactsInput<'_>,
        facts: &WakeFacts,
    ) -> bool {
        let Ok(mut client) = self.state.client_lock() else {
            return false;
        };
        client.accept_delivery(
            input,
            native,
            facts.release_floor,
            facts.is_game_tick && !facts.held,
        );
        true
    }

    fn entries_plan(&self, vm: &ActiveVm, snap_tick: u64, facts: &WakeFacts) -> EntriesPlan {
        let seat_ready = self
            .state
            .client_lock()
            .is_ok_and(|client| client.completion_ready());
        #[cfg(feature = "scenario-luau")]
        let extension_ready = self.scenario_extension.as_ref().is_some_and(|extension| {
            let sequence = self.state.extension_wait_sequence.load(Ordering::Relaxed);
            sequence != 0
                && extension
                    .dock()
                    .completion_ready(extension.binding(), sequence)
        });
        #[cfg(not(feature = "scenario-luau"))]
        let extension_ready = false;
        EntriesPlan {
            snap_tick,
            is_game_tick: facts.is_game_tick,
            held: facts.held,
            resume_ready: vm.tick_suspended && !facts.held && (seat_ready || extension_ready),
            starts_tick: facts.is_game_tick && !facts.held && !vm.tick_suspended,
            paints: facts.is_game_tick && vm.paint.is_some(),
        }
    }

    fn lend_entries(
        &mut self,
        vm: &mut ActiveVm,
        frame: &Frame<'_>,
        plan: &EntriesPlan,
    ) -> Result<Option<TickOutcome>, ()> {
        let lua = vm.lua.clone();
        let state = Arc::clone(&self.state);
        let fallback = vm.fallback.clone();
        let lent = lua.scope(|scope| {
            let reader = create_lending_reader(scope, &state, frame, &fallback)?;
            vm.frame.raw_set(1, reader)?;
            let entered = self.run_entries(vm, plan);
            vm.frame.raw_set(1, false)?;
            Ok(entered)
        });
        match lent {
            Ok(Ok(entered)) => Ok(entered),
            Ok(Err(())) => Err(()),
            Err(error) => {
                self.state.observe_error(&error);
                self.state.internal_failure();
                Err(())
            }
        }
    }

    fn run_entries(
        &mut self,
        vm: &mut ActiveVm,
        plan: &EntriesPlan,
    ) -> Result<Option<TickOutcome>, ()> {
        let mut outcome = None;
        let mut resumed_wait = false;
        if plan.resume_ready {
            let (resumed, resumed_outcome) = self.resume_pending_wait(vm, plan.snap_tick)?;
            resumed_wait = resumed;
            outcome = resumed_outcome;
        }
        let tick_started = plan.is_game_tick && !plan.held && !vm.tick_suspended && !resumed_wait;
        if tick_started {
            outcome = self.run_tick(vm, plan.snap_tick);
        }
        #[cfg(feature = "scenario-luau")]
        if resumed_wait || tick_started {
            self.settle_dispatch(&mut outcome)?;
        }
        self.paint_pass(vm, plan, &mut outcome);
        Ok(outcome)
    }

    fn resume_pending_wait(
        &mut self,
        vm: &mut ActiveVm,
        snap_tick: u64,
    ) -> Result<(bool, Option<TickOutcome>), ()> {
        #[cfg(feature = "scenario-luau")]
        if let Some(completion) = self.take_scenario_completion()? {
            let value = match completion {
                ExtensionPayload::Unit => Value::Nil,
                ExtensionPayload::Boolean(value) => Value::Boolean(value),
            };
            return Ok((true, self.resume_tick(vm, snap_tick, value)));
        }
        let (awaited, completion) = self
            .state
            .client_lock()
            .ok()
            .map(|mut client| (client.awaiting(), client.take_completion()))
            .unwrap_or((None, None));
        if let Some(completion) = completion {
            let value = self.resume_value(&vm.lua, awaited, completion)?;
            return Ok((true, self.resume_tick(vm, snap_tick, value)));
        }
        Ok((false, None))
    }

    #[cfg(feature = "scenario-luau")]
    fn latch_dispatch_error(
        extension: &crate::scenario::LuauScenarioExtension,
        outcome: &Option<TickOutcome>,
    ) {
        if let Some(TickOutcome::Error { message, .. }) = outcome {
            extension.dock().latch_fault(
                extension.binding(),
                None,
                ExtensionEntry::Tick,
                ExtensionFaultCode::UncaughtError,
                message,
            );
        }
    }

    #[cfg(feature = "scenario-luau")]
    fn clear_extension_finish(&self) {
        self.state
            .extension_wait_sequence
            .store(0, Ordering::Relaxed);
        self.state
            .extension_finish_pending
            .store(false, Ordering::Relaxed);
    }

    #[cfg(feature = "scenario-luau")]
    fn settle_dispatch(&mut self, outcome: &mut Option<TickOutcome>) -> Result<(), ()> {
        let Some(extension) = self.scenario_extension.as_ref() else {
            return Ok(());
        };
        Self::latch_dispatch_error(extension, outcome);
        let accepted = !matches!(outcome, Some(TickOutcome::Error { .. }))
            && self.state.latch.load(Ordering::Relaxed) == LATCH_EMPTY
            && extension.dock().fault().is_none();
        if extension
            .dock()
            .finish_dispatch(extension.binding(), accepted)
            .is_err()
        {
            self.clear_extension_finish();
            self.state.internal_failure();
            return Err(());
        }
        if accepted {
            self.state
                .extension_finish_pending
                .store(extension.dock().is_finished(), Ordering::Relaxed);
        } else {
            self.clear_extension_finish();
        }
        if extension.dock().fault().is_some() {
            self.state
                .extension_finish_pending
                .store(false, Ordering::Relaxed);
            self.state.internal_failure();
            return Err(());
        }
        Ok(())
    }

    fn paint_pass(
        &mut self,
        vm: &mut ActiveVm,
        plan: &EntriesPlan,
        outcome: &mut Option<TickOutcome>,
    ) {
        if !(plan.is_game_tick && self.state.latch.load(Ordering::Relaxed) == LATCH_EMPTY) {
            return;
        }
        #[cfg(feature = "scenario-luau")]
        let finishing = self.state.extension_finish_pending.load(Ordering::Relaxed);
        #[cfg(not(feature = "scenario-luau"))]
        let finishing = false;
        if finishing {
            return;
        }
        let Some(paint_outcome) = self.run_paint(vm, plan.snap_tick) else {
            return;
        };
        *outcome = Some(match outcome.take() {
            Some(TickOutcome::Error {
                tick,
                generation,
                message,
            }) => TickOutcome::Error {
                tick,
                generation,
                message: bounded_string(format!("{message}; {paint_outcome:?}")),
            },
            _ => paint_outcome,
        });
    }

    #[cfg(feature = "scenario-luau")]
    fn take_scenario_completion(&self) -> Result<Option<ExtensionPayload>, ()> {
        let Some(extension) = self.scenario_extension.as_ref() else {
            return Ok(None);
        };
        let sequence = self.state.extension_wait_sequence.load(Ordering::Relaxed);
        if sequence == 0
            || !extension
                .dock()
                .completion_ready(extension.binding(), sequence)
        {
            return Ok(None);
        }
        let payload = match extension
            .dock()
            .take_completion(extension.binding(), sequence)
        {
            Ok(Some(payload)) => payload,
            Ok(None) | Err(_) => {
                self.state.internal_failure();
                return Err(());
            }
        };
        self.state
            .extension_wait_sequence
            .store(0, Ordering::Relaxed);
        Ok(Some(payload))
    }

    fn resume_value(
        &self,
        lua: &Lua,
        awaited: Option<Awaited>,
        completion: SeatCompletion,
    ) -> Result<Value, ()> {
        #[cfg(feature = "test-hooks")]
        if self
            .state
            .test_clocks
            .waiting_for_completion
            .swap(false, Ordering::Relaxed)
        {
            let request_token = self.state.test_clocks.wait_token.swap(0, Ordering::Relaxed);
            return test_completion_table(lua, completion, request_token)
                .map(Value::Table)
                .map_err(|error| self.conversion_failed(&error));
        }
        #[cfg(feature = "neural-combat")]
        if matches!(
            awaited,
            Some(Awaited::Seat { id, .. })
                if id.get() == self.state.neural_wait.load(Ordering::Relaxed)
        ) {
            return convert::neural_completion(lua, &completion)
                .map_err(|error| self.conversion_failed(&error));
        }
        convert::completion(lua, awaited, &completion)
            .map_err(|error| self.conversion_failed(&error))
    }

    pub(super) fn conversion_failed(&self, error: &Error) {
        self.state.observe_error(error);
        self.state.internal_failure();
    }

    fn settle_after_entries(&mut self, vm: ActiveVm, outcome: Option<TickOutcome>) -> LentOutcome {
        self.state.clear_deadline();
        self.state.execution_active.store(false, Ordering::Relaxed);
        self.state
            .phase
            .store(super::constants::PHASE_SETUP, Ordering::Relaxed);
        let latch = self.state.latch.load(Ordering::Relaxed);
        if super::execute::fatal_latch(latch) {
            self.vm = None;
            return LentOutcome::Failed(self.state.failure());
        }
        if self.state.vm_broken_after_self_stop.load(Ordering::Relaxed) {
            self.vm = None;
            return LentOutcome::Accepted;
        }
        if entry_stop(latch) {
            self.vm = Some(vm);
            return LentOutcome::Accepted;
        }
        self.accept_dispatch(vm, outcome)
    }

    fn accept_dispatch(&mut self, vm: ActiveVm, outcome: Option<TickOutcome>) -> LentOutcome {
        #[cfg(feature = "scenario-luau")]
        if self
            .scenario_extension
            .as_ref()
            .is_some_and(|extension| extension.dock().fault().is_some())
        {
            self.state.internal_failure();
            self.vm = None;
            return LentOutcome::Failed(self.state.failure());
        }
        #[cfg(feature = "scenario-luau")]
        if self.state.extension_finish_pending.load(Ordering::Relaxed) {
            self.vm = Some(vm);
            return LentOutcome::Accepted;
        }
        if let Some(outcome) = outcome {
            self.state.push_outcome(outcome);
        }
        self.vm = Some(vm);
        LentOutcome::Accepted
    }

    fn run_stop_hook(&mut self, hook_failure: &mut Option<ScriptFailure>) {
        let Some(vm) = self.vm.as_mut() else {
            return;
        };
        let (Some(_function), Some(thread)) = (&vm.stop_function, &vm.stop_thread) else {
            return;
        };
        let reason = super::support::lock(&self.state.stop_receipt)
            .as_ref()
            .map_or_else(|| "stopped".to_owned(), |receipt| receipt.reason.clone());
        self.state.set_deadline(super::constants::HOOK_BUDGET);
        match super::execute::execute_entry::<()>(
            &super::execute::EntryCall {
                lua: &vm.lua,
                state: self.state.as_ref(),
                thread,
                phase: super::constants::PHASE_HOOK,
                allow_wait: false,
            },
            reason,
        ) {
            EntryOutcome::Returned(_) => {}
            EntryOutcome::Trip(failure) => *hook_failure = Some(failure),
            EntryOutcome::UserError(message) => {
                *hook_failure = Some(failure_from_error(
                    "luau-script",
                    bounded_string(format!("onStop: {message}")),
                ));
            }
            EntryOutcome::Yielded => {
                *hook_failure = Some(failure_from_error(
                    "luau-script",
                    "onStop yielded outside a waiting binding".to_owned(),
                ));
            }
            EntryOutcome::Stopped | EntryOutcome::InternalAfterSelfStop => {
                *hook_failure = Some(internal_failure());
            }
        }
        self.state.clear_deadline();
    }

    #[cfg(feature = "scenario-luau")]
    pub(super) fn close_scenario_dock(
        &self,
        hook_failure: Option<&ScriptFailure>,
    ) -> Option<ExtensionEnd> {
        let extension = self.scenario_extension.as_ref()?;
        let dock = extension.dock();
        let latch = self.state.latch.load(Ordering::Relaxed);
        let finished =
            self.state.extension_finish_pending.load(Ordering::Relaxed) || dock.is_finished();
        let failed = matches!(
            latch,
            super::constants::LATCH_WATCHDOG
                | super::constants::LATCH_MEMORY
                | super::constants::LATCH_INTERNAL
        ) || (finished && (dock.fault().is_some() || hook_failure.is_some()));
        let cause = if failed {
            ExtensionEndCause::Failed
        } else if finished {
            ExtensionEndCause::Completed
        } else if dock.is_revoked() {
            ExtensionEndCause::Cancelled
        } else {
            ExtensionEndCause::Stopped
        };
        let mut end = ExtensionEnd::new(extension.binding(), cause);
        end.vm_dropped = true;
        end.hook_failure = hook_failure.map(|failure| {
            ExtensionHookFailure::new(failure.code.as_ref(), failure.message.as_ref())
        });
        dock.close(end);
        dock.end()
    }

    #[cfg(not(feature = "scenario-luau"))]
    pub(super) fn close_scenario_dock(
        &self,
        _hook_failure: Option<&ScriptFailure>,
    ) -> Option<script::surface::extension::ExtensionEnd> {
        None
    }
}

fn create_lending_reader<'scope, 'env>(
    scope: &'scope mlua::Scope<'scope, 'env>,
    state: &'env Arc<RunState>,
    frame: &'env Frame<'_>,
    fallback: &'env mlua::LuaString,
) -> mlua::Result<mlua::Function> {
    scope.create_function(move |lua, args: DispatchArgs| {
        Ok(dispatch_row(lua, state, Some(frame), fallback, args))
    })
}

fn wake_facts(wake: SurfaceWake) -> WakeFacts {
    match wake {
        SurfaceWake::Tick { held } => WakeFacts {
            release_floor: 0,
            is_game_tick: true,
            held,
        },
        SurfaceWake::Evidence => WakeFacts {
            release_floor: 0,
            is_game_tick: false,
            held: false,
        },
        SurfaceWake::SeatPage { release_floor } => WakeFacts {
            release_floor,
            is_game_tick: false,
            held: false,
        },
    }
}

fn snapshot_facts(
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) -> script::surface::PostedSnapshotFacts {
    script::surface::PostedSnapshotFacts {
        withdraw_x_result_seq: input.withdraw_x_result_seq,
        bank_op_result_seq: input.bank_op_result_seq,
        walk_outcome_seq: native.walk_outcome_seq,
        bank_selection: native.bank_selection,
        route_inspect: RouteInspectIdentities {
            latest: (
                native.route_inspect.latest.seq,
                native.route_inspect.latest.generation,
                native.route_inspect.latest.request_id,
            ),
            prev: (
                native.route_inspect.prev.seq,
                native.route_inspect.prev.generation,
                native.route_inspect.prev.request_id,
            ),
            replaced_id: native.route_inspect.replaced_id,
            replaced_prev_id: native.route_inspect.replaced_prev_id,
            refused: [
                native.route_inspect.refused_id,
                native.route_inspect.refused_id_2,
                native.route_inspect.refused_id_3,
            ],
        },
    }
}
