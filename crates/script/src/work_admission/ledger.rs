//! Capacity, worker queue, job entry and terminal cell bookkeeping of the work ledger.

use super::*;
use api::identity::Notifier;
use api::work::{
    AdmissionBounds, LedgerError, PreparationPhase, SubmissionRefusal, WorkByteAdmission,
    WorkCapacity, WorkCharge, WorkExecution, WorkFamilySpec, WorkPhase, WorkProgress, WorkTicket,
};
use parking_lot::Mutex;
use std::any::TypeId;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;
impl CapacityLedger {
    pub(super) fn reserve(
        &mut self,
        bounds: AdmissionBounds,
        charge: WorkCharge,
        byte_admission: WorkByteAdmission,
    ) -> Result<(), SubmissionRefusal> {
        let bytes = charge
            .total_bytes()
            .and_then(|total| total.checked_add(PROGRESS_BYTES_PER_JOB))
            .ok_or(SubmissionRefusal::InvalidArgument)?;
        if (byte_admission == WorkByteAdmission::Bounded && bytes > bounds.max_bytes().get())
            || charge.operation_handles() > bounds.max_handles().get()
        {
            // An impossible single-job charge is permanent, not Full.
            return Err(SubmissionRefusal::InvalidArgument);
        }
        if self.jobs >= bounds.max_jobs().get() {
            return Err(SubmissionRefusal::Full);
        }
        let next_bytes = self
            .bytes
            .checked_add(bytes)
            .ok_or(SubmissionRefusal::InvalidArgument)?;
        let next_bounded = match byte_admission {
            WorkByteAdmission::Bounded => self
                .bounded_bytes
                .checked_add(bytes)
                .ok_or(SubmissionRefusal::InvalidArgument)?,
            WorkByteAdmission::Declared => self.bounded_bytes,
        };
        if next_bounded > bounds.max_bytes().get() {
            return Err(SubmissionRefusal::Full);
        }
        let next_handles = self
            .handles
            .checked_add(charge.operation_handles())
            .ok_or(SubmissionRefusal::InvalidArgument)?;
        if next_handles > bounds.max_handles().get() {
            return Err(SubmissionRefusal::Full);
        }
        self.jobs += 1;
        self.bytes = next_bytes;
        self.handles = next_handles;
        self.bounded_bytes = next_bounded;
        Ok(())
    }

    pub(super) fn release(&mut self, charge: WorkCharge, byte_admission: WorkByteAdmission) {
        let bytes = charge
            .total_bytes()
            .and_then(|total| total.checked_add(PROGRESS_BYTES_PER_JOB))
            .expect("only representable reserved charges are released");
        self.jobs -= 1;
        self.bytes -= bytes;
        self.handles -= charge.operation_handles();
        if byte_admission == WorkByteAdmission::Bounded {
            self.bounded_bytes -= bytes;
        }
    }

    pub(super) fn snapshot(&self) -> WorkCapacity {
        WorkCapacity::new(self.jobs, self.bytes, self.handles)
    }
}

impl WorkerShared {
    pub(super) fn wake_worker(&self) {
        self.wake.notify_one();
    }

    pub(super) fn publish_terminal(&self, entry: &JobEntry) {
        let _ = self
            .publications
            .terminal()
            .publish(Some(entry.identity), &*self.notifier);
    }

    pub(super) fn publish_progress(&self, progress: WorkProgress) {
        let _ = self
            .publications
            .progress()
            .publish(Some(progress), &*self.notifier);
    }

    pub(super) fn publish_capacity(&self) {
        let snapshot = self.capacity.lock().snapshot();
        let _ = self
            .publications
            .capacity()
            .publish(snapshot, &*self.notifier);
    }

    pub(super) fn release_once(&self, entry: &JobEntry) {
        if entry
            .released
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.capacity
                .lock()
                .release(entry.charge, entry.family.policy().bytes());
            self.publish_capacity();
            self.registry.lock().remove(&entry.identity.job());
        }
    }
}

impl ServiceNotifier {
    pub(super) fn wait_for_change(&self, observed: u64, timeout: Duration) -> bool {
        let mut gate = self.gate.lock();
        if self.epoch.load(Ordering::Acquire) == observed {
            self.changed.wait_for(&mut gate, timeout);
        }
        self.epoch.load(Ordering::Acquire) != observed
    }

    pub(super) fn signal_change(&self) {
        let _gate = self.gate.lock();
        self.epoch.fetch_add(1, Ordering::Release);
        self.changed.notify_all();
    }
}

impl Notifier for ServiceNotifier {
    fn notify(&self, _notice: api::identity::Notice) {
        self.signal_change();
    }
}

