//! The native ledger root: foreground owner, outbox and admission state.

use super::*;

/// Allocated only on first native admission. There is one foreground owner,
/// one outstanding walk and a bounded outbox, not a second navigation runtime.
pub struct Ledger {
    pub(crate) owner: Option<Arc<Owner>>,
    pub(super) next_id: u64,
    pub(crate) outbox: Vec<HostAction>,
    pub(crate) walk: Option<WalkReceipt>,
    pub(crate) walk_prereq_allow: Option<(NonZeroU64, crate::native::PrereqAllow)>,
    /// The latest progress of the route follower for the live walk request
    /// ([`WalkProgress`]).
    pub(crate) walk_progress: Option<WalkProgress>,
    pub(crate) walk_events: Vec<WalkEvent>,
    pub(crate) interaction: Option<InteractionReceipt>,
    pub(crate) interaction_request: Option<NonZeroU64>,
    pub(crate) pick: Option<PickReceipt>,
    pub(crate) pick_request: Option<PendingPick>,
    // Keep the 72-byte terminal envelope lazy instead of widening every native ledger.
    pub(crate) server_ordered: Option<Box<crate::native::ServerOrderedCompletion>>,
    pub(crate) server_ordered_request: Option<NonZeroU64>,
    pub(crate) assess_owner: Option<Arc<Owner>>,
    pub(crate) assess_receipt: Option<AssessReceipt>,
    pub(crate) assess_request: Option<NonZeroU64>,
    pub(crate) batch_receipts: [Option<InteractionReceipt>; 5],
    pub(super) next_batch_receipt: usize,
    pub(crate) quiet_lease: Option<QuietRead>,
    /// The quiet read's lease and the window its owner enforces.
    pub(crate) quiet_deadline: Option<(NonZeroU64, crate::native::WaitDeadline)>,
    /// Last modal-wait lease number. A separate sequence, so a lease does not
    /// shift the request ids that receipts and traces carry.
    pub(crate) modal_wait_seq: u64,
    /// The latest modal-wait lease and the bound its owner enforces.
    pub(crate) modal_wait_deadline: Option<(NonZeroU64, crate::native::WaitDeadline)>,
    /// The latest open bank session a native machine of this account touched.
    /// It outlives one machine, so a later verb in the same session skips the
    /// Item press and a later reader can tell whose open it was.
    pub(crate) bank_session: Option<BankSessionMark>,
    /// The approach watch and typed approach end of the single interaction.
    /// Boxed: most runs never arm one.
    pub(crate) approach: Option<Box<ApproachState>>,
}

/// What a native machine knows about one open bank session: the login run and
/// the snapshot session generation it names, and two separate facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BankSessionMark {
    pub(crate) run: RunKey,
    pub(crate) generation: u64,
    /// The session withdraws as items: a native machine opened it (the server
    /// resets `%bankcert` on open) or pressed Item in it.
    pub(crate) item_mode: bool,
    /// A native bank machine of this account sent its own open request, and
    /// this is the session that appeared after it. A session that a player
    /// opened, or that a machine only found already open, never has this.
    pub(crate) opened_by_machine: bool,
}

impl Default for Ledger {
    fn default() -> Self {
        Self {
            owner: None,
            next_id: 1,
            outbox: Vec::with_capacity(6),
            walk: None,
            walk_prereq_allow: None,
            walk_progress: None,
            walk_events: Vec::new(),
            interaction: None,
            interaction_request: None,
            pick: None,
            pick_request: None,
            server_ordered: None,
            server_ordered_request: None,
            assess_owner: None,
            assess_receipt: None,
            assess_request: None,
            batch_receipts: std::array::from_fn(|_| None),
            next_batch_receipt: 0,
            quiet_lease: None,
            quiet_deadline: None,
            modal_wait_seq: 0,
            modal_wait_deadline: None,
            bank_session: None,
            approach: None,
        }
    }
}

