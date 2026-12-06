use super::*;
use api::identity::WorkIdentity;
use api::quest_progress::EvidenceStamp;
use api::work::InputRevision;
use api::work::WorkAdmission;
use api::work::WorkTicket;
use nav_planner::contract::NavLease;
use nav_planner::producer::OwnerResultLedger;
use nav_planner::producer::OwnerResultReservation;
use script::work_admission::WorkService;

/// The custody token that keeps a published route's owner alive.
type RouteCustody = Arc<dyn std::any::Any + Send + Sync>;

/// A walk route ready to publish: its path, the bank continuation, and custody.
type WalkRoute = (RoutePath, Option<PendingBankFetch>, RouteCustody);

/// The result fields of a walk outcome that the bot records with its route.
struct WalkDetail {
    detail: Option<Arc<str>>,
    native_failure: Option<script::native::WalkEnd>,
    blocked: Box<[ZoneKey]>,
}

pub(super) fn apply_route_output(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    mut output: RouteJobOutput,
    reservation: Option<OwnerResultReservation>,
) {
    let _completion = std::mem::take(&mut output.completion);
    if let Some(search_result) = output.search_result {
        log_walk_arm_bot(|| {
            format!(
                "route_search search_result={search_result} generation={} request_id={}",
                output.generation, output.request_id
            )
        });
    }
    // The kind is consumed here; the placeholder is never read again.
    match std::mem::replace(&mut output.kind, RouteDemandKind::Walk { authority: None }) {
        RouteDemandKind::Advisory {
            authority,
            evidence,
        } => apply_advisory_output(navs, name, &mut output, authority, evidence),
        RouteDemandKind::Walk { authority } => {
            apply_walk_output(navs, name, &mut output, authority, reservation);
        }
    }
}

/// Stores the advisory assessment receipt on the bot while its request is live.
fn apply_advisory_output(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    output: &mut RouteJobOutput,
    authority: script::native::HostAuthority,
    evidence: EvidenceStamp,
) {
    if !authority.live() {
        return;
    }
    let receipt = advisory_receipt(output, &authority, evidence);
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    if let Some(bot) = all.get_mut(name) {
        let stored = bot.advisory_request_id == authority.request_id().get() && authority.live();
        log_walk_arm(name, || {
            format!(
                "assess-result request_id={} stored={stored} route_ticks={} refusal={:?}",
                receipt.request_id, receipt.route_ticks, receipt.refusal
            )
        });
        if stored {
            bot.assess_result = Some(Box::new((authority, receipt)));
        }
    }
}

fn advisory_receipt(
    output: &mut RouteJobOutput,
    authority: &script::native::HostAuthority,
    evidence: EvidenceStamp,
) -> script::native::AssessReceipt {
    let lease = output.lease.as_ref();
    let route_ticks = lease
        .zip(output.outcome.current_route())
        .map_or(0, |(lease, route)| compact_route_ticks(lease, route));
    let food_route = output.food_route.take();
    let no_path = matches!(output.outcome, RouteJobOutcome::NoPath);
    let detail = advisory_detail(output, no_path, food_route.as_ref());
    let refusal = output.refusal.take().or_else(|| {
        no_path.then_some(script::native::WalkRefusal::NoRouteWithinBounds {
            tried: 0,
            last: None,
        })
    });
    script::native::AssessReceipt {
        request_id: authority.request_id().get(),
        evidence,
        assessment: output.assessment.take(),
        refusal,
        detail,
        route_ticks,
        food_route,
    }
}

/// The advisory reason, the search result it came from, and the food-exposure note.
fn advisory_detail(
    output: &RouteJobOutput,
    no_path: bool,
    food_route: Option<&Arc<script::quester::FoodRoute>>,
) -> Option<Arc<str>> {
    let reason = match output.assessment.as_ref() {
        Some(assessment) => Some(Arc::clone(&assessment.reason)),
        None if no_path => Some(Arc::from("No route within the request's hard constraints")),
        None => None,
    };
    let reason = match (output.search_result, reason) {
        (Some(search_result), Some(reason)) => Some(Arc::from(format!(
            "search_result={search_result}; {reason}"
        ))),
        (Some(search_result), None) => Some(Arc::from(format!("search_result={search_result}"))),
        (None, reason) => reason,
    };
    Some(Arc::from(format!(
        "{}; food exposure: {}",
        reason.as_deref().unwrap_or("route assessment"),
        if food_route.is_some() {
            "planned route"
        } else {
            "walking hunt-range fallback (no assessed route)"
        },
    )))
}

