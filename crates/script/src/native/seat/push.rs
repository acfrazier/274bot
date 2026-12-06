//! Push admission for walk and gameplay rows on the seat.

use super::*;

impl<R> GameplaySeat<R> {
    pub(super) fn push_with_walk(
        &mut self,
        payload: R,
        class: EmissionClass,
        source: EmissionSource,
        release: Option<api::script_contract::Release>,
        walk: Option<RequestId>,
        reserved_policy: bool,
    ) -> Result<(), SeatError> {
        if !self.push_gate(class, release, source, reserved_policy)? {
            return Ok(());
        }
        let (authority, witness, proof, boundary) = self.admission(source)?;
        if let Some(release) = release {
            if !self.reserve_release(release)? {
                return Ok(());
            }
        }
        if let EmissionSource::Mirror { owner, .. } | EmissionSource::PendingMirror { owner, .. } =
            source
        {
            self.max_mirror = self.max_mirror.max(owner.get());
        }
        if reserved_policy {
            if let Some(at) = self.queued.iter().position(|row| row.reserved_policy) {
                self.queued.remove(at).expect("found reserved policy");
                self.dropped += 1;
            }
        }
        self.queued.push_back(SeatRow {
            payload,
            class,
            authority,
            witness,
            pending_owner: match source {
                EmissionSource::Pending { owner, .. } => Some(owner),
                EmissionSource::PendingMirror { pending, .. } => Some(pending),
                _ => None,
            },
            proof,
            boundary,
            release,
            reserved_policy,
            walk,
        });
        Ok(())
    }

    /// The pre-admission gate: `Ok(false)` drops the push silently, an error refuses it.
    fn push_gate(
        &mut self,
        class: EmissionClass,
        release: Option<api::script_contract::Release>,
        source: EmissionSource,
        reserved_policy: bool,
    ) -> Result<bool, SeatError> {
        if class == EmissionClass::Host || (class == EmissionClass::Release) != release.is_some() {
            return Err(SeatError::InvalidAuthority);
        }
        if matches!(source, EmissionSource::InvalidExternal(_)) {
            self.dropped += 1;
            return Err(SeatError::ProtocolDefect);
        }
        if let EmissionSource::Mirror { owner, .. } | EmissionSource::PendingMirror { owner, .. } =
            source
        {
            if owner.namespace() != RequestNamespace::Isolate
                || self.live.iter().any(|entry| entry.id == owner)
                || self.results.iter().any(|result| result.id == owner)
            {
                self.dropped += 1;
                return Err(SeatError::ProtocolDefect);
            }
        }
        let over_cap = release.is_none()
            && !reserved_policy
            && self
                .queued
                .iter()
                .filter(|row| row.release.is_none() && !row.reserved_policy)
                .count()
                >= MAX_INTERACT_REQS;
        if self.stopped || (self.held && class == EmissionClass::Gameplay) || over_cap {
            self.dropped += 1;
            return Ok(false);
        }
        Ok(true)
    }

    /// The authority, admission witness, proof and boundary one admitted source carries.
    fn admission(&mut self, source: EmissionSource) -> Result<SeatAdmission, SeatError> {
        match source {
            EmissionSource::Root => Ok(root_admission()),
            EmissionSource::InvalidExternal(_) => {
                unreachable!("invalid external lineage preflighted")
            }
            EmissionSource::Owner(owner)
                if matches!(
                    self.lookup(owner),
                    AuthorityStatus::Revoked | AuthorityStatus::Expired
                ) =>
            {
                let expired = self.lookup(owner) == AuthorityStatus::Expired;
                Ok((
                    None,
                    AdmissionWitness::Admitted,
                    if expired {
                        EmissionProof::ExpiredLookup
                    } else {
                        EmissionProof::Proven
                    },
                    if expired {
                        AuthorityBoundary::Preserved
                    } else {
                        AuthorityBoundary::Revoked
                    },
                ))
            }
            EmissionSource::Owner(owner)
                if self.results.iter().any(|result| {
                    result.id == owner
                        && matches!(result.outcome, SeatTerminal::Done | SeatTerminal::Failed)
                        && !result.authority_revoked
                }) =>
            {
                // A new post-completion push is a root action. Rows emitted
                // before a same-batch terminal pinned their lease at ingress.
                Ok(root_admission())
            }
            EmissionSource::Owner(_)
            | EmissionSource::Mirror { .. }
            | EmissionSource::Pending { .. }
            | EmissionSource::PendingMirror { .. } => self.lineage_admission(source),
        }
    }

    /// Admission of a row that names an owner: its captured lineage lease and status.
    fn lineage_admission(&mut self, source: EmissionSource) -> Result<SeatAdmission, SeatError> {
        let owner = match source {
            EmissionSource::Owner(owner)
            | EmissionSource::Mirror { owner, .. }
            | EmissionSource::Pending { owner, .. }
            | EmissionSource::PendingMirror { owner, .. } => owner,
            EmissionSource::Root | EmissionSource::InvalidExternal(_) => {
                unreachable!("lineage admission names an owner")
            }
        };
        let pending = matches!(
            source,
            EmissionSource::Pending { .. } | EmissionSource::PendingMirror { .. }
        );
        let (parent, owner_session) = self.lineage_parent(source, owner)?;
        let (chain, chain_len) = self.lineage_chain(source, parent);
        let (ancestors, len, session) =
            self.lineage_ancestors(owner, owner_session, &chain[..chain_len])?;
        let lease = CapturedAuthority::new(owner, &ancestors[..len], session)
            .map_err(|_| SeatError::InvalidAuthority)?;
        let status = self.lineage_status(source, owner);
        let ancestor_revoked = ancestors[..len].iter().copied().any(|id| {
            matches!(
                self.lookup(id),
                AuthorityStatus::Revoked | AuthorityStatus::Expired
            )
        });
        Ok((
            Some(lease),
            if pending {
                AdmissionWitness::Pending
            } else {
                AdmissionWitness::Admitted
            },
            if status == AuthorityStatus::Expired {
                EmissionProof::ExpiredLookup
            } else {
                EmissionProof::Proven
            },
            if status == AuthorityStatus::Revoked || ancestor_revoked {
                AuthorityBoundary::Revoked
            } else {
                AuthorityBoundary::Preserved
            },
        ))
    }

