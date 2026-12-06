//! The background worker and request threads: running, stepping, cancelling and outage latching.

use super::*;
use api::identity::{Cancellation, Deadline};
use api::process_condition::{
    ConditionCause, ConditionId, ProcessServiceCode, ProcessServiceCondition,
};
use api::work::{
    CancelOutcome, CooperativeViolation, JobState, PreparationPhase, SliceBudget, WorkExecution,
    WorkPhase, WorkProgress,
};
use std::num::NonZeroU32;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Instant;

impl Drop for WorkerExit<'_> {
    fn drop(&mut self) {
        self.0.exited.store(true, Ordering::Release);
        self.0.notifier.signal_change();
    }
}

pub(super) fn worker_thread(shared: Arc<WorkerShared>) {
    let _exit = WorkerExit(&shared);
    let result = catch_unwind(AssertUnwindSafe(|| worker_loop(&shared)));
    if result.is_err() {
        let now = shared.clock.now();
        latch_outage(&shared, ConditionCause::Panicked, now);
        let active = *shared.active.lock();
        if let Some(active) = active {
            let entry = shared
                .registry
                .lock()
                .get(&active.entry)
                .and_then(Weak::upgrade);
            if let Some(entry) = entry {
                // Retiring a consumed terminal re-locks the registry.
                mark_returned(&shared, &entry);
            }
        }
    }
}

pub(super) fn request_thread(shared: Arc<WorkerShared>, entry: Arc<JobEntry>) {
    let result = catch_unwind(AssertUnwindSafe(|| {
        while !entry.returned.load(Ordering::Acquire) {
            run_entry(&shared, &entry);
        }
    }));
    if result.is_err() {
        let job = entry.job.lock().take();
        let _ = catch_unwind(AssertUnwindSafe(|| drop(job)));
        let published = {
            let control = entry.control.lock();
            if let Some(reason) = control.stranded.cancellation() {
                entry.publish_service_terminal(ServiceTerminal::Cancelled(reason))
            } else {
                entry.publish_service_terminal(ServiceTerminal::FailedInternally)
            }
        };
        if published {
            shared.publish_terminal(&entry);
        }
        api::host_log!(
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Error,
            "request work job {:?} failed internally (contained panic); only this job failed",
            entry.identity.job(),
        );
        *entry.request_active.lock() = None;
        mark_returned(&shared, &entry);
    }
    shared.notifier.signal_change();
}

pub(super) fn worker_loop(shared: &Arc<WorkerShared>) {
    loop {
        let entry = {
            let mut queue = shared.queue.lock();
            while queue.jobs.is_empty() && !queue.stopping {
                shared.wake.wait(&mut queue);
            }
            if queue.jobs.is_empty() && queue.stopping {
                return;
            }
            queue.jobs.pop_front().expect("nonempty queue").clone()
        };
        if shared.unavailable.load(Ordering::Acquire) {
            drop_queued_entry(shared, &entry);
            continue;
        }
        run_entry(shared, &entry);
    }
}

pub(super) fn executor_log_label(entry: &JobEntry) -> &'static str {
    match entry.family.policy().execution() {
        WorkExecution::BackgroundWorker => "background work",
        WorkExecution::RequestThread => "request work",
    }
}

