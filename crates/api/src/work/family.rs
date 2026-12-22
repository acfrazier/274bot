use super::*;

/// One cooperative job. The context is borrowed for this invocation only.
/// `Send + 'static` excludes borrows, mutex guards, script-engine handles and
/// `!Send` [`crate::selected::FamilyPreparation`]. [`Self::retained`]
/// remains for byte and receipt accounting.
pub trait CooperativeJob: Send + 'static {
    /// Family result.
    type Output: Send + 'static;
    /// Family error.
    type Error: Send + 'static + fmt::Debug + std::error::Error;
    /// Progress phases this job reports; submission requires the family's
    /// [`WorkFamilySpec::Phase`].
    type Phase: WorkPhase;

    /// Original thread settings for a request-thread family.
    ///
    /// The service refuses a request-thread submission without these
    /// settings. Background jobs do not need request-thread settings.
    fn request_thread(&self) -> Option<RequestThread<'_>> {
        None
    }

    /// Perform at most one declared interruptible unit before the next
    /// checkpoint. Check cancellation and the budget at entry, at each
    /// phase boundary, before every externally observable publish, and
    /// again before returning a success result.
    fn step(
        &mut self,
        ctx: &mut StepContext<'_, Self::Phase>,
    ) -> StepOutcome<Self::Output, Self::Error>;

    /// What still lives on the job after Yielded. Forbidden items fail
    /// the job.
    fn retained(&self) -> RetainedState;
}

/// Caller-facing WorkAdmission operations. Submission transfers job custody: an
/// accepted job lives in the service until its terminal is consumed, and a
/// refused submission hands the job back. Tickets, terminals and progress are
/// typed by the family spec the job was submitted under. Worker-side operations
/// are [`WorkerCustody`], never here: a ticket holder cannot free credit, settle
/// an outage or forge progress.
///
/// Methods are generic over the family, so the trait is not dyn-compatible:
/// callers are generic over `S: WorkAdmission` or hold the composition's
/// concrete service.
pub trait WorkAdmission {
    /// Never waits for capacity or executes a job on the caller. The family,
    /// charge and revision come from `F` and `input`, not from the caller;
    /// the job's result, error and progress-phase types must be `F`'s.
    /// Acceptance takes custody of `job`; a refusal returns it.
    fn try_submit<F, J>(
        &mut self,
        identity: WorkIdentity,
        input: &F::Input,
        job: J,
        conditions: &ProcessConditions,
    ) -> Result<WorkTicket<F>, Refused<J>>
    where
        F: WorkFamilySpec,
        J: CooperativeJob<Output = F::Output, Error = F::Error, Phase = F::Phase>;

    /// Idempotent identity-scoped cancellation. `Requested` means the revocation
    /// was recorded in custody, published to the job's live [`CancellationSource`],
    /// and the worker woken ([`WorkerWake`]), in that order. A repeated request
    /// records and wakes nothing and stays `Requested`; `AlreadyTerminal` and
    /// `StaleIdentity` record and wake nothing. `Requested` is not proof that the
    /// worker returned or released resources. A ticket of another spec type is
    /// stale even for the same family.
    fn cancel<F: WorkFamilySpec>(
        &mut self,
        ticket: WorkTicket<F>,
        reason: Cancellation,
    ) -> CancelOutcome;

    /// Request cancellation (with [`Self::cancel`]'s recording and wake
    /// obligations) and mark the ticket abandoned: its result is discarded
    /// when the worker actually returns, and credit is retained until
    /// then.
    fn abandon<F: WorkFamilySpec>(
        &mut self,
        ticket: WorkTicket<F>,
        reason: Cancellation,
    ) -> CancelOutcome;

    /// Poll: borrow the retained terminal without consuming it. `Ok(None)`
    /// while pending.
    fn borrow_terminal<F: WorkFamilySpec>(
        &self,
        ticket: &WorkTicket<F>,
    ) -> Result<Option<&JobSettlement<F>>, LedgerError>;

    /// Consume the terminal once, transferring the family result and
    /// acknowledging custody.
    fn consume<F: WorkFamilySpec>(
        &mut self,
        ticket: &WorkTicket<F>,
    ) -> Result<JobSettlement<F>, LedgerError>;

    /// The latest progress snapshot of the job, if any.
    fn progress<F: WorkFamilySpec>(&self, ticket: &WorkTicket<F>) -> Option<&WorkProgress>;

    /// Read access to the capacity, progress and terminal publications.
    fn publications(&self) -> &WorkPublications;
}

/// Worker-side custody obligations; callers never hold this capability. Credit is
/// freed only by an actual worker return. An outage settles an accepted job as a
/// `WorkAdmissionUnavailable` terminal.
pub trait WorkerCustody {
    /// The worker actually returned for `job`. An abandoned job with no
    /// terminal settles `Cancelled` here; its credit is released only now.
    fn worker_returned(&mut self, job: WorkIdentity) -> Result<(), LedgerError>;

    /// Settle an accepted job the outage made impossible. If an intent's
    /// cancellation already selected the terminal, that cancellation is
    /// published instead and this returns [`LedgerError::AlreadyTerminal`].
    fn fail_unavailable(
        &mut self,
        job: WorkIdentity,
        condition: ConditionId,
    ) -> Result<(), LedgerError>;
}

/// Neutral wake the service gives its own worker after recording a revocation,
/// so a parked worker runs the job's bounded cancellation path without waiting
/// for its next slice. Not a consumer [`crate::identity::Notifier`]: no
/// publication precedes it and its recipient is the worker. Wakes may coalesce;
/// the woken worker re-reads each job's [`CancellationSource`].
pub trait WorkerWake: Send + Sync {
    /// Wake the worker. Called after the revocation is registered in custody
    /// and published to the job's source, never before.
    fn wake(&self);
}
