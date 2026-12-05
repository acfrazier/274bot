use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
#[cfg(feature = "test-hooks")]
use std::time::Duration;

use mlua::{Error, Function, Lua, LuaString, MultiValue, Scope, Thread, Value};

use crate::canvas::{self, CanvasArgs};
#[cfg(feature = "scenario-luau")]
use crate::scenario::LuauScenarioExtension;
use script::canvas::{CanvasRecorder, Take};
use script::paint::ScriptPaint;
use script::surface::{PostedSnapshotFacts, TickOutcome};

use super::constants::{PHASE_PAINT, PHASE_TICK};
use super::execute::{execute_entry, EntryCall, EntryOutcome};
use super::state::RunState;
use super::support::{bounded_display, ActiveVm};

/// One Luau VM. Every entry is entered synchronously by `Thread::resume`.
pub struct LuauSurfaceRun {
    pub(super) vm: Option<ActiveVm>,
    pub(super) state: Arc<RunState>,
    pub(super) generation: AtomicU64,
    pub(super) last_snapshot_facts: Option<PostedSnapshotFacts>,
    pub(super) paint: Option<Arc<ScriptPaint>>,
    #[cfg(feature = "scenario-luau")]
    pub(super) scenario_extension: Option<LuauScenarioExtension>,
}