pub(super) fn run_entry(shared: &Arc<WorkerShared>, entry: &Arc<JobEntry>) {
    if !entry.terminal.is_pending() {
        drop_queued_entry(shared, entry);
        return;
    }
    let job = entry.job.lock().take();
    let mut job = match job {
        Some(job) => job,
        None => {
            mark_returned(shared, entry);
            return;
        }
    };
    let mut published = false;
    let skip_step = {
        let mut control = entry.control.lock();
        if shared.shutdown_requested.load(Ordering::Acquire) {
            let _ = request_cancel_locked(entry, &mut control, Cancellation::Shutdown);
        }
        if !entry.terminal.is_pending() {
            true
        } else if let Some(reason) = control.stranded.cancellation() {
            published = entry.publish_service_terminal(ServiceTerminal::Cancelled(reason));
            true
        } else {
            control.state = JobState::Executing;
            false
        }
    };
    if skip_step {
        if published {
            shared.publish_terminal(entry);
        }
        drop(job);
        mark_returned(shared, entry);
        return;
    }
    let started = shared.clock.now();
    *entry.active_step(shared).lock() = Some(ActiveStep {
        entry: entry.identity.job(),
        started,
        returned: false,
        stall_warned: false,
    });
    let (allowance, qualified) = entry.slice_allowance();
    let budget = SliceBudget::new(
        NonZeroU32::new(WORK_UNITS_PER_SLICE).expect("nonzero fixed quantum"),
        Deadline::after(started, allowance),
    );
    let step = catch_unwind(AssertUnwindSafe(|| {
        job.step(&*shared.clock, budget, &*entry.cancellation)
    }));
    if let Some(active) = entry.active_step(shared).lock().as_mut() {
        if active.entry == entry.identity.job() {
            active.returned = true;
        }
    }
    let returned_at = shared.clock.now();
    match step {
        Err(_) => {
            // A returned job panic is a failed job, not a lost worker.
            // Drop of its captured state is also inside the job boundary.
            let _ = catch_unwind(AssertUnwindSafe(|| drop(job)));
            api::host_log!(
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Error,
                "{} job {:?} failed internally (contained panic); only this job failed",
                executor_log_label(entry),
                entry.identity.job(),
            );
            let published = entry.publish_service_terminal(ServiceTerminal::FailedInternally);
            if published {
                shared.publish_terminal(entry);
            }
            *entry.active_step(shared).lock() = None;
            mark_returned(shared, entry);
        }
        Ok((outcome, report)) => {
            process_step(
                shared,
                entry,
                job,
                outcome,
                report,
                StepTiming {
                    started,
                    returned_at,
                    allowance,
                    qualified,
                },
            );
            *entry.active_step(shared).lock() = None;
        }
    }
}

pub(super) fn process_step(
    shared: &Arc<WorkerShared>,
    entry: &Arc<JobEntry>,
    job: Box<dyn ErasedJob>,
    outcome: ErasedStep,
    report: SliceReport,
    timing: StepTiming,
) {
    let elapsed = timing.returned_at.saturating_duration_since(timing.started);
    let slow_step = elapsed > SLOW_STEP_WARNING_LIMIT;
    if slow_step {
        api::host_log!(
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Warn,
            "{} step returned slowly family={:?} elapsed={elapsed:?}",
            executor_log_label(entry),
            entry.family,
        );
    }
    if elapsed >= timing.allowance {
        let count = shared.slice_overruns.fetch_add(1, Ordering::AcqRel) + 1;
        // Exponential reporting bounds log work if a busy host has many
        // delayed steps, while the exact count remains observable.
        // The slow-step warning already reports this step's delay. Suppress
        // the overrun warning to avoid two warnings for the same step.
        if count.is_power_of_two() && !slow_step {
            api::host_log!(
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Warn,
                "{} slice overrun count={count} family={:?} elapsed={elapsed:?} allowance={:?}",
                executor_log_label(entry),
                entry.family,
                timing.allowance,
            );
        }
    }
    let mut violation = if report.continued {
        Some(CooperativeViolation::IgnoredYield)
    } else if report.exceeded {
        Some(CooperativeViolation::UnboundedSlice)
    } else {
        None
    };
    let mut published = false;
    let mut yielded = false;
    {
        let mut control = entry.control.lock();
        if control.qualified_unit == Some(QualifiedUnit::QuesterRegistryAction)
            && control.qualified_dispatches == MAX_QUALIFIED_DISPATCHES_PER_JOB
            && timing.qualified.is_none()
            && (report.progress.is_some_and(|progress| {
                matches!(
                    progress.phase(),
                    phase if phase == PreparationPhase::Load.index()
                        || phase == PreparationPhase::Prepare.index()
                )
            }) || matches!(&outcome, ErasedStep::Completed(_) | ErasedStep::Failed(_)))
        {
            // A returned registry action after the scheduler's finite
            // qualified-unit allowance exceeds the slice allowance; progress
            // totals cannot renew it. ChargeExceeded is reserved for bytes.
            violation = Some(CooperativeViolation::UnboundedSlice);
        }
        if shared.shutdown_requested.load(Ordering::Acquire) {
            let _ = request_cancel_locked(entry, &mut control, Cancellation::Shutdown);
        }
        if entry.terminal.is_pending() {
            if let Some(report) = report.progress {
                if control.qualified_unit == Some(QualifiedUnit::QuesterRegistryAction)
                    && report.phase() == PreparationPhase::Prepare.index()
                    && report.total() == Some(report.completed())
                {
                    // The cooperative Quester adapter publishes a known total
                    // only when its final Prepare action has completed. Seal
                    // must return to the ordinary allowance.
                    control.qualified_unit = None;
                }
                if let Some(sequence) = control.progress_sequence.checked_add(1) {
                    let progress = WorkProgress::new(
                        entry.identity,
                        sequence,
                        report.phase(),
                        report.completed(),
                        report.total(),
                    );
                    if entry.progress.append(progress.clone()) {
                        control.progress_sequence = sequence;
                        shared.publish_progress(progress);
                    } else {
                        shared.progress_drops.fetch_add(1, Ordering::AcqRel);
                        if !control.progress_dropped {
                            control.progress_dropped = true;
                            api::host_log!(
                                api::hostlog::Category::Lifecycle,
                                api::hostlog::Level::Warn,
                                "{} job {:?} dropped progress after immutable snapshot custody filled",
                                executor_log_label(entry),
                                entry.identity.job(),
                            );
                        }
                    }
                }
            }
        }
        if !entry.terminal.is_pending() {
            // A health observer may already have selected the unavailable
            // terminal. The returned step cannot rewrite it.
        } else if let Some(reason) = control.stranded.cancellation() {
            published = entry.publish_service_terminal(ServiceTerminal::Cancelled(reason));
        } else if let Some(violation) = violation {
            published = entry.publish_service_terminal(ServiceTerminal::Cooperation(violation));
        } else {
            match outcome {
                ErasedStep::Completed(settlement) | ErasedStep::Failed(settlement) => {
                    published = entry.terminal.publish(settlement);
                }
                ErasedStep::Yielded => {
                    let retained = job.retained();
                    let violation = if let Some(forbidden) = retained.forbidden_item() {
                        Some(CooperativeViolation::ForbiddenRetain(forbidden))
                    } else if entry
                        .charge
                        .total_bytes()
                        .is_none_or(|reserved| retained.bytes() > reserved)
                    {
                        Some(CooperativeViolation::ChargeExceeded)
                    } else {
                        None
                    };
                    if let Some(violation) = violation {
                        published =
                            entry.publish_service_terminal(ServiceTerminal::Cooperation(violation));
                    } else {
                        control.state = JobState::Yielded;
                        yielded = true;
                    }
                }
            }
        }
    }
    if published {
        shared.publish_terminal(entry);
    }
    if yielded {
        *entry.job.lock() = Some(job);
        let control = entry.control.lock();
        if control.stranded.cancellation().is_none() {
            if entry.family.policy().execution() == WorkExecution::RequestThread {
                return;
            }
            let mut queue = shared.queue.lock();
            if !queue.stopping && !shared.unavailable.load(Ordering::Acquire) {
                queue.jobs.push_back(Arc::clone(entry));
                shared.wake.notify_one();
                return;
            }
        }
        drop(control);
        drop_queued_entry(shared, entry);
        return;
    }
    drop(job);
    mark_returned(shared, entry);
}

