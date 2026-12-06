//! Start admission on the seat, including the foreground start path.

use super::*;

/// Flags a seat start carries beyond its stamp and kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartFlags {
    /// The owner aborted the start before it was acknowledged.
    pub cancelled: bool,
    /// An API foreground is busy and this start is its Session root.
    pub api_foreground: bool,
}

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
        self.start_with_api_foreground(
            stamp,
            kind,
            StartFlags {
                cancelled,
                api_foreground: false,
            },
        )
    }

    /// The public CastNpc operation returns false while an API foreground is
    /// busy. Let that one Session root reach its no-dispatch completion path;
    /// other competing Session roots keep the seat's Busy refusal.
    pub fn start_with_api_foreground(
        &mut self,
        stamp: RequestStamp,
        kind: NativeKind,
        flags: StartFlags,
    ) -> Result<Admission, SeatError> {
        let StartFlags {
            cancelled,
            api_foreground,
        } = flags;
        let id = stamp.id();
        if let Some(admission) = self.start_gate(&stamp, cancelled)? {
            return Ok(admission);
        }
        let (parent, depth, victim) = match self.start_placement(&stamp, kind, api_foreground) {
            Ok(placed) => placed,
            Err(reason) => return self.refuse(id, reason),
        };
        let (removed, count) = self.removed_set(victim);
        let removed = &removed[..count];
        if self.live.len() - removed.len() + 1 > MAX_LIVE
            || self.projected_leaves(removed, parent) > MAX_LIVE_LEAVES
        {
            return self.refuse(id, Refusal::Busy);
        }
        if kind == NativeKind::Walk && !self.can_reserve_walk(id) {
            return Ok(Admission::Deferred);
        }
        self.admit_started(id, kind, parent, depth, victim)
    }

    /// The refusals and answers that come before a start is placed: a held or
    /// stale start, a duplicate, a full seat and a cancelled parent.
    fn start_gate(
        &mut self,
        stamp: &RequestStamp,
        cancelled: bool,
    ) -> Result<Option<Admission>, SeatError> {
        if self.held {
            return Ok(Some(Admission::Deferred));
        }
        if self.stopped || stamp.run() != self.run {
            return Ok(Some(Admission::Stale));
        }
        let id = stamp.id();
        if self.live.iter().any(|entry| entry.id == id)
            || self.results.iter().any(|result| result.id == id)
        {
            return Ok(Some(Admission::Duplicate));
        }
        if self.live.len() + self.results.len() == MAX_RESULTS {
            return Ok(Some(Admission::Deferred));
        }
        if cancelled {
            self.publish(
                id,
                SeatTerminal::Aborted(AbortReason::ParentAborted),
                None,
                true,
            )?;
            return Ok(Some(Admission::Cancelled));
        }
        Ok(None)
    }

    /// The live parent a start hangs from; `None` when the parent already
    /// completed, or the refusal a parent in any other state draws.
    fn live_parent(&self, id: RequestId) -> Result<Option<RequestId>, Refusal> {
        match self.lookup(id) {
            AuthorityStatus::Live if self.entry(id).is_some() => Ok(Some(id)),
            AuthorityStatus::Completed => Ok(None),
            AuthorityStatus::Expired => Err(Refusal::HistoryExpired),
            AuthorityStatus::Live | AuthorityStatus::Pending | AuthorityStatus::Revoked => {
                Err(Refusal::ParentNotLive)
            }
        }
    }

    /// The parent a start hangs from and the depth and capability root it
    /// takes; the refusal a start draws when its parent or placement refuses it.
    fn start_placement(
        &self,
        stamp: &RequestStamp,
        kind: NativeKind,
        api_foreground: bool,
    ) -> Result<(Option<RequestId>, u8, Option<RequestId>), Refusal> {
        let parent = match stamp.parent() {
            Some(parent_id) => self.live_parent(parent_id)?,
            None => None,
        };
        let (depth, victim) = match parent {
            Some(parent_id) => self.child_placement(kind, parent_id)?,
            None => self.root_placement(kind, api_foreground)?,
        };
        Ok((parent, depth, victim))
    }

    /// The depth and capability root a child start under `parent_id` takes,
    /// or the refusal that keeps it out.
    fn child_placement(
        &self,
        kind: NativeKind,
        parent_id: RequestId,
    ) -> Result<(u8, Option<RequestId>), Refusal> {
        if matches!(kind.policy().class(), RequestClass::Session(_)) {
            return Err(Refusal::Busy);
        }
        let parent_entry = self.entry(parent_id).expect("checked live parent");
        if parent_entry.depth as usize >= MAX_LINEAGE_DEPTH {
            return Err(Refusal::LineageDepth);
        }
        let (chain, _) = self.chain(parent_id);
        if self.ancestor_in_group(chain, kind) {
            return Err(Refusal::Busy);
        }
        let mut victim = self
            .live
            .iter()
            .find(|entry| {
                entry.parent == Some(parent_id)
                    && matches!(entry.kind.policy().class(), RequestClass::Capability)
                    && same_group(kind, entry.kind)
            })
            .map(|entry| entry.id);
        if victim.is_none()
            && self.live.iter().any(|entry| {
                entry.parent == Some(parent_id) && entry.origin == ChildOrigin::Started
            })
        {
            return Err(Refusal::ParentBusy);
        }
        if victim.is_none() {
            victim = self.live.iter().find_map(|entry| {
                (matches!(entry.kind.policy().class(), RequestClass::Capability)
                    && same_group(kind, entry.kind)
                    && !self.has_descendant(entry.id, parent_id))
                .then_some(entry.id)
            });
        }
        Ok((parent_entry.depth + 1, victim))
    }

    /// Whether an ancestor in `chain` runs the same native group as `kind`.
    fn ancestor_in_group(
        &self,
        chain: [Option<RequestId>; MAX_LINEAGE_DEPTH],
        kind: NativeKind,
    ) -> bool {
        chain
            .into_iter()
            .flatten()
            .any(|ancestor| self.in_group(ancestor, kind))
    }

    /// Whether the live row `id` runs the same native group as `kind`.
    fn in_group(&self, id: RequestId, kind: NativeKind) -> bool {
        self.entry(id)
            .is_some_and(|entry| same_group(kind, entry.kind))
    }

    /// Whether the live row `id` has a parent.
    fn is_child_row(&self, id: RequestId) -> bool {
        self.entry(id).and_then(|entry| entry.parent).is_some()
    }

    /// The depth and capability root a root start takes, or the refusal that
    /// keeps it out.
    fn root_placement(
        &self,
        kind: NativeKind,
        api_foreground: bool,
    ) -> Result<(u8, Option<RequestId>), Refusal> {
        // Admission is ordered: a Session may start beside existing
        // capability roots. Other Session roots block a new root,
        // including a Capability under Hunt's non-filtering foreground.
        // A busy CastNpc root alone reaches its no-dispatch false result.
        let class = kind.policy().class();
        let busy_cast_npc =
            kind == NativeKind::CastNpc && api_foreground && self.foreground().is_some();
        if self.session().is_some() && !busy_cast_npc {
            return Err(Refusal::Busy);
        }
        let victim = if matches!(class, RequestClass::Capability) {
            self.live.iter().find_map(|entry| {
                (matches!(entry.kind.policy().class(), RequestClass::Capability)
                    && same_group(kind, entry.kind))
                .then_some(entry.id)
            })
        } else {
            None
        };
        if self.roots() == MAX_ROOTS && victim.is_none_or(|target| self.is_child_row(target)) {
            return Err(Refusal::Busy);
        }
        Ok((1, victim))
    }

    /// The victim's subtree, leaves first with the victim last, and its length.
    fn removed_set(&self, victim: Option<RequestId>) -> ([Option<RequestId>; MAX_LIVE], usize) {
        let mut removed = [None; MAX_LIVE];
        let mut count = 0;
        if let Some(victim) = victim {
            self.subtree_leaf_first(victim, &mut removed, &mut count);
            removed[count] = Some(victim);
            count += 1;
        }
        (removed, count)
    }

    /// Revoke the superseded capability, reserve a walk slot and record the
    /// started row as live.
    fn admit_started(
        &mut self,
        id: RequestId,
        kind: NativeKind,
        parent: Option<RequestId>,
        depth: u8,
        victim: Option<RequestId>,
    ) -> Result<Admission, SeatError> {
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

/// Whether `kind` and `other` belong to the same native group.
fn same_group(kind: NativeKind, other: NativeKind) -> bool {
    group(kind).is_some_and(|g| group(other) == Some(g))
}
