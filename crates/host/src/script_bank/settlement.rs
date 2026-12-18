//! Result settlement for bank picks: terminal observation, owner-result
//! reservation, and consumption of completed or failed work tickets.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use crate::admission;
use api::identity::{Cancellation, Scope, Settlement};
use api::work::{WorkAdmission, WorkTicket};
use script::native::snapshot_source::BankSelectionInput;
use script::native_bank::ServicePickOutcome;
use script::work_admission::WorkService;

use super::queue_submission::{drain_bank_pick_cancellation, drain_bank_pick_retired_owner};
use super::result::PickResult;
use super::script_nav;
use super::spec::{BankPickSpec, BankPickTicketRef};
use super::state::{
    ActivePick, BankPickJob, BankPickState, HostPickReceipt, PendingInlinePick, PickCommit,
};
use super::{PickKind, BANK_SELECTION_TIMEOUT_DETAIL};

/// One identity of an in-flight bank pick: the scope, generation, request id
/// and ticket that tie a result back to the active pick.
pub(crate) struct PickIdentity {
    pub(crate) scope: Scope,
    pub(crate) generation: u64,
    pub(crate) request_id: u64,
    pub(crate) ticket: WorkTicket<BankPickSpec>,
}

/// One completed pick awaiting consumption: the job, its ticket and result size.
pub(crate) struct CompletedPick {
    pub(crate) job: BankPickJob,
    pub(crate) ticket: WorkTicket<BankPickSpec>,
    pub(crate) bytes: usize,
}

pub(crate) enum BankPickTerminal {
    Pending,
    Completed(usize),
    Failed,
    Cancelled,
    InvalidResultSize,
    LedgerError(api::work::LedgerError),
}

fn active_ticket_matches(active: &ActivePick, identity: &PickIdentity) -> bool {
    active.scope == identity.scope
        && active.job.generation == identity.generation
        && active.job.request.request_id == identity.request_id
        && active.ticket.map(BankPickTicketRef::ticket).as_ref() == Some(&identity.ticket)
}

fn restore_pending_inline(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    pending: Box<PendingInlinePick>,
) {
    let mut pending = Some(pending);
    {
        let mut all = navs.lock().expect("navigation state mutex is not poisoned");
        if let Some(bot) = all.get_mut(name) {
            let pick = &mut bot.aux.bank_pick;
            if pick.generation
                == pending
                    .as_ref()
                    .expect("the pending result is not moved yet")
                    .generation
                && pick.pending_inline.is_none()
            {
                pick.pending_inline = pending.take();
            }
        }
    }
    drop(pending);
}

fn pending_owner_result(
    pending: PendingInlinePick,
    reservation: nav_planner::producer::OwnerResultReservation,
) -> (
    PickCommit,
    Arc<nav_planner::producer::OwnerResult<PickResult>>,
) {
    let PendingInlinePick {
        generation,
        request_id,
        scope,
        job,
        ticket,
        result,
        posted,
        pick_receipt,
    } = pending;
    let owner = match ticket {
        Some(ticket) => {
            let ticket = ticket.ticket();
            result.into_owner_result(ticket.identity(), ticket.revision(), reservation)
        }
        None => reservation.hold(result),
    };
    (
        PickCommit {
            generation,
            request_id,
            scope,
            job,
            ticket,
            posted,
            pick_receipt,
        },
        owner,
    )
}

fn set_active_owner_result_full(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    identity: &PickIdentity,
    full: bool,
) -> bool {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(active) = all
        .get_mut(name)
        .and_then(|bot| bot.aux.bank_pick.current.as_mut())
        .filter(|active| active_ticket_matches(active, identity))
    else {
        return false;
    };
    let first_refusal = full && !active.owner_result_full;
    active.owner_result_full = full;
    first_refusal
}

fn bank_pick_result_within_bound(bytes: usize) -> bool {
    bytes <= nav_planner::producer::OWNER_RESULT_MAX_BYTES
}

