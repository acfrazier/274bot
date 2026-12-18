//! Bank-pick admission pipeline: builds the bounded request for one frame's
//! bank pick, admits it against the world's named-bank facts, and hands the
//! resulting work to the submission side. Split from `queue.rs` (which keeps
//! the scoped entry points) so the admission pipeline stays reviewable.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use crate::admission::Admission;
use api::identity::Scope;
use api::named_banks::{BankPreferences, NamedBankFacts};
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
    service: Option<NativeServicePickInput>,
) -> bool {
    let (navs, name, scope) = (slot.navs, slot.name, slot.scope);
    let queued_at = Instant::now();
    drain_bank_pick_cancellation(navs, name);
    drain_bank_pick_retired_owner(navs, name);
    let lease = lease_for_world(slot.world, name);
    if slot.world.is_some() && lease.is_none() && service.is_none() && native.is_none() {
        return false;
    }
    let call = PickCall {
        slot,
        queue,
        native,
        prereq_allow,
        service,
        lease,
        queued_at,
    };
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    match pick_under_lock(&mut all, call) {
        Exit::Return(ret) => ret,
        Exit::Settled(ret) => {
            drop(all);
            poll_bank_pick(navs, name, queued_at);
            ret
        }
        Exit::Submit => {
            drop(all);
            submit_pending_bank_pick(navs, name, scope, true)
        }
    }
}

/// How a queued pick leaves [`queue_bank`] once the navigation lock is held.
enum Exit {
    /// Ends with no inline settle; the lock is released on return.
    Return(bool),
    /// Settled inline; the lock is released, then the pick is polled once.
    Settled(bool),
    /// Queued for work; the lock is released, then the pending pick submits.
    Submit,
}

/// One queued pick's inputs, owned from the lease step to dispatch.
struct PickCall<'a> {
    slot: BankSlot<'a>,
    queue: BankQueue,
    native: Option<NativeBankPickInput>,
    prereq_allow: Option<script::native::PrereqAllow>,
    service: Option<NativeServicePickInput>,
    lease: Option<NavLease>,
    queued_at: Instant,
}

/// The admitted pick: the world state its candidates are judged on.
struct Admitted<'a> {
    generation: u64,
    world: &'a Arc<NavWorld>,
    state: Arc<WorldState>,
    lease: NavLease,
    facts: Option<Arc<NamedBankFacts>>,
    from: WorldTile,
    preferences: BankPreferences,
    fishing_base: Option<i32>,
    selected: Option<&'a api::game_data::SelectedGameData>,
}

/// Where a built request points: its generation, first candidate, candidate
/// count, origin, and whether it is a walk.
struct Target {
    generation: u64,
    first: Option<usize>,
    target_count: usize,
    from: WorldTile,
    walking: bool,
}

/// The lease a pick admits against. A refused lease logs and yields `None`.
fn lease_for_world(world: &Option<Arc<NavWorld>>, name: &str) -> Option<NavLease> {
    let world = world.as_ref()?;
    match nav_planner::producer::lease(world) {
        Ok(lease) => Some(lease),
        Err(error) => {
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Error,
                slot = name,
                "bank pick navigation lease refused: {error}"
            );
            None
        }
    }
}

/// Runs one pick under the navigation lock and names how the caller leaves.
fn pick_under_lock(all: &mut HashMap<String, crate::NavBot>, mut call: PickCall<'_>) -> Exit {
    let bot = all.entry(call.slot.name.to_string()).or_default();
    let ready = match admit_pick(bot, &mut call) {
        Ok(ready) => ready,
        Err(exit) => return exit,
    };
    dispatch_pick(bot, call, ready)
}

/// Early exits that need no admission: a walk blocked by a bank fetch or by a
/// route already current, and a bank request not newer than the last one.
fn stale_request(bot: &crate::NavBot, call: &PickCall<'_>) -> Result<(), Exit> {
    let request_id = call.queue.request_id;
    if call.queue.walking {
        if bot.aux.bank_fetch.is_some() {
            return Err(Exit::Return(false));
        }
        if let Some(active) = &bot.aux.bank_pick.current {
            match active.job.request.walk_generation {
                None => return Err(Exit::Return(false)),
                Some(generation) if generation == bot.route_generation => {
                    return Err(Exit::Return(true));
                }
                Some(_) => {}
            }
        }
    } else if call.native.is_none() && (request_id == 0 || request_id <= bot.aux.bank_pick.last_id)
    {
        return Err(Exit::Return(false));
    }
    Ok(())
}

/// The next pick generation. An exhausted counter refuses the pick.
fn claim_generation(bot: &mut crate::NavBot, name: &str) -> Result<u64, Exit> {
    bot.aux.bank_pick.advance_generation().ok_or_else(|| {
        api::host_log!(
            api::hostlog::Category::NavEvent,
            api::hostlog::Level::Error,
            slot = name,
            "bank pick generation exhausted"
        );
        Exit::Return(false)
    })
}

