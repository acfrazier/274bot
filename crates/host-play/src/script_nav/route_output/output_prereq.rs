use super::*;
use api::quest_progress::EvidenceStamp;
use nav_planner::contract::NavLease;
use nav_planner::router::CompactRoute;

impl RouteJobOutcome {
    pub(in super::super) fn current_route(&self) -> Option<&CompactRoute> {
        match self {
            Self::Route(route) => Some(route),
            Self::Bank {
                route, final_route, ..
            } => Some(route.as_ref().unwrap_or(final_route)),
            Self::NoPath => None,
        }
    }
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
    let gates = registered_gates(catalog, gates)?;
    let gate_groups = group_gates(&gates)?;
    let mut scan = RouteGateScan::with_capacity(gates.len())?;
    for group in &gate_groups {
        for gate in group.gates.iter() {
            scan_route_gate(catalog, gate, &mut scan)?;
        }
    }
    scan.retain_accepted();
    let (refusal_texts, refusal_candidates) = split_refusal_entries(scan.refusal_entries)?;
    Some(Arc::new(RoutePrereqContent {
        run,
        gates,
        gate_groups: gate_groups.into(),
        crossing_passes: scan.crossing_passes.into(),
        refusal_texts: refusal_texts.into(),
        refusal_candidates: refusal_candidates.into(),
    }))
}

/// The gates a route's content keeps. Proved crossings need no repair row. They
/// must not discard refusal metadata for later registered crossings on the same
/// accepted route.
fn registered_gates(
    catalog: &api::prereq_steps::PrereqCatalog,
    gates: Arc<[api::prereq_steps::ActionableGate]>,
) -> Option<Arc<[api::prereq_steps::ActionableGate]>> {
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
    Some(gates)
}

/// The route's gates grouped by consecutive leg and crossing.
fn group_gates(gates: &[api::prereq_steps::ActionableGate]) -> Option<Vec<RouteGateGroup>> {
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
    Some(gate_groups)
}

/// The accumulators one route's prereq content fills gate by gate.
struct RouteGateScan {
    crossing_passes: Vec<nav_executor::CrossingPass>,
    ambiguous_passes: Vec<api::prereq_steps::CrossingId>,
    refusal_entries: Vec<(
        api::prereq_steps::CrossingId,
        Arc<str>,
        RouteRefusalCandidate,
    )>,
    refusal_conflicts: Vec<api::prereq_steps::CrossingId>,
}

impl RouteGateScan {
    fn with_capacity(gate_count: usize) -> Option<Self> {
        let mut crossing_passes = Vec::<nav_executor::CrossingPass>::new();
        crossing_passes.try_reserve_exact(gate_count).ok()?;
        let mut ambiguous_passes = Vec::<api::prereq_steps::CrossingId>::new();
        ambiguous_passes.try_reserve_exact(gate_count).ok()?;
        let mut refusal_conflicts = Vec::<api::prereq_steps::CrossingId>::new();
        refusal_conflicts.try_reserve_exact(gate_count).ok()?;
        Some(Self {
            crossing_passes,
            ambiguous_passes,
            refusal_entries: Vec::new(),
            refusal_conflicts,
        })
    }

    /// Drop the passes and refusal entries of every crossing that conflicts.
    fn retain_accepted(&mut self) {
        let ambiguous = &self.ambiguous_passes;
        self.crossing_passes
            .retain(|pass| !ambiguous.contains(&pass.crossing));
        let conflicts = &self.refusal_conflicts;
        self.refusal_entries
            .retain(|(crossing, _, _)| !conflicts.contains(crossing));
    }
}

/// Record one gate's crossing pass and refusal candidates. Journal evidence
/// needs neither: it is acquired before route acceptance.
fn scan_route_gate(
    catalog: &api::prereq_steps::PrereqCatalog,
    gate: &api::prereq_steps::ActionableGate,
    scan: &mut RouteGateScan,
) -> Option<()> {
    // Journal evidence is acquired before route acceptance. It does
    // not invent a server crossing message or refusal classifier.
    if catalog.for_journal(&gate.gate).is_some() {
        return Some(());
    }
    let (row_index, row) = catalog.for_gate(&gate.gate, &gate.crossing)?;
    let (crossing_entry, entry) = row.crossing(&gate.crossing)?;
    let pass = nav_executor::CrossingPass {
        crossing: entry.crossing,
        message: Arc::clone(&entry.pass.message),
        landing: entry.pass.landing,
        delay_ticks: entry.delay.ticks,
    };
    record_crossing_pass(scan, gate.crossing, pass)?;
    if scan.refusal_conflicts.contains(&gate.crossing) {
        return Some(());
    }
    for (page_index, page) in row.probe.refuse.iter().enumerate() {
        let site = (row_index, crossing_entry);
        if record_refusal_page(scan, gate, row, site, page_index, page)? {
            break;
        }
    }
    Some(())
}

