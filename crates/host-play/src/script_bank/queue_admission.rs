//! Bank-pick admission pipeline: builds the bounded request for one frame's
//! bank pick, admits it against the world's named-bank facts, and hands the
//! resulting work to the submission side. Split from `queue.rs` (which keeps
//! the scoped entry points) so the admission pipeline stays reviewable.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use crate::admission::Admission;
use api::identity::Scope;
use api::snapshot::{GameSnapshot, WorldTile};
use nav_planner::contract::NavLease;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use script::native_bank::ServicePickOutcome;

use super::candidates::{bank_candidates, near_bank, no_target_outcome, service_candidates};
use super::poll::poll_bank_pick;
use super::queue::BankSlot;
use super::queue_request::{
    admit_without_facts, begin_pick_request, build_request, pending_service_pick, pick_facts,
    service_pick_context, RequestBuild,
};
use super::queue_submission::{
    drain_bank_pick_cancellation, drain_bank_pick_retired_owner, submit_pending_bank_pick,
};
use super::request::{BankCandidates, BankPickRequest, BankQueue, ServiceRows};
use super::result::{PickKind, PickResult};
use super::script_nav;
use super::state::{
    ActivePick, BankPickJob, BankPickState, NativeBankPickInput, NativePickContext,
    NativeServicePickInput,
};
use super::worker::BankPickWorkerJob;
use super::BANK_SELECTION_WINDOW;

fn settle_inline_service(
    pick: &mut BankPickState,
    generation: u64,
    request_id: u64,
    scope: Scope,
    service: NativeServicePickInput,
    outcome: ServicePickOutcome,
) {
    pick.pending_inline = Some(Box::new(pending_service_pick(
        generation,
        request_id,
        scope,
        service_pick_context(service),
        outcome,
    )));
}

fn admitted_state<'a>(
    world: &'a Arc<NavWorld>,
    quest_context: Option<&script_nav::RouteQuestContext>,
    snapshot: &GameSnapshot,
    native: Option<&NativeBankPickInput>,
    service_reserve: i32,
    state: Arc<WorldState>,
) -> Option<(&'a Arc<NavWorld>, Arc<WorldState>)> {
    let evidence = script_nav::captured_service_quests(
        quest_context,
        snapshot,
        native.map(|native| native.evidence),
    );
    let patched = if native.is_some() {
        script_nav::patch_bank_quest_evidence(state, evidence, quest_context)
    } else {
        script_nav::patch_route_quest_evidence(state, evidence)
            .and_then(|state| script_nav::patch_route_coin_reserve(state, service_reserve))
    };
    patched.ok().map(|state| (world, state))
}

/// Admits the world state for a pick that has both a world and a lease.
/// Returns `None` when there is neither service input nor named-bank facts
/// (nothing to admit against), mirroring the inline closure it replaces.
fn admit_world_state<'a>(
    world: Option<&'a Arc<NavWorld>>,
    lease: Option<&NavLease>,
    frame: AdmissionFrame<'_>,
    native: Option<&NativeBankPickInput>,
    service: Option<&NativeServicePickInput>,
    facts_none: bool,
) -> Option<(&'a Arc<NavWorld>, Arc<WorldState>)> {
    let world = world?;
    lease?;
    if service.is_none() && facts_none {
        return None;
    }
    let state = frame
        .state
        .cloned()
        .unwrap_or_else(|| Arc::new(WorldState::empty()));
    let reserve = service.map_or(0, |input| input.authority.route_coin_reserve());
    admitted_state(
        world,
        frame.quest_context,
        frame.snapshot,
        native,
        reserve,
        state,
    )
}

/// The observe-frame pieces `admit_world_state` patches into an admitted
/// world state: the cached state, the snapshot and the quest context.
struct AdmissionFrame<'f> {
    state: Option<&'f Arc<WorldState>>,
    snapshot: &'f GameSnapshot,
    quest_context: Option<&'f script_nav::RouteQuestContext>,
}

fn walk_pick_generation(
    bot: &mut crate::NavBot,
    walking: bool,
    first: Option<usize>,
) -> Option<u64> {
    if walking && first.is_some() {
        bot.route_generation = bot.route_generation.wrapping_add(1);
        bot.walk_request_id = 0;
        bot.supersede_walk_route_work();
        Some(bot.route_generation)
    } else {
        None
    }
}

fn near_candidate_index(request: &BankPickRequest, first: Option<usize>) -> Option<usize> {
    if request.allow_air_fallback() {
        request
            .order
            .iter()
            .find(|candidate| candidate.access.is_some())
            .map(|candidate| candidate.index)
    } else {
        first
    }
}

fn near_pick(request: &BankPickRequest, from: WorldTile, near_index: Option<usize>) -> bool {
    request.service.is_none()
        && (request.native.is_none()
            || request.native.as_ref().is_some_and(|native| {
                native.allow_air_fallback && !native.admission.decision.enforce
            }))
        && near_index.is_some_and(|index| near_bank(from, request.route_target(index)))
}