/// Applies one walk result: makes its route and custody, then publishes it
/// to the bot if the walk is still current.
fn apply_walk_output(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    output: &mut RouteJobOutput,
    authority: Option<script::native::HostAuthority>,
    reservation: Option<OwnerResultReservation>,
) {
    if authority.as_ref().is_some_and(|owner| !owner.live()) {
        return;
    }
    let Some(lease) = output.lease.take() else {
        publish_accepted_route_failure(
            navs,
            name,
            output.generation,
            output.request_id,
            RouteDemandKind::Walk { authority },
            "route job omitted its navigation lease",
        );
        return;
    };
    let mut reservation = reservation;
    let no_path = matches!(&output.outcome, RouteJobOutcome::NoPath);
    let Some(route) = walk_route_parts(navs, name, output, &lease, reservation.as_ref(), authority)
    else {
        return;
    };
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get_mut(name) else {
        return;
    };
    if bot.route_generation != output.generation || bot.walk_request_id != output.request_id {
        return;
    }
    let chosen_goal = walk_chosen_goal(output.candidate_goals, route.as_ref());
    record_walk_assessment(bot, output, name);
    let native_failure = walk_native_failure(bot, output, no_path);
    let detail = output.detail.take().map(Arc::from);
    let blocked = std::mem::take(&mut output.blocked);
    match route {
        Some(route) => publish_walk_route(
            bot,
            output,
            route,
            chosen_goal,
            WalkDetail {
                detail,
                native_failure,
                blocked,
            },
        ),
        None => bot.publish_compact_route_failure(
            output.generation,
            output.request_id,
            detail,
            std::mem::take(&mut output.missing),
            native_failure,
            blocked,
        ),
    }
    drop(reservation.take());
}

/// Makes the walk's route and custody. `None` means a failure was already
/// published and the walk ends; `Some(None)` is a no-path result.
fn walk_route_parts(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    output: &mut RouteJobOutput,
    lease: &NavLease,
    reservation: Option<&OwnerResultReservation>,
    authority: Option<script::native::HostAuthority>,
) -> Option<Option<WalkRoute>> {
    // The outcome is consumed here; the placeholder is never read again.
    match std::mem::replace(&mut output.outcome, RouteJobOutcome::NoPath) {
        RouteJobOutcome::NoPath => Some(None),
        RouteJobOutcome::Route(route) => {
            let Some(reservation) = reservation else {
                publish_accepted_route_failure(
                    navs,
                    name,
                    output.generation,
                    output.request_id,
                    RouteDemandKind::Walk { authority },
                    "route result could not obtain owner custody",
                );
                return None;
            };
            let (path, custody) = make_compact_route_path(
                route,
                lease,
                output.identity,
                output.revision,
                reservation,
                output.prereq_content.take(),
            );
            Some(Some((path, None, custody)))
        }
        RouteJobOutcome::Bank {
            steps,
            route,
            final_route,
        } => {
            let Some(reservation) = reservation else {
                publish_accepted_route_failure(
                    navs,
                    name,
                    output.generation,
                    output.request_id,
                    RouteDemandKind::Walk { authority },
                    "bank route result could not obtain owner custody",
                );
                return None;
            };
            let (final_path, final_custody) = make_compact_route_path(
                final_route,
                lease,
                output.identity,
                output.revision,
                reservation,
                output.final_prereq_content.take(),
            );
            let (path, custody) = match route {
                Some(route) => make_compact_route_path(
                    route,
                    lease,
                    output.identity,
                    output.revision,
                    reservation,
                    output.prereq_content.take(),
                ),
                None => (final_path.clone(), final_custody),
            };
            let pending = PendingBankFetch {
                steps,
                dest: final_path.destination(),
                opts: output.opts,
                final_route: final_path,
                avoid: std::mem::take(&mut output.bank_avoid_copy),
                progress: Default::default(),
            };
            Some(Some((path, Some(pending), custody)))
        }
    }
}

