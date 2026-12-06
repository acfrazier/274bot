//! Host revocation of a row and its descendants.

use api::identity::RequestId;
use api::script_contract::CallbackCancelReason;
use script::native::seat_rows::SeatMachineEventKind;

use super::family::{AbortReason, Handle, Outcome};
use super::host::Host;
use super::lifecycle::release_op;
use super::row::{Row, Settled};

impl Host {
    pub(super) fn revoke_descendants(&mut self, root: Handle, at: usize) {
        let mut descendants = self.descendant_handles(root);
        while let Some(handle) = self.next_leaf(&descendants) {
            descendants.retain(|candidate| *candidate != handle);
            let Some(position) = self.rows.iter().position(|row| row.handle == handle) else {
                continue;
            };
            let mut row = self.rows.remove(position);
            if row.awaiting_seat_terminal {
                self.rows.push(row);
                continue;
            }
            self.remember_revoked(&row);
            if let Ok(id) = RequestId::isolate(row.handle) {
                if row.native_kind.is_some() {
                    self.queue_cancel(id, CallbackCancelReason::ParentAborted);
                } else {
                    self.queue_mirror_revoke(id);
                }
            }
            if let Some(op) = release_op(&*row.machine) {
                self.place(at, vec![op], row.capture());
            }
            row.machine.abort(AbortReason::ParentAborted);
            self.free_completed_walk(row.handle);
            if row.native_kind.is_some() {
                row.authority_revoked = true;
                row.awaiting_seat_terminal = true;
                self.rows.push(row);
            } else {
                self.settled.push(Settled::unstamped(
                    row.handle,
                    Outcome::Aborted(AbortReason::ParentAborted),
                ));
            }
        }
    }

    /// Every row below `root` in the parent chain, breadth first.
    fn descendant_handles(&self, root: Handle) -> Vec<Handle> {
        let mut frontier = vec![root];
        let mut descendants = Vec::new();
        let mut index = 0;
        while index < frontier.len() {
            let parent = frontier[index];
            for row in &self.rows {
                if row.parent_row == Some(parent) && !descendants.contains(&row.handle) {
                    descendants.push(row.handle);
                    frontier.push(row.handle);
                }
            }
            index += 1;
        }
        descendants
    }

    /// The smallest pending descendant that no other pending descendant has as its parent.
    fn next_leaf(&self, descendants: &[Handle]) -> Option<Handle> {
        descendants
            .iter()
            .copied()
            .filter(|handle| !self.has_pending_child(*handle, descendants))
            .min()
    }

    fn has_pending_child(&self, parent: Handle, descendants: &[Handle]) -> bool {
        self.rows
            .iter()
            .any(|child| child.parent_row == Some(parent) && descendants.contains(&child.handle))
    }

    pub(super) fn revoke_row(&mut self, row: &Row, reason: AbortReason, at: usize) {
        self.remember_revoked(row);
        if let Ok(id) = RequestId::isolate(row.handle) {
            if row.native_kind.is_some() {
                self.queue_native_revoke(id, row, reason);
            } else {
                self.queue_mirror_revoke(id);
            }
        }
        self.revoke_descendants(row.handle, at);
    }

    /// The seat terminal a revoked native row owes: a cancel, or its seat abort event.
    fn queue_native_revoke(&mut self, id: RequestId, row: &Row, reason: AbortReason) {
        if !row.admitted || reason == AbortReason::ParentAborted {
            self.queue_cancel(id, CallbackCancelReason::ParentAborted);
        } else if let Some(reason) = seat_abort_reason(reason) {
            self.queue_machine_event(id, SeatMachineEventKind::Aborted(reason), row.admitted);
        }
    }
}

/// The seat's abort reason for a local abort, when the seat names one.
fn seat_abort_reason(reason: AbortReason) -> Option<api::script_contract::AbortReason> {
    match reason {
        AbortReason::Superseded => Some(api::script_contract::AbortReason::Superseded),
        AbortReason::UserInput => Some(api::script_contract::AbortReason::UserInput),
        AbortReason::Reset | AbortReason::Terminated | AbortReason::Unknown => None,
        AbortReason::ParentAborted => None,
    }
}
