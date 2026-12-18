//! Queueing and driving of inspection submissions.

use crate::script_runtime::route_inspect::capture::InspectCapture;
use crate::script_runtime::route_inspect::job::InspectJob;
use crate::script_runtime::route_inspect::nav::PendingInspect;
use crate::script_runtime::route_inspect::poll::refuse_locked;
use crate::script_runtime::route_inspect::submission::InspectSubmission;
use crate::script_runtime::route_inspect::terminal::InspectTerminal;
use crate::script_runtime::route_inspect::{
    inspection_work_service, InspectTicketRef, InspectWorkFamily, MAX_AVOID,
};
use crate::script_runtime::{try_clone_world_state, NavBot};
use api::identity::{Cancellation, Scope};
use api::obj_names::ObjNames;
use api::process_condition::ProcessConditions;
use api::snapshot::WorldTile;
use api::work::{SubmissionRefusal, WorkAdmission, WorkTicket};
use client_adapter::config::Cache;
use nav_planner::bank_fetch::BankRows;
use nav_planner::router::{AvoidRect, FindOptions};
use nav_planner::world::NavWorld;
use nav_planner::world_state::WorldState;
use nav_planner::zones::ZoneExempt;
use script::work_admission::cancellation::WorkCancellation;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(in crate::script_runtime) struct InspectRequest {
    pub from: WorldTile,
    pub to: WorldTile,
    pub allow_teleports: bool,
    pub allow_wilderness: bool,
    pub allow_bank_fetch: bool,
    pub max_expansions: Option<u64>,
    pub zones: ZoneExempt,
    pub avoid: Vec<AvoidRect>,
    pub request_id: u64,
    pub invalid_args: bool,
    pub state_capture_failed: bool,
}

pub(in crate::script_runtime) fn validate_request(
    from: WorldTile,
    to: WorldTile,
    avoid: &[AvoidRect],
) -> Result<(), &'static str> {
    if !(0..=3).contains(&from.level) || !(0..=3).contains(&to.level) {
        return Err("invalid-args");
    }
    if avoid.len() > MAX_AVOID {
        return Err("invalid-args");
    }
    for rect in avoid {
        if rect.min_x > rect.max_x || rect.min_z > rect.max_z {
            return Err("invalid-args");
        }
        if let Some(level) = rect.level {
            if !(0..=3).contains(&level) {
                return Err("invalid-args");
            }
        }
    }
    Ok(())
}

/// The slot's independent fact owners an admitted inspection captures.
pub(in crate::script_runtime) struct InspectOwners {
    pub(in crate::script_runtime) bank: BankRows,
    pub(in crate::script_runtime) cache: Option<Arc<Cache>>,
    pub(in crate::script_runtime) obj_names: Option<Arc<ObjNames>>,
}

/// Share the immutable observe-time facts with an admitted inspection.
pub(in crate::script_runtime) fn queue_inspect_shared(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    world: &Option<Arc<NavWorld>>,
    state: Option<&Arc<WorldState>>,
    owners: InspectOwners,
    req: InspectRequest,
) {
    queue_inspect_captured(navs, name, world, state.cloned(), owners, req);
}

