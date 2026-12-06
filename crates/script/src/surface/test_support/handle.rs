//! The handle a test keeps on one stub run: identity, queued inputs, lifecycle
//! and execution controls.

mod posting;

use super::*;

/// Shareable controls and observations for one run created by
/// [`StubSurfaceFactory`]. Each handle belongs to exactly one run.
#[derive(Clone)]
pub struct StubSurfaceHandle {
    pub(super) state: Arc<StubSurfaceState>,
}

impl StubSurfaceHandle {
    /// Return the start inputs retained by this run.
    pub fn start(&self) -> SurfaceStart {
        self.state.start.clone()
    }

    /// Return the run's current execution identity.
    pub fn execution(&self) -> ExecutionId {
        *self
            .state
            .execution
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Return the exact recovery-hints allocation passed to this run.
    pub fn recovery_hints(&self) -> Arc<RecoveryHintsCell> {
        Arc::clone(&self.state.recovery_hints)
    }

    /// Add stamped interactions to the run's drain queue.
    pub fn queue_interacts(&self, rows: impl IntoIterator<Item = QueuedInteract>) {
        self.state
            .queues
            .interacts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend(rows);
    }

    /// Add native seat batches to the run's drain queue.
    pub fn queue_seat_batches(&self, batches: impl IntoIterator<Item = QueuedSeatBatch>) {
        self.state
            .queues
            .seat_batches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend(batches);
    }

    /// Add lifecycle interactions to the run's drain queue.
    pub fn queue_lifecycle(&self, rows: impl IntoIterator<Item = InteractReq>) {
        self.state
            .queues
            .lifecycle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend(rows);
    }

    /// Add tick outcomes to the run's drain queue.
    pub fn queue_tick_outcomes(&self, outcomes: impl IntoIterator<Item = TickOutcome>) {
        self.state
            .queues
            .tick_outcomes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend(outcomes);
    }

    /// Add lines to the run's log queue.
    pub fn queue_logs(&self, lines: impl IntoIterator<Item = String>) {
        self.state
            .queues
            .logs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend(lines);
    }

    /// Set the readiness returned by [`SurfaceRun::poll_ready`].
    pub fn set_readiness(&self, readiness: SurfaceReady) {
        *self
            .state
            .readiness
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = readiness;
    }

    /// Set terminal state and the optional script stop receipt.
    pub fn set_terminal(&self, stopped: bool, receipt: Option<ScriptStopReceipt>) {
        self.state.stopped.store(stopped, Ordering::Release);
        *self
            .state
            .reports
            .stop_receipt
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = receipt;
    }

    /// Hold the real retirement receipt until [`Self::finish_stop`].
    /// Call this before the slot transfers the run to retirement.
    pub fn defer_stop_receipt(&self) {
        self.state
            .reports
            .retirement
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .deferred = true;
    }

    /// Release a held retirement receipt once, preserving its captured logs.
    pub fn finish_stop(&self) -> bool {
        let pending = {
            let mut retirement = self
                .state
                .reports
                .retirement
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            retirement.deferred = false;
            retirement.pending.take()
        };
        pending.is_some_and(|(done, logs)| done.send(logs).is_ok())
    }

    /// Set whether [`SurfaceRun::take_script_cut`] will report a pending cut.
    pub fn set_script_cut(&self, pending: bool) {
        self.state.script_cut.store(pending, Ordering::Release);
    }

    /// Set the generation returned by [`SurfaceRun::generation`].
    pub fn set_generation(&self, generation: u64) {
        self.state.generation.store(generation, Ordering::Release);
    }

    /// Set the execution-active response.
    pub fn set_execution_active(&self, active: bool) {
        self.state.execution_active.store(active, Ordering::Release);
    }

    /// Set the execution-sequence response.
    pub fn set_execution_sequence(&self, sequence: (u64, bool)) {
        *self
            .state
            .reports
            .execution_sequence
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = sequence;
    }

    /// Set the return values for session reset and reconnect calls.
    pub fn set_session_work_results(&self, reset: u64, reconnect: u64) {
        self.state
            .reset_session_work_result
            .store(reset, Ordering::Release);
        self.state
            .reconnect_session_work_result
            .store(reconnect, Ordering::Release);
    }

    /// Set whether a walking operation is active.
    pub fn set_live_walking_operation(&self, active: bool) {
        self.state
            .live_walking_operation
            .store(active, Ordering::Release);
    }

    /// Return whether the run is paused.
    pub fn is_paused(&self) -> bool {
        self.state.paused.load(Ordering::Acquire)
    }

    /// Select a synchronous input mode for exercising the slot's lent gate.
    pub fn set_lent_delivery(&self, lent: bool) {
        self.state.lent_delivery.store(lent, Ordering::Release);
    }

    /// Return whether the slot called `stop` on this run.
    pub fn stop_called(&self) -> bool {
        self.state.stop_called.load(Ordering::Acquire)
    }

    /// Return the run's stopped response without recording a surface call.
    pub fn is_stopped(&self) -> bool {
        self.state.stopped.load(Ordering::Acquire)
    }

    /// Return a snapshot of the operations recorded for this run.
    pub fn operations(&self) -> Vec<StubSurfaceOperation> {
        self.state
            .queues
            .operations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Drain and return the operations recorded for this run.
    pub fn take_operations(&self) -> Vec<StubSurfaceOperation> {
        std::mem::take(
            &mut *self
                .state
                .queues
                .operations
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    /// Return the manual-movement sequence most recently passed to the run.
    pub fn manual_walk_intent_sequence(&self) -> u64 {
        self.state
            .manual_walk_intent_sequence
            .load(Ordering::Acquire)
    }
}
