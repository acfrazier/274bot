//! Reconnect, reset and stop of the gameplay seat.

use super::*;

impl<R> GameplaySeat<R> {
    /// Kept reconnect discards game actions, preserves results and releases.
    pub fn reconnect(&mut self, session: u64) {
        self.run.session = session;
        self.drop_gameplay();
        // Dropping gameplay clears unarmed drives; queued releases retain
        // their reservations across the kept reconnect.
    }

    /// Non-kept reset settles locally in the adapters. No seat result survives.
    pub fn reset(&mut self, run: RunKey) {
        self.live.clear();
        self.prompts.clear();
        self.answers.clear();
        self.machine_phases.fill(None);
        self.results.clear();
        self.revoked.clear();
        self.queued.clear();
        self.in_flight.clear();
        self.walk_releases.fill(None);
        self.gather_release = false;
        self.combat_release = false;
        self.isolate_floor = self.max_isolate.saturating_add(1);
        self.host_floor = self.max_host.saturating_add(1);
        self.mirror_revoked.clear();
        self.mirror_floor = self.max_mirror.saturating_add(1);
        self.mirror_revokes_consumed = 0;
        self.next_seq = 0;
        self.consumed_seq = 0;
        // Nothing is owed after a destructive boundary: the new result
        // sequence starts again at 1, so no earlier stamp can qualify.
        self.answer_dispatched = self.answer_seq;
        self.terminal_dispatched = 0;
        self.run = run;
        self.held = false;
        self.stopped = false;
    }

    /// Stop has no published terminals or JS settlement.
    pub fn stop(&mut self) {
        self.live.clear();
        self.prompts.clear();
        self.answers.clear();
        self.machine_phases.fill(None);
        self.results.clear();
        self.queued.clear();
        self.in_flight.clear();
        self.walk_releases.fill(None);
        self.gather_release = false;
        self.combat_release = false;
        self.revoked.clear();
        self.isolate_floor = RequestId::ISOLATE_FIRST;
        self.host_floor = RequestId::HOST_FIRST;
        self.max_isolate = 0;
        self.max_host = RequestId::HOST_FIRST - 1;
        self.mirror_revoked.clear();
        self.mirror_floor = RequestId::ISOLATE_FIRST;
        self.max_mirror = 0;
        self.mirror_revokes_consumed = 0;
        self.next_seq = 0;
        self.consumed_seq = 0;
        self.answer_seq = 0;
        self.answer_dispatched = 0;
        self.terminal_dispatched = 0;
        self.held = false;
        self.dropped = 0;
        self.late_controls = 0;
        self.stopped = true;
    }
}