/// Claims the generation, begins the request and admits its world state. An
/// `Err` is an exit reached before any candidate is judged.
fn admit_pick<'a>(bot: &mut crate::NavBot, call: &mut PickCall<'a>) -> Result<Admitted<'a>, Exit> {
    stale_request(bot, call)?;
    let walking = call.queue.walking;
    let request_id = call.queue.request_id;
    let generation = claim_generation(bot, call.slot.name)?;
    let preferences = if walking {
        bot.bank_preferences
    } else {
        call.queue.preferences
    };
    begin_pick_request(&mut bot.aux.bank_pick, request_id, walking, &call.native);
    let facts = pick_facts(&call.native, &call.service, call.slot.world);
    #[cfg(test)]
    let facts = if call.native.is_none() && call.service.is_none() {
        bot.aux.bank_pick.facts.clone().or(facts)
    } else {
        facts
    };
    if service_unsettleable(call) {
        refuse_pick(bot, call, generation);
        return Err(Exit::Settled(false));
    }
    let admitted = admit_world_state(
        call.slot.world.as_ref(),
        call.lease.as_ref(),
        AdmissionFrame {
            state: call.slot.state,
            snapshot: call.slot.snapshot,
            quest_context: bot.quest_context.as_ref(),
        },
        call.native.as_ref(),
        call.service.as_ref(),
        facts.is_none(),
    );
    let Some((world, state)) = admitted else {
        refuse_pick(bot, call, generation);
        return Err(Exit::Settled(false));
    };
    let Some(lease) = call.lease.take() else {
        unreachable!("service requests with no navigation lease were settled inline");
    };
    Ok(Admitted {
        generation,
        world,
        state,
        lease,
        facts,
        from: request_from(call.service.as_ref(), call.native.as_ref(), call.queue.from),
        preferences,
        fishing_base: call.queue.fishing_base,
        selected: call.slot.selected,
    })
}

/// Refuses a pick that cannot admit: an inline service settles as not settled,
/// and a bank pick with nothing to admit against admits without facts.
fn refuse_pick(bot: &mut crate::NavBot, call: &mut PickCall<'_>, generation: u64) {
    let request_id = call.queue.request_id;
    match call.service.take() {
        Some(input) => settle_inline_service(
            &mut bot.aux.bank_pick,
            generation,
            request_id,
            call.slot.scope,
            input,
            ServicePickOutcome::NotSettled,
        ),
        None => admit_without_facts(
            &mut bot.aux.bank_pick,
            generation,
            request_id,
            call.slot.scope,
            &call.native,
            call.queue.walking,
        ),
    }
}

/// Whether an inline service input cannot be judged: its kind disagrees with
/// its facts, or its world, lease or state is missing.
fn service_unsettleable(call: &PickCall<'_>) -> bool {
    call.service.as_ref().is_some_and(|input| {
        input.request.kind != input.request.facts.kind()
            || call.slot.world.is_none()
            || call.lease.is_none()
            || call.slot.state.is_none()
    })
}

/// The candidate order and rows for an admitted pick: the service's own rows
/// when a service input is present, else the named-bank candidates.
fn candidates_for(
    service: Option<&NativeServicePickInput>,
    native: Option<&NativeBankPickInput>,
    ready: &Admitted<'_>,
) -> Result<(BankCandidates, ServiceRows), ServicePickOutcome> {
    let Some(service) = service else {
        let facts = ready
            .facts
            .as_deref()
            .expect("bank requests retain named-bank facts");
        let candidates = bank_candidates(
            super::candidates::BankSearch {
                world: ready.world,
                facts,
                state: &ready.state,
                preferences: ready.preferences,
                selected: ready.selected,
            },
            ready.from,
            ready.fishing_base,
            native.map(|native| &native.request),
        );
        return Ok((candidates, ServiceRows::default()));
    };
    service_candidates(ready.world, &service.request)
}

/// Judges the admitted candidates, then builds and settles or queues the pick.
fn dispatch_pick(bot: &mut crate::NavBot, mut call: PickCall<'_>, ready: Admitted<'_>) -> Exit {
    let (
        BankCandidates {
            order,
            target_count,
        },
        service_rows,
    ) = match judge_candidates(bot, &mut call, &ready) {
        Ok(found) => found,
        Err(exit) => return exit,
    };
    let first = order.first().map(|candidate| candidate.index);
    call.queue.opts.essence = bot.traveller.essence();
    let walking = call.queue.walking;
    let walk_generation = walk_pick_generation(bot, walking, first);
    let service_exclusions = call
        .service
        .as_ref()
        .and_then(|_| bot.requested_exclusions.clone());
    let allow_mage_wilderness = if walking {
        ready.preferences.use_mage_bank
    } else {
        call.native
            .as_ref()
            .is_some_and(|input| input.request.allow_mage_wilderness)
    };
    let native_context = native_pick_context(
        call.native.take(),
        call.prereq_allow.take(),
        call.queue.admission,
        ready.generation,
        ready.world,
    );
    let target = Target {
        generation: ready.generation,
        first,
        target_count,
        from: ready.from,
        walking,
    };
    let request = build_request(RequestBuild {
        request_id: call.queue.request_id,
        lease: ready.lease,
        facts: ready.facts,
        from: ready.from,
        opts: call.queue.opts,
        state: ready.state,
        order,
        target_count,
        service_rows,
        service_exclusions,
        walk_generation,
        native_context,
        allow_mage_wilderness,
        service: call.service,
    });
    queue_request(
        bot,
        request,
        target,
        call.slot.scope,
        call.slot.name,
        call.queued_at,
    )
}

