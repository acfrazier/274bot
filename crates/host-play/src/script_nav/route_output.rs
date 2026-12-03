use super::*;

pub(crate) struct RouteJobOutput {
    pub(super) candidate_goals: bool,
    pub(super) kind: RouteDemandKind,
    pub(super) completion: RouteCompletion,
    pub(super) identity: WorkIdentity,
    pub(super) revision: InputRevision,
    pub(super) generation: u64,
    pub(super) request_id: u64,
    pub(super) lease: Option<NavLease>,
    pub(super) basis_avoid: Arc<[AvoidRect]>,
    pub(super) opts: FindOptions,
    pub(super) compat_v1: bool,
    pub(super) quest_evidence: Option<nav_planner::quest_gates::QuestEvidence>,
    pub(super) prereq_content: Option<Arc<RoutePrereqContent>>,
    pub(super) final_prereq_content: Option<Arc<RoutePrereqContent>>,
    pub(super) outcome: RouteJobOutcome,
    pub(super) search_result: Option<RouteSearchResultKind>,
    pub(super) assessment: Option<Arc<script::combat::risk::RouteAssessment>>,
    pub(super) food_route: Option<Arc<script::quester::FoodRoute>>,
    pub(super) refusal: Option<script::native::WalkRefusal>,
    pub(super) blocked: Box<[ZoneKey]>,
    pub(super) native_failure: Option<script::native::WalkEnd>,
    pub(super) detail: Option<String>,
    pub(super) missing: Vec<MissingCarry>,
    pub(super) bank_avoid_copy: Vec<AvoidRect>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "The bank outcome retains both charged routes without a separate result allocation."
)]
pub(super) enum RouteJobOutcome {
    Route(CompactRoute),
    Bank {
        steps: VecDeque<BankStep>,
        route: Option<CompactRoute>,
        final_route: CompactRoute,
    },
    NoPath,
}

impl RouteJobOutcome {
    pub(super) fn current_route(&self) -> Option<&CompactRoute> {
        match self {
            Self::Route(route) => Some(route),
            Self::Bank {
                route, final_route, ..
            } => Some(route.as_ref().unwrap_or(final_route)),
            Self::NoPath => None,
        }
    }
}
#[derive(Debug)]
struct RouteGateGroup {
    leg: u16,
    crossing: api::prereq_steps::CrossingId,
    gates: Arc<[api::prereq_steps::ActionableGate]>,
}

#[derive(Debug, PartialEq, Eq)]
struct RouteRefusalCandidate {
    leg: u16,
    gate: api::selected::QuestGate,
    row: u16,
    crossing_entry: u8,
    page_entry: u8,
    quest: api::selected::FactKey,
    signal: api::selected::FactKey,
    possible: api::selected::InclusiveRange,
    after: api::selected::InclusiveRange,
    refused: api::selected::InclusiveRange,
}

pub(crate) struct RoutePrereqContent {
    pub(crate) run: api::selected::RunKey,
    pub(crate) gates: Arc<[api::prereq_steps::ActionableGate]>,
    gate_groups: Arc<[RouteGateGroup]>,
    pub(crate) crossing_passes: Arc<[nav_executor::CrossingPass]>,
    pub(crate) refusal_texts: Arc<[(api::prereq_steps::CrossingId, Arc<str>)]>,
    refusal_candidates: Arc<[RouteRefusalCandidate]>,
}