pub(super) fn drop_queued_entry(shared: &Arc<WorkerShared>, entry: &Arc<JobEntry>) {
    drop(entry.job.lock().take());
    let mut published = false;
    {
        let control = entry.control.lock();
        if entry.terminal.is_pending() {
            if let Some(reason) = control.stranded.cancellation() {
                published = entry.publish_service_terminal(ServiceTerminal::Cancelled(reason));
            } else {
                let unavailable_condition = shared
                    .health
                    .lock()
                    .latched(ProcessServiceCode::WorkAdmissionUnavailable)
                    .map(|condition| condition.id());
                if let Some(condition) = unavailable_condition {
                    let unavailable = api::process_condition::UnavailableTerminal::new(
                        condition,
                        entry.identity.job(),
                        entry.identity.scope(),
                    );
                    published =
                        entry
                            .terminal
                            .publish((entry.settlement)(ServiceTerminal::Unavailable(
                                unavailable,
                            )));
                } else if control.abandoned {
                    published = entry.publish_service_terminal(ServiceTerminal::Cancelled(
                        Cancellation::Shutdown,
                    ));
                }
            }
        }
    }
    if published {
        shared.publish_terminal(entry);
    }
    mark_returned(shared, entry);
}

pub(super) fn mark_returned(shared: &Arc<WorkerShared>, entry: &JobEntry) {
    let mut published = false;
    {
        let mut control = entry.control.lock();
        if entry.returned.swap(true, Ordering::AcqRel) {
            return;
        }
        control.stranded.worker_returned();
        if control.abandoned && entry.terminal.is_pending() {
            let reason = control
                .stranded
                .cancellation()
                .unwrap_or(Cancellation::Shutdown);
            published = entry.publish_service_terminal(ServiceTerminal::Cancelled(reason));
        }
    }
    if published {
        shared.publish_terminal(entry);
    }
    maybe_release(shared, entry);
}

