use super::*;
use crate::script_runtime::arc_slice_heap_bytes;
use api::identity::PublishSequence;
use api::identity::WorkIdentity;
use api::work::InputRevision;
use nav_planner::bank_fetch::BankStep;
use nav_planner::contract::NavLease;
use nav_planner::contract::RoutePlanLease;
use nav_planner::producer::OwnerResultLedger;
use nav_planner::producer::OwnerResultReservation;
use nav_planner::router::AvoidRect;
use nav_planner::router::CompactRoute;
use std::collections::VecDeque;

pub(super) fn route_output_retained_bytes(
    output: &RouteJobOutput,
) -> Result<Option<usize>, nav_planner::producer::OwnerResultRefusal> {
    if !matches!(&output.kind, RouteDemandKind::Walk { .. }) {
        return Ok(None);
    }
    let shared = shared_route_bytes(output)?;
    let retained = match &output.outcome {
        RouteJobOutcome::NoPath => return Ok(None),
        RouteJobOutcome::Route(route) => route_outcome_bytes(route, &shared)?,
        RouteJobOutcome::Bank {
            steps,
            route,
            final_route,
        } => bank_outcome_bytes(output, steps, route.as_ref(), final_route, &shared)?,
    };
    Ok(Some(retained))
}

/// The retained-byte terms every walk output carries, whatever its outcome.
struct SharedRouteBytes {
    custody_bytes: usize,
    basis_bytes: usize,
    route_basis_layout: usize,
    sidecar_bytes: usize,
}

fn shared_route_bytes(
    output: &RouteJobOutput,
) -> Result<SharedRouteBytes, nav_planner::producer::OwnerResultRefusal> {
    let custody_bytes = OwnerResultLedger::owner_result_bytes::<RoutePlanLease>(0)
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
    let basis_bytes = arc_slice_heap_bytes::<AvoidRect>(output.basis_avoid.len())
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
    let route_basis_layout = std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
        .extend(std::alloc::Layout::new::<crate::admission::RouteBasis>())
        .map_err(|_| nav_planner::producer::OwnerResultRefusal::SizeOverflow)?
        .0
        .pad_to_align()
        .size();
    let sidecar_bytes = output
        .prereq_content
        .as_ref()
        .map_or(Some(0), |content| content.retained_bytes())
        .and_then(|current| {
            let final_bytes = match (
                output.prereq_content.as_ref(),
                output.final_prereq_content.as_ref(),
            ) {
                (Some(current), Some(final_content)) if Arc::ptr_eq(current, final_content) => 0,
                (_, Some(final_content)) => final_content.retained_bytes()?,
                (_, None) => 0,
            };
            current.checked_add(final_bytes)
        })
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
    Ok(SharedRouteBytes {
        custody_bytes,
        basis_bytes,
        route_basis_layout,
        sidecar_bytes,
    })
}

fn route_outcome_bytes(
    route: &CompactRoute,
    shared: &SharedRouteBytes,
) -> Result<usize, nav_planner::producer::OwnerResultRefusal> {
    nav_planner::producer::compact_route_storage_bytes(route)
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?
        .checked_add(std::mem::size_of::<RoutePath>())
        .and_then(|bytes| bytes.checked_add(shared.custody_bytes))
        .and_then(|bytes| bytes.checked_add(shared.basis_bytes))
        .and_then(|bytes| bytes.checked_add(shared.route_basis_layout))
        .and_then(|bytes| bytes.checked_add(shared.sidecar_bytes))
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)
}

fn bank_outcome_bytes(
    output: &RouteJobOutput,
    steps: &VecDeque<BankStep>,
    route: Option<&CompactRoute>,
    final_route: &CompactRoute,
    shared: &SharedRouteBytes,
) -> Result<usize, nav_planner::producer::OwnerResultRefusal> {
    let routes = bank_route_bytes(route, final_route, shared)?;
    let buffers = bank_buffer_bytes(output, steps)?;
    routes
        .checked_add(buffers)
        .and_then(|bytes| bytes.checked_add(std::mem::size_of::<RoutePath>()))
        .and_then(|bytes| bytes.checked_add(std::mem::size_of::<PendingBankFetch>()))
        .and_then(|bytes| bytes.checked_add(shared.basis_bytes))
        .and_then(|bytes| bytes.checked_add(shared.route_basis_layout))
        .and_then(|bytes| bytes.checked_add(shared.sidecar_bytes))
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)
}

