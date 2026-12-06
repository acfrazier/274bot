//! Start admission on the seat, including the foreground start path.

use super::*;

impl<R> GameplaySeat<R> {
    /// Consume one carried start after the watermark and controls. A credit-
    /// deferred start stays in the producer's custody and is retried in order.
    /// `cancelled` ties an unacknowledged start to ParentAborted cancellation.
    pub fn start(
        &mut self,
        stamp: RequestStamp,
        kind: NativeKind,
        cancelled: bool,
    ) -> Result<Admission, SeatError> {
        self.start_with_api_foreground(stamp, kind, cancelled, false)
    }

    /// The public CastNpc operation returns false while an API foreground is
    /// busy. Let that one Session root reach its no-dispatch completion path;
    /// other competing Session roots keep the seat's Busy refusal.
    pub fn start_with_api_foreground(
        &mut self,
        stamp: RequestStamp,
        kind: NativeKind,
        cancelled: bool,
        api_foreground: bool,
    ) -> Result<Admission, SeatError> {
        if self.held {
            return Ok(Admission::Deferred);
        }
        if self.stopped || stamp.run() != self.run {
            return Ok(Admission::Stale);
        }
        let id = stamp.id();
        if self.live.iter().any(|entry| entry.id == id)
            || self.results.iter().any(|result| result.id == id)
        {
            return Ok(Admission::Duplicate);
        }
        if self.live.len() + self.results.len() == MAX_RESULTS {
            return Ok(Admission::Deferred);
        }
        if cancelled {
            self.publish(
                id,
                SeatTerminal::Aborted(AbortReason::ParentAborted),
                None,
                true,
            )?;
            return Ok(Admission::Cancelled);
        }
        let mut parent = stamp.parent();
        if let Some(id) = parent {
            match self.lookup(id) {
                AuthorityStatus::Live if self.entry(id).is_some() => {}
                AuthorityStatus::Completed => parent = None,
                AuthorityStatus::Expired => {
                    self.publish(
                        stamp.id(),
                        SeatTerminal::Refused(Refusal::HistoryExpired),
                        None,
                        false,
                    )?;
                    return Ok(Admission::Refused(Refusal::HistoryExpired));
                }
                AuthorityStatus::Live | AuthorityStatus::Pending | AuthorityStatus::Revoked => {
                    self.publish(
                        stamp.id(),
                        SeatTerminal::Refused(Refusal::ParentNotLive),
                        None,
                        false,
                    )?;
                    return Ok(Admission::Refused(Refusal::ParentNotLive));
                }
            }
        }
        let class = kind.policy().class();
        let mut victim = None;
        let depth = if let Some(parent_id) = parent {
            if matches!(class, RequestClass::Session(_)) {
                return self.refuse(id, Refusal::Busy);
            }
            let parent_entry = self.entry(parent_id).expect("checked live parent");
            if parent_entry.depth as usize >= MAX_LINEAGE_DEPTH {
                return self.refuse(id, Refusal::LineageDepth);
            }
            let (chain, _) = self.chain(parent_id);
            if group(kind).is_some_and(|g| {
                chain.into_iter().flatten().any(|ancestor| {
                    self.entry(ancestor)
                        .is_some_and(|entry| group(entry.kind) == Some(g))
                })
            }) {
                return self.refuse(id, Refusal::Busy);
            }
            victim = self
                .live
                .iter()
                .find(|entry| {
                    entry.parent == Some(parent_id)
                        && matches!(entry.kind.policy().class(), RequestClass::Capability)
                        && group(kind).is_some_and(|g| group(entry.kind) == Some(g))
                })
                .map(|entry| entry.id);
            if victim.is_none()
                && self.live.iter().any(|entry| {
                    entry.parent == Some(parent_id) && entry.origin == ChildOrigin::Started
                })
            {
                return self.refuse(id, Refusal::ParentBusy);
            }
            if victim.is_none() {
                victim = self.live.iter().find_map(|entry| {
                    (matches!(entry.kind.policy().class(), RequestClass::Capability)
                        && group(kind).is_some_and(|g| group(entry.kind) == Some(g))
                        && !self.has_descendant(entry.id, parent_id))
                    .then_some(entry.id)
                });
            }
            parent_entry.depth + 1
        } else {
            // Admission is ordered: a Session may start beside existing
            // capability roots. Other Session roots block a new root,
            // including a Capability under Hunt's non-filtering foreground.
            // A busy CastNpc root alone reaches its no-dispatch false result.
            let busy_cast_npc =
                kind == NativeKind::CastNpc && api_foreground && self.foreground().is_some();
            if self.session().is_some() && !busy_cast_npc {
                return self.refuse(id, Refusal::Busy);
            }
            if matches!(class, RequestClass::Capability) {
                victim = self.live.iter().find_map(|entry| {
                    (matches!(entry.kind.policy().class(), RequestClass::Capability)
                        && group(kind).is_some_and(|g| group(entry.kind) == Some(g)))
                    .then_some(entry.id)
                });
            }
            if self.roots() == MAX_ROOTS
                && victim
                    .is_none_or(|target| self.entry(target).is_some_and(|e| e.parent.is_some()))
            {
                return self.refuse(id, Refusal::Busy);
            }
            1
        };
        let mut removed = [None; MAX_LIVE];
        let mut count = 0;
        if let Some(victim) = victim {
            self.subtree_leaf_first(victim, &mut removed, &mut count);
            removed[count] = Some(victim);
            count += 1;
        }
        let removed = &removed[..count];
        if self.live.len() - removed.len() + 1 > MAX_LIVE
            || self.projected_leaves(removed, parent) > MAX_LIVE_LEAVES
        {
            return self.refuse(id, Refusal::Busy);
        }
        if kind == NativeKind::Walk && !self.can_reserve_walk(id) {
            return Ok(Admission::Deferred);
        }
        if let Some(victim) = victim {
            self.revoke(victim, AbortReason::Superseded)?;
        }
        if kind == NativeKind::Walk {
            assert!(self.reserve_walk(id), "walk slot preflight");
        }
        self.live.push(SeatEntry {
            id,
            parent,
            kind,
            origin: ChildOrigin::Started,
            depth,
            decisions_consumed: 0,
            prompt: None,
        });
        self.live.sort_unstable_by_key(|entry| entry.id);
        self.note_id(id);
        self.witness(id);
        Ok(Admission::Admitted)
    }