/// `state` borrows the observe frame's immutable gating facts.
/// Requests share that backing when no service-evidence patch is needed.
/// A patch uses a fallible private copy and never changes the cached base.
/// Allocation refusal follows the existing no-candidate admission path.
pub(crate) fn queue_bank(
    slot: BankSlot<'_>,
    queue: BankQueue,
    native: Option<NativeBankPickInput>,
    prereq_allow: Option<script::native::PrereqAllow>,
    mut service: Option<NativeServicePickInput>,
) -> bool {
    let BankSlot {
        navs,
        name,
        scope,
        world,
        state,
        snapshot,
    } = slot;
    let BankQueue {
        from,
        mut opts,
        admission,
        request_id,
        preferences,
        fishing_base,
        walking,
    } = queue;
    let queued_at = Instant::now();
    drain_bank_pick_cancellation(navs, name);
    drain_bank_pick_retired_owner(navs, name);
    let lease = match world.as_ref() {
        Some(world) => match nav_planner::producer::lease(world) {
            Ok(lease) => Some(lease),
            Err(error) => {
                api::host_log!(
                    api::hostlog::Category::NavEvent,
                    api::hostlog::Level::Error,
                    slot = name,
                    "bank pick navigation lease refused: {error}"
                );
                if service.is_none() && native.is_none() {
                    return false;
                }
                None
            }
        },
        None => None,
    };
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let bot = all.entry(name.to_string()).or_default();
    if walking {
        if bot.bank_fetch.is_some() {
            return false;
        }
        if let Some(active) = &bot.bank_pick.current {
            match active.job.request.walk_generation {
                None => return false,
                Some(generation) if generation == bot.route_generation => return true,
                Some(_) => {}
            }
        }
    } else if native.is_none() && (request_id == 0 || request_id <= bot.bank_pick.last_id) {
        return false;
    }
    let preferences = if walking {
        bot.bank_preferences
    } else {
        preferences
    };
    let service_exclusions = service
        .as_ref()
        .and_then(|_| bot.requested_exclusions.clone());

    let pick = &mut bot.bank_pick;
    let Some(generation) = pick.advance_generation() else {
        api::host_log!(
            api::hostlog::Category::NavEvent,
            api::hostlog::Level::Error,
            slot = name,
            "bank pick generation exhausted"
        );
        return false;
    };
    begin_pick_request(pick, request_id, walking, &native);
    let facts = pick_facts(&native, &service, world);
    #[cfg(test)]
    let facts = if native.is_none() && service.is_none() {
        pick.facts.clone().or(facts)
    } else {
        facts
    };
    if let Some(input) = service.as_ref() {
        if input.request.kind != input.request.facts.kind()
            || world.is_none()
            || lease.is_none()
            || state.is_none()
        {
            let service = service.take().expect("service input is present");
            settle_inline_service(
                pick,
                generation,
                request_id,
                scope,
                service,
                ServicePickOutcome::NotSettled,
            );
            drop(all);
            poll_bank_pick(navs, name, queued_at);
            return false;
        }
    }
    let admitted = admit_world_state(
        world.as_ref(),
        lease.as_ref(),
        AdmissionFrame {
            state,
            snapshot,
            quest_context: bot.quest_context.as_ref(),
        },
        native.as_ref(),
        service.as_ref(),
        facts.is_none(),
    );
    let Some((world, state)) = admitted else {
        if let Some(input) = service.take() {
            settle_inline_service(
                pick,
                generation,
                request_id,
                scope,
                input,
                ServicePickOutcome::NotSettled,
            );
            return stop_after_settle(all, navs, name, queued_at, false);
        }
        admit_without_facts(pick, generation, request_id, scope, &native, walking);
        return stop_after_settle(all, navs, name, queued_at, false);
    };
    let Some(lease) = lease else {
        unreachable!("service requests with no navigation lease were settled inline");
    };
    let from = request_from(service.as_ref(), native.as_ref(), from);
    let candidates = service
        .as_ref()
        .map(|service| service_candidates(world, &service.request));
    let (
        BankCandidates {
            order,
            target_count,
        },
        service_rows,
    ) = match candidates {
        Some(Ok((candidates, rows))) => (candidates, rows),
        Some(Err(outcome)) => {
            let service = service.take().expect("service input is present");
            settle_inline_service(pick, generation, request_id, scope, service, outcome);
            return stop_after_settle(all, navs, name, queued_at, false);
        }
        None => (
            bank_candidates(
                world,
                facts
                    .as_deref()
                    .expect("bank requests retain named-bank facts"),
                from,
                &state,
                preferences,
                fishing_base,
                native.as_ref().map(|native| &native.request),
            ),
            ServiceRows::default(),
        ),
    };
    opts.essence = bot.traveller.essence();
    let first = order.first().map(|candidate| candidate.index);
    let generation = pick.generation;
    let walk_generation = walk_pick_generation(bot, walking, first);
    let allow_mage_wilderness = if walking {
        preferences.use_mage_bank
    } else {
        native
            .as_ref()
            .is_some_and(|input| input.request.allow_mage_wilderness)
    };
    let native_context = native.map(|native| NativePickContext {
        authority: native.authority,
        evidence: native.evidence,
        allow_air_fallback: native.request.allow_air_fallback,
        return_to: native.request.return_to,
        prereq_allow: prereq_allow
            .expect("native admission captures its original prerequisite grants"),
        admission: Admission {
            generation,
            ..admission.expect("native bank request retains its risk admission")
        },
        world: Arc::clone(world),
    });
    let request = build_request(RequestBuild {
        request_id,
        lease,
        facts,
        from,
        opts,
        state,
        order,
        target_count,
        service_rows,
        service_exclusions,
        walk_generation,
        native_context,
        allow_mage_wilderness,
        service,
    });
    let near_index = near_candidate_index(&request, first);
    let near = near_pick(&request, from, near_index);
    let deadline =
        (request.service.is_some() || !near).then_some(queued_at + BANK_SELECTION_WINDOW);
    let job = BankPickJob {
        generation,
        request,
        deadline,
    };
    if job.request.service.is_some() && (first.is_none() || target_count == 0) {
        let outcome = no_target_outcome(job.request.service_rows.unjudged);
        bot.bank_pick.pending_inline = Some(Box::new(
            job.pending_inline(scope, PickResult::service(outcome)),
        ));
        return stop_after_settle(all, navs, name, queued_at, false);
    }
    let native_without_targets =
        job.request.native.is_some() && !job.request.allow_air_fallback() && target_count == 0;
    let inline_kind = inline_pick_kind(InlineKindInputs {
        first,
        native_without_targets,
        near,
        walking,
        target_count,
    });
    if let Some(kind) = inline_kind {
        let index = inline_settle_index(kind, near_index, first);
        bot.bank_pick.pending_inline = Some(Box::new(
            job.pending_inline(scope, PickResult::plain(index, None, kind)),
        ));
        return stop_after_settle(all, navs, name, queued_at, first.is_some());
    }
    if walking {
        bot.requested_route = first.map(|index| job.request.route_key(index));
    }
    let Some((input, preflights)) = job.request.work_input(generation, near, name) else {
        api::host_log!(
            api::hostlog::Category::NavEvent,
            api::hostlog::Level::Warn,
            slot = name,
            "bank pick request exceeds the bounded work charge"
        );
        let result = work_charge_result(&job.request);
        bot.bank_pick.pending_inline = Some(Box::new(job.pending_inline(scope, result)));
        return stop_after_settle(all, navs, name, queued_at, false);
    };
    bot.bank_pick.current = Some(ActivePick {
        job: job.clone(),
        scope,
        deadline,
        ticket: None,
        cancellation: None,
        pending_job: Some(Box::new(BankPickWorkerJob::for_job(
            name, job, input, preflights,
        ))),
        submitting: false,
        capacity_sequence: None,
        owner_result_full: false,
        #[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
        last_submission_refusal: None,
    });
    drop(all);
    submit_pending_bank_pick(navs, name, scope, true)
}