impl LuauSurfaceRun {
    #[cfg(feature = "test-hooks")]
    pub fn set_dispatch_budget_for_test(&self, budget: Duration) {
        self.state.test_clocks.dispatch_budget_ns.store(
            budget.as_nanos().min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
    }

    pub(super) fn reset_thread(&self, thread: &Thread, function: &Function) -> bool {
        match thread.reset(function.clone()) {
            Ok(()) => true,
            Err(error) => {
                self.state.observe_resume_error(&error);
                self.state.internal_failure();
                false
            }
        }
    }

    fn settled_tick(&self, tick: u64) -> Option<TickOutcome> {
        if self
            .state
            .client_lock()
            .is_ok_and(|mut client| client.loop_settled().is_ok())
        {
            Some(TickOutcome::Success {
                tick,
                generation: self.generation.load(Ordering::Relaxed),
            })
        } else {
            self.state.internal_failure();
            None
        }
    }

    pub(super) fn run_tick(&mut self, vm: &mut ActiveVm, tick: u64) -> Option<TickOutcome> {
        if vm.tick_needs_reset && !self.reset_thread(&vm.tick_thread, &vm.tick_function) {
            return None;
        }
        vm.tick_needs_reset = false;
        self.state.wait_armed.store(false, Ordering::Relaxed);
        match execute_entry::<MultiValue>(
            &EntryCall {
                lua: &vm.lua,
                state: self.state.as_ref(),
                thread: &vm.tick_thread,
                phase: PHASE_TICK,
                allow_wait: true,
            },
            vm.api.clone(),
        ) {
            EntryOutcome::Returned(_) => {
                vm.tick_suspended = false;
                vm.tick_needs_reset = true;
                self.settled_tick(tick)
            }
            EntryOutcome::Yielded => {
                vm.tick_suspended = true;
                None
            }
            EntryOutcome::UserError(message) => {
                vm.tick_suspended = false;
                vm.tick_needs_reset = true;
                Some(TickOutcome::Error {
                    tick,
                    generation: self.generation.load(Ordering::Relaxed),
                    message,
                })
            }
            EntryOutcome::SelfStop
            | EntryOutcome::Trip(_)
            | EntryOutcome::InternalAfterSelfStop => {
                vm.tick_suspended = false;
                None
            }
        }
    }

    pub(super) fn resume_tick<A: mlua::IntoLuaMulti>(
        &mut self,
        vm: &mut ActiveVm,
        tick: u64,
        args: A,
    ) -> Option<TickOutcome> {
        self.state.wait_armed.store(false, Ordering::Relaxed);
        match execute_entry::<MultiValue>(
            &EntryCall {
                lua: &vm.lua,
                state: self.state.as_ref(),
                thread: &vm.tick_thread,
                phase: PHASE_TICK,
                allow_wait: true,
            },
            args,
        ) {
            EntryOutcome::Returned(_) => {
                vm.tick_suspended = false;
                vm.tick_needs_reset = true;
                self.settled_tick(tick)
            }
            EntryOutcome::Yielded => {
                vm.tick_suspended = true;
                None
            }
            EntryOutcome::UserError(message) => {
                vm.tick_suspended = false;
                vm.tick_needs_reset = true;
                Some(TickOutcome::Error {
                    tick,
                    generation: self.generation.load(Ordering::Relaxed),
                    message,
                })
            }
            EntryOutcome::SelfStop
            | EntryOutcome::Trip(_)
            | EntryOutcome::InternalAfterSelfStop => {
                vm.tick_suspended = false;
                None
            }
        }
    }

    pub(super) fn run_paint(&mut self, vm: &mut ActiveVm, tick: u64) -> Option<TickOutcome> {
        let paint = vm.paint.as_mut()?;
        if paint.needs_reset && !self.reset_thread(&paint.thread, &paint.entry) {
            return None;
        }
        paint.needs_reset = true;
        paint.recorder.reset();
        let state = &self.state;
        let fallback = &vm.fallback;
        let outcome = vm.lua.scope(|scope| {
            let recorder = &mut paint.recorder;
            let dispatch = create_paint_dispatch(scope, state, fallback, recorder)?;
            let lease = vm.lua.create_table_with_capacity(1, 0)?;
            lease.raw_set(1, dispatch)?;
            let result = execute_entry::<()>(
                &EntryCall {
                    lua: &vm.lua,
                    state: state.as_ref(),
                    thread: &paint.thread,
                    phase: PHASE_PAINT,
                    allow_wait: false,
                },
                (paint.callback.clone(), lease.clone()),
            );
            lease.raw_set(1, false)?;
            Ok(result)
        });
        let taken = paint.recorder.take();
        let error = match outcome {
            Ok(EntryOutcome::Returned(())) => None,
            Ok(EntryOutcome::Yielded) => Some("onPaint yielded outside api.wait".to_owned()),
            Ok(EntryOutcome::UserError(message)) => Some(format!("onPaint: {message}")),
            Ok(
                EntryOutcome::SelfStop
                | EntryOutcome::Trip(_)
                | EntryOutcome::InternalAfterSelfStop,
            ) => return None,
            Err(error) => {
                self.conversion_failed(&error);
                return None;
            }
        };
        self.paint = build_paint(taken, &error);
        error.map(|message| TickOutcome::Error {
            tick,
            generation: self.generation.load(Ordering::Relaxed),
            message,
        })
    }
}

fn build_paint(taken: Take, error: &Option<String>) -> Option<Arc<ScriptPaint>> {
    let diagnostic = taken.fail.or(error.as_deref());
    if let Some(message) = diagnostic {
        Some(Arc::new(ScriptPaint {
            title: Some("onPaint".into()),
            accent: Some("#ff5555".into()),
            lines: vec![message.to_owned()],
            ..ScriptPaint::default()
        }))
    } else if taken.overflow || taken.ops.is_empty() {
        None
    } else {
        Some(Arc::new(ScriptPaint {
            canvas: taken.ops,
            ..ScriptPaint::default()
        }))
    }
}

fn create_paint_dispatch<'scope, 'env>(
    scope: &'scope Scope<'scope, 'env>,
    state: &'env Arc<RunState>,
    fallback: &'env LuaString,
    recorder: &'env mut CanvasRecorder,
) -> mlua::Result<Function> {
    scope.create_function_mut(move |lua, args: CanvasArgs| {
        Ok(canvas_call(lua, state, fallback, recorder, args))
    })
}

fn canvas_call(
    lua: &Lua,
    state: &Arc<RunState>,
    fallback: &LuaString,
    recorder: &mut CanvasRecorder,
    args: CanvasArgs,
) -> (bool, Value) {
    let result = catch_unwind(AssertUnwindSafe(|| {
        state.check_lua(lua)?;
        canvas::record(lua, recorder, args)
    }));
    let message = match result {
        Ok(Ok(value)) => return (true, value),
        Ok(Err(error)) => {
            state.observe_callback_error(&error);
            match error {
                Error::RuntimeError(message) => message,
                _ => bounded_display(&error),
            }
        }
        Err(_) => {
            state.internal_failure();
            return (false, Value::String(fallback.clone()));
        }
    };
    let value = match lua.create_string(message) {
        Ok(value) => value,
        Err(error) => {
            state.observe_callback_error(&error);
            fallback.clone()
        }
    };
    (false, Value::String(value))
}