impl RoutePrereqContent {
    pub(crate) fn refusal_observation(
        &self,
        leg: usize,
        crossing: api::prereq_steps::CrossingId,
        edge_gates: &[api::selected::QuestGate],
        matched: nav_executor::RefusalMatch,
    ) -> Option<Arc<api::prereq_knowledge::RefusalObservation>> {
        let leg = u16::try_from(leg).ok()?;
        let mut ordinal = 0usize;
        let candidate = self
            .refusal_candidates
            .iter()
            .zip(self.refusal_texts.iter())
            .find_map(|(candidate, (text_crossing, _))| {
                if *text_crossing != crossing {
                    return None;
                }
                let current = ordinal;
                ordinal += 1;
                (current == usize::from(matched.text)).then_some(candidate)
            })?;
        if candidate.leg != leg || !edge_gates.contains(&candidate.gate) {
            return None;
        }
        let group = self
            .gate_groups
            .iter()
            .find(|group| group.leg == leg && group.crossing == crossing)?;
        if !group
            .gates
            .iter()
            .all(|gate| edge_gates.contains(&gate.gate))
        {
            return None;
        }
        Some(Arc::new(api::prereq_knowledge::RefusalObservation {
            crossing,
            leg,
            gates: Arc::clone(&group.gates),
            matched: api::prereq_knowledge::CatalogRef {
                row: candidate.row,
                entry: candidate.crossing_entry,
            },
            fact: api::prereq_knowledge::Fact {
                quest: candidate.quest.clone(),
                signal: candidate.signal.clone(),
                possible: candidate.possible,
                after: candidate.after,
                refused: Some(candidate.refused),
                source: api::prereq_knowledge::FactSource::Refusal {
                    row: candidate.row,
                    entry: candidate.page_entry,
                },
                observed: EvidenceStamp {
                    run: self.run,
                    tick: matched.tick,
                    sequence: matched.sequence,
                },
            },
        }))
    }

    pub(crate) fn retained_bytes(&self) -> Option<usize> {
        let (content_layout, _) = std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
            .extend(std::alloc::Layout::new::<Self>())
            .ok()?;
        let mut bytes = content_layout.pad_to_align().size();
        for allocation in [
            arc_slice_heap_bytes::<api::prereq_steps::ActionableGate>(self.gates.len())?,
            arc_slice_heap_bytes::<RouteGateGroup>(self.gate_groups.len())?,
            arc_slice_heap_bytes::<nav_executor::CrossingPass>(self.crossing_passes.len())?,
            arc_slice_heap_bytes::<(api::prereq_steps::CrossingId, Arc<str>)>(
                self.refusal_texts.len(),
            )?,
            arc_slice_heap_bytes::<RouteRefusalCandidate>(self.refusal_candidates.len())?,
        ] {
            bytes = bytes.checked_add(allocation)?;
        }
        for group in self.gate_groups.iter() {
            bytes = bytes.checked_add(
                arc_slice_heap_bytes::<api::prereq_steps::ActionableGate>(group.gates.len())?,
            )?;
        }
        Some(bytes)
    }
}

