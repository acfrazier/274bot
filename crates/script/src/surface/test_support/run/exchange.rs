use super::*;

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
