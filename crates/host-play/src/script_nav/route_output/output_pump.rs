use super::*;
use api::identity::Cancellation;
use api::identity::WorkIdentity;
use api::process_condition::ProcessConditions;
use api::work::InputRevision;
use api::work::SubmissionRefusal;
use api::work::WorkAdmission;
use api::work::WorkTicket;
use nav_planner::contract::NavLease;
use nav_planner::producer::OwnerResultLedger;
use nav_planner::producer::OwnerResultReservation;
use nav_planner::router::CompactRoute;
use script::work_admission::cancellation::WorkCancellation;
use script::work_admission::WorkService;

pub(crate) fn pump_route_work(navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>, name: &str) {
    let shared = match WorkService::shared() {
        Ok(shared) => shared,
        Err(error) => {
            if let Some((demand, _)) = take_route_demand(navs, name, None) {
                let generation = demand.generation();
                let request_id = demand.request_id();
                if let Some(kind) = demand.kind() {
                    publish_unsubmitted_route_failure(
                        navs,
                        name,
                        generation,
                        request_id,
                        kind,
                        &error.to_string(),
                    );
                }
                demand.signal_completion();
            }
            return;
        }
    };

    pump_route_work_on_service(&shared, navs, name, OwnerResultLedger::shared());
}

pub(super) fn pump_route_work_on_service(
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    ledger: &OwnerResultLedger,
) {
    // A completed search can submit its continuation in this same frame.
    // Do not loop: each pass harvests at most one admitted route job.
    harvest_route_terminal(shared, navs, name, ledger);
    let capacity = {
        let service = shared.lock();
        service
            .worker_available()
            .then(|| service.publications().capacity().sequence())
    };
    let Some((demand, scope)) = take_route_demand(navs, name, capacity) else {
        return;
    };
    let generation = demand.generation();
    let request_id = demand.request_id();
    let Some(scope) = scope else {
        if let Some(kind) = demand.kind() {
            publish_unsubmitted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                "compiled slot scope is unavailable",
            );
        }
        demand.signal_completion();
        return;
    };
    let Some((job, kind)) = prepare_route_demand(navs, name, generation, request_id, demand) else {
        return;
    };
    if !route_demand_placeholder_is_current(navs, name, generation, request_id) {
        drop(job);
        return;
    }
    let revision = job.revision;
    match submit_route_job(shared, scope, &kind, job) {
        RouteSubmission::Accepted(ticket, cancellation) => {
            let owner = Box::new(RouteTicketOwner {
                identity: ticket.identity(),
                revision,
                generation,
                request_id,
                kind,
                cancellation,
                active: true,
            });
            install_route_ticket(navs, name, generation, request_id, owner);
        }
        RouteSubmission::Full(job) => {
            restore_prepared_route_demand(navs, name, generation, request_id, job);
        }
        RouteSubmission::Refused(detail) => {
            publish_unsubmitted_route_failure(navs, name, generation, request_id, kind, &detail);
        }
    }
}

/// The job a demand runs: a pending request is prepared now and a prepared job
/// is reused. A failed preparation publishes its refusal and yields nothing.
fn prepare_route_demand(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    demand: RouteDemand,
) -> Option<(Box<RouteJob>, RouteDemandKind)> {
    match demand {
        RouteDemand::Pending { request, kind } => {
            let failure_kind = kind.clone();
            match RouteJob::prepare(name, request, kind) {
                Ok(job) => {
                    let kind = job
                        .kind
                        .as_ref()
                        .expect("prepared route has a demand kind")
                        .clone();
                    Some((Box::new(job), kind))
                }
                Err(error) => {
                    publish_unsubmitted_route_failure(
                        navs,
                        name,
                        generation,
                        request_id,
                        failure_kind,
                        &error.to_string(),
                    );
                    None
                }
            }
        }
        RouteDemand::Prepared(job) => {
            let kind = job
                .kind
                .as_ref()
                .expect("prepared route has a demand kind")
                .clone();
            Some((job, kind))
        }
        RouteDemand::Preparing { .. } => None,
    }
}

/// What a route job's submission to the work service produced.
enum RouteSubmission {
    Accepted(WorkTicket<RouteWorkSpec>, WorkCancellation<RouteWorkSpec>),
    Full(Box<RouteJob>),
    Refused(String),
}

fn submit_route_job(
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    scope: Scope,
    kind: &RouteDemandKind,
    mut job: Box<RouteJob>,
) -> RouteSubmission {
    let input = *job.submission();
    let mut service = shared.lock();
    let before = service.publications().capacity().sequence();
    let conditions = ProcessConditions::new(service.incarnation());
    match service.mint_identity(scope, kind.origin()) {
        Err(error) => RouteSubmission::Refused(error.to_string()),
        Ok(identity) => {
            job.identity = Some(identity);
            let job = RouteWorkJob::new(job);
            match service.try_submit::<RouteWorkSpec, _>(identity, &input, job, &conditions) {
                Ok(ticket) => match service.cancellation_handle(ticket) {
                    Ok(cancellation) => RouteSubmission::Accepted(ticket, cancellation),
                    Err(error) => {
                        let _ = service.abandon(ticket, Cancellation::ScopeInvalidated);
                        RouteSubmission::Refused(error.to_string())
                    }
                },
                Err(refused) => {
                    let (reason, job) = refused.into_parts();
                    if reason == SubmissionRefusal::Full {
                        let mut job = job.into_job();
                        // A release racing admission must permit another attempt.
                        job.admission_capacity = Some(before);
                        RouteSubmission::Full(job)
                    } else {
                        RouteSubmission::Refused(reason.to_string())
                    }
                }
            }
        }
    }
}