/// Judges the admitted candidates. An inline service that yields no candidate
/// settles here, and the returned exit names that settle.
fn judge_candidates(
    bot: &mut crate::NavBot,
    call: &mut PickCall<'_>,
    ready: &Admitted<'_>,
) -> Result<(BankCandidates, ServiceRows), Exit> {
    candidates_for(call.service.as_ref(), call.native.as_ref(), ready).map_err(|outcome| {
        let service = call.service.take().expect("service input is present");
        settle_inline_service(
            &mut bot.aux.bank_pick,
            ready.generation,
            call.queue.request_id,
            call.slot.scope,
            service,
            outcome,
        );
        Exit::Settled(false)
    })
}

/// The context of a native pick, built only for a native request: its
/// prerequisite grants and risk admission are required there alone.
fn native_pick_context(
    native: Option<NativeBankPickInput>,
    prereq_allow: Option<script::native::PrereqAllow>,
    admission: Option<Admission>,
    generation: u64,
    world: &Arc<NavWorld>,
) -> Option<NativePickContext> {
    native.map(|native| NativePickContext {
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
    })
}

/// Settles a pick that needs no worker: a service with no target, or a pick
/// whose inline kind is already decided. Any other pick comes back to queue.
fn settle_without_work(
    bot: &mut crate::NavBot,
    job: BankPickJob,
    target: &Target,
    scope: Scope,
    near: bool,
    near_index: Option<usize>,
) -> Result<BankPickJob, Exit> {
    if job.request.service.is_some() && (target.first.is_none() || target.target_count == 0) {
        let outcome = no_target_outcome(job.request.service_rows.unjudged);
        bot.aux.bank_pick.pending_inline = Some(Box::new(
            job.pending_inline(scope, PickResult::service(outcome)),
        ));
        return Err(Exit::Settled(false));
    }
    let native_without_targets = job.request.native.is_some()
        && !job.request.allow_air_fallback()
        && target.target_count == 0;
    let inline_kind = inline_pick_kind(InlineKindInputs {
        first: target.first,
        native_without_targets,
        near,
        walking: target.walking,
        target_count: target.target_count,
    });
    let Some(kind) = inline_kind else {
        return Ok(job);
    };
    let index = inline_settle_index(kind, near_index, target.first);
    bot.aux.bank_pick.pending_inline = Some(Box::new(
        job.pending_inline(scope, PickResult::plain(index, None, kind)),
    ));
    Err(Exit::Settled(target.first.is_some()))
}

/// Settles a built pick inline or queues its work. Every branch leaves the
/// pick either settled or pending, never both.
fn queue_request(
    bot: &mut crate::NavBot,
    request: Arc<BankPickRequest>,
    target: Target,
    scope: Scope,
    name: &str,
    queued_at: Instant,
) -> Exit {
    let near_index = near_candidate_index(&request, target.first);
    let near = near_pick(&request, target.from, near_index);
    let deadline =
        (request.service.is_some() || !near).then_some(queued_at + BANK_SELECTION_WINDOW);
    let job = BankPickJob {
        generation: target.generation,
        request,
        deadline,
    };
    let job = match settle_without_work(bot, job, &target, scope, near, near_index) {
        Ok(job) => job,
        Err(exit) => return exit,
    };
    if target.walking {
        bot.requested_route = target.first.map(|index| job.request.route_key(index));
        bot.requested_danger_zones = false;
    }
    queue_work(bot, job, near, name, scope)
}

/// Makes a pick that needs work the navigation's current pick. A request over
/// the bounded work charge settles as an incomplete pick instead.
fn queue_work(
    bot: &mut crate::NavBot,
    job: BankPickJob,
    near: bool,
    name: &str,
    scope: Scope,
) -> Exit {
    let Some((input, preflights)) = job.request.work_input(job.generation, near, name) else {
        api::host_log!(
            api::hostlog::Category::NavEvent,
            api::hostlog::Level::Warn,
            slot = name,
            "bank pick request exceeds the bounded work charge"
        );
        let result = work_charge_result(&job.request);
        bot.aux.bank_pick.pending_inline = Some(Box::new(job.pending_inline(scope, result)));
        return Exit::Settled(false);
    };
    let deadline = job.deadline;
    bot.aux.bank_pick.current = Some(ActivePick {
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
    Exit::Submit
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