impl Ledger {
    /// Record the follower's progress for this live walk request.
    pub(crate) fn post_walk_progress(
        &mut self,
        authority: &HostAuthority,
        baseline: u64,
        clock: u32,
    ) -> bool {
        if !authority.walk
            || !authority.live()
            || !self.owner.as_ref().is_some_and(|owner| {
                owner.run == authority.run() && owner.id == authority.action_id() && owner.live()
            })
        {
            return false;
        }
        let seq = self
            .walk_progress
            .map_or(0, |last| last.seq.wrapping_add(1) % u32::MAX);
        self.walk_progress = Some(WalkProgress {
            request: authority.request_id(),
            baseline,
            seq,
            clock,
        });
        true
    }

    /// Freeze consent on this live walk request, not its later terminal frame.
    pub(crate) fn capture_walk_prereq_allow(
        &mut self,
        authority: &HostAuthority,
        allow: crate::native::PrereqAllow,
    ) -> bool {
        if !authority.walk
            || !authority.live()
            || !self.owner.as_ref().is_some_and(|owner| {
                owner.run == authority.run() && owner.id == authority.action_id() && owner.live()
            })
        {
            return false;
        }
        if let Some((request, captured)) = self.walk_prereq_allow {
            if request == authority.request_id() {
                return captured == allow;
            }
        }
        self.walk_prereq_allow = Some((authority.request_id(), allow));
        true
    }