pub(crate) fn route_prereq_content(
    catalog: &api::prereq_steps::PrereqCatalog,
    run: api::selected::RunKey,
    gates: Arc<[api::prereq_steps::ActionableGate]>,
) -> Option<Arc<RoutePrereqContent>> {
    if gates.is_empty() {
        return None;
    }
    // Proved crossings need no repair row. They must not discard refusal
    // metadata for later registered crossings on the same accepted route.
    let mut registered: Option<Vec<api::prereq_steps::ActionableGate>> = None;
    for (index, gate) in gates.iter().enumerate() {
        if catalog.for_journal(&gate.gate).is_some()
            || catalog.for_gate(&gate.gate, &gate.crossing).is_some()
        {
            if let Some(registered) = registered.as_mut() {
                registered.push(gate.clone());
            }
        } else {
            if gate.truth != api::selected::Truth::True {
                return None;
            }
            if registered.is_none() {
                let mut retained = Vec::new();
                retained.try_reserve_exact(gates.len() - 1).ok()?;
                retained.extend_from_slice(&gates[..index]);
                registered = Some(retained);
            }
        }
    }
    let gates = registered.map_or(gates, Arc::from);
    if gates.is_empty() {
        return None;
    }

    let mut grouped = Vec::<(
        u16,
        api::prereq_steps::CrossingId,
        Vec<api::prereq_steps::ActionableGate>,
    )>::new();
    grouped.try_reserve_exact(gates.len()).ok()?;
    for gate in gates.iter() {
        if let Some((leg, crossing, group)) = grouped.last_mut() {
            if *leg == gate.leg && *crossing == gate.crossing {
                group.try_reserve(1).ok()?;
                group.push(gate.clone());
                continue;
            }
        }
        let mut group = Vec::new();
        group.try_reserve_exact(1).ok()?;
        group.push(gate.clone());
        grouped.push((gate.leg, gate.crossing, group));
    }
    let mut gate_groups = Vec::new();
    gate_groups.try_reserve_exact(grouped.len()).ok()?;
    for (leg, crossing, group) in grouped {
        gate_groups.push(RouteGateGroup {
            leg,
            crossing,
            gates: group.into(),
        });
    }

    let mut crossing_passes = Vec::<nav_executor::CrossingPass>::new();
    crossing_passes.try_reserve_exact(gates.len()).ok()?;
    let mut ambiguous_passes = Vec::<api::prereq_steps::CrossingId>::new();
    ambiguous_passes.try_reserve_exact(gates.len()).ok()?;
    let mut refusal_entries = Vec::<(
        api::prereq_steps::CrossingId,
        Arc<str>,
        RouteRefusalCandidate,
    )>::new();
    let mut refusal_conflicts = Vec::<api::prereq_steps::CrossingId>::new();
    refusal_conflicts.try_reserve_exact(gates.len()).ok()?;

    for group in &gate_groups {
        for gate in group.gates.iter() {
            // Journal evidence is acquired before route acceptance. It does
            // not invent a server crossing message or refusal classifier.
            if catalog.for_journal(&gate.gate).is_some() {
                continue;
            }
            let (row_index, row) = catalog.for_gate(&gate.gate, &gate.crossing)?;
            let (crossing_entry, entry) = row.crossing(&gate.crossing)?;
            let pass = nav_executor::CrossingPass {
                crossing: entry.crossing,
                message: Arc::clone(&entry.pass.message),
                landing: entry.pass.landing,
                delay_ticks: entry.delay.ticks,
            };
            if !ambiguous_passes.contains(&gate.crossing) {
                if let Some(existing) = crossing_passes
                    .iter()
                    .find(|existing| existing.crossing == gate.crossing)
                {
                    if existing != &pass {
                        ambiguous_passes.push(gate.crossing);
                    }
                } else {
                    crossing_passes.try_reserve(1).ok()?;
                    crossing_passes.push(pass);
                }
            }

            if refusal_conflicts.contains(&gate.crossing) {
                continue;
            }
            for (page_index, page) in row.probe.refuse.iter().enumerate() {
                let Some(page_entry) = u8::try_from(page_index).ok() else {
                    refusal_conflicts.push(gate.crossing);
                    break;
                };
                let Some(after) = row.after_for(page.proves) else {
                    continue;
                };
                let candidate = RouteRefusalCandidate {
                    leg: gate.leg,
                    gate: gate.gate.clone(),
                    row: row_index,
                    crossing_entry,
                    page_entry,
                    quest: row.establishes.quest.clone(),
                    signal: row.establishes.signal.clone(),
                    possible: page.proves,
                    after,
                    refused: row.establishes.values,
                };
                if let Some((_, _, existing)) =
                    refusal_entries.iter().find(|(crossing, text, _)| {
                        *crossing == gate.crossing && text.as_ref() == page.page.as_ref()
                    })
                {
                    if existing != &candidate {
                        refusal_conflicts.push(gate.crossing);
                        break;
                    }
                    continue;
                }
                let text_count = refusal_entries
                    .iter()
                    .filter(|(crossing, _, _)| *crossing == gate.crossing)
                    .count();
                if text_count > usize::from(u8::MAX) {
                    refusal_conflicts.push(gate.crossing);
                    break;
                }
                refusal_entries.try_reserve(1).ok()?;
                refusal_entries.push((gate.crossing, Arc::clone(&page.page), candidate));
            }
        }
    }

    crossing_passes.retain(|pass| !ambiguous_passes.contains(&pass.crossing));
    refusal_entries.retain(|(crossing, _, _)| !refusal_conflicts.contains(crossing));
    let mut refusal_texts = Vec::new();
    let mut refusal_candidates = Vec::new();
    refusal_texts
        .try_reserve_exact(refusal_entries.len())
        .ok()?;
    refusal_candidates
        .try_reserve_exact(refusal_entries.len())
        .ok()?;
    for (crossing, text, candidate) in refusal_entries {
        refusal_texts.push((crossing, text));
        refusal_candidates.push(candidate);
    }

    Some(Arc::new(RoutePrereqContent {
        run,
        gates,
        gate_groups: gate_groups.into(),
        crossing_passes: crossing_passes.into(),
        refusal_texts: refusal_texts.into(),
        refusal_candidates: refusal_candidates.into(),
    }))
}

