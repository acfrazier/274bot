//! Job submission and the public WorkAdmission and wake surface.

use super::progress::erase_service_terminal;
use super::worker::{maybe_release, request_cancel, request_thread};
use super::*;
use api::identity::{Cancellation, WorkIdentity};
use api::process_condition::{AdmissionRefusal, ProcessCapability, ProcessConditions};
use api::work::InputRevision;
use api::work::WorkByteAdmission;
use api::work::{
    CancelOutcome, CooperativeJob, JobSettlement, JobState, LedgerError, SharedCancellation,
    SubmissionRefusal, WorkAdmission, WorkExecution, WorkFamily, WorkFamilySpec, WorkProgress,
    WorkPublications, WorkTicket, WorkerWake,
};
use parking_lot::Mutex;
use std::any::TypeId;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
impl WorkService {
    /// Admit a declared family unit without changing the F0 WorkAdmission API
    /// or the ordinary quantum of unrelated jobs.
    pub(crate) fn try_submit_qualified<F, J>(
        &mut self,
        identity: WorkIdentity,
        input: &F::Input,
        job: J,
        conditions: &ProcessConditions,
        unit: QualifiedUnit,
    ) -> Result<WorkTicket<F>, api::work::Refused<J>>
    where
        F: WorkFamilySpec,
        J: CooperativeJob<Output = F::Output, Error = F::Error, Phase = F::Phase>,
    {
        self.try_submit_inner(identity, input, job, conditions, Some(unit))
    }

    pub(super) fn try_submit_inner<F, J>(
        &mut self,
        identity: WorkIdentity,
        input: &F::Input,
        job: J,
        conditions: &ProcessConditions,
        qualified_unit: Option<QualifiedUnit>,
    ) -> Result<WorkTicket<F>, api::work::Refused<J>>
    where
        F: WorkFamilySpec,
        J: CooperativeJob<Output = F::Output, Error = F::Error, Phase = F::Phase>,
    {
        self.try_submit_with_spawn(
            identity,
            input,
            job,
            conditions,
            qualified_unit,
            spawn_request_thread,
        )
    }

    pub(super) fn try_submit_with_spawn<F, J>(
        &mut self,
        identity: WorkIdentity,
        input: &F::Input,
        job: J,
        conditions: &ProcessConditions,
        qualified_unit: Option<QualifiedUnit>,
        spawn: impl FnOnce(
            thread::Builder,
            Arc<WorkerShared>,
            Arc<JobEntry>,
        ) -> std::io::Result<JoinHandle<()>>,
    ) -> Result<WorkTicket<F>, api::work::Refused<J>>
    where
        F: WorkFamilySpec,
        J: CooperativeJob<Output = F::Output, Error = F::Error, Phase = F::Phase>,
    {
        if !qualified_unit_allowed::<F>(qualified_unit) {
            return Err(api::work::Refused::new(
                SubmissionRefusal::InvalidArgument,
                job,
            ));
        }
        self.prepare_submission();
        let background = F::FAMILY.policy().execution() == WorkExecution::BackgroundWorker;
        if let Some(refusal) = self.admission_refusal(identity, conditions, background) {
            return Err(api::work::Refused::new(refusal, job));
        }
        let (builder, job) = thread_builder(F::FAMILY.policy().execution(), job)?;
        self.admit_entry::<F, J>(identity, input, qualified_unit, builder, spawn, job)?;
        self.shared.wake_worker();
        Ok(WorkTicket::new(identity, F::revision(input)))
    }

