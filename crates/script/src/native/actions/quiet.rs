//! Quiet-read, modal-wait and run-policy leases on the action context.

use super::*;

impl ActionContext<'_> {
    pub(in crate::native) fn owner(&self) -> Result<Arc<Owner>, ActionError> {
        let owner = self
            .ledger
            .as_ref()
            .and_then(|ledger| ledger.owner.as_ref())
            .ok_or(ActionError::Stale)?;
        if owner.run != self.run() || owner.id.get() != self.action_id {
            return Err(ActionError::Stale);
        }
        if !owner.live() {
            return Err(ActionError::Cancelled);
        }
        if !self.eligible {
            return Err(ActionError::Held);
        }
        Ok(Arc::clone(owner))
    }

    /// Begin the quiet read of a page this owner opens. `deadline` is the
    /// bound this owner enforces itself; renew it with
    /// [`Self::renew_quiet_read`] when the owner arms a new window.
    pub fn begin_quiet_read(
        &mut self,
        request_id: u64,
        deadline: WaitDeadline,
    ) -> Result<QuietReadLease, ActionError> {
        let owner = self.owner()?;
        let request_id = NonZeroU64::new(request_id).ok_or(ActionError::Stale)?;
        let wall_now = self.wall_now;
        let ledger = self.ledger.as_mut().expect("owner checked");
        let lease_id = ledger.next_id()?;
        if !owner.acquire_quiet(lease_id) {
            return Err(ActionError::Busy);
        }
        ledger.quiet_lease = Some(ledger::QuietRead {
            request: request_id,
            lease: lease_id,
            since: wall_now,
            hold_until: wall_now + ledger::QUIET_READ_WALL_BOUND,
        });
        ledger.quiet_deadline = Some((lease_id, deadline));
        Ok(QuietReadLease { owner, lease_id })
    }

    /// The owner armed a new window for its quiet read, as it sends its click
    /// or its close, or captures the page. The lease's wall bound runs from
    /// this poll, so the verb that the window follows never goes out against a
    /// hold that ends in the same frame. The paint-hide cap does not move.
    pub fn renew_quiet_read(&mut self, lease: &QuietReadLease, deadline: WaitDeadline) {
        let wall_now = self.wall_now;
        if let Some(ledger) = self.ledger.as_mut() {
            if let Some(quiet) = ledger
                .quiet_lease
                .as_mut()
                .filter(|quiet| quiet.lease == lease.lease_id)
            {
                quiet.hold_until = wall_now + ledger::QUIET_READ_WALL_BOUND;
                ledger.quiet_deadline = Some((lease.lease_id, deadline));
            }
        }
    }

    pub fn end_quiet_read(&mut self, lease: QuietReadLease) {
        drop(lease);
    }

    /// Begin one wait for the page this owner's own interaction opens. A newer
    /// lease of the same owner replaces the older one. Lease numbers come from
    /// their own sequence, so request ids are unchanged. `deadline` is the
    /// bound this owner enforces itself; renew it with
    /// [`Self::renew_modal_wait`] when the owner's bound moves.
    pub fn begin_modal_wait(
        &mut self,
        deadline: WaitDeadline,
    ) -> Result<ModalWaitLease, ActionError> {
        let owner = self.owner()?;
        let ledger = self.ledger.as_mut().expect("owner checked");
        ledger.modal_wait_seq = ledger.modal_wait_seq.wrapping_add(1);
        let lease_id = NonZeroU64::new(ledger.modal_wait_seq).ok_or(ActionError::Cancelled)?;
        ledger.modal_wait_deadline = Some((lease_id, deadline));
        if !owner.set_modal_wait(lease_id) {
            return Err(ActionError::Cancelled);
        }
        Ok(ModalWaitLease { owner, lease_id })
    }
    /// Hold an auto-run policy overlay until this guard is dropped or its finite
    /// [`WaitDeadline::Tick`] or [`WaitDeadline::Active`] expires. Session/run
    /// revocation also releases it; [`WaitDeadline::AwaitingDispatch`] is refused.
    ///
    /// The guard may span multiple foreground native machines. Its explicit
    /// fields override the compatibility policy; unspecified fields retain the
    /// latest compatibility values. Release restores that latest policy, or
    /// host defaults. A later native lease replaces this one.
    ///
    /// This uses the existing host-policy route, not gameplay sending: it
    /// consumes no send-rate allowance, interaction event, or request id.
    pub fn hold_run_policy(
        &mut self,
        policy: api::run_policy::RunPolicyOverride,
        deadline: WaitDeadline,
    ) -> Result<RunPolicyLease, ActionError> {
        if !self.eligible {
            return Err(ActionError::Held);
        }
        if matches!(deadline, WaitDeadline::AwaitingDispatch) {
            return Err(ActionError::Unavailable(Arc::from(
                "a run-policy lease requires a finite deadline",
            )));
        }
        let evidence = self.evidence;
        self.run_policy.get_or_insert_with(Default::default).hold(
            evidence.run,
            evidence.tick,
            policy,
            deadline,
        )
    }
    /// The owner's bound for its live modal wait moved.
    pub fn renew_modal_wait(&mut self, lease: &ModalWaitLease, deadline: WaitDeadline) {
        if let Some(ledger) = self.ledger.as_mut() {
            if ledger
                .modal_wait_deadline
                .is_some_and(|(id, _)| id == lease.lease_id)
            {
                ledger.modal_wait_deadline = Some((lease.lease_id, deadline));
            }
        }
    }

}