fn bank_pick_result_bytes(result: &PickResult) -> Option<usize> {
    result
        .owner_result_bytes()
        .filter(|&bytes| bank_pick_result_within_bound(bytes))
}

pub(crate) fn bank_pick_terminal(
    ticket: WorkTicket<BankPickSpec>,
    shared: &Arc<parking_lot::Mutex<WorkService>>,
) -> Option<BankPickTerminal> {
    let service = shared.lock();
    Some(match service.borrow_terminal(&ticket) {
        Ok(None) => BankPickTerminal::Pending,
        Ok(Some(Settlement::Completed(result))) => bank_pick_result_bytes(result).map_or(
            BankPickTerminal::InvalidResultSize,
            BankPickTerminal::Completed,
        ),
        Ok(Some(Settlement::Failed(_))) => BankPickTerminal::Failed,
        Ok(Some(Settlement::Cancelled(_))) => BankPickTerminal::Cancelled,
        Err(error) => BankPickTerminal::LedgerError(error),
    })
}

pub(crate) fn publish_pending_inline(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
) {
    let pending = navs
        .lock()
        .expect("navigation state mutex is not poisoned")
        .get_mut(name)
        .and_then(|bot| bot.aux.bank_pick.pending_inline.take());
    let Some(pending) = pending else {
        return;
    };
    let Some(bytes) = pending.result.owner_result_bytes() else {
        restore_pending_inline(navs, name, pending);
        return;
    };
    match nav_planner::producer::OwnerResultLedger::shared().try_reserve_bytes(bytes) {
        Ok(reservation) => {
            let (commit, owner) = pending_owner_result(*pending, reservation);
            apply_bank_pick_result(navs, name, commit, owner);
        }
        Err(nav_planner::producer::OwnerResultRefusal::Full { .. })
        | Err(nav_planner::producer::OwnerResultRefusal::TooLarge { .. })
        | Err(nav_planner::producer::OwnerResultRefusal::SizeOverflow) => {
            restore_pending_inline(navs, name, pending);
        }
    }
}

fn settle_expired_timeout(pick: &mut BankPickState, job: BankPickJob, scope: Scope) {
    let result = if job.request.service.is_some() {
        PickResult::service(ServicePickOutcome::NotSettled)
    } else if job.request.native.is_some() {
        PickResult::incomplete(BANK_SELECTION_TIMEOUT_DETAIL, None)
    } else {
        let index = job.request.first();
        let kind = if index.is_none() {
            PickKind::NoCandidate
        } else {
            PickKind::AirFallback
        };
        PickResult::plain(index, None, kind)
    };
    pick.cancel_active(Cancellation::Superseded);
    pick.pending_inline = Some(Box::new(job.pending_inline(scope, result)));
}

pub(crate) fn expire_bank_pick_deadline(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    now: Instant,
) {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get_mut(name) else {
        return;
    };
    let pick = &mut bot.aux.bank_pick;
    let Some(active) = pick.current.as_mut() else {
        return;
    };
    if !active.deadline.is_some_and(|deadline| now >= deadline) {
        return;
    }
    active.deadline = None;
    active
        .job
        .request
        .timeout_fallback
        .store(true, Ordering::Release);
    if active.ticket.is_none() && active.job.request.walk_generation.is_none() {
        let job = active.job.clone();
        let scope = active.scope;
        settle_expired_timeout(pick, job, scope);
    }
}

/// Whether the commit's ticket still matches the active pick (or the active
/// pick is gone, for an unticketed commit).
fn commit_is_current(bot: &crate::NavBot, commit: &PickCommit) -> bool {
    let pick = &bot.aux.bank_pick;
    if pick.generation != commit.generation {
        return false;
    }
    match commit.ticket {
        Some(ticket) => pick.current.as_ref().is_some_and(|active| {
            active_ticket_matches(
                active,
                &PickIdentity {
                    scope: commit.scope,
                    generation: commit.generation,
                    request_id: commit.request_id,
                    ticket: ticket.ticket(),
                },
            )
        }),
        None => pick.current.is_none(),
    }
}