pub(in crate::script_runtime::route_inspect) fn queue_inspect_captured(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    world: &Option<Arc<NavWorld>>,
    state: Option<Arc<WorldState>>,
    owners: InspectOwners,
    req: InspectRequest,
) {
    let Some(world) = world.clone() else {
        refuse_without_world(navs, name, &req);
        return;
    };
    let lease = nav_planner::producer::lease(&world);
    let Some((generation, revision, opts, lease)) = reserve_admission(navs, name, &req, lease)
    else {
        return;
    };
    let mut state = state.unwrap_or_else(|| Arc::new(WorldState::empty()));
    if opts.allow_bank_fetch && Arc::get_mut(&mut state).is_none() {
        state = match try_clone_world_state(&state) {
            Ok(state) => Arc::new(state),
            Err(_) => {
                refuse_current(navs, name, req.request_id, generation, "spawn-failed");
                return;
            }
        };
    }
    let InspectOwners {
        bank,
        cache,
        obj_names,
    } = owners;
    let capture = InspectCapture {
        request_id: req.request_id,
        generation,
        revision,
        world,
        lease,
        state,
        bank_origin: bank.origin,
        bank: bank.rows,
        from: req.from,
        to: req.to,
        max_expansions: req
            .max_expansions
            .map(|limit| usize::try_from(limit).unwrap_or(usize::MAX))
            .unwrap_or(nav_planner::router::NODE_BUDGET)
            .min(nav_planner::router::NODE_BUDGET),
        opts,
        avoid: req.avoid,
        cache,
        obj_names,
        #[cfg(test)]
        search_budget_strict: None,
        #[cfg(test)]
        search_budget_stand: None,
        #[cfg(test)]
        search_budget_post: None,
    };
    let (submission, preflights) = match InspectSubmission::for_capture(name, &capture) {
        Ok(preflight) => preflight,
        Err(_) => {
            refuse_current(navs, name, req.request_id, generation, "spawn-failed");
            return;
        }
    };
    let pending = Box::new(PendingInspect {
        job: Some(InspectJob::new(name, capture, preflights)),
        submission,
    });
    if install_pending(navs, name, req.request_id, generation, pending) {
        drive_pending(navs, name);
    }
}

/// Refuses a request that arrived before its world graph was captured.
fn refuse_without_world(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    req: &InspectRequest,
) {
    let mut all = navs
        .lock()
        .expect("inspection navigation state mutex poisoned");
    let bot = all.entry(name.to_string()).or_default();
    if !admission_gate(bot, req.request_id) {
        return;
    }
    let reason = if req.state_capture_failed {
        "spawn-failed"
    } else if invalid_request(req) {
        "invalid-args"
    } else {
        "missing-graph"
    };
    refuse_locked(bot, req.request_id, reason);
}

/// Checks the bot's admission state, then reserves the revision, options and
/// lease for a request in the world's graph.
fn reserve_admission<L, E>(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    req: &InspectRequest,
    lease: Result<L, E>,
) -> Option<(u64, api::work::InputRevision, FindOptions, L)> {
    let mut all = navs
        .lock()
        .expect("inspection navigation state mutex poisoned");
    let bot = all.entry(name.to_string()).or_default();
    if !admission_gate(bot, req.request_id) {
        return None;
    }
    let refusal = if req.state_capture_failed {
        Some("spawn-failed")
    } else if invalid_request(req) {
        Some("invalid-args")
    } else {
        None
    };
    if let Some(reason) = refusal {
        refuse_locked(bot, req.request_id, reason);
        return None;
    }
    let lease = match lease {
        Ok(lease) => lease,
        Err(_) => {
            refuse_locked(bot, req.request_id, "missing-graph");
            return None;
        }
    };
    let generation = bot.aux.inspect.generation;
    let Some(revision) = bot.aux.inspect.next_revision() else {
        refuse_locked(bot, req.request_id, "spawn-failed");
        return None;
    };
    let mut opts = FindOptions {
        allow_teleports: req.allow_teleports,
        allow_wilderness: req.allow_wilderness,
        allow_bank_fetch: req.allow_bank_fetch,
        zones: req.zones,
        ..FindOptions::default()
    };
    if let Some(essence) = bot.traveller.essence() {
        opts.essence = Some(essence);
    }
    Some((generation, revision, opts, lease))
}

/// Rejects a duplicate request, or one the bot cannot admit, and records the
/// refusal. Returns `true` when the request may proceed.
fn admission_gate(bot: &mut NavBot, request_id: u64) -> bool {
    if bot.aux.inspect.is_duplicate(request_id) {
        return false;
    }
    if !bot.aux.inspect.can_admit(bot.aux.inspect.pending.is_some()) {
        bot.aux.inspect.refuse_unreserved(request_id);
        return false;
    }
    true
}

fn invalid_request(req: &InspectRequest) -> bool {
    req.invalid_args
        || req.max_expansions.is_some_and(|limit| limit == 0)
        || validate_request(req.from, req.to, &req.avoid).is_err()
}

