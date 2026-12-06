//! The configurable stub run and its `SurfaceRun` implementation.

use super::*;

/// A configurable `SurfaceRun` used by core slot tests.
pub struct StubSurfaceRun {
    state: Arc<StubSurfaceState>,
}

impl StubSurfaceRun {
    /// Create a run that retains the supplied start, execution, and exact
    /// recovery-hints allocation.
    pub fn new(
        start: SurfaceStart,
        execution: ExecutionId,
        recovery_hints: Arc<RecoveryHintsCell>,
    ) -> Self {
        Self {
            state: Arc::new(StubSurfaceState::new(start, execution, recovery_hints)),
        }
    }

    /// Return a shareable handle to this run's queues and responses.
    pub fn handle(&self) -> StubSurfaceHandle {
        StubSurfaceHandle {
            state: Arc::clone(&self.state),
        }
    }
}

mod exchange;
mod observation;

impl SurfaceLifecycle for StubSurfaceRun {
    fn input_delivery(&self) -> super::super::InputDelivery {
        if self.state.lent_delivery.load(Ordering::Acquire) {
            super::super::InputDelivery::Lent
        } else {
            super::super::InputDelivery::Posted
        }
    }

    fn dispatch_lent(
        &mut self,
        wake: super::super::SurfaceWake,
        snap_tick: u64,
        authority_identity: u64,
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
    ) -> super::super::LentOutcome {
        record(
            &self.state,
            StubSurfaceOperation::DispatchLent {
                wake,
                held: matches!(wake, super::super::SurfaceWake::Tick { held: true }),
                tick: snap_tick,
                input_identity: input as *const SnapshotInput<'_> as usize as u64,
                authority_identity,
                has_progress: native.api_progress.is_some(),
            },
        );
        super::super::LentOutcome::Accepted
    }

    fn poll_ready(&self) -> SurfaceReady {
        record(&self.state, StubSurfaceOperation::PollReady);
        self.state
            .readiness
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn generation(&self) -> u64 {
        record(&self.state, StubSurfaceOperation::Generation);
        self.state.generation.load(Ordering::Acquire)
    }

    fn execution_active(&self) -> bool {
        record(&self.state, StubSurfaceOperation::ExecutionActive);
        self.state.execution_active.load(Ordering::Acquire)
    }

    fn execution_sequence(&self) -> (u64, bool) {
        record(&self.state, StubSurfaceOperation::ExecutionSequence);
        *self
            .state
            .reports
            .execution_sequence
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn align_execution(&self, execution: ExecutionId) {
        record(&self.state, StubSurfaceOperation::AlignExecution(execution));
        *self
            .state
            .execution
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = execution;
    }

    fn reset_session_work(&mut self, execution: Option<ExecutionId>) -> u64 {
        record(
            &self.state,
            StubSurfaceOperation::ResetSessionWork(execution),
        );
        *self
            .state
            .reports
            .posted_facts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        self.state.reset_session_work_result.load(Ordering::Acquire)
    }

    fn reconnect_session_work(&mut self, execution: Option<ExecutionId>) -> u64 {
        record(
            &self.state,
            StubSurfaceOperation::ReconnectSessionWork(execution),
        );
        *self
            .state
            .reports
            .posted_facts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        self.state
            .reconnect_session_work_result
            .load(Ordering::Acquire)
    }

    fn pause(&self) {
        record(&self.state, StubSurfaceOperation::Pause);
        self.state.paused.store(true, Ordering::Release);
    }

    fn resume(&self) {
        record(&self.state, StubSurfaceOperation::Resume);
        self.state.paused.store(false, Ordering::Release);
    }

    fn stop(self: Box<Self>, done: Sender<StopCompletion>) {
        record(&self.state, StubSurfaceOperation::Stop);
        self.state.stop_called.store(true, Ordering::Release);
        self.state.stopped.store(true, Ordering::Release);
        let completion = StopCompletion {
            logs: std::mem::take(
                &mut *self
                    .state
                    .queues
                    .retirement_logs
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
            ),
            hook_failure: self
                .state
                .reports
                .retirement_hook_failure
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take(),
            extension_end: None,
        };
        let mut retirement = self
            .state
            .reports
            .retirement
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if retirement.deferred {
            retirement.pending = Some((done, completion));
        } else {
            drop(retirement);
            let _ = done.send(completion);
        }
    }

    fn stopped(&self) -> bool {
        record(&self.state, StubSurfaceOperation::Stopped);
        self.state.stopped.load(Ordering::Acquire)
    }

    fn script_stop_receipt(&self) -> Option<ScriptStopReceipt> {
        record(&self.state, StubSurfaceOperation::ScriptStopReceipt);
        self.state
            .reports
            .stop_receipt
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn take_script_cut(&self) -> bool {
        record(&self.state, StubSurfaceOperation::TakeScriptCut);
        self.state.script_cut.swap(false, Ordering::AcqRel)
    }
}