/// Hand over a walking pick's route, if the job is a current walking request.
/// Returns `None` when the job is not a walking pick; `Some(false)` when the
/// route was rejected; `Some(true)` when the route was applied. An owned plan
/// without a ticket aborts the whole apply (`None` inside `ApplyRoute`).
enum ApplyRoute {
    Rejected,
    Applied,
    Abort,
}

fn handover_walk_route(
    bot: &mut crate::NavBot,
    job: &BankPickJob,
    commit_ticket: Option<BankPickTicketRef>,
    owner: &Arc<nav_planner::producer::OwnerResult<PickResult>>,
) -> ApplyRoute {
    let route_generation = job
        .request
        .walk_generation
        .expect("the job was filtered to walking requests above");
    let route_is_current = route_generation == bot.route_generation
        && bot.walk_request_id == 0
        && bot.requested_route
            == job
                .request
                .first()
                .map(|index| job.request.route_key(index));
    if !route_is_current {
        return ApplyRoute::Rejected;
    }
    let applied = if let Some(plan) = owner.value().plan.as_ref() {
        let Some(ticket_ref) = commit_ticket else {
            return ApplyRoute::Abort;
        };
        let ticket = ticket_ref.ticket();
        let custody: Arc<dyn std::any::Any + Send + Sync> = owner.clone();
        let route = crate::walk_plan::RoutePath::compact(
            plan.lease.clone(),
            job.request.lease.clone(),
            Arc::clone(&custody),
            None,
        );
        bot.publish_compact_route(
            route_generation,
            0,
            ticket.identity(),
            ticket.revision(),
            job.request.opts.allow_teleports,
            script_nav::CompactRouteHandover {
                route,
                pending: None,
                custody,
                quest_evidence: job.request.state.quest_evidence.clone(),
                bypass_quest: job.request.state.bypass_quest.clone(),
            },
        )
    } else {
        bot.publish_route(
            route_generation,
            0,
            job.request.opts.allow_teleports,
            super::RouteOutcome::NoPath,
        );
        true
    };
    if applied {
        ApplyRoute::Applied
    } else {
        ApplyRoute::Rejected
    }
}

fn apply_bank_pick_result(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    commit: PickCommit,
    owner: Arc<nav_planner::producer::OwnerResult<PickResult>>,
) {
    drain_bank_pick_retired_owner(navs, name);
    let mut completed_active = None;
    let mut retired_owner = None;
    let mut route_rejected = false;
    {
        let mut all = navs.lock().expect("navigation state mutex is not poisoned");
        let Some(bot) = all.get_mut(name) else {
            return;
        };
        if !commit_is_current(bot, &commit) {
            return;
        }
        if let Some(job) = commit
            .job
            .as_ref()
            .filter(|job| job.request.walk_generation.is_some())
        {
            match handover_walk_route(bot, job, commit.ticket, &owner) {
                ApplyRoute::Rejected => route_rejected = true,
                ApplyRoute::Applied => {}
                ApplyRoute::Abort => return,
            }
        }
        let pick = &mut bot.aux.bank_pick;
        if !ticket_settles_current(pick, &commit) {
            return;
        }
        if commit.ticket.is_some() {
            completed_active = pick.current.take();
        }
        if !route_rejected {
            retired_owner = apply_commit_outputs(pick, commit.posted, commit.pick_receipt, &owner);
        }
    }
    drop(completed_active);
    drop(retired_owner);
    if route_rejected {
        drop(owner);
        return;
    }
    log_admission(name, commit.job.as_ref(), &owner);
    drain_bank_pick_cancellation(navs, name);
}

/// Whether the commit's ticket still matches the active pick; an unticketed
/// commit settles without a match check.
fn ticket_settles_current(pick: &BankPickState, commit: &PickCommit) -> bool {
    let Some(ticket_ref) = commit.ticket else {
        return true;
    };
    let ticket = ticket_ref.ticket();
    pick.current.as_ref().is_some_and(|active| {
        active_ticket_matches(
            active,
            &PickIdentity {
                scope: commit.scope,
                generation: commit.generation,
                request_id: commit.request_id,
                ticket,
            },
        )
    })
}