/// Installs `pending` as the bot's next inspection. Returns `true` when the
/// caller should drive the queue.
fn install_pending(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    request_id: u64,
    generation: u64,
    pending: Box<PendingInspect>,
) -> bool {
    let replaced = {
        let mut all = navs
            .lock()
            .expect("inspection navigation state mutex poisoned");
        let bot = all.entry(name.to_string()).or_default();
        if bot.aux.inspect.generation != generation || bot.aux.inspect.is_duplicate(request_id) {
            return false;
        }
        if !bot.aux.inspect.can_admit(bot.aux.inspect.pending.is_some()) {
            bot.aux.inspect.refuse_unreserved(request_id);
            return false;
        }
        let replaced = bot.aux.inspect.pending.take();
        if let Some(old) = replaced.as_ref() {
            let old_capture = old.capture_ref();
            bot.aux.inspect.note_replaced(old_capture.request_id);
            bot.aux.inspect.publish(InspectTerminal::refusal(
                old_capture.request_id,
                old_capture.generation,
                "stale",
            ));
        }
        if request_id != 0 {
            bot.aux.inspect.accepted_id = request_id;
        }
        bot.aux.inspect.live_world = Some(Arc::clone(&pending.capture_ref().world));
        bot.aux.inspect.pending_id = request_id;
        bot.aux.inspect.pending = Some(pending);
        replaced
    };
    drop(replaced);
    true
}

pub(in crate::script_runtime::route_inspect) enum SubmitAttempt {
    Accepted {
        ticket: WorkTicket<InspectWorkFamily>,
        cancellation: Option<WorkCancellation<InspectWorkFamily>>,
    },
    Full(Box<PendingInspect>),
    Failed(Box<PendingInspect>),
}

pub(in crate::script_runtime::route_inspect) fn refuse_current(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    request_id: u64,
    generation: u64,
    reason: &'static str,
) {
    let mut all = navs
        .lock()
        .expect("inspection navigation state mutex poisoned");
    let Some(bot) = all.get_mut(name) else {
        return;
    };
    if bot.aux.inspect.generation != generation || bot.aux.inspect.is_duplicate(request_id) {
        return;
    }
    if bot.aux.inspect.can_admit(bot.aux.inspect.pending.is_some()) {
        refuse_locked(bot, request_id, reason);
    } else {
        bot.aux.inspect.refuse_unreserved(request_id);
    }
}

pub(super) fn drive_pending(navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>, name: &str) {
    let Some((pending, generation, request_id, world)) = claim_pending(navs, name) else {
        return;
    };
    let attempt = submit_pending(pending);
    let (late_cancellation, discard) =
        settle_submission(navs, name, (generation, request_id, world), attempt);
    drop((late_cancellation, discard));
}

/// Takes the next pending inspection when the bot is idle, marking it submitting.
fn claim_pending(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
) -> Option<(Box<PendingInspect>, u64, u64, std::sync::Weak<NavWorld>)> {
    let mut all = navs
        .lock()
        .expect("inspection navigation state mutex poisoned");
    let bot = all.get_mut(name)?;
    if bot.aux.inspect.active_ticket.is_some()
        || bot.aux.inspect.polling
        || bot.aux.inspect.submitting
    {
        return None;
    }
    let pending = bot.aux.inspect.pending.take()?;
    let capture = pending.capture_ref();
    let request_id = capture.request_id;
    let generation = capture.generation;
    let world = Arc::downgrade(&capture.world);
    bot.aux.inspect.pending_id = 0;
    bot.aux.inspect.submitting_id = request_id;
    bot.aux.inspect.submitting = true;
    bot.aux.inspect.executing = true;
    Some((pending, generation, request_id, world))
}

/// Submits a claimed inspection to WorkAdmission, outside the navigation lock.
fn submit_pending(mut pending: Box<PendingInspect>) -> SubmitAttempt {
    let Ok(service) = inspection_work_service() else {
        return SubmitAttempt::Failed(pending);
    };
    let mut admitted = service.lock();
    let Ok(identity) = admitted.mint_identity(Scope::Process, None) else {
        return SubmitAttempt::Failed(pending);
    };
    let conditions = ProcessConditions::new(admitted.incarnation());
    let submission = pending.submission;
    let job = pending
        .job
        .take()
        .expect("pending inspection submits its job once");
    match admitted.try_submit::<InspectWorkFamily, _>(identity, &submission, job, &conditions) {
        Ok(ticket) => {
            let cancellation = admitted.cancellation_handle(ticket).ok();
            if cancellation.is_none() {
                let _ = admitted.abandon(ticket, Cancellation::ScopeInvalidated);
            }
            SubmitAttempt::Accepted {
                ticket,
                cancellation,
            }
        }
        Err(refused) => {
            let (refusal, job) = refused.into_parts();
            pending.job = Some(job);
            if refusal == SubmissionRefusal::Full {
                SubmitAttempt::Full(pending)
            } else {
                SubmitAttempt::Failed(pending)
            }
        }
    }
}

