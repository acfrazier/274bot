use std::{collections::HashMap, sync::Arc};

use api::process_condition::ProcessConditions;
use api::work::{SubmissionRefusal, WorkAdmission, WorkTicket};
use api::{identity::Cancellation, identity::PublishSequence, identity::Scope};
use script::native_bank::ServicePickOutcome;
use script::work_admission::cancellation::WorkCancellation;
use script::work_admission::WorkService;

use super::result::{PickKind, PickResult};
use super::spec::{BankPickSpec, BankPickTicketRef};
use super::state::{ActivePick, BankPickJob, BankPickState};
use super::worker::AdmittedBankPickJob;

pub(crate) fn drain_bank_pick_cancellation(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
) {
    let pending = navs
        .lock()
        .expect("navigation state mutex is not poisoned")
        .get_mut(name)
        .and_then(|bot| bot.aux.bank_pick.pending_cancel.take());
    if let Some((mut cancellation, reason)) = pending {
        let _ = cancellation.abandon(reason);
    }
}

pub(crate) fn drain_bank_pick_retired_owner(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
) {
    let retired = navs
        .lock()
        .expect("navigation state mutex is not poisoned")
        .get_mut(name)
        .and_then(|bot| bot.aux.bank_pick.retired_owner.take());
    drop(retired);
}

pub(crate) fn submit_pending_bank_pick(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    scope: Scope,
    force: bool,
) -> bool {
    let Ok(shared) = WorkService::shared() else {
        return false;
    };
    submit_pending_bank_pick_with_service(navs, name, scope, force, &shared)
}

fn claim_pending_job(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    scope: Scope,
    force: bool,
    observed_capacity: PublishSequence,
) -> Option<(u64, u64, Box<AdmittedBankPickJob>)> {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let bot = all.get_mut(name)?;
    let active = bot.aux.bank_pick.current.as_mut()?;
    if active.scope != scope
        || active.ticket.is_some()
        || active.submitting
        || active.pending_job.is_none()
        || (!force && active.capacity_sequence == Some(observed_capacity))
    {
        return None;
    }
    active.submitting = true;
    Some((
        active.job.generation,
        active.job.request.request_id,
        active.pending_job.take().expect("checked pending job"),
    ))
}

enum Attempt {
    Accepted(WorkTicket<BankPickSpec>, WorkCancellation<BankPickSpec>),
    Refused(SubmissionRefusal, Box<AdmittedBankPickJob>, PublishSequence),
    IdentityFailed(Box<AdmittedBankPickJob>, api::identity::IdentityError),
}

fn mint_submission_attempt(
    scope: Scope,
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    job: Box<AdmittedBankPickJob>,
) -> Attempt {
    let mut service = shared.lock();
    let before = service.publications().capacity().sequence();
    match service.mint_identity(scope, None) {
        Ok(identity) => {
            let conditions = ProcessConditions::new(service.incarnation());
            let input = job.inner.input;
            match service.try_submit::<BankPickSpec, _>(identity, &input, *job, &conditions) {
                Ok(ticket) => {
                    let cancellation = service
                        .cancellation_handle(ticket)
                        .expect("a freshly accepted bank-pick ticket has cancellation custody");
                    Attempt::Accepted(ticket, cancellation)
                }
                Err(refused) => {
                    let (reason, job) = refused.into_parts();
                    Attempt::Refused(reason, Box::new(job), before)
                }
            }
        }
        Err(error) => Attempt::IdentityFailed(job, error),
    }
}

fn refused_pick_result(job: &BankPickJob, detail: String) -> PickResult {
    if job.request.service.is_some() {
        PickResult::service(ServicePickOutcome::NotSettled)
    } else if job.request.native.is_some() {
        PickResult::incomplete(detail, None)
    } else {
        PickResult::plain(None, None, PickKind::NoCandidate)
    }
}