impl JobEntry {
    pub(super) fn active_step<'a>(
        &'a self,
        shared: &'a WorkerShared,
    ) -> &'a Mutex<Option<ActiveStep>> {
        match self.family.policy().execution() {
            WorkExecution::BackgroundWorker => &shared.active,
            WorkExecution::RequestThread => &self.request_active,
        }
    }

    pub(super) fn matches<F: WorkFamilySpec>(&self, ticket: &WorkTicket<F>) -> bool {
        self.identity == ticket.identity()
            && self.spec == TypeId::of::<F>()
            && self.revision == ticket.revision()
    }

    pub(super) fn slice_allowance(&self) -> (Duration, Option<QualifiedUnit>) {
        let mut control = self.control.lock();
        let phase = self.progress.latest().map(|progress| progress.phase());
        match control.qualified_unit {
            Some(
                unit @ (QualifiedUnit::GatheringFamilyDecode
                | QualifiedUnit::QuesterProgressCompile),
            ) if phase == Some(PreparationPhase::Load.index())
                && control.qualified_dispatches == 0 =>
            {
                control.qualified_dispatches += 1;
                control.qualified_unit = None;
                let allowance = match unit {
                    QualifiedUnit::GatheringFamilyDecode => GATHERING_DECODE_SLICE,
                    QualifiedUnit::QuesterProgressCompile => QUESTER_PROGRESS_SLICE,
                    QualifiedUnit::QuesterRegistryAction => unreachable!("one-shot unit"),
                };
                (allowance, Some(unit))
            }
            Some(QualifiedUnit::QuesterRegistryAction)
                if matches!(phase, Some(phase) if phase == PreparationPhase::Load.index()
                    || phase == PreparationPhase::Prepare.index())
                    && control.qualified_dispatches < MAX_QUALIFIED_DISPATCHES_PER_JOB =>
            {
                control.qualified_dispatches += 1;
                (
                    QUESTER_REGISTRY_SLICE,
                    Some(QualifiedUnit::QuesterRegistryAction),
                )
            }
            _ => (WORK_SLICE, None),
        }
    }

    pub(super) fn terminal(&self) -> Option<&Erased> {
        self.terminal.borrow()
    }

    pub(super) fn publish_service_terminal(&self, terminal: ServiceTerminal) -> bool {
        let settlement = (self.settlement)(terminal);
        self.terminal.publish(settlement)
    }
}

impl TerminalCell {
    pub(super) const fn new() -> Self {
        Self {
            value: UnsafeCell::new(None),
            state: AtomicU8::new(TERMINAL_PENDING),
        }
    }

    pub(super) fn publish(&self, value: Erased) -> bool {
        if self.state.load(Ordering::Acquire) != TERMINAL_PENDING {
            return false;
        }
        // SAFETY: every publisher holds the owning JobEntry's `control` mutex
        // and checks/sets the atomic state; this is the only write before the
        // Release store below. After that store, no worker reads or writes the
        // payload. A consumer requires `&mut WorkService`, so safe Rust cannot
        // overlap it with a borrow returned by `borrow_terminal`; it sets the
        // state to CONSUMED before dropping the service entry.
        unsafe { *self.value.get() = Some(value) };
        self.state.store(TERMINAL_PUBLISHED, Ordering::Release);
        true
    }

    pub(super) fn borrow(&self) -> Option<&Erased> {
        if self.state.load(Ordering::Acquire) != TERMINAL_PUBLISHED {
            return None;
        }
        // SAFETY: the Release/Acquire pair makes the initialized immutable
        // payload visible. A published value is not changed by the worker;
        // only exclusive `WorkService::consume` may take it, which cannot
        // overlap this borrow under the frozen API's `&self`/`&mut self`
        // split and the composition mutex.
        unsafe { (&*self.value.get()).as_ref() }
    }

    pub(super) fn is_pending(&self) -> bool {
        self.state.load(Ordering::Acquire) == TERMINAL_PENDING
    }

    pub(super) fn is_consumed(&self) -> bool {
        self.state.load(Ordering::Acquire) == TERMINAL_CONSUMED
    }

    pub(super) fn take(&self) -> Result<Erased, LedgerError> {
        match self.state.load(Ordering::Acquire) {
            TERMINAL_PENDING => return Err(LedgerError::NotPublished),
            TERMINAL_CONSUMED => return Err(LedgerError::AlreadyConsumed),
            TERMINAL_PUBLISHED => {}
            _ => unreachable!("terminal state is a closed three-value enum"),
        }
        // SAFETY: callers hold `&mut WorkService`, which excludes all API
        // borrows of this service. The worker treats the payload as immutable
        // after publication and only checks the atomic state. `JobEntry`'s
        // control mutex serialized this cell's one publication against every
        // competing publisher.
        let value =
            unsafe { (&mut *self.value.get()).take() }.expect("published terminal has a payload");
        self.state.store(TERMINAL_CONSUMED, Ordering::Release);
        Ok(value)
    }
}