    /// Test-only borrow of the real queued host actions.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn test_outbox(&self) -> &[HostAction] {
        &self.outbox
    }

    /// Test-only mutable access for existing receipt-driving fixtures.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn test_outbox_mut(&mut self) -> &mut Vec<HostAction> {
        &mut self.outbox
    }

    /// Test-only observation of the real foreground owner's live state.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn test_owner_live(&self) -> bool {
        self.owner.as_ref().is_some_and(|owner| owner.live())
    }

    pub fn next_id(&mut self) -> Result<NonZeroU64, ActionError> {
        let id = NonZeroU64::new(self.next_id).ok_or(ActionError::Cancelled)?;
        self.next_id = self.next_id.checked_add(1).unwrap_or(0);
        Ok(id)
    }
    /// Check that `count` consecutive nonzero ids can be consumed without
    /// changing the cursor. Batches use this before reserving owner slots.
    pub fn id_range(&self, count: usize) -> Result<NonZeroU64, ActionError> {
        let first = NonZeroU64::new(self.next_id).ok_or(ActionError::Cancelled)?;
        let last_offset = u64::try_from(count.checked_sub(1).ok_or(ActionError::Cancelled)?)
            .map_err(|_| ActionError::Cancelled)?;
        first
            .get()
            .checked_add(last_offset)
            .ok_or(ActionError::Cancelled)?;
        Ok(first)
    }

    /// Commit a previously checked consecutive id range.
    pub fn commit_id_range(&mut self, first: NonZeroU64, count: usize) {
        debug_assert_eq!(self.next_id, first.get());
        self.next_id = first.get().checked_add(count as u64).unwrap_or(0);
    }

    /// The live quiet read. The lease ends at its wall bound: the begin's, or
    /// the last window the owner armed.
    ///
    /// An expired hold makes its queued interaction stale (finding N1 of
    /// `HOLD-MODEL-AB`). The owner renews the bound from its poll, but the
    /// host reads the wall time later in the same frame, and a stall of the
    /// process (a suspended or sleeping machine) can put the whole bound
    /// between the two. The click that the poll queued is then still live in
    /// the interaction authority, which this lease does not own. The sample
    /// that releases the lease by expiry therefore also cancels the click or
    /// close that the owner queued and the host has not yet dispatched: it
    /// never goes out without a hold. A dispatched one is unchanged, and so is
    /// its receipt. The owner learns of it at its next poll, where the lease
    /// is no longer live ([`QuietReadLease::live`]): it fails its read, and
    /// its own retry and timeout apply.
    pub fn quiet_read(&mut self, now: Instant) -> Option<QuietReadOwner> {
        let quiet = self.quiet_lease?;
        let owner = Arc::clone(self.owner.as_ref()?);
        // Independent of the active action clock: a paused or stranded
        // reader must not keep hiding a modal indefinitely.
        if now >= quiet.hold_until && owner.quiet(quiet.lease) {
            owner.release_quiet(quiet.lease);
            self.cancel_undispatched_interaction(&owner);
        }
        if !owner.quiet(quiet.lease) {
            self.quiet_lease = None;
            self.quiet_deadline = None;
            return None;
        }
        Some(QuietReadOwner {
            run: owner.run,
            action_id: owner.id,
            request_id: quiet.request,
        })
    }

    /// Cancel the owner's interaction that is queued and not yet dispatched:
    /// the host's fence ([`HostAction::live`], [`HostAuthority::live`]) then
    /// drops it, wherever it waits. A dispatched interaction has its receipt
    /// (`complete_interaction`) and is not touched.
    pub(super) fn cancel_undispatched_interaction(&mut self, owner: &Owner) {
        let Some(request) = self.interaction_request else {
            return;
        };
        if self.interaction.is_none() && owner.interaction_live(request) {
            owner.cancel_interaction(request);
            self.outbox.retain(|action| action.request_id != request);
        }
    }

    /// Whether the live quiet read still hides the journal page: the lease is
    /// live and its paint-hide cap, [`QUIET_READ_WALL_BOUND`] from the begin,
    /// has not passed. A later window of the owner does not move the cap.
    pub fn quiet_paint_hidden(&mut self, now: Instant) -> bool {
        self.quiet_read(now).is_some()
            && self.quiet_lease.is_some_and(|quiet| {
                now.saturating_duration_since(quiet.since) < QUIET_READ_WALL_BOUND
            })
    }

    /// The live quiet read and the observed tick by which its owner ends it:
    /// the window the owner armed last, or else the lease's own wall bound,
    /// which [`Self::quiet_read`] enforces itself. `active_now` is the
    /// owner's active clock at `now` ([`Runtime::quiet_read_wait`]).
    pub(crate) fn quiet_read_wait(
        &mut self,
        now: Instant,
        active_now: Duration,
        tick: u64,
    ) -> Option<(QuietReadOwner, u64)> {
        let quiet = self.quiet_read(now)?;
        let lease = self.quiet_lease?;
        let deadline_tick = match self.quiet_deadline.as_mut() {
            Some((id, deadline)) if *id == lease.lease => deadline.owner_tick(active_now, tick),
            _ => crate::native::WaitDeadline::self_ending_tick(lease.hold_until, now, tick),
        };
        Some((quiet, deadline_tick))
    }

    /// The live foreground owner's modal-wait lease id: it waits for the page
    /// its own interaction opens. Revocation clears it.
    pub fn modal_wait(&self) -> Option<NonZeroU64> {
        self.owner.as_ref()?.modal_wait()
    }

    /// The live modal wait and the observed tick by which its owner ends it.
    /// Every lease is taken with its deadline
    /// (`ActionContext::begin_modal_wait`). `active_now` is the owner's
    /// active clock at the sample ([`Runtime::modal_wait_tick`]).
    pub(crate) fn modal_wait_tick(
        &mut self,
        active_now: Duration,
        tick: u64,
    ) -> Option<(NonZeroU64, u64)> {
        let lease = self.modal_wait()?;
        let deadline_tick = match self.modal_wait_deadline.as_mut() {
            Some((id, deadline)) if *id == lease => deadline.owner_tick(active_now, tick),
            // Unreachable: a lease without its deadline ends at the host's margin.
            _ => 0,
        };
        Some((lease, deadline_tick))
    }

}