pub(super) fn maybe_release(shared: &Arc<WorkerShared>, entry: &JobEntry) {
    if !entry.returned.load(Ordering::Acquire) {
        return;
    }
    let abandoned = entry.control.lock().abandoned;
    if entry.terminal.is_consumed() || abandoned {
        shared.release_once(entry);
    }
}

pub(super) fn request_cancel_locked(
    entry: &JobEntry,
    control: &mut EntryControl,
    reason: Cancellation,
) -> CancelOutcome {
    let reason = (entry.map_cancellation)(reason);
    if !entry.terminal.is_pending() {
        return CancelOutcome::AlreadyTerminal;
    }
    match control.stranded.cancel(reason) {
        Ok(()) => {
            entry
                .cancellation
                .register(reason)
                .expect("the live source mirrors the first custody selection");
            CancelOutcome::Requested
        }
        Err(api::process_condition::CustodyError::AlreadyCancelled(_)) => CancelOutcome::Requested,
        Err(api::process_condition::CustodyError::AlreadyFailed)
        | Err(api::process_condition::CustodyError::WorkerStillCharged(_)) => {
            CancelOutcome::AlreadyTerminal
        }
    }
}

pub(super) fn request_cancel(
    shared: &Arc<WorkerShared>,
    entry: &Arc<JobEntry>,
    reason: Cancellation,
) -> CancelOutcome {
    let outcome = {
        let mut control = entry.control.lock();
        request_cancel_locked(entry, &mut control, reason)
    };
    if outcome == CancelOutcome::Requested {
        shared.wake_worker();
    }
    outcome
}

pub(super) fn latch_outage(shared: &Arc<WorkerShared>, cause: ConditionCause, now: Instant) {
    let condition_id = ConditionId::new(
        shared.incarnation,
        ProcessServiceCode::WorkAdmissionUnavailable,
    );
    let (queued, newly_latched) = stop_admission(shared, cause, now, condition_id);
    if newly_latched {
        api::host_log!(
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Warn,
            "background work unavailable condition={condition_id:?} cause={cause:?} detected_at={:?}. Restart the application process.",
            shared.origin.elapsed(now),
        );
    }
    let condition = shared
        .health
        .lock()
        .latched(ProcessServiceCode::WorkAdmissionUnavailable)
        .map(|condition| condition.id())
        .unwrap_or(condition_id);
    settle_stranded_entries(shared, condition);
    for entry in queued {
        drop_queued_entry(shared, &entry);
    }
    shared.wake.notify_all();
}

/// Latch the work-admission condition if it is not yet latched, mark the
/// service unavailable and stop the queue. Returns the queued jobs drained
/// and whether this call latched the condition.
fn stop_admission(
    shared: &Arc<WorkerShared>,
    cause: ConditionCause,
    now: Instant,
    condition_id: ConditionId,
) -> (Vec<Arc<JobEntry>>, bool) {
    let mut queue = shared.queue.lock();
    let newly_latched = {
        let mut health = shared.health.lock();
        if health
            .latched(ProcessServiceCode::WorkAdmissionUnavailable)
            .is_none()
        {
            let condition =
                ProcessServiceCondition::new(condition_id, cause, shared.origin.elapsed(now), None);
            health.publish(condition).is_ok()
        } else {
            false
        }
    };
    shared.unavailable.store(true, Ordering::Release);
    queue.stopping = true;
    (queue.jobs.drain(..).collect::<Vec<_>>(), newly_latched)
}

/// Publish the outage to every background job still waiting on the service:
/// a cancelled job keeps its reason, and any other is failed as unavailable.
fn settle_stranded_entries(shared: &Arc<WorkerShared>, condition: ConditionId) {
    let entries: Vec<_> = shared
        .registry
        .lock()
        .values()
        .filter_map(Weak::upgrade)
        .collect();
    for entry in entries {
        if entry.family.policy().execution() == WorkExecution::RequestThread {
            continue;
        }
        let mut published = false;
        {
            let mut control = entry.control.lock();
            if entry.terminal.is_pending() {
                if let Some(reason) = control.stranded.cancellation() {
                    published = entry.publish_service_terminal(ServiceTerminal::Cancelled(reason));
                } else {
                    let terminal = api::process_condition::UnavailableTerminal::new(
                        condition,
                        entry.identity.job(),
                        entry.identity.scope(),
                    );
                    if control.stranded.fail_unavailable(condition).is_ok() {
                        published = entry
                            .terminal
                            .publish((entry.settlement)(ServiceTerminal::Unavailable(terminal)));
                    }
                }
            }
        }
        if published {
            shared.publish_terminal(&entry);
        }
    }
}