pub(super) fn route_assessment_future_layout_bytes(
    world: &Arc<NavWorld>,
    lease: &NavLease,
    admission: crate::admission::Admission,
) -> Option<usize> {
    let future = assess_route_outcome_cooperative(
        Arc::clone(world),
        lease.clone(),
        admission,
        RouteJobOutcome::NoPath,
    );
    Some(std::mem::size_of_val(&future))
}

pub(super) async fn assess_route_outcome_cooperative(
    world: Arc<NavWorld>,
    lease: NavLease,
    admission: crate::admission::Admission,
    outcome: RouteJobOutcome,
) -> Result<
    (
        RouteJobOutcome,
        Option<Arc<script::combat::risk::RouteAssessment>>,
        bool,
    ),
    RouteJobError,
> {
    let Some(route) = outcome.current_route() else {
        return Ok((outcome, None, true));
    };
    if admission.escape.is_some_and(crate::admission::escape_live) {
        return Ok((RouteJobOutcome::NoPath, None, false));
    }
    let view = nav_planner::producer::compact_route_view(&lease, route)
        .map_err(|_| RouteJobError::ResultShape)?;
    let mut yield_unit = crate::admission::route_yield_unit;
    let assessment =
        crate::admission::assess_view_cooperative(view, &world, &admission, &mut yield_unit).await;
    let view = nav_planner::producer::compact_route_view(&lease, route)
        .map_err(|_| RouteJobError::ResultShape)?;
    let permitted = crate::admission::permits_view_cooperative(
        view,
        &world,
        &admission,
        &assessment,
        &mut yield_unit,
    )
    .await;
    Ok((outcome, Some(assessment), permitted))
}

enum RouteReservation {
    NotNeeded,
    Full,
    Failed(String),
    Refused(nav_planner::producer::OwnerResultRefusal),
    Reserved(Option<OwnerResultReservation>),
}