/// Retires the owner result and applies the commit's posted frame and receipt.
/// The caller skips this when the walk-route handover rejected the result.
fn apply_commit_outputs(
    pick: &mut BankPickState,
    posted: Option<BankSelectionInput>,
    pick_receipt: Option<HostPickReceipt>,
    owner: &Arc<nav_planner::producer::OwnerResult<PickResult>>,
) -> Option<Arc<nav_planner::producer::OwnerResult<PickResult>>> {
    let retired_owner = pick.owner_result.replace(Arc::clone(owner));
    if let Some(posted) = posted {
        pick.posted = posted;
    }
    if let Some(pick_receipt) = pick_receipt {
        pick.pick_receipt = pick_receipt;
    }
    retired_owner
}

fn log_admission(
    name: &str,
    commit_job: Option<&BankPickJob>,
    owner: &Arc<nav_planner::producer::OwnerResult<PickResult>>,
) {
    if let Some((assessment, native)) = owner
        .value()
        .assessment
        .as_deref()
        .zip(commit_job.and_then(|job| job.request.native.as_ref()))
    {
        if native.authority.live() {
            admission::log(Some(name), assessment, native.admission.compat_v1);
        }
    }
}

fn active_bank_pick_is_current(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    identity: &PickIdentity,
) -> bool {
    navs.lock()
        .expect("navigation state mutex is not poisoned")
        .get(name)
        .and_then(|bot| bot.aux.bank_pick.current.as_ref())
        .is_some_and(|active| active_ticket_matches(active, identity))
}

fn reserve_bank_pick_result(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    identity: &PickIdentity,
    bytes: usize,
    ledger: &nav_planner::producer::OwnerResultLedger,
) -> Option<nav_planner::producer::OwnerResultReservation> {
    if !active_bank_pick_is_current(navs, name, identity) {
        return None;
    }
    match ledger.try_reserve_bytes(bytes) {
        Ok(reservation) => {
            set_active_owner_result_full(navs, name, identity, false);
            Some(reservation)
        }
        Err(nav_planner::producer::OwnerResultRefusal::Full { .. }) => {
            set_active_owner_result_full(navs, name, identity, true);
            None
        }
        Err(nav_planner::producer::OwnerResultRefusal::TooLarge { .. })
        | Err(nav_planner::producer::OwnerResultRefusal::SizeOverflow) => {
            if retire_active_bank_pick(navs, name, identity) {
                api::host_log!(
                    api::hostlog::Category::NavEvent,
                    api::hostlog::Level::Error,
                    slot = name,
                    "bank pick result exceeds its per-result bound or overflows size accounting"
                );
            }
            None
        }
    }
}

pub(crate) fn retire_active_bank_pick(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    identity: &PickIdentity,
) -> bool {
    let retired = {
        let mut all = navs.lock().expect("navigation state mutex is not poisoned");
        let Some(bot) = all.get_mut(name) else {
            return false;
        };
        if bot
            .aux
            .bank_pick
            .current
            .as_ref()
            .is_some_and(|active| active_ticket_matches(active, identity))
        {
            bot.aux.bank_pick.current.take()
        } else {
            None
        }
    };
    let removed = retired.is_some();
    drop(retired);
    removed
}

fn publish_work_pick_result(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    identity: PickIdentity,
    job: BankPickJob,
    result: PickResult,
    reservation: nav_planner::producer::OwnerResultReservation,
) {
    let mut pending = job.pending_inline(identity.scope, result);
    pending.ticket = Some(BankPickTicketRef::from_ticket(identity.ticket));
    let (commit, owner) = pending_owner_result(pending, reservation);
    apply_bank_pick_result(navs, name, commit, owner);
}