/// Install an accepted ticket as the slot's route owner, unless the demand it
/// answers was superseded; an uninstalled ticket is abandoned.
fn install_route_ticket(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    owner: Box<RouteTicketOwner>,
) {
    let mut owner = Some(owner);
    let installed = {
        let mut all = navs.lock().expect("navigation state mutex is not poisoned");
        all.get_mut(name).is_some_and(|bot| {
            if bot.route_ticket.is_some() || !pending_demand_matches(bot, generation, request_id) {
                return false;
            }
            bot.pending_route = None;
            bot.route_ticket = owner.take();
            true
        })
    };
    if !installed {
        if let Some(mut owner) = owner {
            owner.abandon(Cancellation::Superseded);
        }
    }
}

/// Whether the slot's pending demand is the one this result answers.
fn pending_demand_matches(bot: &NavBot, generation: u64, request_id: u64) -> bool {
    bot.pending_route
        .as_ref()
        .is_some_and(|demand| demand.matches(generation, request_id))
}

pub(super) fn take_route_ticket_owner(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    identity: WorkIdentity,
    revision: InputRevision,
) -> Option<Box<RouteTicketOwner>> {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let bot = all.get_mut(name)?;
    if !bot
        .route_ticket
        .as_ref()
        .is_some_and(|owner| owner.identity == identity && owner.revision == revision)
    {
        return None;
    }
    bot.route_ticket.take()
}

pub(super) fn publish_accepted_route_failure(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    kind: RouteDemandKind,
    detail: &str,
) {
    publish_accepted_route_refusal(
        navs,
        name,
        generation,
        request_id,
        kind,
        RouteRefusalReceipt {
            detail,
            refusal: None,
        },
    );
}

/// The host detail of a refused accepted route, with the typed refusal a walk
/// carries when the refusal has one.
pub(super) struct RouteRefusalReceipt<'a> {
    detail: &'a str,
    refusal: Option<script::native::WalkRefusal>,
}

pub(super) fn publish_accepted_route_refusal(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    kind: RouteDemandKind,
    receipt: RouteRefusalReceipt<'_>,
) {
    let RouteRefusalReceipt { detail, refusal } = receipt;
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get_mut(name) else {
        return;
    };
    match kind {
        RouteDemandKind::Advisory {
            authority,
            evidence,
        } => {
            if bot.advisory_request_id == request_id && authority.live() {
                let mut receipt = advisory_refusal(&authority, evidence, detail);
                if let Some(refusal) = refusal {
                    receipt.refusal = Some(refusal);
                }
                bot.assess_result = Some(Box::new((authority, receipt)));
            }
        }
        RouteDemandKind::Walk { authority } => {
            if bot.route_generation != generation
                || bot.walk_request_id != request_id
                || authority.as_ref().is_some_and(|owner| !owner.live())
            {
                return;
            }
            if let Some((to, radius, allow_teleports, ..)) = bot.requested_route {
                if bot.armed_outcome_may_publish(request_id) {
                    bot.note_failure(generation, request_id, to, radius, allow_teleports);
                }
            }
            if let Some(refusal) = refusal {
                bot.risk_refusal = Some(Box::new((request_id, refusal)));
            }
            if authority.is_some() {
                bot.native_walk_failure = Some((request_id, script::native::WalkEnd::Refused));
            }
            if bot.walk_outcome_generation == generation
                && bot.walk_outcome_request_id == request_id
            {
                bot.walk_outcome_detail = Some(Arc::from(detail));
            }
            bot.requested_route = None;
        }
    }
}

pub(crate) fn publish_route_owner_refusal(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    kind: RouteDemandKind,
    error: nav_planner::producer::OwnerResultRefusal,
) {
    let refusal = match &error {
        nav_planner::producer::OwnerResultRefusal::TooLarge { requested, maximum } => {
            Some(script::native::WalkRefusal::RouteTooLarge {
                required_bytes: *requested,
                maximum_bytes: *maximum,
            })
        }
        nav_planner::producer::OwnerResultRefusal::Full { .. }
        | nav_planner::producer::OwnerResultRefusal::SizeOverflow => None,
    };
    let detail = refusal
        .as_ref()
        .map_or_else(|| error.to_string(), |refusal| refusal.to_string());
    publish_accepted_route_refusal(
        navs,
        name,
        generation,
        request_id,
        kind,
        RouteRefusalReceipt {
            detail: &detail,
            refusal,
        },
    );
}

pub(super) fn make_compact_route_path(
    route: CompactRoute,
    lease: &NavLease,
    identity: WorkIdentity,
    revision: InputRevision,
    reservation: &OwnerResultReservation,
    prereq_content: Option<Arc<RoutePrereqContent>>,
) -> (RoutePath, Arc<dyn std::any::Any + Send + Sync>) {
    let plan = nav_planner::producer::publish_compact_route(
        lease,
        identity,
        revision,
        route,
        reservation.clone(),
    );
    let custody = Arc::new(reservation.clone().hold(plan.clone()));
    let custody_any: Arc<dyn std::any::Any + Send + Sync> = custody;
    (
        RoutePath::compact(
            plan,
            lease.clone(),
            Arc::clone(&custody_any),
            prereq_content,
        ),
        custody_any,
    )
}
