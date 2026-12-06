use super::*;

impl SurfaceExchange for JsSurfaceRun {
    fn post_snapshot_delta(
        &mut self,
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
        force_banks: bool,
    ) -> bool {
        let (bytes, fingerprint, evidence_changed) =
            self.ipc.encode_snapshot_delta_with_native_and_evidence(
                self.last_snapshot.as_ref(),
                input,
                &native,
                force_banks,
            );
        self.post_encoded_snapshot(bytes, fingerprint, evidence_changed)
    }

    fn post_snapshot_wake(
        &mut self,
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
        flags: SnapshotWakeFlags,
    ) -> bool {
        let (bytes, fingerprint, evidence_changed) =
            self.ipc.encode_snapshot_wake_with_native_and_evidence(
                self.last_snapshot.as_mut(),
                input,
                &native,
                flags,
            );
        self.post_encoded_snapshot(bytes, fingerprint, evidence_changed)
    }

    fn posted_snapshot_facts(&self) -> Option<PostedSnapshotFacts> {
        self.last_snapshot.as_ref().map(|fingerprint| {
            let route = &fingerprint.route_inspect;
            PostedSnapshotFacts {
                withdraw_x_result_seq: fingerprint.withdraw_x_result_seq,
                bank_op_result_seq: fingerprint.bank_op_result_seq,
                walk_outcome_seq: fingerprint.walk_outcome_seq,
                bank_selection: fingerprint.bank_selection,
                route_inspect: RouteInspectIdentities {
                    latest: (
                        route.latest.seq,
                        route.latest.generation,
                        route.latest.request_id,
                    ),
                    prev: (route.prev.seq, route.prev.generation, route.prev.request_id),
                    replaced_id: route.replaced_id,
                    replaced_prev_id: route.replaced_prev_id,
                    refused: [route.refused_id, route.refused_id_2, route.refused_id_3],
                },
            }
        })
    }

    fn post_channel_events(&self, events: &[InteractReq]) -> bool {
        self.isolate
            .post_channel_events(crate::wire::encode_interact_batch(events))
    }

    fn post_settings_bag(&self, bag: &SettingsBag) {
        self.isolate.post_settings_bag(bag);
    }

    fn post_loadouts(&self, loadouts: &[api::loadout::Loadout]) {
        self.isolate.post_loadouts(loadouts);
    }

    fn on_game_tick_at(&self, snap_tick: u64, input_identity: u64) {
        self.isolate.on_game_tick_at(snap_tick, input_identity);
    }

    fn on_snapshot_change_at(&self, snap_tick: u64, input_identity: u64) {
        self.isolate.on_snapshot_change_at(
            snap_tick,
            input_identity,
            self.isolate.snapshot_evidence_sequence(),
        );
    }

    fn on_seat_page_at(&self, snap_tick: u64, input_identity: u64, release_floor: u64) -> bool {
        self.isolate
            .on_seat_page_at(snap_tick, input_identity, release_floor)
    }

    fn drain_interacts_stamped(&self) -> Vec<QueuedInteract> {
        self.isolate.drain_interacts_stamped()
    }

    fn restore_interacts_stamped(&self, drained: Vec<QueuedInteract>) {
        self.isolate.restore_interacts_stamped(drained);
    }

    fn drain_seat_batches(&self) -> Vec<QueuedSeatBatch> {
        self.isolate.drain_seat_batches()
    }

    fn restore_seat_batches(&self, drained: Vec<QueuedSeatBatch>) {
        self.isolate.restore_seat_batches(drained);
    }

    fn drain_lifecycle(&self) -> Vec<InteractReq> {
        self.isolate.drain_lifecycle()
    }

    fn drain_tick_outcomes(&self) -> Vec<TickOutcome> {
        self.isolate.drain_tick_outcomes()
    }

    fn discard_mouse_interacts(&self) {
        self.isolate.discard_mouse_interacts();
    }

    fn rearm_host_discarded_walk(&self, token: u64) {
        self.isolate.rearm_host_discarded_walk(token);
    }

    fn request_recovery_anchor(&self) {
        self.isolate.request_recovery_anchor();
    }

    fn live_walking_operation(&self) -> bool {
        self.isolate.live_walking_operation()
    }

    fn note_manual_walk_takeover(&self, user_move_intent_seq: u64) {
        self.isolate.note_manual_walk_takeover(user_move_intent_seq);
    }
}