fn apply_submission_attempt(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    scope: Scope,
    generation: u64,
    request_id: u64,
    attempt: Attempt,
) -> (bool, Option<WorkCancellation<BankPickSpec>>) {
    let mut accepted_to_abandon: Option<WorkCancellation<BankPickSpec>> = None;
    let mut submission_ok = false;
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    if let Some(bot) = all.get_mut(name) {
        let pick = &mut bot.aux.bank_pick;
        let current = pick.current.as_mut().filter(|active| {
            active.job.generation == generation
                && active.job.request.request_id == request_id
                && active.scope == scope
                && active.submitting
        });
        match attempt {
            Attempt::Accepted(ticket, cancellation) => {
                if let Some(active) = current {
                    accept_submission(active, ticket, cancellation);
                    submission_ok = true;
                } else {
                    accepted_to_abandon = Some(cancellation);
                }
            }
            Attempt::Refused(reason, job, before) => {
                if let Some(active) = current {
                    if reason == SubmissionRefusal::Full {
                        active.pending_job = Some(job);
                        active.submitting = false;
                        active.capacity_sequence = Some(before);
                        #[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
                        {
                            active.last_submission_refusal = Some(reason);
                        }
                        submission_ok = true;
                    } else {
                        let job = active.job.clone();
                        settle_refused_inline(pick, job, scope, reason.to_string());
                        api::host_log!(
                            api::hostlog::Category::NavEvent,
                            api::hostlog::Level::Warn,
                            slot = name,
                            "bank pick work admission refused: {reason:?}"
                        );
                    }
                }
            }
            Attempt::IdentityFailed(_job, error) => {
                if let Some(active) = current {
                    let job = active.job.clone();
                    settle_refused_inline(pick, job, scope, error.to_string());
                    api::host_log!(
                        api::hostlog::Category::NavEvent,
                        api::hostlog::Level::Warn,
                        slot = name,
                        "bank pick work identity refused: {error}"
                    );
                }
            }
        }
    } else if let Attempt::Accepted(_, cancellation) = attempt {
        accepted_to_abandon = Some(cancellation);
    }
    (submission_ok, accepted_to_abandon)
}

/// Records an accepted bank-pick ticket on the active pick: the ticket and its
/// cancellation handle, clearing the in-flight submission markers.
fn accept_submission(
    active: &mut ActivePick,
    ticket: WorkTicket<BankPickSpec>,
    cancellation: WorkCancellation<BankPickSpec>,
) {
    active.ticket = Some(BankPickTicketRef::from_ticket(ticket));
    active.cancellation = Some(cancellation);
    active.submitting = false;
    active.capacity_sequence = None;
    #[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
    {
        active.last_submission_refusal = None;
    }
}

fn settle_refused_inline(pick: &mut BankPickState, job: BankPickJob, scope: Scope, detail: String) {
    let result = refused_pick_result(&job, detail);
    pick.current = None;
    pick.pending_inline = Some(Box::new(job.pending_inline(scope, result)));
}

pub(crate) fn submit_pending_bank_pick_with_service(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    scope: Scope,
    force: bool,
    shared: &Arc<parking_lot::Mutex<WorkService>>,
) -> bool {
    drain_bank_pick_cancellation(navs, name);
    drain_bank_pick_retired_owner(navs, name);
    let observed_capacity = shared.lock().publications().capacity().sequence();
    let Some((generation, request_id, job)) =
        claim_pending_job(navs, name, scope, force, observed_capacity)
    else {
        return false;
    };
    let attempt = mint_submission_attempt(scope, shared, job);
    let (submission_ok, accepted_to_abandon) =
        apply_submission_attempt(navs, name, scope, generation, request_id, attempt);
    if let Some(mut cancellation) = accepted_to_abandon {
        let _ = cancellation.abandon(Cancellation::ScopeInvalidated);
    }
    drain_bank_pick_cancellation(navs, name);
    submission_ok
}