    /// Reserve a queue slot, build the entry and install its job, then register
    /// the job and publish capacity while the queue lock is held. The held
    /// queue lock keeps the entry out of the queue until registration is
    /// complete. The original J stays with this caller if reservation or spawn
    /// fails.
    fn admit_entry<F, J>(
        &mut self,
        identity: WorkIdentity,
        input: &F::Input,
        qualified_unit: Option<QualifiedUnit>,
        builder: Option<thread::Builder>,
        spawn: impl FnOnce(
            thread::Builder,
            Arc<WorkerShared>,
            Arc<JobEntry>,
        ) -> std::io::Result<JoinHandle<()>>,
        job: J,
    ) -> Result<(), api::work::Refused<J>>
    where
        F: WorkFamilySpec,
        J: CooperativeJob<Output = F::Output, Error = F::Error, Phase = F::Phase>,
    {
        let policy = F::FAMILY.policy();
        let background = policy.execution() == WorkExecution::BackgroundWorker;
        let charge = F::charge(input);
        let revision = F::revision(input);
        let shared = Arc::clone(&self.shared);
        let mut queue = shared.queue.lock();
        if let Err(refusal) =
            self.reserve_queue_slot(identity, background, &queue, charge, policy.bytes())
        {
            return Err(api::work::Refused::new(refusal, job));
        }
        let entry = Arc::new(new_job_entry::<F>(
            identity,
            revision,
            charge,
            qualified_unit,
        ));
        let start = self.install_job::<F, J>(identity, charge, builder, spawn, &entry, job)?;
        self.register_job(identity, &entry);
        if background {
            queue.jobs.push_back(Arc::clone(&entry));
        }
        self.publish_capacity();
        drop(queue);
        drop(start);
        Ok(())
    }

    /// Lock the new job's entry and start its request thread when it has one.
    /// The held lock keeps that thread from taking the job until registration
    /// is complete. The original J stays with this caller if spawn fails.
    fn install_job<'e, F, J>(
        &mut self,
        identity: WorkIdentity,
        charge: WorkCharge,
        builder: Option<thread::Builder>,
        spawn: impl FnOnce(
            thread::Builder,
            Arc<WorkerShared>,
            Arc<JobEntry>,
        ) -> std::io::Result<JoinHandle<()>>,
        entry: &'e Arc<JobEntry>,
        job: J,
    ) -> Result<parking_lot::MutexGuard<'e, Option<Box<dyn ErasedJob>>>, api::work::Refused<J>>
    where
        F: WorkFamilySpec,
        J: CooperativeJob<Output = F::Output, Error = F::Error, Phase = F::Phase>,
    {
        let mut start = entry.job.lock();
        if let Some(builder) = builder {
            if let Err(refusal) =
                self.start_request_thread::<F>(builder, spawn, entry, identity, charge)
            {
                return Err(api::work::Refused::new(refusal, job));
            }
        }
        *start = Some(Box::new(TypedJob::<F, J> {
            job,
            family: std::marker::PhantomData,
        }));
        Ok(start)
    }

    /// Observe worker health and release finished jobs before a submission is judged.
    fn prepare_submission(&mut self) {
        self.observe_health();
        self.cleanup_released();
    }

    /// Record an admitted job in the job table, the last-admitted id and the
    /// worker's registry.
    fn register_job(&mut self, identity: WorkIdentity, entry: &Arc<JobEntry>) {
        self.jobs.insert(identity.job(), Arc::clone(entry));
        self.last_job = Some(identity.job());
        self.shared
            .registry
            .lock()
            .insert(identity.job(), Arc::downgrade(entry));
    }

    /// The refusal a submission meets before any queue state is read: the
    /// incarnations, the background worker's availability, the process
    /// conditions, and the admission order of the job id.
    fn admission_refusal(
        &self,
        identity: WorkIdentity,
        conditions: &ProcessConditions,
        background: bool,
    ) -> Option<SubmissionRefusal> {
        let refusal = if identity.incarnation() != self.incarnation
            || conditions.incarnation() != self.incarnation
        {
            Some(SubmissionRefusal::InvalidAuthority)
        } else if background {
            self.refusal_for_unavailable(identity)
        } else {
            None
        };
        if let Some(refusal) = refusal {
            Some(refusal)
        } else if let Err(AdmissionRefusal::Unavailable(refusal)) = conditions.admit(
            ProcessCapability::BackgroundWork,
            Some(identity.job()),
            identity.scope(),
        ) {
            Some(SubmissionRefusal::Unavailable(refusal))
        } else if self.stopping {
            Some(SubmissionRefusal::Stopping)
        } else if identity.job().namespace() != api::identity::RequestNamespace::Host
            || self.jobs.contains_key(&identity.job())
            || self.last_job.is_some_and(|last| identity.job() <= last)
        {
            Some(SubmissionRefusal::InvalidArgument)
        } else {
            None
        }
    }

    /// The queue-level admission: the background refusal and the stop, then the
    /// byte and slot reservation of the job.
    fn reserve_queue_slot(
        &self,
        identity: WorkIdentity,
        background: bool,
        queue: &WorkerQueue,
        charge: WorkCharge,
        bytes: WorkByteAdmission,
    ) -> Result<(), SubmissionRefusal> {
        if background {
            if let Some(unavailable) = self.refusal_for_unavailable(identity) {
                return Err(unavailable);
            }
        }
        if self.stopping || (background && queue.stopping) {
            return Err(SubmissionRefusal::Stopping);
        }
        self.shared
            .capacity
            .lock()
            .reserve(self.bounds, charge, bytes)
    }

    /// Spawn the request thread of a job, or release its reservation and
    /// refuse the start when the thread cannot start.
    fn start_request_thread<F: WorkFamilySpec>(
        &mut self,
        builder: thread::Builder,
        spawn: impl FnOnce(
            thread::Builder,
            Arc<WorkerShared>,
            Arc<JobEntry>,
        ) -> std::io::Result<JoinHandle<()>>,
        entry: &Arc<JobEntry>,
        identity: WorkIdentity,
        charge: WorkCharge,
    ) -> Result<(), SubmissionRefusal> {
        match spawn(builder, Arc::clone(&self.shared), Arc::clone(entry)) {
            Ok(thread) => {
                self.request_threads.insert(identity.job(), thread);
                Ok(())
            }
            Err(error) => {
                self.shared
                    .capacity
                    .lock()
                    .release(charge, F::FAMILY.policy().bytes());
                self.publish_capacity();
                api::host_log!(
                    api::hostlog::Category::Lifecycle,
                    api::hostlog::Level::Warn,
                    "request work thread start failed for job {:?}: {error}",
                    identity.job(),
                );
                Err(SubmissionRefusal::ThreadStartFailed)
            }
        }
    }
}

