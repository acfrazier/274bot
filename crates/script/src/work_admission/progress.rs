//! Progress history, the type-erased job step and the service terminal shape.

use super::*;
use api::identity::Settlement;
use api::work::{
    CooperativeJob, JobError, JobSettlement, MonotonicClock, RetainedState, SliceBudget,
    StepContext, StepOutcome, WorkFamilySpec, WorkProgress,
};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
impl ProgressHistory {
    pub(super) fn new() -> Self {
        Self {
            first: std::array::from_fn(|_| OnceLock::new()),
            overflow: Mutex::new(Vec::new()),
            len: AtomicUsize::new(0),
            writer: Mutex::new(()),
        }
    }

    pub(super) fn append(&self, progress: WorkProgress) -> bool {
        let _writer = self.writer.lock();
        let len = self.len.load(Ordering::Relaxed);
        if len >= MAX_PROGRESS_SNAPSHOTS_PER_JOB {
            return false;
        }
        if len < PROGRESS_CHUNK {
            self.first[len].set(progress).expect("one progress writer");
        } else {
            let index = len - PROGRESS_CHUNK;
            let mut overflow = self.overflow.lock();
            if index / PROGRESS_CHUNK == overflow.len() {
                overflow.push(Box::new(std::array::from_fn(|_| OnceLock::new())));
            }
            overflow[index / PROGRESS_CHUNK][index % PROGRESS_CHUNK]
                .set(progress)
                .expect("one progress writer");
        }
        self.len.store(len + 1, Ordering::Release);
        true
    }

    pub(super) fn latest(&self) -> Option<&WorkProgress> {
        let len = self.len.load(Ordering::Acquire).checked_sub(1)?;
        if len < PROGRESS_CHUNK {
            return self.first[len].get();
        }
        let index = len - PROGRESS_CHUNK;
        let overflow = self.overflow.lock();
        let value = overflow[index / PROGRESS_CHUNK][index % PROGRESS_CHUNK]
            .get()
            .expect("published length follows immutable slot");
        // SAFETY: the OnceLock lives in a heap block that never moves or
        // leaves this ProgressHistory. Its value never changes once set.
        // The WorkAdmission borrow cannot outlive its owning service/job.
        Some(unsafe { &*(value as *const WorkProgress) })
    }
}

impl<F, J> ErasedJob for TypedJob<F, J>
where
    F: WorkFamilySpec,
    J: CooperativeJob<Output = F::Output, Error = F::Error, Phase = F::Phase>,
{
    fn step(
        &mut self,
        clock: &dyn MonotonicClock,
        budget: SliceBudget,
        cancellation: &dyn api::work::CancellationSource,
    ) -> (ErasedStep, SliceReport) {
        let mut context = StepContext::<F::Phase>::new(clock, budget, cancellation);
        let outcome = match self.job.step(&mut context) {
            StepOutcome::Yielded => ErasedStep::Yielded,
            StepOutcome::Completed(value) => {
                ErasedStep::Completed(Box::new(
                    Settlement::<F::Output, JobError<F::Error>>::Completed(value),
                ))
            }
            StepOutcome::Failed(error) => {
                ErasedStep::Failed(Box::new(
                    Settlement::<F::Output, JobError<F::Error>>::Failed(JobError::Family(error)),
                ))
            }
        };
        let report = SliceReport {
            continued: context.continued_after_yield(),
            exceeded: context.exceeded_allowance(),
            progress: context.reported_progress(),
        };
        (outcome, report)
    }

    fn retained(&self) -> RetainedState {
        self.job.retained()
    }
}

pub(super) fn erase_service_terminal<F: WorkFamilySpec>(terminal: ServiceTerminal) -> Erased {
    let settlement: JobSettlement<F> = match terminal {
        ServiceTerminal::Cancelled(reason) => Settlement::Cancelled(reason),
        ServiceTerminal::Cooperation(violation) => {
            Settlement::Failed(JobError::Cooperation(violation))
        }
        ServiceTerminal::FailedInternally => Settlement::Failed(JobError::FailedInternally),
        ServiceTerminal::Unavailable(unavailable) => {
            Settlement::Failed(JobError::Unavailable(unavailable))
        }
    };
    Box::new(settlement)
}
