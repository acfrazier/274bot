//! Mirror revocation, subtree completion and leaf-first revocation on the seat.

use super::*;

impl<R> GameplaySeat<R> {
    pub fn mirror_revokes_consumed(&self) -> u64 {
        self.mirror_revokes_consumed
    }

    /// Reject a gap before touching any Watermark, control, start or action
    /// from the incoming batch. Retries at or below the acknowledged level
    /// remain idempotent and count as late when consumed.
    pub fn validate_mirror_revokes(
        &self,
        revokes: impl IntoIterator<Item = (RequestId, u64)>,
    ) -> Result<(), SeatError> {
        let mut contiguous = self.mirror_revokes_consumed;
        let mut seen = [None; MAX_ENCODED_GAMEPLAY];
        for (count, (id, seq)) in revokes.into_iter().enumerate() {
            if id.namespace() != RequestNamespace::Isolate
                || seq == 0
                || count == MAX_ENCODED_GAMEPLAY
                || seen[..count].contains(&Some(id))
            {
                return Err(SeatError::ProtocolDefect);
            }
            seen[count] = Some(id);
            if seq > contiguous {
                contiguous = contiguous
                    .checked_add(1)
                    .ok_or(SeatError::SequenceExhausted)?;
                if seq != contiguous {
                    return Err(SeatError::ProtocolDefect);
                }
            }
        }
        Ok(())
    }

    /// Apply one decoded mirror revocation in the Controls stage. A held
    /// session defers the entire carried unit without advancing the level.
    pub fn apply_mirror_revoke(&mut self, id: RequestId, seq: u64) -> Result<bool, SeatError> {
        if seq == 0 || id.namespace() != RequestNamespace::Isolate {
            return Err(SeatError::ProtocolDefect);
        }
        if self.held || self.stopped {
            return Ok(false);
        }
        if seq <= self.mirror_revokes_consumed {
            self.late_controls += 1;
            return Ok(true);
        }
        let expected = self
            .mirror_revokes_consumed
            .checked_add(1)
            .ok_or(SeatError::SequenceExhausted)?;
        if seq != expected {
            return Err(SeatError::ProtocolDefect);
        }
        self.revoke_mirror_owner(id);
        self.mirror_revokes_consumed = seq;
        Ok(true)
    }

    pub(super) fn witness(&mut self, id: RequestId) {
        for row in self.queued.iter_mut().chain(&mut self.in_flight) {
            if row.pending_owner == Some(id)
                || row
                    .authority
                    .as_ref()
                    .is_some_and(|lease| lease.owner() == id)
            {
                row.witness = AdmissionWitness::Admitted;
            }
        }
    }

    /// Whether the live row at `index` is a proper descendant of `id`.
    fn descendant_at(&self, index: usize, id: RequestId) -> bool {
        self.live
            .get(index)
            .is_some_and(|entry| entry.id != id && self.has_descendant(entry.id, id))
    }

    pub(super) fn complete_entry(
        &mut self,
        id: RequestId,
        outcome: SeatTerminal,
        revoke: bool,
    ) -> Result<(), SeatError> {
        let Some(at) = self.live.iter().position(|entry| entry.id == id) else {
            return Ok(());
        };
        let parent = self.live[at].parent;
        let kind = self.live[at].kind;
        let session = self.captured_session(id);
        if revoke {
            self.revoke_leases(id);
        }
        let descendant_depths: [bool; MAX_LIVE] =
            std::array::from_fn(|index| self.descendant_at(index, id));
        self.live.remove(at);
        self.clear_request_state(id);
        for (index, child) in self.live.iter_mut().enumerate() {
            let before = index + usize::from(index >= at);
            if descendant_depths[before] {
                child.depth -= 1;
            }
            if child.parent == Some(id) {
                child.parent = parent;
                if parent.is_some() {
                    child.origin = ChildOrigin::Adopted;
                }
            }
        }
        self.publish_live(id, outcome, parent, session, revoke)?;
        self.retire_walk_terminal(id, kind);
        Ok(())
    }

    pub(super) fn subtree_leaf_first(
        &self,
        id: RequestId,
        result: &mut [Option<RequestId>; MAX_LIVE],
        count: &mut usize,
    ) {
        for child in self.live.iter().filter(|entry| entry.parent == Some(id)) {
            self.subtree_leaf_first(child.id, result, count);
            result[*count] = Some(child.id);
            *count += 1;
        }
    }

    pub fn revoke(&mut self, id: RequestId, reason: AbortReason) -> Result<(), SeatError> {
        if self.held || self.entry(id).is_none() {
            return Ok(());
        }
        let mut ids = [None; MAX_LIVE];
        let mut count = 0;
        self.subtree_leaf_first(id, &mut ids, &mut count);
        ids[count] = Some(id);
        for child in ids.into_iter().flatten() {
            let at = self
                .live
                .iter()
                .position(|entry| entry.id == child)
                .expect("descendant still live");
            let session = self.captured_session(child);
            let kind = self.live[at].kind;
            let parent = self.live.remove(at).parent;
            self.clear_request_state(child);
            self.revoke_leases(child);
            self.publish_live(
                child,
                SeatTerminal::Aborted(if child == id {
                    reason
                } else {
                    AbortReason::ParentAborted
                }),
                parent,
                session,
                true,
            )?;
            self.retire_walk_terminal(child, kind);
        }
        Ok(())
    }

    pub fn complete(&mut self, id: RequestId, failed: bool) -> Result<(), SeatError> {
        if self.held {
            return Ok(());
        }
        self.complete_entry(
            id,
            if failed {
                SeatTerminal::Failed
            } else {
                SeatTerminal::Done
            },
            false,
        )
    }

}