/// The goal the walk is heading for: the bank continuation's destination,
/// else the route's own, and only for a candidate-goal request.
fn walk_chosen_goal(candidate_goals: bool, route: Option<&WalkRoute>) -> Option<WorldTile> {
    if !candidate_goals {
        return None;
    }
    match route {
        Some((_, Some(pending), _)) => Some(pending.dest),
        Some((path, None, _)) => Some(path.destination()),
        None => None,
    }
}

/// Records the walk's assessment and refusal on the bot.
fn record_walk_assessment(bot: &mut NavBot, output: &mut RouteJobOutput, name: &str) {
    if let Some(assessment) = output.assessment.as_ref() {
        crate::admission::log(Some(name), assessment, output.compat_v1);
    }
    bot.risk_refusal = output
        .refusal
        .take()
        .map(|refusal| Box::new((output.request_id, refusal)));
    bot.assessment = output.assessment.take();
    if bot.risk_refusal.is_some() {
        if let Some(assessment) = bot.assessment.as_ref() {
            bot.last_assessment = Some(Arc::clone(assessment));
        }
    }
}

/// The walk's end state: the native failure it reported, or a refusal the bot
/// recorded, with a no-path result turned into `NoPath` unless already a refusal.
fn walk_native_failure(
    bot: &NavBot,
    output: &mut RouteJobOutput,
    no_path: bool,
) -> Option<script::native::WalkEnd> {
    let native_failure = output.native_failure.take().or_else(|| {
        if bot.risk_refusal.is_some() {
            Some(script::native::WalkEnd::Refused)
        } else {
            None
        }
    });
    if no_path
        && native_failure
            .as_ref()
            .is_none_or(|failure| *failure == script::native::WalkEnd::Failed)
    {
        Some(script::native::WalkEnd::NoPath)
    } else {
        native_failure
    }
}

/// Publishes a walk route with its handover, recovery goal and outcome detail.
fn publish_walk_route(
    bot: &mut NavBot,
    output: &RouteJobOutput,
    route: WalkRoute,
    chosen_goal: Option<WorldTile>,
    walk: WalkDetail,
) {
    let (path, pending, custody) = route;
    let native_refused = walk.native_failure == Some(script::native::WalkEnd::Refused);
    if !bot.publish_compact_route(
        output.generation,
        output.request_id,
        output.identity,
        output.revision,
        output.opts.allow_teleports,
        CompactRouteHandover {
            route: path,
            pending,
            custody,
            quest_evidence: output.quest_evidence.clone(),
        },
    ) {
        return;
    }
    if let Some(goal) = chosen_goal {
        // Recovery follows the chosen exact goal, not the caller's
        // ranking tile that may be in another component.
        if let Some(key) = bot.requested_route.as_mut() {
            key.0 = goal;
        }
    }
    if bot.route_basis.is_none() {
        bot.route_basis = Some(Arc::new(crate::admission::RouteBasis {
            options: output.opts,
            avoid: Arc::clone(&output.basis_avoid),
            quest_evidence: output.quest_evidence.clone(),
        }));
    }
    bot.admission_pending = true;
    bot.walk_outcome_detail = walk.detail;
    if bot.walk_outcome_generation == output.generation
        && bot.walk_outcome_request_id == output.request_id
    {
        bot.native_walk_failure = walk.native_failure.map(|end| (output.request_id, end));
        bot.native_walk_blocked = if native_refused {
            (!walk.blocked.is_empty())
                .then(|| (output.request_id, Arc::<[ZoneKey]>::from(walk.blocked)))
        } else {
            None
        };
    }
}

pub(super) fn route_stage_retained_bytes(
    result: &RouteStageResult,
) -> Result<Option<usize>, nav_planner::producer::OwnerResultRefusal> {
    match result {
        RouteStageResult::Complete(output) => route_output_retained_bytes(output),
        RouteStageResult::Continue(job) => job
            .owned_retained_bytes()
            .and_then(|bytes| bytes.checked_add(std::mem::size_of::<RouteDemand>()))
            .and_then(|bytes| bytes.checked_add(OwnerResultReservation::storage_bytes()))
            .map(Some)
            .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow),
    }
}