/// Whether a qualified unit may admit this family: each unit names the families it serves.
fn qualified_unit_allowed<F: WorkFamilySpec>(qualified_unit: Option<QualifiedUnit>) -> bool {
    qualified_unit.is_none_or(|unit| {
        matches!(
            (unit, F::FAMILY),
            (
                QualifiedUnit::GatheringFamilyDecode | QualifiedUnit::QuesterProgressCompile,
                WorkFamily::ProfilePreparation
            ) | (
                QualifiedUnit::QuesterRegistryAction,
                WorkFamily::CataloguePreparation | WorkFamily::ProfilePreparation
            )
        )
    })
}

/// A new job entry: its identity, charge, revision and the state it starts in.
fn new_job_entry<F: WorkFamilySpec>(
    identity: WorkIdentity,
    revision: InputRevision,
    charge: WorkCharge,
    qualified_unit: Option<QualifiedUnit>,
) -> JobEntry {
    JobEntry {
        identity,
        spec: TypeId::of::<F>(),
        family: F::FAMILY,
        revision,
        charge,
        job: Mutex::new(None),
        control: Mutex::new(EntryControl {
            state: JobState::Queued,
            stranded: api::process_condition::StrandedCustody::new(
                identity.job(),
                identity.scope(),
            ),
            abandoned: false,
            cancellation_claimed: false,
            progress_sequence: 0,
            qualified_unit,
            qualified_dispatches: 0,
            progress_dropped: false,
        }),
        cancellation: Arc::new(SharedCancellation::new()),
        terminal: TerminalCell::new(),
        progress: ProgressHistory::new(),
        settlement: erase_service_terminal::<F>,
        map_cancellation: F::map_cancellation,
        returned: AtomicBool::new(false),
        released: AtomicBool::new(false),
        request_active: Mutex::new(None),
    }
}

impl WorkAdmission for WorkService {
    fn try_submit<F, J>(
        &mut self,
        identity: WorkIdentity,
        input: &F::Input,
        job: J,
        conditions: &ProcessConditions,
    ) -> Result<WorkTicket<F>, api::work::Refused<J>>
    where
        F: WorkFamilySpec,
        J: CooperativeJob<Output = F::Output, Error = F::Error, Phase = F::Phase>,
    {
        self.try_submit_inner(identity, input, job, conditions, None)
    }