/// Releases the navigation lock and polls the pick once. Each inline-settle
/// exit of `queue_bank` settles into the pick state, then stops through here
/// so the settle and the stop read as one step.
fn stop_after_settle(
    all: crate::SharedMutexGuard<'_, HashMap<String, crate::NavBot>>,
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    queued_at: Instant,
    ret: bool,
) -> bool {
    drop(all);
    poll_bank_pick(navs, name, queued_at);
    ret
}

/// The inline settle kind a request with no admissible candidate receives.
fn inline_pick_kind(inputs: InlineKindInputs) -> Option<PickKind> {
    if inputs.first.is_none() || inputs.native_without_targets {
        Some(PickKind::NoCandidate)
    } else if inputs.near && !inputs.walking {
        Some(PickKind::NearShortcut)
    } else if inputs.target_count == 0 && !inputs.walking {
        Some(PickKind::AirFallback)
    } else {
        None
    }
}

/// The facts `inline_pick_kind` decides from, grouped so the decision keeps a
/// single bounded argument.
struct InlineKindInputs {
    first: Option<usize>,
    native_without_targets: bool,
    near: bool,
    walking: bool,
    target_count: usize,
}

/// The inline index an inline settle kind points at.
fn inline_settle_index(
    kind: PickKind,
    near_index: Option<usize>,
    first: Option<usize>,
) -> Option<usize> {
    match kind {
        PickKind::NoCandidate => None,
        PickKind::NearShortcut => near_index,
        _ => first,
    }
}

/// The result a pick settles to when its work request exceeds the bounded
/// work charge.
fn work_charge_result(request: &BankPickRequest) -> PickResult {
    if request.service.is_some() {
        PickResult::service(ServicePickOutcome::NotSettled)
    } else if request.native.is_some() {
        PickResult::incomplete("bank selection work charge unavailable", None)
    } else {
        PickResult::plain(None, None, PickKind::NoCandidate)
    }
}

/// The tile a pick starts from: the service request's origin, else the native
/// request's origin, else the frame's origin.
fn request_from(
    service: Option<&NativeServicePickInput>,
    native: Option<&NativeBankPickInput>,
    default_from: WorldTile,
) -> WorldTile {
    if let Some(s) = service {
        return s.request.from;
    }
    if let Some(native) = native {
        return native.request.from;
    }
    default_from
}
