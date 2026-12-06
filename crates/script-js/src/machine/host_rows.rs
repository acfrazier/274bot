//! Host row bookkeeping: settlement, supersession and take.

use api::identity::RequestId;
use script::native::seat_rows::SeatMachineEventKind;

use super::family::{AbortReason, Handle, Outcome, Take, MAX_MACHINE_HANDLE};
use super::host::Host;
use super::lifecycle::release_op;
use super::row::{Row, Settled};

impl Host {
    pub(super) fn allocate_handle(&mut self) -> Option<Handle> {
        if self.next == 0 || self.next > MAX_MACHINE_HANDLE {
            return None;
        }
        let handle = self.next;
        self.next = handle.checked_add(1)?;
        Some(handle)
    }
    pub(super) fn unstep(&mut self, family: &'static str, handle: Handle) {
        self.stepping
            .retain(|row| !(row.family == family && row.handle == handle));
        self.publish_walking();
    }
    pub(super) fn finish_row(&mut self, row: &Row, outcome: Outcome, at: usize) {
        match &outcome {
            Outcome::Done(_) if row.manual_walk_event_sent => {
                self.remember_revoked(row);
                if let Ok(id) = RequestId::isolate(row.handle) {
                    if row.native_kind.is_some() {
                        self.queue_machine_event(
                            id,
                            SeatMachineEventKind::ManualWalk,
                            row.admitted,
                        );
                    } else {
                        self.queue_mirror_revoke(id);
                    }
                }
                self.revoke_descendants(row.handle, at);
            }
            Outcome::Done(_) => {
                if let Some(id) = RequestId::isolate(row.handle)
                    .ok()
                    .filter(|_| row.native_kind.is_some())
                {
                    self.queue_machine_event(id, SeatMachineEventKind::Done, row.admitted);
                }
            }
            Outcome::Failed(_) => {
                if let Some(id) = RequestId::isolate(row.handle)
                    .ok()
                    .filter(|_| row.native_kind.is_some())
                {
                    self.queue_machine_event(id, SeatMachineEventKind::Failed, row.admitted);
                }
            }
            Outcome::Aborted(reason) => self.revoke_row(row, *reason, at),
            Outcome::Refused(_) => {}
        }
        self.free_completed_walk(row.handle);
        self.settled.push(Settled::unstamped(row.handle, outcome));
    }

    pub(super) fn superseded(&self, row: &Row) -> bool {
        let Some(group) = row.exclusive else {
            return false;
        };
        self.newest
            .iter()
            .any(|(newest, handle)| *newest == group && *handle != row.handle)
    }

    /// Abort every superseded row; its release operation stays at `at`.
    pub(super) fn abort_superseded(&mut self, at: usize) {
        let mut i = 0;
        while i < self.rows.len() {
            if self.rows[i].native_kind.is_some() {
                i += 1;
                continue;
            }
            if self.superseded(&self.rows[i]) {
                let mut row = self.rows.remove(i);
                if let Some(op) = release_op(&*row.machine) {
                    self.place(at, vec![op], row.capture());
                }
                self.revoke_row(&row, AbortReason::Superseded, at);
                row.machine.abort(AbortReason::Superseded);
                self.free_completed_walk(row.handle);
                self.settled.push(Settled::unstamped(
                    row.handle,
                    Outcome::Aborted(AbortReason::Superseded),
                ));
            } else {
                i += 1;
            }
        }
    }

    /// A seat result for a request whose row already ended: the pushed entry keeps its outcome and
    /// gains the stamp once.
    pub(super) fn stamp_settled(&mut self, handle: Handle, terminal_seq: u64) {
        if let Some(entry) = self
            .settled
            .iter_mut()
            .find(|entry| entry.handle == handle && entry.seat_seq == 0)
        {
            entry.seat_seq = terminal_seq;
        }
    }

    /// The row's next step reads a prompt or terminal that a page carried.
    pub(super) fn mark_seat_changed(&mut self, handle: Handle) {
        if let Some(row) = self.rows.iter_mut().find(|row| row.handle == handle) {
            row.seat_changed = true;
        }
    }

    pub(super) fn take(&mut self, handle: Handle) -> Take {
        if let Some(i) = self.settled.iter().position(|entry| entry.handle == handle) {
            return Take::Settled(self.settled.remove(i).outcome);
        }
        if self.rows.iter().any(|row| row.handle == handle) {
            return Take::Pending;
        }
        Take::Settled(Outcome::Aborted(AbortReason::Unknown))
    }
}