    /// The parent a lineage row hangs from and the session it captured; refuses
    /// a row whose parent is still pending unless it is a pending mirror.
    fn lineage_parent(
        &mut self,
        source: EmissionSource,
        owner: RequestId,
    ) -> Result<(Option<RequestId>, Option<RequestId>), SeatError> {
        let (parent, owner_session) = match source {
            EmissionSource::Owner(_) => {
                if let Some(entry) = self.entry(owner) {
                    (entry.parent, self.captured_session(owner))
                } else {
                    self.dropped += 1;
                    return Err(SeatError::ProtocolDefect);
                }
            }
            EmissionSource::Mirror { parent, .. } => (parent, None),
            EmissionSource::Pending { parent, kind, .. } => (
                parent,
                matches!(kind.policy().class(), RequestClass::Session(_)).then_some(owner),
            ),
            EmissionSource::PendingMirror { pending, kind, .. } => (
                Some(pending),
                matches!(kind.policy().class(), RequestClass::Session(_)).then_some(pending),
            ),
            EmissionSource::Root | EmissionSource::InvalidExternal(_) => unreachable!(),
        };
        if parent.is_some_and(|id| self.lookup(id) == AuthorityStatus::Pending)
            && !matches!(source, EmissionSource::PendingMirror { .. })
        {
            self.dropped += 1;
            return Err(SeatError::ProtocolDefect);
        }
        Ok((parent, owner_session))
    }

    /// The ancestor chain of a lineage row, led by its pending owner for a pending mirror.
    fn lineage_chain(
        &self,
        source: EmissionSource,
        parent: Option<RequestId>,
    ) -> ([Option<RequestId>; MAX_LINEAGE_DEPTH], usize) {
        if let EmissionSource::PendingMirror {
            pending, parent, ..
        } = source
        {
            let mut chain = [None; MAX_LINEAGE_DEPTH];
            chain[0] = Some(pending);
            let (ancestors, length) =
                parent.map_or(([None; MAX_LINEAGE_DEPTH], 0), |id| self.chain(id));
            for (to, from) in chain[1..].iter_mut().zip(ancestors[..length].iter()) {
                *to = *from;
            }
            (chain, (length + 1).min(MAX_LINEAGE_DEPTH))
        } else {
            parent.map_or(([None; MAX_LINEAGE_DEPTH], 0), |id| self.chain(id))
        }
    }

    /// The ancestors a lease captures (the owner's chain plus the session it
    /// belongs to) and the session itself. Refuses a lease with no room left.
    fn lineage_ancestors(
        &self,
        owner: RequestId,
        owner_session: Option<RequestId>,
        chain: &[Option<RequestId>],
    ) -> Result<([RequestId; MAX_LINEAGE_DEPTH], usize, Option<RequestId>), SeatError> {
        let mut ancestors = [owner; MAX_LINEAGE_DEPTH];
        for (slot, ancestor) in ancestors.iter_mut().zip(chain.iter().flatten()) {
            *slot = *ancestor;
        }
        let mut len = chain.len();
        let session = owner_session.or_else(|| self.chain_session(chain));
        if let Some(extra) =
            session.filter(|session| *session != owner && !ancestors[..len].contains(session))
        {
            if len == ancestors.len() {
                return Err(SeatError::InvalidAuthority);
            }
            ancestors[len] = extra;
            len += 1;
        }
        Ok((ancestors, len, session))
    }

    /// The owner's authority status: a mirror is judged by the mirror floor and revocations.
    fn lineage_status(&self, source: EmissionSource, owner: RequestId) -> AuthorityStatus {
        if matches!(
            source,
            EmissionSource::Mirror { .. } | EmissionSource::PendingMirror { .. }
        ) {
            if owner.get() < self.mirror_floor {
                AuthorityStatus::Expired
            } else if self.mirror_revoked.contains(&owner) {
                AuthorityStatus::Revoked
            } else {
                AuthorityStatus::Live
            }
        } else {
            self.lookup(owner)
        }
    }

    /// The first session an ancestor in `chain` captured, if any.
    fn chain_session(&self, chain: &[Option<RequestId>]) -> Option<RequestId> {
        chain
            .iter()
            .flatten()
            .copied()
            .find_map(|id| self.captured_session(id))
    }
}

/// The authority, witness, proof and boundary a pushed row is admitted with.
type SeatAdmission = (
    Option<CapturedAuthority>,
    AdmissionWitness,
    EmissionProof,
    AuthorityBoundary,
);

/// A root action admitted with no captured authority.
fn root_admission() -> SeatAdmission {
    (
        None,
        AdmissionWitness::Admitted,
        EmissionProof::Proven,
        AuthorityBoundary::Preserved,
    )
}