/// The route storage a bank outcome holds: its current route, its final route
/// and the shared custody the outcome keeps.
fn bank_route_bytes(
    route: Option<&CompactRoute>,
    final_route: &CompactRoute,
    shared: &SharedRouteBytes,
) -> Result<usize, nav_planner::producer::OwnerResultRefusal> {
    let current = match route {
        Some(route) => nav_planner::producer::compact_route_storage_bytes(route)
            .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?,
        None => 0,
    };
    let final_route = nav_planner::producer::compact_route_storage_bytes(final_route)
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
    let shared_custody = if route.is_some() {
        shared
            .custody_bytes
            .checked_mul(2)
            .and_then(|bytes| bytes.checked_sub(OwnerResultReservation::storage_bytes()))
            .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?
    } else {
        shared.custody_bytes
    };
    current
        .checked_add(final_route)
        .and_then(|bytes| bytes.checked_add(shared_custody))
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)
}

/// The step and avoid buffers a bank outcome holds.
fn bank_buffer_bytes(
    output: &RouteJobOutput,
    steps: &VecDeque<BankStep>,
) -> Result<usize, nav_planner::producer::OwnerResultRefusal> {
    let step_bytes = steps
        .capacity()
        .checked_mul(std::mem::size_of::<BankStep>())
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
    let avoid_bytes = output
        .bank_avoid_copy
        .capacity()
        .checked_mul(std::mem::size_of::<AvoidRect>())
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
    step_bytes
        .checked_add(avoid_bytes)
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)
}

pub(super) fn route_ticket_is_current(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    identity: WorkIdentity,
    revision: InputRevision,
) -> bool {
    let all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get(name) else {
        return false;
    };
    bot.route_ticket
        .as_ref()
        .is_some_and(|owner| owner.identity == identity && owner.revision == revision)
}

pub(super) fn take_route_demand(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    capacity: Option<PublishSequence>,
) -> Option<(RouteDemand, Option<Scope>)> {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let bot = all.get_mut(name)?;
    if bot.route_ticket.is_some() {
        return None;
    }
    let pending = bot.pending_route.as_deref()?;
    if matches!(pending, RouteDemand::Preparing { .. })
        || matches!(pending, RouteDemand::Prepared(job) if capacity.is_some() && job.admission_capacity == capacity)
    {
        return None;
    }
    let scope = match pending {
        RouteDemand::Pending { kind, .. } => bot.route_work_scope(kind),
        RouteDemand::Prepared(job) => job
            .kind
            .as_ref()
            .and_then(|kind| bot.route_work_scope(kind)),
        RouteDemand::Preparing { .. } => None,
    };
    let placeholder = RouteDemand::Preparing {
        generation: pending.generation(),
        request_id: pending.request_id(),
        kind: pending
            .kind()
            .expect("queued route work retains its demand kind"),
    };
    let demand = std::mem::replace(bot.pending_route.as_deref_mut()?, placeholder);
    Some((demand, scope))
}

pub(super) fn route_demand_placeholder_is_current(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
) -> bool {
    let all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get(name) else {
        return false;
    };
    bot.route_ticket.is_none()
        && bot
            .pending_route
            .as_ref()
            .is_some_and(|demand| demand.matches(generation, request_id))
}

pub(super) fn restore_prepared_route_demand(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    job: Box<RouteJob>,
) -> bool {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get_mut(name) else {
        return false;
    };
    if bot.route_ticket.is_some()
        || !bot
            .pending_route
            .as_ref()
            .is_some_and(|demand| demand.matches(generation, request_id))
    {
        return false;
    }
    **bot
        .pending_route
        .as_mut()
        .expect("current demand retains its box") = RouteDemand::Prepared(job);
    true
}

pub(super) fn publish_unsubmitted_route_failure(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    kind: RouteDemandKind,
    detail: &str,
) {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get_mut(name) else {
        return;
    };
    if !bot
        .pending_route
        .as_ref()
        .is_some_and(|demand| demand.matches(generation, request_id))
        || bot.route_ticket.is_some()
    {
        return;
    }
    bot.pending_route = None;
    match kind {
        RouteDemandKind::Advisory {
            authority,
            evidence,
        } => {
            if bot.advisory_request_id == request_id && authority.live() {
                bot.assess_result = Some(Box::new((
                    authority.clone(),
                    advisory_refusal(&authority, evidence, detail),
                )));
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
            if authority.is_some() {
                bot.native_walk_failure = Some((request_id, script::native::WalkEnd::Refused));
                if bot.walk_outcome_generation == generation
                    && bot.walk_outcome_request_id == request_id
                {
                    bot.walk_outcome_detail = Some(Arc::from(detail));
                }
            }
            bot.requested_route = None;
        }
    }
}

pub(super) fn compact_route_ticks(lease: &NavLease, route: &CompactRoute) -> u32 {
    nav_planner::producer::compact_route_view(lease, route)
        .ok()
        .and_then(|view| script::combat::risk::RoutePath::new(view).ok())
        .and_then(|path| u32::try_from(path.ticks()).ok())
        .unwrap_or(0)
}
