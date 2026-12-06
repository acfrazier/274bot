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
    ScriptStopReceipt, SnapshotWakeFlags, StopCompletion, SurfaceError, SurfaceExchange,
    SurfaceLifecycle, SurfaceObservation, SurfaceReady, SurfaceWake, TickOutcome,
};

use super::constants::{
    HARD_MEMORY_LIMIT_BYTES, LATCH_EMPTY, LATCH_SELF_STOP, SOFT_MEMORY_LIMIT_BYTES,
};
use super::failure::internal_failure;
use super::support::lock;
use super::surface::LuauSurfaceRun;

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
                if self.state.latch.load(Ordering::Relaxed) == LATCH_SELF_STOP {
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
        self.state.stopping.load(Ordering::Relaxed)
            || self.state.latch.load(Ordering::Relaxed) != LATCH_EMPTY
    }

    fn script_stop_receipt(&self) -> Option<ScriptStopReceipt> {
        lock(&self.state.stop_receipt).clone()
    }

    fn take_script_cut(&self) -> bool {
        false
    }
}

impl SurfaceExchange for LuauSurfaceRun {
    fn post_snapshot_delta(
        &mut self,
        _input: &SnapshotInput<'_>,
        _native: NativeFactsInput<'_>,
        _force_banks: bool,
    ) -> bool {
        false
    }

    fn post_snapshot_wake(
        &mut self,
        _input: &SnapshotInput<'_>,
        _native: NativeFactsInput<'_>,
        _flags: SnapshotWakeFlags,
    ) -> bool {
        false
    }

    fn posted_snapshot_facts(&self) -> Option<PostedSnapshotFacts> {
        self.last_snapshot_facts
    }

    fn post_channel_events(&self, _events: &[InteractReq]) -> bool {
        false
    }

    fn post_settings_bag(&self, bag: &SettingsBag) {
        self.state.set_settings(bag);
    }

    fn post_loadouts(&self, _loadouts: &[api::loadout::Loadout]) {}

    fn on_game_tick_at(&self, _snap_tick: u64, _input_identity: u64) {}

    fn on_snapshot_change_at(&self, _snap_tick: u64, _input_identity: u64) {}

    fn on_seat_page_at(&self, _snap_tick: u64, _input_identity: u64, _release_floor: u64) -> bool {
        false
    }

    fn drain_interacts_stamped(&self) -> Vec<QueuedInteract> {
        Vec::new()
    }

    fn restore_interacts_stamped(&self, _drained: Vec<QueuedInteract>) {}

    fn drain_seat_batches(&self) -> Vec<QueuedSeatBatch> {
        self.state
            .client_lock()
            .map_or_else(|_| Vec::new(), |mut client| client.drain_seat_batches())
    }

    fn restore_seat_batches(&self, drained: Vec<QueuedSeatBatch>) {
        if let Ok(mut client) = self.state.client_lock() {
            client.restore_seat_batches(drained);
        }
    }

    fn drain_lifecycle(&self) -> Vec<InteractReq> {
        self.state
            .client_lock()
            .map_or_else(|_| Vec::new(), |mut client| client.drain_lifecycle())
    }

    fn drain_tick_outcomes(&self) -> Vec<TickOutcome> {
        self.state.drain_outcomes()
    }

    fn discard_mouse_interacts(&self) {}

    fn rearm_host_discarded_walk(&self, token: u64) {
        if let Ok(mut client) = self.state.client_lock() {
            let _ = client.rearm_host_discarded_walk(token);
        }
    }

    fn request_recovery_anchor(&self) {}

    fn live_walking_operation(&self) -> bool {
        self.state
            .client_lock()
            .is_ok_and(|client| client.live_walking_operation())
    }

    fn note_manual_walk_takeover(&self, user_move_intent_seq: u64) {
        if let Ok(mut client) = self.state.client_lock() {
            client.note_manual_walk_takeover(user_move_intent_seq);
        }
    }
}

impl SurfaceObservation for LuauSurfaceRun {
    fn paint(&self) -> Option<Arc<ScriptPaint>> {
        self.paint.clone()
    }

    fn paint_click(&self, _id: &str) {}

    fn paint_select(&self, _key: &str, _name: &str) {}

    fn journal_paint_hidden(&self, _now: Instant) -> bool {
        false
    }

    fn journal_wait(&self, _now: Instant) -> Option<JournalWait> {
        None
    }

    fn expired_hold_owners(&self, _now: Instant) -> [Option<RequestId>; 2] {
        [None, None]
    }

    fn probe(&self, _expr: &str) -> Result<serde_json::Value, SurfaceError> {
        Err(SurfaceError::Probe("not supported".to_owned()))
    }

    fn drain_logs(&self) -> Vec<String> {
        self.state.drain_logs()
    }

    fn ignored_randoms(&self) -> Vec<String> {
        Vec::new()
    }

    fn ignores_random(&self, _name: &str) -> bool {
        false
    }

    fn memory_metrics(&self) -> Option<serde_json::Value> {
        self.vm.as_ref().map(|vm| {
            serde_json::json!({
                "used_bytes": vm.lua.used_memory(),
                "soft_limit_bytes": SOFT_MEMORY_LIMIT_BYTES,
                "hard_limit_bytes": HARD_MEMORY_LIMIT_BYTES,
            })
        })
    }

    fn memory_progress(&self) -> serde_json::Value {
        self.memory_metrics()
            .unwrap_or_else(|| serde_json::json!({"available": false}))
    }

    #[cfg(feature = "test-hooks")]
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    #[cfg(feature = "test-hooks")]
    fn seat_batch_backlog(&self) -> usize {
        self.state
            .client_lock()
            .map_or(0, |client| client.queued_batch_count())
    }

    #[cfg(feature = "test-hooks")]
    fn held_fold_len(&self) -> usize {
        self.state
            .client_lock()
            .map_or(0, |client| client.held_fold_len())
    }
}
