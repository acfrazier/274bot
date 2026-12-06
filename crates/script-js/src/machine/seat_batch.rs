//! The seat batch carried to each native dispatch.

use super::host::{flush_deferred_bank_cancels, Host, HOST};
use crate::wire as isolate_fb;
use api::identity::ExecutionId;
use script::native;
use script::native::seat_rows::SeatMachineEvent;

pub(crate) struct SeatBatchCarry<'a> {
    pub(crate) consumed_terminal_seq: u64,
    pub(crate) terminal_ack_pending: bool,
    pub(crate) starts: Result<Vec<isolate_fb::SeatStartRef<'a>>, String>,
    pub(crate) decisions: Vec<isolate_fb::SeatDecisionRef<'a>>,
    pub(crate) cancels: Vec<isolate_fb::SeatCancelInput>,
    pub(crate) mirror_revokes: Vec<native::seat_rows::SeatMirrorRevoke>,
    pub(crate) machine_events: Vec<SeatMachineEvent>,
}

impl SeatBatchCarry<'_> {
    pub(crate) fn has_work(&self) -> bool {
        self.terminal_ack_pending
            || self.starts.as_ref().is_ok_and(|starts| !starts.is_empty())
            || self.starts.is_err()
            || !self.decisions.is_empty()
            || !self.cancels.is_empty()
            || !self.mirror_revokes.is_empty()
            || !self.machine_events.is_empty()
    }
}

pub(crate) fn has_pending_seat_batch() -> bool {
    flush_deferred_bank_cancels();
    HOST.with(|host| has_pending_work(&host.borrow()))
}

fn has_pending_work(host: &Host) -> bool {
    host.execution.is_some()
        && (!host.pending_starts.is_empty()
            || !host.pending_decisions.is_empty()
            || !host.pending_cancels.is_empty()
            || !host.mirror_revokes.is_empty()
            || host.machine_events.iter().any(|event| event.admitted)
            || host.terminal_ack_pending)
}

pub(crate) fn with_seat_batch<R>(f: impl FnOnce(Option<SeatBatchCarry<'_>>) -> R) -> R {
    flush_deferred_bank_cancels();
    HOST.with(|host| {
        let host = host.borrow();
        match host.execution {
            Some(execution) => f(Some(carry_of(&host, execution))),
            None => f(None),
        }
    })
}

/// The seat batch of the host's pending work for `execution`, borrowing the host's entries.
fn carry_of(host: &Host, execution: ExecutionId) -> SeatBatchCarry<'_> {
    SeatBatchCarry {
        consumed_terminal_seq: host.consumed_terminal_seq,
        terminal_ack_pending: host.terminal_ack_pending,
        starts: host
            .pending_starts
            .iter()
            .map(|start| start.as_ref(execution))
            .collect(),
        decisions: host
            .pending_decisions
            .iter()
            .map(|decision| isolate_fb::SeatDecisionRef {
                of: decision.of,
                sequence: decision.sequence,
                answer: &decision.answer,
            })
            .collect(),
        cancels: host
            .pending_cancels
            .iter()
            .map(|cancel| isolate_fb::SeatCancelInput {
                of: cancel.of,
                reason: cancel.reason,
            })
            .collect(),
        mirror_revokes: host
            .mirror_revokes
            .iter()
            .map(|revoke| revoke.wire)
            .collect(),
        machine_events: machine_events_for_batch(host),
    }
}

pub(super) fn machine_events_for_batch(host: &Host) -> Vec<SeatMachineEvent> {
    host.machine_events
        .iter()
        .filter(|event| event.admitted)
        .copied()
        .collect()
}