pub(super) fn retain_route_continuation(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    mut job: Box<RouteJob>,
    previous_identity: WorkIdentity,
    previous_revision: InputRevision,
    reservation: OwnerResultReservation,
) {
    let generation = job.generation();
    let request_id = job.request_id();
    let kind = job
        .kind
        .as_ref()
        .expect("continuation retains its demand kind")
        .clone();
    if job.identity != Some(previous_identity) || job.revision != previous_revision {
        return;
    }
    let preparation = job.prepare_continuation();
    if let Err(error) = preparation {
        drop(job);
        publish_accepted_route_failure(
            navs,
            name,
            generation,
            request_id,
            kind,
            &error.to_string(),
        );
        return;
    }
    job.gap_custody = Some(reservation);
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get_mut(name) else {
        return;
    };
    if bot.route_ticket.is_some() || bot.pending_route.is_some() {
        return;
    }
    let current = match &kind {
        RouteDemandKind::Walk { authority } => {
            bot.route_generation == generation
                && bot.walk_request_id == request_id
                && authority.as_ref().is_none_or(|authority| authority.live())
        }
        RouteDemandKind::Advisory { authority, .. } => {
            bot.advisory_request_id == request_id && authority.live()
        }
    };
    if current {
        bot.pending_route = Some(Box::new(RouteDemand::Prepared(job)));
    }
}

pub(super) fn harvest_route_terminal(
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    ledger: &OwnerResultLedger,
) {
    let Some((ticket, meta, reservation)) = ready_route_terminal(shared, navs, name, ledger) else {
        return;
    };
    let consumed = shared.lock().consume(&ticket);
    let settlement = match consumed {
        Ok(settlement) => settlement,
        Err(error) => {
            let owner = take_route_ticket_owner(navs, name, meta.identity, meta.revision);
            drop(owner);
            publish_accepted_route_failure(
                navs,
                name,
                meta.generation,
                meta.request_id,
                meta.kind,
                &error.to_string(),
            );
            return;
        }
    };
    let Some(mut owner) = take_route_ticket_owner(navs, name, meta.identity, meta.revision) else {
        return;
    };
    owner.settled();
    drop(owner);
    if let RouteReservation::Refused(error) = reservation {
        drop(settlement);
        publish_route_owner_refusal(
            navs,
            name,
            meta.generation,
            meta.request_id,
            meta.kind,
            error,
        );
        return;
    }
    match settlement {
        Settlement::Completed(stage) => {
            settle_completed_route(navs, name, meta, stage, reservation)
        }
        Settlement::Failed(error) => {
            settle_failed_route(navs, name, meta, reservation, &error.to_string());
        }
        Settlement::Cancelled(_) => settle_cancelled_route(navs, name, meta, reservation),
    }
}

/// The slot's accepted terminal once it is settled, reserved and still owned by
/// the ticket. `None` means nothing is ready to harvest yet.
fn ready_route_terminal(
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    ledger: &OwnerResultLedger,
) -> Option<(WorkTicket<RouteWorkSpec>, RouteTicketMeta, RouteReservation)> {
    let (ticket, meta) = route_ticket_snapshot(navs, name)?;
    let reservation = borrow_route_reservation(shared, ledger, &ticket)?;
    route_ticket_is_current(navs, name, meta.identity, meta.revision).then_some((
        ticket,
        meta,
        reservation,
    ))
}

/// The accepted ticket the slot owns, with the demand identity it answers.
struct RouteTicketMeta {
    identity: WorkIdentity,
    revision: InputRevision,
    generation: u64,
    request_id: u64,
    kind: RouteDemandKind,
}

fn route_ticket_snapshot(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
) -> Option<(WorkTicket<RouteWorkSpec>, RouteTicketMeta)> {
    let all = navs.lock().expect("navigation state mutex is not poisoned");
    let owner = all.get(name).and_then(|bot| bot.route_ticket.as_ref())?;
    Some((
        owner.ticket(),
        RouteTicketMeta {
            identity: owner.identity,
            revision: owner.revision,
            generation: owner.generation,
            request_id: owner.request_id,
            kind: owner.kind.clone(),
        },
    ))
}

