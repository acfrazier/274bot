#[cfg(feature = "test-hooks")]
use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Instant;

use api::identity::{ExecutionId, RequestId};
use script::interact::{InteractReq, QueuedInteract};
use script::native::seat_rows::QueuedSeatBatch;
use script::native::snapshot_source::{NativeFactsInput, SnapshotInput};
use script::native::SettingsBag;
use script::paint::ScriptPaint;
use script::surface::{
    InputDelivery, JournalWait, LentOutcome, PostedSnapshotFacts, ScriptRuntimeContext,
    ScriptStopReceipt, SnapshotWakeFlags, StopCompletion, StopRequest, SurfaceError,
    SurfaceExchange, SurfaceLifecycle, SurfaceObservation, SurfaceReady, SurfaceWake, TickOutcome,
};

use super::constants::{
    HARD_MEMORY_LIMIT_BYTES, LATCH_EMPTY, LATCH_STOP_REQUEST, SOFT_MEMORY_LIMIT_BYTES,
};
use super::failure::internal_failure;
use super::state::entry_stop;
use super::support::lock;
use super::surface::LuauSurfaceRun;

mod exchange;
mod observation;

impl SurfaceLifecycle for LuauSurfaceRun {
    fn input_delivery(&self) -> InputDelivery {
        InputDelivery::Lent
    }

    fn dispatch_lent(
        &mut self,
        wake: SurfaceWake,
        snap_tick: u64,
        input_identity: u64,
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
    ) -> LentOutcome {
        if self.vm.is_none()
            || self.state.paused.load(Ordering::Relaxed)
            || self.state.stopping.load(Ordering::Relaxed)
            || self.state.latch.load(Ordering::Relaxed) != LATCH_EMPTY
        {
            return LentOutcome::Refused;
        }
        match catch_unwind(AssertUnwindSafe(|| {
            self.dispatch_inner(wake, snap_tick, input_identity, input, &native)
        })) {
            Ok(outcome) => outcome,
            Err(_) => {
                self.state.internal_failure();
                if entry_stop(self.state.latch.load(Ordering::Relaxed)) {
                    self.vm = None;
                    LentOutcome::Accepted
                } else {
                    self.vm = None;
                    LentOutcome::Failed(self.state.failure())
                }
            }
        }
    }

    fn poll_ready(&self) -> SurfaceReady {
        SurfaceReady::Ready
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    fn bind_runtime_context(&mut self, _context: Arc<ScriptRuntimeContext>) {}

    fn execution_active(&self) -> bool {
        self.state.execution_active.load(Ordering::Relaxed)
    }

    fn execution_sequence(&self) -> (u64, bool) {
        (
            self.state.sequence.load(Ordering::Relaxed),
            self.state.execution_active.load(Ordering::Relaxed),
        )
    }

    fn align_execution(&self, execution: ExecutionId) {
        if let Ok(mut client) = self.state.client_lock() {
            client.align_execution(execution);
        }
    }

    fn reset_session_work(&mut self, execution: Option<ExecutionId>) -> u64 {
        self.last_snapshot_facts = None;
        let generation = self.state.client_lock().map_or_else(
            |_| self.generation.load(Ordering::Relaxed),
            |mut client| client.reset(execution),
        );
        self.generation.store(generation, Ordering::Relaxed);
        generation
    }

    fn reconnect_session_work(&mut self, execution: Option<ExecutionId>) -> u64 {
        self.last_snapshot_facts = None;
        let generation = self.state.client_lock().map_or_else(
            |_| self.generation.load(Ordering::Relaxed),
            |mut client| client.reconnect(execution),
        );
        self.generation.store(generation, Ordering::Relaxed);
        generation
    }

    fn pause(&self) {
        self.state.paused.store(true, Ordering::Relaxed);
    }

    fn resume(&self) {
        self.state.paused.store(false, Ordering::Relaxed);
    }

    fn stop_request(&self) -> Option<Arc<dyn StopRequest>> {
        Some(Arc::clone(&self.state) as Arc<dyn StopRequest>)
    }

    fn stop(self: Box<Self>, done: Sender<StopCompletion>) {
        let mut run = *self;
        let completion = match catch_unwind(AssertUnwindSafe(|| run.stop_inner())) {
            Ok(completion) => completion,
            Err(_) => {
                let hook_failure = internal_failure();
                run.vm = None;
                let extension_end = run.close_scenario_dock(Some(&hook_failure));
                StopCompletion {
                    logs: run.state.drain_logs(),
                    hook_failure: Some(hook_failure),
                    extension_end,
                }
            }
        };
        let _ = done.send(completion);
    }

    fn stopped(&self) -> bool {
        let latch = self.state.latch.load(Ordering::Relaxed);
        self.state.stopping.load(Ordering::Relaxed)
            || (latch != LATCH_EMPTY && latch != LATCH_STOP_REQUEST)
    }

    fn script_stop_receipt(&self) -> Option<ScriptStopReceipt> {
        lock(&self.state.stop_receipt).clone()
    }

    fn take_script_cut(&self) -> bool {
        false
    }
}
