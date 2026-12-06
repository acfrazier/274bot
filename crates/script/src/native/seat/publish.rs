//! Request publication, identity lookup and revocation bookkeeping on the seat.

use super::*;

impl<R> GameplaySeat<R> {
    pub fn session(&self) -> Option<RequestId> {
        self.live.iter().find_map(|entry| {
            matches!(entry.kind.policy().class(), RequestClass::Session(_)).then_some(entry.id)
        })
    }

    pub fn lookup(&self, id: RequestId) -> AuthorityStatus {
        if self.live.iter().any(|entry| entry.id == id) {
            return AuthorityStatus::Live;
        }
        if let Some(result) = self.results.iter().find(|result| result.id == id) {
            return if result.authority_revoked {
                AuthorityStatus::Revoked
            } else {
                AuthorityStatus::Completed
            };
        }
        if self.revoked.contains(&id) {
            return AuthorityStatus::Revoked;
        }
        let floor = match id.namespace() {
            RequestNamespace::Isolate => self.isolate_floor,
            RequestNamespace::Host => self.host_floor,
        };
        if id.get() < floor {
            AuthorityStatus::Expired
        } else if self.seen_id(id) {
            // Retired ordinary completion in this generation.
            AuthorityStatus::Completed
        } else {
            AuthorityStatus::Pending
        }
    }

    pub(super) fn seen_id(&self, id: RequestId) -> bool {
        match id.namespace() {
            RequestNamespace::Isolate => id.get() <= self.max_isolate,
            RequestNamespace::Host => id.get() <= self.max_host,
        }
    }

    pub(super) fn note_id(&mut self, id: RequestId) {
        let max = match id.namespace() {
            RequestNamespace::Isolate => &mut self.max_isolate,
            RequestNamespace::Host => &mut self.max_host,
        };
        *max = (*max).max(id.get());
    }

    pub fn watermark(&mut self, consumed: u64) {
        if self.held || consumed < self.consumed_seq || consumed > self.next_seq {
            return;
        }
        self.consumed_seq = consumed;
        self.results.retain(|result| result.seq > consumed);
    }

    pub(super) fn entry(&self, id: RequestId) -> Option<SeatEntry> {
        self.live.iter().copied().find(|entry| entry.id == id)
    }

    pub(super) fn chain(&self, id: RequestId) -> ([Option<RequestId>; MAX_LINEAGE_DEPTH], usize) {
        let mut chain = [None; MAX_LINEAGE_DEPTH];
        let mut next = Some(id);
        let mut len = 0;
        while let Some(current) = next {
            if len == chain.len() {
                break;
            }
            chain[len] = Some(current);
            len += 1;
            next = self
                .entry(current)
                .and_then(|entry| entry.parent)
                .or_else(|| self.revoked_prior_parent(current));
        }
        (chain, len)
    }

    /// The prior parent of a result that still carries one and has not lost its authority.
    fn revoked_prior_parent(&self, current: RequestId) -> Option<RequestId> {
        self.results
            .iter()
            .find(|result| result.id == current && !result.authority_revoked)
            .and_then(|result| result.prior_parent)
    }

    pub(super) fn captured_session(&self, id: RequestId) -> Option<RequestId> {
        let (chain, len) = self.chain(id);
        for member in chain[..len].iter().flatten().copied() {
            if self.entry(member).is_some_and(|entry| {
                matches!(entry.kind.policy().class(), RequestClass::Session(_))
            }) {
                return Some(member);
            }
            if let Some(session) = self
                .results
                .iter()
                .find(|result| result.id == member)
                .and_then(|result| result.session)
            {
                return Some(session);
            }
        }
        None
    }

    pub(super) fn has_descendant(&self, id: RequestId, ancestor: RequestId) -> bool {
        let (chain, _) = self.chain(id);
        chain.into_iter().flatten().any(|member| member == ancestor)
    }

    pub(super) fn remember_revocation(&mut self, id: RequestId) {
        let floor = match id.namespace() {
            RequestNamespace::Isolate => self.isolate_floor,
            RequestNamespace::Host => self.host_floor,
        };
        if id.get() < floor || self.revoked.contains(&id) {
            return;
        }
        if self.revoked.len() == REVOKED_RING {
            let (at, oldest) = self
                .revoked
                .iter()
                .enumerate()
                .min_by_key(|(_, item)| item.get())
                .map(|(at, id)| (at, *id))
                .expect("full history has an oldest id");
            self.revoked.remove(at);
            let next = oldest.get().saturating_add(1);
            match oldest.namespace() {
                RequestNamespace::Isolate => self.isolate_floor = next,
                RequestNamespace::Host => self.host_floor = next,
            }
        }
        self.revoked.push(id);
    }