fn route_output_retained_bytes(
    output: &RouteJobOutput,
) -> Result<Option<usize>, nav_planner::producer::OwnerResultRefusal> {
    if !matches!(&output.kind, RouteDemandKind::Walk { .. }) {
        return Ok(None);
    }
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
    let retained = match &output.outcome {
        RouteJobOutcome::NoPath => return Ok(None),
        RouteJobOutcome::Route(route) => nav_planner::producer::compact_route_storage_bytes(route)
            .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?
            .checked_add(std::mem::size_of::<RoutePath>())
            .and_then(|bytes| bytes.checked_add(custody_bytes))
            .and_then(|bytes| bytes.checked_add(basis_bytes))
            .and_then(|bytes| bytes.checked_add(route_basis_layout))
            .and_then(|bytes| bytes.checked_add(sidecar_bytes))
            .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?,
        RouteJobOutcome::Bank {
            steps,
            route,
            final_route,
        } => {
            let current = match route {
                Some(route) => nav_planner::producer::compact_route_storage_bytes(route)
                    .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?,
                None => 0,
            };
            let final_route = nav_planner::producer::compact_route_storage_bytes(final_route)
                .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
            let shared_custody = if route.is_some() {
                custody_bytes
                    .checked_mul(2)
                    .and_then(|bytes| bytes.checked_sub(OwnerResultReservation::storage_bytes()))
                    .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?
            } else {
                custody_bytes
            };
            let step_bytes = steps
                .capacity()
                .checked_mul(std::mem::size_of::<BankStep>())
                .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
            let avoid_bytes = output
                .bank_avoid_copy
                .capacity()
                .checked_mul(std::mem::size_of::<AvoidRect>())
                .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
            current
                .checked_add(final_route)
                .and_then(|bytes| bytes.checked_add(std::mem::size_of::<RoutePath>()))
                .and_then(|bytes| bytes.checked_add(std::mem::size_of::<PendingBankFetch>()))
                .and_then(|bytes| bytes.checked_add(step_bytes))
                .and_then(|bytes| bytes.checked_add(avoid_bytes))
                .and_then(|bytes| bytes.checked_add(shared_custody))
                .and_then(|bytes| bytes.checked_add(basis_bytes))
                .and_then(|bytes| bytes.checked_add(route_basis_layout))
                .and_then(|bytes| bytes.checked_add(sidecar_bytes))
                .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?
        }
    };
    Ok(Some(retained))
}

fn route_ticket_is_current(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    identity: WorkIdentity,
    revision: InputRevision,
) -> bool {
    let all = navs.lock().expect("navigation state mutex is not poisoned");
    all.get(name).is_some_and(|bot| {
        bot.route_ticket
            .as_ref()
            .is_some_and(|owner| owner.identity == identity && owner.revision == revision)
    })
}

