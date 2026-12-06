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

impl SurfaceExchange for StubSurfaceRun {
    fn post_snapshot_delta(
        &mut self,
        input: &SnapshotInput<'_>,
        _native: NativeFactsInput<'_>,
        force_banks: bool,
    ) -> bool {
        record(
            &self.state,
            StubSurfaceOperation::PostSnapshotDelta {
                tick: input.tick,
                force_banks,
            },
        );
        let accepted = self.state.snapshot_delta_accepts.load(Ordering::Acquire);
        if !accepted {
            *self
                .state
                .reports
                .posted_facts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        }
        accepted
    }

    fn post_snapshot_wake(
        &mut self,
        input: &SnapshotInput<'_>,
        _native: NativeFactsInput<'_>,
        flags: SnapshotWakeFlags,
    ) -> bool {
        record(
            &self.state,
            StubSurfaceOperation::PostSnapshotWake {
                tick: input.tick,
                force_banks: flags.force_banks,
                preserve_inv: flags.preserve_inv,
            },
        );
        let accepted = self.state.snapshot_wake_accepts.load(Ordering::Acquire);
        if !accepted {
            *self
                .state
                .reports
                .posted_facts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        }
        accepted
    }

    fn posted_snapshot_facts(&self) -> Option<PostedSnapshotFacts> {
        self.state
            .posted_facts_reads
            .fetch_add(1, Ordering::Relaxed);
        *self
            .state
            .reports
            .posted_facts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn post_channel_events(&self, events: &[InteractReq]) -> bool {
        record(
            &self.state,
            StubSurfaceOperation::PostChannelEvents(events.to_vec()),
        );
        self.state.channel_events_accept.load(Ordering::Acquire)
    }

    fn post_settings_bag(&self, bag: &SettingsBag) {
        record(
            &self.state,
            StubSurfaceOperation::PostSettingsBag(bag.clone()),
        );
    }

    fn post_loadouts(&self, loadouts: &[api::loadout::Loadout]) {
        record(
            &self.state,
            StubSurfaceOperation::PostLoadouts(loadouts.to_vec()),
        );
    }

    fn on_game_tick_at(&self, snap_tick: u64, input_identity: u64) {
        record(
            &self.state,
            StubSurfaceOperation::OnGameTickAt {
                tick: snap_tick,
                input_identity,
            },
        );
    }

    fn on_snapshot_change_at(&self, snap_tick: u64, input_identity: u64) {
        record(
            &self.state,
            StubSurfaceOperation::OnSnapshotChangeAt {
                tick: snap_tick,
                input_identity,
            },
        );
    }

    fn on_seat_page_at(&self, snap_tick: u64, input_identity: u64, release_floor: u64) -> bool {
        record(
            &self.state,
            StubSurfaceOperation::OnSeatPageAt {
                tick: snap_tick,
                input_identity,
                release_floor,
            },
        );
        self.state.seat_page_accept.load(Ordering::Acquire)
    }

    fn drain_interacts_stamped(&self) -> Vec<QueuedInteract> {
        record(&self.state, StubSurfaceOperation::DrainInteractsStamped);
        std::mem::take(
            &mut *self
                .state
                .queues
                .interacts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    fn restore_interacts_stamped(&self, mut drained: Vec<QueuedInteract>) {
        let count = drained.len();
        record(
            &self.state,
            StubSurfaceOperation::RestoreInteractsStamped { count },
        );
        let mut queued = self
            .state
            .queues
            .interacts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        drained.append(&mut queued);
        *queued = drained;
    }

    fn drain_seat_batches(&self) -> Vec<QueuedSeatBatch> {
        record(&self.state, StubSurfaceOperation::DrainSeatBatches);
        std::mem::take(
            &mut *self
                .state
                .queues
                .seat_batches
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    fn restore_seat_batches(&self, mut drained: Vec<QueuedSeatBatch>) {
        let count = drained.len();
        record(
            &self.state,
            StubSurfaceOperation::RestoreSeatBatches { count },
        );
        let mut queued = self
            .state
            .queues
            .seat_batches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        drained.append(&mut queued);
        *queued = drained;
    }

    fn drain_lifecycle(&self) -> Vec<InteractReq> {
        record(&self.state, StubSurfaceOperation::DrainLifecycle);
        std::mem::take(
            &mut *self
                .state
                .queues
                .lifecycle
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    fn drain_tick_outcomes(&self) -> Vec<TickOutcome> {
        record(&self.state, StubSurfaceOperation::DrainTickOutcomes);
        std::mem::take(
            &mut *self
                .state
                .queues
                .tick_outcomes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    fn discard_mouse_interacts(&self) {
        let mut interacts = self
            .state
            .queues
            .interacts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let old_len = interacts.len();
        interacts.retain(|row| !matches!(row.req, InteractReq::Mouse { .. }));
        let discarded = old_len - interacts.len();
        drop(interacts);
        record(
            &self.state,
            StubSurfaceOperation::DiscardMouseInteracts { count: discarded },
        );
    }

    fn rearm_host_discarded_walk(&self, token: u64) {
        record(
            &self.state,
            StubSurfaceOperation::RearmHostDiscardedWalk { token },
        );
    }

    fn request_recovery_anchor(&self) {
        record(&self.state, StubSurfaceOperation::RequestRecoveryAnchor);
    }

    fn live_walking_operation(&self) -> bool {
        record(&self.state, StubSurfaceOperation::LiveWalkingOperation);
        self.state.live_walking_operation.load(Ordering::Acquire)
    }

    fn note_manual_walk_takeover(&self, user_move_intent_seq: u64) {
        record(
            &self.state,
            StubSurfaceOperation::NoteManualWalkTakeover {
                user_move_intent_seq,
            },
        );
        self.state
            .manual_walk_intent_sequence
            .store(user_move_intent_seq, Ordering::Release);
    }
}

impl SurfaceObservation for StubSurfaceRun {
    fn paint(&self) -> Option<Arc<ScriptPaint>> {
        record(&self.state, StubSurfaceOperation::Paint);
        self.state
            .reports
            .paint
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(Arc::clone)
    }

    fn paint_click(&self, id: &str) {
        record(
            &self.state,
            StubSurfaceOperation::PaintClick { id: id.to_owned() },
        );
    }

    fn paint_select(&self, key: &str, name: &str) {
        record(
            &self.state,
            StubSurfaceOperation::PaintSelect {
                key: key.to_owned(),
                name: name.to_owned(),
            },
        );
    }

    fn journal_paint_hidden(&self, now: Instant) -> bool {
        record(
            &self.state,
            StubSurfaceOperation::JournalPaintHidden { now },
        );
        self.state.journal_paint_hidden.load(Ordering::Acquire)
    }

    fn journal_wait(&self, _now: Instant) -> Option<super::super::JournalWait> {
        *self
            .state
            .reports
            .journal_wait
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn expired_hold_owners(&self, _now: Instant) -> [Option<api::identity::RequestId>; 2] {
        *self
            .state
            .reports
            .expired_hold_owners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn probe(&self, expr: &str) -> Result<serde_json::Value, SurfaceError> {
        record(
            &self.state,
            StubSurfaceOperation::Probe {
                expr: expr.to_owned(),
            },
        );
        let response = self
            .state
            .probe_response
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        match response {
            Ok(value) => Ok(value),
            Err(message) => Err(SurfaceError::Probe(message)),
        }
    }

    fn drain_logs(&self) -> Vec<String> {
        record(&self.state, StubSurfaceOperation::DrainLogs);
        std::mem::take(
            &mut *self
                .state
                .queues
                .logs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    fn ignored_randoms(&self) -> Vec<String> {
        record(&self.state, StubSurfaceOperation::IgnoredRandoms);
        self.state
            .queues
            .ignored_randoms
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn ignores_random(&self, name: &str) -> bool {
        record(
            &self.state,
            StubSurfaceOperation::IgnoresRandom {
                name: name.to_owned(),
            },
        );
        let folded_name = name.to_lowercase();
        self.state
            .queues
            .ignored_randoms
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .any(|ignored| ignored.to_lowercase() == folded_name)
    }

    fn memory_metrics(&self) -> Option<serde_json::Value> {
        record(&self.state, StubSurfaceOperation::MemoryMetrics);
        self.state
            .reports
            .memory_metrics
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn memory_progress(&self) -> serde_json::Value {
        record(&self.state, StubSurfaceOperation::MemoryProgress);
        self.state
            .memory_progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    #[cfg(feature = "test-hooks")]
    fn seat_batch_backlog(&self) -> usize {
        let backlog = self
            .state
            .queues
            .seat_batches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len();
        record(&self.state, StubSurfaceOperation::SeatBatchBacklog);
        backlog
    }

    #[cfg(feature = "test-hooks")]
    fn held_fold_len(&self) -> usize {
        let retained = self
            .state
            .queues
            .seat_batches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|batch| batch.held_fold)
            .count();
        record(&self.state, StubSurfaceOperation::HeldFoldLen);
        retained
    }

    #[cfg(any(test, feature = "test-hooks"))]
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