    fn cancel<F: WorkFamilySpec>(
        &mut self,
        ticket: WorkTicket<F>,
        reason: Cancellation,
    ) -> CancelOutcome {
        self.observe_health();
        let Some(entry) = self
            .jobs
            .get(&ticket.job())
            .filter(|entry| entry.matches(&ticket))
            .cloned()
        else {
            return CancelOutcome::StaleIdentity;
        };
        request_cancel(&self.shared, &entry, reason)
    }

    fn abandon<F: WorkFamilySpec>(
        &mut self,
        ticket: WorkTicket<F>,
        reason: Cancellation,
    ) -> CancelOutcome {
        let outcome = self.cancel(ticket, reason);
        if let Some(entry) = self
            .jobs
            .get(&ticket.job())
            .filter(|entry| entry.matches(&ticket))
            .cloned()
        {
            entry.control.lock().abandoned = true;
            maybe_release(&self.shared, &entry);
        }
        self.cleanup_released();
        outcome
    }

    fn borrow_terminal<F: WorkFamilySpec>(
        &self,
        ticket: &WorkTicket<F>,
    ) -> Result<Option<&JobSettlement<F>>, LedgerError> {
        self.observe_health();
        let entry = self
            .jobs
            .get(&ticket.job())
            .filter(|entry| entry.matches(ticket))
            .ok_or(LedgerError::StaleIdentity)?;
        if entry.terminal.is_consumed() {
            return Err(LedgerError::AlreadyConsumed);
        }
        match entry.terminal() {
            None => Ok(None),
            Some(value) => value
                .downcast_ref::<JobSettlement<F>>()
                .map(Some)
                .ok_or(LedgerError::StaleIdentity),
        }
    }

    fn consume<F: WorkFamilySpec>(
        &mut self,
        ticket: &WorkTicket<F>,
    ) -> Result<JobSettlement<F>, LedgerError> {
        self.observe_health();
        let entry = self
            .jobs
            .get(&ticket.job())
            .filter(|entry| entry.matches(ticket))
            .cloned()
            .ok_or(LedgerError::StaleIdentity)?;
        if entry
            .terminal()
            .is_some_and(|value| !value.is::<JobSettlement<F>>())
        {
            return Err(LedgerError::StaleIdentity);
        }
        let erased = entry.terminal.take()?;
        let settlement = *erased
            .downcast::<JobSettlement<F>>()
            .map_err(|_| LedgerError::StaleIdentity)?;
        maybe_release(&self.shared, &entry);
        self.cleanup_released();
        Ok(settlement)
    }

    fn progress<F: WorkFamilySpec>(&self, ticket: &WorkTicket<F>) -> Option<&WorkProgress> {
        self.observe_health();
        let entry = self
            .jobs
            .get(&ticket.job())
            .filter(|entry| entry.matches(ticket))?;
        entry.progress.latest()
    }

    fn publications(&self) -> &WorkPublications {
        &self.shared.publications
    }
}

impl WorkerWake for WorkService {
    fn wake(&self) {
        self.shared.wake_worker();
    }
}

/// Spawn the request thread that runs one admitted job's entry.
fn spawn_request_thread(
    builder: thread::Builder,
    shared: Arc<WorkerShared>,
    entry: Arc<JobEntry>,
) -> std::io::Result<JoinHandle<()>> {
    builder.spawn(move || request_thread(shared, entry))
}

/// The request-thread builder the job's settings name, or none for a background
/// job. A request-thread job without settings is refused, and the job is returned.
fn thread_builder<J: CooperativeJob>(
    execution: WorkExecution,
    job: J,
) -> Result<(Option<thread::Builder>, J), api::work::Refused<J>> {
    match execution {
        WorkExecution::BackgroundWorker => Ok((None, job)),
        WorkExecution::RequestThread => {
            let Some(settings) = job.request_thread() else {
                return Err(api::work::Refused::new(
                    SubmissionRefusal::InvalidArgument,
                    job,
                ));
            };
            let mut builder = thread::Builder::new().name(settings.name().to_owned());
            if let Some(stack_bytes) = settings.stack_bytes() {
                builder = builder.stack_size(stack_bytes.get());
            }
            Ok((Some(builder), job))
        }
    }
}
