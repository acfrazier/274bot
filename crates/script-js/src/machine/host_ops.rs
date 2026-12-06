//! Host op placement, seat requests and cancels.

use api::identity::RequestId;
use api::script_contract::CallbackCancelReason;
use script::interact::InteractReq;
use script::native;
use script::native::seat_rows::{SeatMachineEvent, SeatMachineEventKind};

use super::family::Handle;
use super::host::{Host, MirrorRevokeCarry, PlacedOp, WalkReleaseReservation, MAX_WALK_RELEASES};
use super::row::Row;
use super::seat_start::{CapturedLineage, PendingSeatCancel, SeatStartPayload};

impl Host {
    pub(super) fn queue_machine_event(
        &mut self,
        id: RequestId,
        kind: SeatMachineEventKind,
        admitted: bool,
    ) {
        if self.execution.is_none() {
            return;
        }
        if matches!(kind, SeatMachineEventKind::Phase(_)) {
            if let Some(event) = self.machine_events.iter_mut().find(|event| {
                event.id == id && matches!(event.kind, SeatMachineEventKind::Phase(_))
            }) {
                event.kind = kind;
                event.admitted |= admitted;
                return;
            }
        } else {
            self.machine_events.retain(|event| {
                event.id != id || !matches!(event.kind, SeatMachineEventKind::Phase(_))
            });
            if let Some(event) = self
                .machine_events
                .iter_mut()
                .find(|event| event.id == id && event.kind == kind)
            {
                event.admitted |= admitted;
                return;
            }
        }
        self.machine_events
            .push(SeatMachineEvent { id, kind, admitted });
    }

    pub(super) fn set_phase(&mut self, row: &mut Row, phase: native::NativePhase) {
        if row.phase == phase || row.phase == native::NativePhase::Blocked {
            return;
        }
        row.phase = phase;
        if let Some(id) = RequestId::isolate(row.handle)
            .ok()
            .filter(|_| row.native_kind.is_some())
        {
            self.queue_machine_event(id, SeatMachineEventKind::Phase(phase), row.admitted);
        }
    }

    pub(super) fn carry_typed_start(&mut self, request: &InteractReq) -> bool {
        if self.execution.is_none() {
            return false;
        }
        let (raw_id, args) = match request {
            InteractReq::ProgressRead {
                request_id,
                name,
                journal_only,
            } => (
                *request_id,
                SeatStartPayload::QuestProgress {
                    name: std::sync::Arc::from(name.as_str()),
                    journal_only: *journal_only,
                },
            ),
            InteractReq::CastNpc {
                request_id,
                request,
            } => (*request_id, SeatStartPayload::CastNpc(*request)),
            _ => return false,
        };
        if let Ok(id) = RequestId::isolate(raw_id) {
            if let Some(start) = self.pending_starts.iter_mut().find(|start| start.id == id) {
                start.args = args;
            }
        }
        true
    }

    pub(super) fn place(&mut self, at: usize, ops: Vec<InteractReq>, lineage: CapturedLineage) {
        for request in ops {
            if self.carry_typed_start(&request) {
                continue;
            }
            if let InteractReq::AbortWalk { request_id } = &request {
                if !self.reserve_walk_release(*request_id) {
                    continue;
                }
            }
            self.ops.push(PlacedOp {
                at,
                request,
                lineage,
            });
        }
    }

    /// Reserve the walk-release slot of `request_id`; `false` when that release is already queued.
    fn reserve_walk_release(&mut self, request_id: Handle) -> bool {
        if request_id == 0 {
            return true;
        }
        if let Some(slot) = self
            .walk_releases
            .iter_mut()
            .find(|slot| slot.id == request_id)
        {
            if slot.queued {
                return false;
            }
            slot.queued = true;
        } else if self.walk_releases.len() < MAX_WALK_RELEASES {
            self.walk_releases.push(WalkReleaseReservation {
                id: request_id,
                queued: true,
            });
        }
        true
    }

    pub(super) fn free_completed_walk(&mut self, id: Handle) {
        if self
            .walk_releases
            .iter()
            .any(|slot| slot.id == id && slot.queued)
        {
            return;
        }
        self.walk_releases.retain(|slot| slot.id != id);
    }

    pub(super) fn mark_walk_release_encoded(&mut self, id: Handle) {
        self.walk_releases
            .retain(|slot| slot.id != id || !slot.queued);
    }

    pub(super) fn queue_cancel(&mut self, of: RequestId, reason: CallbackCancelReason) {
        if self.execution.is_none() {
            return;
        }
        if let Some(existing) = self
            .pending_cancels
            .iter_mut()
            .find(|cancel| cancel.of == of)
        {
            if reason == CallbackCancelReason::ParentAborted {
                existing.reason = reason;
            }
            return;
        }
        self.pending_cancels.push(PendingSeatCancel { of, reason });
    }

    pub(super) fn queue_mirror_revoke(&mut self, owner: RequestId) {
        if self.execution.is_none()
            || self
                .mirror_revokes
                .iter()
                .any(|revoke| revoke.wire.owner == owner)
        {
            return;
        }
        let seq = self.next_mirror_revoke_seq;
        let Some(next) = seq.checked_add(1) else {
            return;
        };
        self.next_mirror_revoke_seq = next;
        self.mirror_revokes.push(MirrorRevokeCarry {
            wire: native::seat_rows::SeatMirrorRevoke { owner, seq },
        });
    }
}