/// Borrow the settled terminal's retained bytes into the ledger. `None` means
/// the terminal is not settled yet, or the ledger is full and keeps it.
fn borrow_route_reservation(
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    ledger: &OwnerResultLedger,
    ticket: &WorkTicket<RouteWorkSpec>,
) -> Option<RouteReservation> {
    let reservation = {
        let service = shared.lock();
        match service.borrow_terminal(ticket) {
            Ok(None) => return None,
            Err(error) => RouteReservation::Failed(error.to_string()),
            Ok(Some(Settlement::Completed(output))) => match route_stage_retained_bytes(output) {
                Err(error) => RouteReservation::Refused(error),
                Ok(None) => RouteReservation::NotNeeded,
                Ok(Some(bytes)) => match ledger.try_reserve_bytes(bytes) {
                    Ok(reservation) => RouteReservation::Reserved(Some(reservation)),
                    Err(nav_planner::producer::OwnerResultRefusal::Full { .. }) => {
                        RouteReservation::Full
                    }
                    Err(error) => RouteReservation::Refused(error),
                },
            },
            Ok(Some(Settlement::Failed(_))) | Ok(Some(Settlement::Cancelled(_))) => {
                RouteReservation::NotNeeded
            }
        }
    };
    (!matches!(reservation, RouteReservation::Full)).then_some(reservation)
}

fn settle_completed_route(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    meta: RouteTicketMeta,
    stage: RouteStageResult,
    reservation: RouteReservation,
) {
    let RouteTicketMeta {
        identity,
        revision,
        generation,
        request_id,
        kind,
    } = meta;
    match (stage, reservation) {
        (RouteStageResult::Complete(output), RouteReservation::Reserved(reservation)) => {
            apply_route_output(navs, name, output, reservation);
        }
        (RouteStageResult::Complete(output), RouteReservation::NotNeeded) => {
            apply_route_output(navs, name, output, None);
        }
        (RouteStageResult::Continue(job), RouteReservation::Reserved(Some(reservation))) => {
            retain_route_continuation(navs, name, job, identity, revision, reservation);
        }
        (stage, RouteReservation::Failed(detail)) => {
            drop(stage);
            publish_accepted_route_failure(navs, name, generation, request_id, kind, &detail);
        }
        (
            RouteStageResult::Continue(_),
            RouteReservation::NotNeeded | RouteReservation::Reserved(None),
        ) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                "route continuation has no retained-input custody",
            );
        }
        (_, RouteReservation::Full | RouteReservation::Refused(_)) => {
            unreachable!("full and refused reservations settle before completion")
        }
    }
}

fn settle_failed_route(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    meta: RouteTicketMeta,
    reservation: RouteReservation,
    error: &str,
) {
    let detail = match reservation {
        RouteReservation::Failed(detail) => format!("{error}; {detail}"),
        RouteReservation::NotNeeded | RouteReservation::Reserved(_) => error.to_string(),
        RouteReservation::Full | RouteReservation::Refused(_) => {
            unreachable!("full and refused reservations settle before failure")
        }
    };
    publish_accepted_route_failure(
        navs,
        name,
        meta.generation,
        meta.request_id,
        meta.kind,
        &detail,
    );
}

fn settle_cancelled_route(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    meta: RouteTicketMeta,
    reservation: RouteReservation,
) {
    match reservation {
        RouteReservation::NotNeeded => {}
        RouteReservation::Failed(detail) => publish_accepted_route_failure(
            navs,
            name,
            meta.generation,
            meta.request_id,
            meta.kind,
            &detail,
        ),
        RouteReservation::Reserved(_) => publish_accepted_route_failure(
            navs,
            name,
            meta.generation,
            meta.request_id,
            meta.kind,
            "route work was cancelled",
        ),
        RouteReservation::Full | RouteReservation::Refused(_) => {
            unreachable!("full and refused reservations settle before cancellation")
        }
    }
}