    pub(super) fn remember_mirror_revocation(&mut self, id: RequestId) {
        self.max_mirror = self.max_mirror.max(id.get());
        if id.get() < self.mirror_floor || self.mirror_revoked.contains(&id) {
            return;
        }
        if self.mirror_revoked.len() == MAX_ENCODED_GAMEPLAY {
            let (at, oldest) = self
                .mirror_revoked
                .iter()
                .enumerate()
                .min_by_key(|(_, value)| value.get())
                .map(|(at, id)| (at, *id))
                .expect("full mirror history");
            self.mirror_revoked.remove(at);
            self.mirror_floor = oldest.get().saturating_add(1);
        }
        self.mirror_revoked.push(id);
    }

    pub(super) fn publish(
        &mut self,
        id: RequestId,
        outcome: SeatTerminal,
        prior_parent: Option<RequestId>,
        authority_revoked: bool,
    ) -> Result<(), SeatError> {
        if self.live.len() + self.results.len() >= MAX_RESULTS {
            return Err(SeatError::Capacity);
        }
        self.next_seq = self
            .next_seq
            .checked_add(1)
            .ok_or(SeatError::SequenceExhausted)?;
        if authority_revoked {
            self.remember_revocation(id);
        }
        self.results.push(SeatResult {
            id,
            seq: self.next_seq,
            outcome,
            prior_parent,
            session: None,
            authority_revoked,
        });
        self.note_id(id);
        self.answer_seq = self.answer_seq.saturating_add(1);
        Ok(())
    }

    pub(super) fn publish_live(
        &mut self,
        id: RequestId,
        outcome: SeatTerminal,
        prior_parent: Option<RequestId>,
        session: Option<RequestId>,
        authority_revoked: bool,
    ) -> Result<(), SeatError> {
        // A live entry already owns the credit that its terminal converts.
        if self.results.len() >= MAX_RESULTS {
            return Err(SeatError::Capacity);
        }
        self.next_seq = self
            .next_seq
            .checked_add(1)
            .ok_or(SeatError::SequenceExhausted)?;
        if authority_revoked {
            self.remember_revocation(id);
        }
        self.results.push(SeatResult {
            id,
            seq: self.next_seq,
            outcome,
            prior_parent,
            session,
            authority_revoked,
        });
        self.note_id(id);
        self.answer_seq = self.answer_seq.saturating_add(1);
        Ok(())
    }

    pub(super) fn revoke_leases(&mut self, id: RequestId) {
        for row in self.queued.iter_mut().chain(&mut self.in_flight) {
            if row
                .authority
                .as_ref()
                .is_some_and(|lease| lease_covers(lease, id))
            {
                row.boundary = AuthorityBoundary::Revoked;
            }
        }
    }
}

/// Whether a lease belongs to `id` or to one of its ancestors.
fn lease_covers(lease: &api::script_contract::CapturedAuthority, id: RequestId) -> bool {
    lease.owner() == id || lease.ancestors().any(|ancestor| ancestor == id)
}

impl<R> GameplaySeat<R> {
    /// A mirror has no seat credit or terminal. Its local failure revokes
    /// only captured rows, and the adapter cascades this control to every
    /// descendant mirror owner it has already put on the wire.
    /// `false` means the control remains carried through a guardian hold.
    pub fn revoke_mirror_owner(&mut self, id: RequestId) -> bool {
        if self.held || self.stopped {
            return false;
        }
        self.remember_mirror_revocation(id);
        for row in self.queued.iter_mut().chain(&mut self.in_flight) {
            if row
                .authority
                .as_ref()
                .is_some_and(|lease| lease.owner() == id)
            {
                row.boundary = AuthorityBoundary::Revoked;
            }
        }
        true
    }

    /// The interaction hold of the in-isolate owner `owner` expired at the
    /// host's sample (finding N1 of `HOLD-MODEL-AB`): its rows that still
    /// wait in the seat are stale. They are dropped at dispatch and counted
    /// there. Unlike [`Self::revoke_mirror_owner`], this keeps no revocation
    /// history: the owner fails at its own next step and sends nothing more.
    pub fn drop_expired_hold_rows(&mut self, owner: RequestId) {
        for row in self.queued.iter_mut().chain(&mut self.in_flight) {
            if row
                .authority
                .as_ref()
                .is_some_and(|lease| lease.owner() == owner)
            {
                row.boundary = AuthorityBoundary::Revoked;
            }
        }
    }
}