fn unsettled_failed_result(job: &BankPickJob) -> PickResult {
    if job.request.service.is_some() {
        PickResult::service(ServicePickOutcome::NotSettled)
    } else if job.request.native.is_some() {
        PickResult::incomplete("bank selection work did not settle", None)
    } else {
        PickResult::plain(None, None, PickKind::NoCandidate)
    }
}

fn publish_failed_bank_pick(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    identity: PickIdentity,
    job: BankPickJob,
    ledger: &nav_planner::producer::OwnerResultLedger,
) {
    let result = unsettled_failed_result(&job);
    let Some(bytes) = result.owner_result_bytes() else {
        return;
    };
    let Some(reservation) = reserve_bank_pick_result(navs, name, &identity, bytes, ledger) else {
        return;
    };
    publish_work_pick_result(navs, name, identity, job, result, reservation);
}

pub(crate) fn consume_failed_bank_pick(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    identity: PickIdentity,
    job: BankPickJob,
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    ledger: &nav_planner::producer::OwnerResultLedger,
) {
    let is_service = job.request.service.is_some();
    let result = unsettled_failed_result(&job);
    let Some(bytes) = result.owner_result_bytes() else {
        return;
    };
    let Some(reservation) = reserve_bank_pick_result(navs, name, &identity, bytes, ledger) else {
        return;
    };
    let settlement = {
        let mut service = shared.lock();
        service.consume(&identity.ticket)
    };
    match settlement {
        Ok(Settlement::Failed(_)) => {
            publish_work_pick_result(navs, name, identity, job, result, reservation);
        }
        Ok(Settlement::Cancelled(_)) if is_service => {
            drop(reservation);
            let _ = retire_active_bank_pick(navs, name, &identity);
        }
        Ok(Settlement::Cancelled(_)) => {
            publish_work_pick_result(navs, name, identity, job, result, reservation);
        }
        Ok(Settlement::Completed(_)) => {
            drop(reservation);
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Error,
                slot = name,
                "bank pick terminal changed after failure observation"
            );
            let _ = retire_active_bank_pick(navs, name, &identity);
        }
        Err(error) => {
            drop(reservation);
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Warn,
                slot = name,
                "bank pick terminal could not be consumed: {error:?}"
            );
            let _ = retire_active_bank_pick(navs, name, &identity);
        }
    }
}

pub(crate) fn consume_completed_bank_pick(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    scope: Scope,
    completed: CompletedPick,
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    ledger: &nav_planner::producer::OwnerResultLedger,
) {
    let CompletedPick { job, ticket, bytes } = completed;
    let identity = PickIdentity {
        scope,
        generation: job.generation,
        request_id: job.request.request_id,
        ticket,
    };
    let Some(reservation) = reserve_bank_pick_result(navs, name, &identity, bytes, ledger) else {
        return;
    };
    let settlement = {
        let mut service = shared.lock();
        service.consume(&identity.ticket)
    };
    match settlement {
        Ok(Settlement::Completed(result)) if result.owner_result_bytes() == Some(bytes) => {
            publish_work_pick_result(navs, name, identity, job, result, reservation);
        }
        Ok(Settlement::Completed(_)) => {
            drop(reservation);
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Error,
                slot = name,
                "bank pick result size changed between borrow and consume"
            );
            let _ = retire_active_bank_pick(navs, name, &identity);
        }
        Ok(Settlement::Failed(_)) => {
            drop(reservation);
            publish_failed_bank_pick(navs, name, identity, job, ledger);
        }
        Ok(Settlement::Cancelled(_)) if job.request.service.is_some() => {
            drop(reservation);
            let _ = retire_active_bank_pick(navs, name, &identity);
        }
        Ok(Settlement::Cancelled(_)) => {
            drop(reservation);
            publish_failed_bank_pick(navs, name, identity, job, ledger);
        }
        Err(error) => {
            drop(reservation);
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Warn,
                slot = name,
                "bank pick terminal could not be consumed: {error:?}"
            );
            let _ = retire_active_bank_pick(navs, name, &identity);
        }
    }
}
