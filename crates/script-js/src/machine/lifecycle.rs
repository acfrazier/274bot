//! Pause, hold, reset, walking takeover and release ops.

use api::identity::RequestId;
use script::interact::InteractReq;
use script::native::seat_rows::SeatMachineEventKind;
use std::cell::Cell;

use super::api::row_index;
use super::family::{Handle, Machine};
use super::host::{Host, HOST, SESSION_HELD, TAKEOVER_SEQ};
use super::host_walk::Freeze;
use super::row::Row;
use super::walking::user_move_intent_seq;

pub(crate) fn on_pause() {
    let intent = user_move_intent_seq();
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        for row in &mut host.rows {
            row.rebaseline_on_resume = row.carries_walk_baseline && intent <= row.intent_baseline;
        }
        let held = host.held;
        host.set_freeze(Freeze { paused: true, held });
    });
}

pub(crate) fn on_resume() {
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        let held = host.held;
        host.set_freeze(Freeze {
            paused: false,
            held,
        });
    });
}

/// Record the queued intent before the host applies the corresponding pause.
pub(crate) fn on_manual_walk_takeover(seq: u64) {
    TAKEOVER_SEQ.with(|watermark| watermark.set(watermark.get().max(seq)));
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        let mut index = 0;
        while index < host.rows.len() {
            match claim_manual_walk(&mut host.rows[index], seq) {
                Some(claim) => {
                    let handle = claim.handle;
                    release_manual_walk(&mut host, claim);
                    index =
                        row_index(&host, handle).expect("manual walking owner remains live") + 1;
                }
                None => index += 1,
            }
        }
        host.publish_walking();
    });
}

/// The manual walking event one takeover claims from a row.
struct ManualWalkClaim {
    handle: Handle,
    id: Option<RequestId>,
    native: bool,
    admitted: bool,
}

/// Claim a takeover from `row` when it is a walking operation begun before `seq`; the first claim
/// marks the row's manual walk event sent and its authority revoked.
fn claim_manual_walk(row: &mut Row, seq: u64) -> Option<ManualWalkClaim> {
    if !row.carries_walk_baseline || row.intent_baseline >= seq {
        return None;
    }
    row.rebaseline_on_resume = false;
    if !row.walking_operation || row.manual_walk_event_sent {
        return None;
    }
    row.manual_walk_event_sent = true;
    row.authority_revoked = true;
    Some(ManualWalkClaim {
        handle: row.handle,
        id: RequestId::isolate(row.handle).ok(),
        native: row.native_kind.is_some(),
        admitted: row.admitted,
    })
}

/// Settle a claimed manual walk: its seat or mirror terminal, its ops' lineage, its descendants.
fn release_manual_walk(host: &mut Host, claim: ManualWalkClaim) {
    if let Some(id) = claim.id {
        for op in &mut host.ops {
            if op.lineage.lineage == Some(id) || op.lineage.mirror_owner == Some(id) {
                op.lineage.dropped = true;
            }
        }
        if claim.native {
            host.queue_machine_event(id, SeatMachineEventKind::ManualWalk, claim.admitted);
        } else {
            host.queue_mirror_revoke(id);
        }
    }
    host.revoke_descendants(claim.handle, 0);
}

pub(crate) fn on_hold(held: bool) {
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        let paused = host.paused;
        host.set_freeze(Freeze { paused, held });
    });
}

pub(crate) fn on_reset() {
    SESSION_HELD.with(|flag| flag.set(false));
    TAKEOVER_SEQ.with(|seq| seq.set(0));
    HOST.with(|host| host.borrow_mut().reset());
}

/// A reconnect began (`true`) or the relogged session's first tick ended
/// it (`false`). While held, the connection's queue was reset and the host
/// carry owns the held walk: [`Family::release`] ops are not sent.
pub(crate) fn on_session_hold(held: bool) {
    SESSION_HELD.with(|flag| flag.set(held));
    HOST.with(|host| host.borrow().publish_walking());
}

/// The row's [`Family::release`] op, unless a reconnect holds the session.
pub(super) fn release_op(machine: &dyn Machine) -> Option<InteractReq> {
    if SESSION_HELD.with(Cell::get) {
        return None;
    }
    machine.release()
}

pub(crate) fn on_stop() {
    SESSION_HELD.with(|flag| flag.set(false));
    TAKEOVER_SEQ.with(|seq| seq.set(0));
    HOST.with(|host| host.borrow_mut().stop());
}
