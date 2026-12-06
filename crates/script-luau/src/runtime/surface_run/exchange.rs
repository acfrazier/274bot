use super::*;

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