/// Keeps the first crossing pass seen for a crossing; a later pass that
/// disagrees marks the crossing ambiguous.
fn record_crossing_pass(
    scan: &mut RouteGateScan,
    crossing: api::prereq_steps::CrossingId,
    pass: nav_executor::CrossingPass,
) -> Option<()> {
    if scan.ambiguous_passes.contains(&crossing) {
        return Some(());
    }
    if let Some(existing) = scan
        .crossing_passes
        .iter()
        .find(|existing| existing.crossing == crossing)
    {
        if existing != &pass {
            scan.ambiguous_passes.push(crossing);
        }
    } else {
        scan.crossing_passes.try_reserve(1).ok()?;
        scan.crossing_passes.push(pass);
    }
    Some(())
}

/// Records one refuse page of a gate as a refusal candidate. `Some(true)` stops
/// the page scan: the crossing's refusal text conflicts or cannot be indexed.
fn record_refusal_page(
    scan: &mut RouteGateScan,
    gate: &api::prereq_steps::ActionableGate,
    row: &api::prereq_steps::PrereqStep,
    site: (u16, u8),
    page_index: usize,
    page: &api::prereq_steps::RefusalPage,
) -> Option<bool> {
    let (row_index, crossing_entry) = site;
    let Some(page_entry) = u8::try_from(page_index).ok() else {
        scan.refusal_conflicts.push(gate.crossing);
        return Some(true);
    };
    let Some(after) = row.after_for(page.proves) else {
        return Some(false);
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
    if let Some((_, _, existing)) = scan.refusal_entries.iter().find(|(crossing, text, _)| {
        *crossing == gate.crossing && text.as_ref() == page.page.as_ref()
    }) {
        if existing != &candidate {
            scan.refusal_conflicts.push(gate.crossing);
            return Some(true);
        }
        return Some(false);
    }
    let text_count = scan
        .refusal_entries
        .iter()
        .filter(|(crossing, _, _)| *crossing == gate.crossing)
        .count();
    if text_count > usize::from(u8::MAX) {
        scan.refusal_conflicts.push(gate.crossing);
        return Some(true);
    }
    scan.refusal_entries.try_reserve(1).ok()?;
    scan.refusal_entries
        .push((gate.crossing, Arc::clone(&page.page), candidate));
    Some(false)
}

/// The refusal texts and candidates the accepted route keeps, as parallel tables.
type RefusalTables = (
    Vec<(api::prereq_steps::CrossingId, Arc<str>)>,
    Vec<RouteRefusalCandidate>,
);

/// The refusal texts and candidates of the accepted entries, in entry order.
fn split_refusal_entries(
    entries: Vec<(
        api::prereq_steps::CrossingId,
        Arc<str>,
        RouteRefusalCandidate,
    )>,
) -> Option<RefusalTables> {
    let mut refusal_texts = Vec::new();
    let mut refusal_candidates = Vec::new();
    refusal_texts.try_reserve_exact(entries.len()).ok()?;
    refusal_candidates.try_reserve_exact(entries.len()).ok()?;
    for (crossing, text, candidate) in entries {
        refusal_texts.push((crossing, text));
        refusal_candidates.push(candidate);
    }
    Some((refusal_texts, refusal_candidates))
}

pub(in super::super) fn route_assessment_future_layout_bytes(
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

pub(in super::super) async fn assess_route_outcome_cooperative(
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
    let view = nav_planner::producer::compact_route_view(&lease, route)
        .map_err(|_| RouteJobError::ResultShape)?;
    let mut yield_unit = crate::admission::route_yield_unit;
    let assessment =
        crate::admission::assess_view_cooperative(view, &world, &admission, &mut yield_unit).await;
    let permitted = crate::admission::permits_view(view, &world, &admission, &assessment);
    Ok((outcome, Some(assessment), permitted))
}