type Settled = (
    Option<WorkCancellation<InspectWorkFamily>>,
    Option<Box<PendingInspect>>,
);

/// Applies a submit result under the navigation lock and returns the values to
/// drop after the lock is released.
fn settle_submission(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    (generation, request_id, world): (u64, u64, std::sync::Weak<NavWorld>),
    attempt: SubmitAttempt,
) -> Settled {
    let mut all = navs
        .lock()
        .expect("inspection navigation state mutex poisoned");
    let Some(bot) = all.get_mut(name) else {
        return discard_attempt(attempt);
    };
    if bot.aux.inspect.generation != generation || bot.aux.inspect.submitting_id != request_id {
        if bot.aux.inspect.submitting_id == request_id {
            bot.aux.inspect.submitting = false;
            bot.aux.inspect.submitting_id = 0;
            bot.aux.inspect.executing = bot.aux.inspect.active_ticket.is_some();
        }
        return discard_attempt(attempt);
    }
    bot.aux.inspect.submitting = false;
    bot.aux.inspect.submitting_id = 0;
    settle_current(bot, (generation, request_id, world), attempt)
}

/// A submit result the bot no longer needs: an accepted ticket hands back its
/// cancellation, and a refused job is dropped.
fn discard_attempt(attempt: SubmitAttempt) -> Settled {
    match attempt {
        SubmitAttempt::Accepted { cancellation, .. } => (cancellation, None),
        SubmitAttempt::Full(pending) | SubmitAttempt::Failed(pending) => (None, Some(pending)),
    }
}

/// Records a submit result for the bot's current generation.
fn settle_current(
    bot: &mut NavBot,
    (generation, request_id, world): (u64, u64, std::sync::Weak<NavWorld>),
    attempt: SubmitAttempt,
) -> Settled {
    match attempt {
        SubmitAttempt::Accepted {
            ticket,
            cancellation,
        } => {
            bot.aux.inspect.active_ticket = Some(InspectTicketRef::new(ticket));
            bot.aux.inspect.cancellation = cancellation;
            bot.aux.inspect.active_world = Some(world);
            bot.aux.inspect.active_generation = Some(generation);
            bot.aux.inspect.running_id = request_id;
            bot.aux.inspect.executing = true;
            (None, None)
        }
        SubmitAttempt::Full(pending) => {
            let discard = if bot.aux.inspect.pending.is_none() {
                bot.aux.inspect.pending_id = pending.capture_ref().request_id;
                bot.aux.inspect.pending = Some(pending);
                None
            } else {
                let old = pending.capture_ref();
                bot.aux.inspect.note_replaced(old.request_id);
                bot.aux.inspect.publish(InspectTerminal::refusal(
                    old.request_id,
                    old.generation,
                    "stale",
                ));
                Some(pending)
            };
            bot.aux.inspect.executing = bot.aux.inspect.active_ticket.is_some();
            (None, discard)
        }
        SubmitAttempt::Failed(pending) => {
            let old = pending.capture_ref();
            if bot.aux.inspect.pending.is_some() {
                bot.aux.inspect.note_replaced(old.request_id);
                bot.aux.inspect.publish(InspectTerminal::refusal(
                    old.request_id,
                    old.generation,
                    "stale",
                ));
            } else if old.request_id != 0 {
                bot.aux.inspect.publish(InspectTerminal::refusal(
                    old.request_id,
                    old.generation,
                    "spawn-failed",
                ));
            }
            bot.aux.inspect.executing = bot.aux.inspect.active_ticket.is_some();
            (None, Some(pending))
        }
    }
}