    pub(super) fn refuse(
        &mut self,
        id: RequestId,
        reason: Refusal,
    ) -> Result<Admission, SeatError> {
        self.publish(id, SeatTerminal::Refused(reason), None, false)?;
        Ok(Admission::Refused(reason))
    }

    /// Capture an immutable row lease at the producer gate. A pending owner
    /// has conditional custody until its successful start sets the witness.
    pub fn push(
        &mut self,
        payload: R,
        class: EmissionClass,
        source: EmissionSource,
        release: Option<api::script_contract::Release>,
    ) -> Result<(), SeatError> {
        self.push_with_walk(payload, class, source, release, None, false)
    }

    /// The physical Walk request has a separate host token. Carry its
    /// release-slot claim with the action, pacing the drive at Take rather
    /// than losing a game row when all sixteen slots are occupied.
    pub fn push_walk(
        &mut self,
        payload: R,
        source: EmissionSource,
        walk: RequestId,
    ) -> Result<(), SeatError> {
        self.push_with_walk(
            payload,
            EmissionClass::Gameplay,
            source,
            None,
            Some(walk),
            false,
        )
    }

    /// The one coalesced run-policy control has encoder reservation rather
    /// than competing with the 141 gameplay/lifecycle rows.
    pub fn push_policy(&mut self, payload: R, source: EmissionSource) -> Result<(), SeatError> {
        self.push_with_walk(payload, EmissionClass::Lifecycle, source, None, None, true)
    }
}
