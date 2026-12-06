//! Host reset and stop.

use super::family::{AbortReason, Outcome};
use super::host::{Host, DEFERRED_BANK_CANCELS};
use super::row::Settled;

impl Host {
    pub(super) fn reset(&mut self) {
        for mut row in self.rows.drain(..) {
            row.machine.abort(AbortReason::Reset);
            self.settled.push(Settled::unstamped(
                row.handle,
                Outcome::Aborted(AbortReason::Reset),
            ));
        }
        // A destructive boundary clears every stamp: the result sequence
        // starts again at 1, so an old stamp could qualify for a new floor.
        for entry in &mut self.settled {
            entry.seat_seq = 0;
        }
        self.newest.clear();
        self.stepping.clear();
        self.ops.clear();
        self.pending_starts.clear();
        self.pending_decisions.clear();
        self.pending_cancels.clear();
        self.bank_mirrors.clear();
        self.mirror_revokes.clear();
        self.machine_events.clear();
        self.consumed_terminal_seq = 0;
        self.terminal_ack_pending = false;
        self.mirror_revokes_consumed = 0;
        self.publish_walking();
        DEFERRED_BANK_CANCELS.with(|pending| pending.borrow_mut().clear());
    }

    pub(super) fn stop(&mut self) {
        self.rows.clear();
        self.newest.clear();
        self.stepping.clear();
        self.settled.clear();
        self.ops.clear();
        self.pending_starts.clear();
        self.pending_decisions.clear();
        self.pending_cancels.clear();
        self.bank_mirrors.clear();
        self.mirror_revokes.clear();
        self.machine_events.clear();
        self.terminal_ack_pending = false;
        self.publish_walking();
        self.walking_publication = None;
        DEFERRED_BANK_CANCELS.with(|pending| pending.borrow_mut().clear());
    }
}