fn take_route_demand(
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

fn route_demand_placeholder_is_current(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
) -> bool {
    let all = navs.lock().expect("navigation state mutex is not poisoned");
    all.get(name).is_some_and(|bot| {
        bot.route_ticket.is_none()
            && bot
                .pending_route
                .as_ref()
                .is_some_and(|demand| demand.matches(generation, request_id))
    })
}

fn restore_prepared_route_demand(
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

fn publish_unsubmitted_route_failure(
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

fn compact_route_ticks(lease: &NavLease, route: &CompactRoute) -> u32 {
    nav_planner::producer::compact_route_view(lease, route)
        .ok()
        .and_then(|view| script::combat::risk::RoutePath::new(view).ok())
        .and_then(|path| u32::try_from(path.ticks()).ok())
        .unwrap_or(0)
}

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

fn pump_route_work_on_service(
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
    if let Some((demand, scope)) = take_route_demand(navs, name, capacity) {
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
        let (mut job, kind) = match demand {
            RouteDemand::Pending { request, kind } => {
                let failure_kind = kind.clone();
                match RouteJob::prepare(name, request, kind) {
                    Ok(job) => {
                        let kind = job
                            .kind
                            .as_ref()
                            .expect("prepared route has a demand kind")
                            .clone();
                        (Box::new(job), kind)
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
                        return;
                    }
                }
            }
            RouteDemand::Prepared(job) => {
                let kind = job
                    .kind
                    .as_ref()
                    .expect("prepared route has a demand kind")
                    .clone();
                (job, kind)
            }
            RouteDemand::Preparing { .. } => return,
        };

        if !route_demand_placeholder_is_current(navs, name, generation, request_id) {
            drop(job);
            return;
        }
        let revision = job.revision;
        let input = *job.submission();
        enum Submission {
            Accepted(WorkTicket<RouteWorkSpec>, WorkCancellation<RouteWorkSpec>),
            Full(Box<RouteJob>),
            Refused(String),
        }
        let submission = {
            let mut service = shared.lock();
            let before = service.publications().capacity().sequence();
            let conditions = ProcessConditions::new(service.incarnation());
            match service.mint_identity(scope, kind.origin()) {
                Err(error) => Submission::Refused(error.to_string()),
                Ok(identity) => {
                    job.identity = Some(identity);
                    let job = RouteWorkJob::new(job);
                    match service.try_submit::<RouteWorkSpec, _>(identity, &input, job, &conditions)
                    {
                        Ok(ticket) => match service.cancellation_handle(ticket) {
                            Ok(cancellation) => Submission::Accepted(ticket, cancellation),
                            Err(error) => {
                                let _ = service.abandon(ticket, Cancellation::ScopeInvalidated);
                                Submission::Refused(error.to_string())
                            }
                        },
                        Err(refused) => {
                            let (reason, job) = refused.into_parts();
                            if reason == SubmissionRefusal::Full {
                                let mut job = job.into_job();
                                // A release racing admission must permit another attempt.
                                job.admission_capacity = Some(before);
                                Submission::Full(job)
                            } else {
                                Submission::Refused(reason.to_string())
                            }
                        }
                    }
                }
            }
        };
        match submission {
            Submission::Accepted(ticket, cancellation) => {
                let identity = ticket.identity();
                let mut owner = Some(Box::new(RouteTicketOwner {
                    identity,
                    revision,
                    generation,
                    request_id,
                    kind,
                    cancellation,
                    active: true,
                }));
                let installed = {
                    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
                    all.get_mut(name).is_some_and(|bot| {
                        if bot.route_ticket.is_some()
                            || !bot
                                .pending_route
                                .as_ref()
                                .is_some_and(|demand| demand.matches(generation, request_id))
                        {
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
            Submission::Full(job) => {
                restore_prepared_route_demand(navs, name, generation, request_id, job);
            }
            Submission::Refused(detail) => {
                publish_unsubmitted_route_failure(
                    navs, name, generation, request_id, kind, &detail,
                );
            }
        }
    }
}

fn take_route_ticket_owner(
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

fn publish_accepted_route_failure(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    kind: RouteDemandKind,
    detail: &str,
) {
    publish_accepted_route_refusal(navs, name, generation, request_id, kind, detail, None);
}

fn publish_accepted_route_refusal(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    kind: RouteDemandKind,
    detail: &str,
    refusal: Option<script::native::WalkRefusal>,
) {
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
    publish_accepted_route_refusal(navs, name, generation, request_id, kind, &detail, refusal);
}

fn make_compact_route_path(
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

fn apply_route_output(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    mut output: RouteJobOutput,
    reservation: Option<OwnerResultReservation>,
) {
    let _completion = output.completion;
    if let Some(search_result) = output.search_result {
        log_walk_arm_bot(|| {
            format!(
                "route_search search_result={search_result} generation={} request_id={}",
                output.generation, output.request_id
            )
        });
    }
    match output.kind {
        RouteDemandKind::Advisory {
            authority,
            evidence,
        } => {
            if !authority.live() {
                return;
            }
            let lease = output.lease.as_ref();
            let route_ticks = lease
                .zip(output.outcome.current_route())
                .map_or(0, |(lease, route)| compact_route_ticks(lease, route));
            let food_route = output.food_route.take();
            let no_path = matches!(output.outcome, RouteJobOutcome::NoPath);
            let detail = output
                .assessment
                .as_ref()
                .map(|assessment| Arc::clone(&assessment.reason))
                .or_else(|| {
                    no_path.then(|| Arc::from("No route within the request's hard constraints"))
                });
            let detail = match (output.search_result, detail) {
                (Some(search_result), Some(detail)) => Some(Arc::from(format!(
                    "search_result={search_result}; {detail}"
                ))),
                (Some(search_result), None) => {
                    Some(Arc::from(format!("search_result={search_result}")))
                }
                (None, detail) => detail,
            };
            let detail = Some(Arc::from(format!(
                "{}; food exposure: {}",
                detail.as_deref().unwrap_or("route assessment"),
                if food_route.is_some() {
                    "planned route"
                } else {
                    "walking hunt-range fallback (no assessed route)"
                },
            )));
            let refusal = output.refusal.take().or_else(|| {
                no_path.then_some(script::native::WalkRefusal::NoRouteWithinBounds {
                    tried: 0,
                    last: None,
                })
            });
            let receipt = script::native::AssessReceipt {
                request_id: authority.request_id().get(),
                evidence,
                assessment: output.assessment.take(),
                refusal,
                detail,
                route_ticks,
                food_route,
            };
            let mut all = navs.lock().expect("navigation state mutex is not poisoned");
            if let Some(bot) = all.get_mut(name) {
                let stored =
                    bot.advisory_request_id == authority.request_id().get() && authority.live();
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
        RouteDemandKind::Walk { authority } => {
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
            let (route_path, pending, custody) = match output.outcome {
                RouteJobOutcome::NoPath => (None, None, None),
                RouteJobOutcome::Route(route) => {
                    let Some(reservation) = reservation.as_ref() else {
                        publish_accepted_route_failure(
                            navs,
                            name,
                            output.generation,
                            output.request_id,
                            RouteDemandKind::Walk { authority },
                            "route result could not obtain owner custody",
                        );
                        return;
                    };
                    let (path, custody) = make_compact_route_path(
                        route,
                        &lease,
                        output.identity,
                        output.revision,
                        reservation,
                        output.prereq_content.take(),
                    );
                    (Some(path), None, Some(custody))
                }
                RouteJobOutcome::Bank {
                    steps,
                    route,
                    final_route,
                } => {
                    let Some(reservation) = reservation.as_ref() else {
                        publish_accepted_route_failure(
                            navs,
                            name,
                            output.generation,
                            output.request_id,
                            RouteDemandKind::Walk { authority },
                            "bank route result could not obtain owner custody",
                        );
                        return;
                    };
                    let (final_path, final_custody) = make_compact_route_path(
                        final_route,
                        &lease,
                        output.identity,
                        output.revision,
                        reservation,
                        output.final_prereq_content.take(),
                    );
                    let (path, custody) = match route {
                        Some(route) => make_compact_route_path(
                            route,
                            &lease,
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
                    (Some(path), Some(pending), Some(custody))
                }
            };

            let mut all = navs.lock().expect("navigation state mutex is not poisoned");
            let Some(bot) = all.get_mut(name) else {
                return;
            };
            if bot.route_generation != output.generation || bot.walk_request_id != output.request_id
            {
                return;
            }
            let chosen_goal = if output.candidate_goals {
                pending.as_ref().map_or_else(
                    || route_path.as_ref().map(RoutePath::destination),
                    |pending| Some(pending.dest),
                )
            } else {
                None
            };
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
            let native_failure = output.native_failure.take().or_else(|| {
                bot.risk_refusal
                    .as_ref()
                    .map(|_| script::native::WalkEnd::Refused)
            });
            let native_failure = if no_path
                && native_failure
                    .as_ref()
                    .is_none_or(|failure| *failure == script::native::WalkEnd::Failed)
            {
                Some(script::native::WalkEnd::NoPath)
            } else {
                native_failure
            };
            let native_refused = native_failure == Some(script::native::WalkEnd::Refused);
            let detail = output.detail.take().map(Arc::from);
            let blocked = std::mem::take(&mut output.blocked);
            if let Some(path) = route_path {
                let Some(custody) = custody else {
                    return;
                };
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
                    if let Some(route) = bot.route_path_for_follow() {
                        bot.route_basis = Some(Arc::new(crate::admission::RouteBasis {
                            _route: route,
                            options: output.opts,
                            avoid: Arc::clone(&output.basis_avoid),
                            quest_evidence: output.quest_evidence.clone(),
                        }));
                    }
                }
                bot.admission_pending = true;
                bot.walk_outcome_detail = detail;
                if bot.walk_outcome_generation == output.generation
                    && bot.walk_outcome_request_id == output.request_id
                {
                    bot.native_walk_failure = native_failure.map(|end| (output.request_id, end));
                    bot.native_walk_blocked = if native_refused {
                        (!blocked.is_empty())
                            .then(|| (output.request_id, Arc::<[ZoneKey]>::from(blocked)))
                    } else {
                        None
                    };
                }
            } else {
                bot.publish_compact_route_failure(
                    output.generation,
                    output.request_id,
                    detail,
                    std::mem::take(&mut output.missing),
                    native_failure,
                    blocked,
                );
            }
            drop(reservation.take());
        }
    }
}

fn route_stage_retained_bytes(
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

fn retain_route_continuation(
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

fn harvest_route_terminal(
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    ledger: &OwnerResultLedger,
) {
    let (ticket, identity, revision, generation, request_id, kind) = {
        let all = navs.lock().expect("navigation state mutex is not poisoned");
        let Some(owner) = all.get(name).and_then(|bot| bot.route_ticket.as_ref()) else {
            return;
        };
        (
            owner.ticket(),
            owner.identity,
            owner.revision,
            owner.generation,
            owner.request_id,
            owner.kind.clone(),
        )
    };
    let reservation = {
        let service = shared.lock();
        match service.borrow_terminal(&ticket) {
            Ok(None) => return,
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
    if matches!(&reservation, RouteReservation::Full) {
        return;
    }
    if !route_ticket_is_current(navs, name, identity, revision) {
        return;
    }
    let consumed = shared.lock().consume(&ticket);
    let settlement = match consumed {
        Ok(settlement) => settlement,
        Err(error) => {
            let owner = take_route_ticket_owner(navs, name, identity, revision);
            drop(owner);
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
    };
    let Some(mut owner) = take_route_ticket_owner(navs, name, identity, revision) else {
        return;
    };
    owner.settled();
    drop(owner);
    match (settlement, reservation) {
        (
            Settlement::Completed(RouteStageResult::Complete(output)),
            RouteReservation::Reserved(reservation),
        ) => apply_route_output(navs, name, output, reservation),
        (
            Settlement::Completed(RouteStageResult::Complete(output)),
            RouteReservation::NotNeeded,
        ) => apply_route_output(navs, name, output, None),
        (
            Settlement::Completed(RouteStageResult::Continue(job)),
            RouteReservation::Reserved(Some(reservation)),
        ) => {
            retain_route_continuation(navs, name, job, identity, revision, reservation);
        }
        (Settlement::Completed(output), RouteReservation::Failed(detail)) => {
            drop(output);
            publish_accepted_route_failure(navs, name, generation, request_id, kind, &detail);
        }
        (settlement, RouteReservation::Refused(error)) => {
            drop(settlement);
            publish_route_owner_refusal(navs, name, generation, request_id, kind, error);
        }
        (
            Settlement::Completed(RouteStageResult::Continue(_)),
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
        (Settlement::Failed(error), RouteReservation::NotNeeded) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                &error.to_string(),
            );
        }
        (Settlement::Failed(error), RouteReservation::Failed(detail)) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                &format!("{error}; {detail}"),
            );
        }
        (Settlement::Cancelled(_), RouteReservation::NotNeeded) => {}
        (Settlement::Cancelled(_), RouteReservation::Failed(detail)) => {
            publish_accepted_route_failure(navs, name, generation, request_id, kind, &detail);
        }
        (Settlement::Failed(error), RouteReservation::Reserved(_)) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                &error.to_string(),
            );
        }
        (Settlement::Cancelled(_), RouteReservation::Reserved(_)) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                "route work was cancelled",
            );
        }
        (_, RouteReservation::Full) => unreachable!("full owner results keep the terminal"),
    }
}
