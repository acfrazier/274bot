//! Split from the monolithic router; see [`super`] for the module docs.
use super::outcome::MissingReqEntry;
use super::sync::sort_unstable_by_cooperative;
use super::*;

/// The variant of a crossing a relaxed diagnosis reports, and whether that
/// variant's worn alternatives can also be carried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DiagnosticVariant {
    /// Index into `graph.edges`.
    pub(crate) index: usize,
    /// The crossing also has a carried form of the worn-any requirement, and
    /// the state lacks that form as much as it lacks the worn one.
    pub(crate) carried_too: bool,
}

/// Whether `candidate` is another way across the crossing of `edge` that
/// `relax` allows.
pub(crate) fn is_crossing_variant<'a, 'b>(
    state: &WorldState,
    relax: Relax,
    edge: impl EdgeFacts<'a>,
    candidate: impl EdgeFacts<'b>,
) -> bool {
    candidate.loc_id() == edge.loc_id()
        && candidate.at() == edge.at()
        && edge.same_crossing_other_requirements(candidate)
        && state.fixed_reqs_allow_without_loc_state(candidate)
        && state.worn_all_req_allows(candidate)
        && match state.quest_gates(candidate) {
            Truth::True => true,
            Truth::Unknown => matches!(relax, Relax::CarryWornUnknownQuest),
            Truth::False => false,
        }
}

/// Resolve the crossing's loc-state conditions against the latest preceding
/// operate value, returning `false` when one does not hold.
async fn crossing_conditions_hold<'a>(
    state: &WorldState,
    edge: EdgeFactsRef<'a>,
    actions_last_to_first: impl Iterator<Item = Option<&'a OperateAction>> + Clone,
) -> bool {
    // Variants of this crossing have the same loc conditions. Resolve each
    // once, using the latest preceding operate value when there is one.
    for condition in edge.conditions() {
        let Condition::State(term) = condition;
        let mut planned = None;
        for action in actions_last_to_first.clone() {
            work_unit().await;
            if let Some(action) = action.filter(|action| action.var == term.var) {
                planned = Some(action.to);
                break;
            }
        }
        if planned.or_else(|| state.state_value(term.var)) != Some(term.want) {
            return false;
        }
    }
    true
}

/// The fewest-unmet-facts variant of the crossing: its `(unmet, index)`
/// key, lowest graph index on a tie, `None` when no variant exists.
async fn best_variant<'a>(
    graph: &TransportGraph,
    state: &WorldState,
    relax: Relax,
    edge: EdgeFactsRef<'a>,
) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for (index, candidate) in graph.edges().enumerate() {
        work_unit().await;
        if !is_crossing_variant(state, relax, edge, candidate) {
            continue;
        }
        let key = (unmet_item_facts(state, candidate), index);
        if best.is_none_or(|current| key < current) {
            best = Some(key);
        }
    }
    best
}

/// The best crossing variant [`best_variant`] chose, for the carried-form
/// scan: its graph index, borrowed edge, whether it carries a worn gate, and
/// its unmet-fact count.
struct ChosenVariant<'a> {
    index: usize,
    edge: EdgeRef<'a>,
    is_worn: bool,
    unmet: usize,
}

/// The carried-form scan of the best variant: the lowest worn index seen
/// and whether a carried form ties the best variant's unmet facts.
async fn carried_form_scan<'a>(
    graph: &'a TransportGraph,
    state: &WorldState,
    relax: Relax,
    edge: EdgeFactsRef<'a>,
    chosen: ChosenVariant<'a>,
) -> (Option<usize>, bool) {
    let mut lowest_worn = chosen.is_worn.then_some(chosen.index);
    let mut carried_too = false;
    for (other, candidate) in graph.edges().enumerate() {
        work_unit().await;
        if other == chosen.index
            || !is_crossing_variant(state, relax, edge, candidate)
            || unmet_item_facts(state, candidate) != chosen.unmet
        {
            continue;
        }
        let (worn_index, worn, carried): (usize, EdgeRef<'a>, EdgeRef<'a>) = if chosen.is_worn {
            (chosen.index, chosen.edge, candidate)
        } else {
            (other, candidate, chosen.edge)
        };
        if worn.has_carried_form(carried) {
            carried_too = true;
            if lowest_worn.is_none_or(|current| worn_index < current) {
                lowest_worn = Some(worn_index);
            }
            if chosen.is_worn {
                break;
            }
        }
    }
    (lowest_worn, carried_too)
}

/// The variant of `edge`'s crossing a relaxed diagnosis reports. A relaxed
/// search ignores carry and wear gates, so every variant of a crossing
/// costs the same and the search keeps whichever it met first. Content
/// opens some crossings several ways (a Legends jungle tree accepts either
/// Radimus notes item, any axe carried or worn, a machete carried or
/// wielded); reporting an arbitrary one names items the player does not
/// need and hides the ones the player lacks. Among the variants `relax`
/// allows, this picks the one with the fewest unmet carry and wear facts
/// (lowest graph index on a tie, so every crossing of one family picks
/// alike). `None` when no variant is found, for example for a teleport.
///
/// When the best variant ties with the carried form of its worn-any
/// requirement (or is that carried form and ties with the worn one), the
/// worn-any variant is reported with `carried_too`: the player may carry or
/// wear a tool, and the text must say so, not only "wear".
///
/// Variants are found by loc and anchor over the edge table, not through
/// `graph.at`: that index is keyed by takeoff stand, which the route edge
/// does not carry, and hand-built graphs key it differently. The scan is
/// cooperative: one work unit per table edge, so a slice deadline or a
/// cancellation takes effect between edges however large the pack is. The
/// scan allocates nothing and shares the pack's existing edge table, so it
/// adds no per-process or per-bot memory.
pub(crate) async fn diagnostic_variant<'a>(
    graph: &TransportGraph,
    state: &WorldState,
    relax: Relax,
    edge: EdgeFactsRef<'a>,
    actions_last_to_first: impl Iterator<Item = Option<&'a OperateAction>> + Clone,
) -> Option<DiagnosticVariant> {
    if !crossing_conditions_hold(state, edge, actions_last_to_first).await {
        return None;
    }
    let (unmet, index) = best_variant(graph, state, relax, edge).await?;
    let chosen = graph.edge(index)?;
    let chosen_is_worn = !chosen.worn_req().is_empty();
    let (lowest_worn, carried_too) = carried_form_scan(
        graph,
        state,
        relax,
        edge,
        ChosenVariant {
            index,
            edge: chosen,
            is_worn: chosen_is_worn,
            unmet,
        },
    )
    .await;
    Some(DiagnosticVariant {
        index: if carried_too {
            lowest_worn.unwrap_or(index)
        } else {
            index
        },
        carried_too,
    })
}

/// Carry and wear facts of `edge` that `state` lacks: each `item_req` row
/// whose stack is short, plus one for an unmet any-of `worn_req`.
pub(crate) fn unmet_item_facts<'a>(state: &WorldState, edge: impl EdgeFacts<'a>) -> usize {
    edge.item_req()
        .iter()
        .filter(|&&(id, count)| state.inv.get(&id).copied().unwrap_or(0) < count)
        .count()
        + usize::from(!state.worn_req_allows(edge))
}

/// Apply one edge's demand changes to `required`: each return reduces
/// demand, each consumed row recomputes it, each `item_req` raises it to
/// the row's count.
fn apply_edge_demands<'a, E: EdgeFacts<'a>>(required: &mut HashMap<i32, i32>, edge: E) {
    for &(id, count) in edge.item_returns() {
        let demand = required.entry(id).or_default();
        *demand = demand.saturating_sub(count).max(0);
    }
    for &(id, packed_count) in edge.consumed_req() {
        let demand = required.entry(id).or_default();
        *demand = edge.required_supply_before(id, packed_count, *demand);
    }
    for &(id, count) in edge.item_req() {
        let demand = required.entry(id).or_default();
        *demand = (*demand).max(count);
    }
}

pub(crate) fn missing_item_reqs_over<'a, E: EdgeFacts<'a>>(
    edges_last_to_first: impl Iterator<Item = (E, bool)>,
    state: &WorldState,
) -> Vec<MissingReq> {
    let mut required = HashMap::<i32, i32>::new();
    let mut missing = Vec::new();
    for (edge, carried_too) in edges_last_to_first {
        // Work backwards so a balance-dependent debit has one exact
        // inverse and earlier charge returns reduce only later demand.
        apply_edge_demands(&mut required, edge);
        if !edge.worn_req().is_empty() && !edge.worn_req().iter().any(|id| state.worn.contains(id))
        {
            let ids = edge.worn_req().to_vec();
            missing.push(if carried_too {
                MissingReq::CarryOrWearAny { ids }
            } else {
                MissingReq::WearAny { ids }
            });
        }
    }
    if missing.is_empty()
        && required
            .iter()
            .all(|(id, &count)| state.inv.get(id).copied().unwrap_or(0) >= count)
    {
        return missing;
    }
    missing.extend(
        required
            .into_iter()
            .filter(|&(_, count)| count > 0)
            .map(|(id, count)| MissingReq::Carry { id, count }),
    );
    missing.sort_by_key(|r| match r {
        MissingReq::Carry { id, .. } => (*id, 0),
        MissingReq::WearAny { ids } => (ids.first().copied().unwrap_or(0), 1),
        MissingReq::CarryOrWearAny { ids } => (ids.first().copied().unwrap_or(0), 2),
    });
    missing.dedup();
    missing
}

pub(crate) fn missing_demand_slot(
    required: &mut HashMap<i32, i32>,
    id: i32,
) -> Result<&mut i32, SearchCursorError> {
    if !required.contains_key(&id) {
        required
            .try_reserve(1)
            .map_err(|_| SearchCursorError::Allocation)?;
        required.insert(id, 0);
    }
    required
        .get_mut(&id)
        .ok_or(SearchCursorError::ResultNotRepresentable)
}

pub(crate) fn push_missing_req(
    missing: &mut Vec<MissingReqEntry>,
    item: MissingReqEntry,
    maximum: usize,
) -> Result<(), SearchCursorError> {
    if missing.len() >= maximum {
        return Err(SearchCursorError::ResultNotRepresentable);
    }
    missing
        .try_reserve(1)
        .map_err(|_| SearchCursorError::Allocation)?;
    missing.push(item);
    Ok(())
}

pub(crate) async fn sort_missing_stably(
    missing: &mut [MissingReqEntry],
    graph: &TransportGraph,
) -> Result<(), SearchCursorError> {
    let mut order = Vec::new();
    order
        .try_reserve_exact(missing.len())
        .map_err(|_| SearchCursorError::Allocation)?;
    for index in 0..missing.len() {
        work_unit().await;
        order.push(index);
    }
    sort_unstable_by_cooperative(&mut order, |left, right| {
        let left_key = missing_entry_sort_key(graph, missing[*left]);
        let right_key = missing_entry_sort_key(graph, missing[*right]);
        let ordering = left_key.cmp(&right_key);
        if ordering != std::cmp::Ordering::Equal {
            return ordering;
        }
        missing_entry_order(missing[*left]).cmp(&missing_entry_order(missing[*right]))
    })
    .await;

    let mut destination_for_source = Vec::new();
    destination_for_source
        .try_reserve_exact(order.len())
        .map_err(|_| SearchCursorError::Allocation)?;
    for _ in 0..order.len() {
        work_unit().await;
        destination_for_source.push(0);
    }
    for (destination, &source) in order.iter().enumerate() {
        work_unit().await;
        destination_for_source[source] = destination;
    }
    for index in 0..missing.len() {
        work_unit().await;
        while destination_for_source[index] != index {
            work_unit().await;
            let destination = destination_for_source[index];
            missing.swap(index, destination);
            destination_for_source.swap(index, destination);
        }
    }
    Ok(())
}

pub(crate) const DIAGNOSTIC_TELEPORT_BIT: u32 = 1 << 31;
pub(crate) const DIAGNOSTIC_EDGE_INDEX_MASK: u32 = !DIAGNOSTIC_TELEPORT_BIT;
pub(crate) fn missing_entry_order(entry: MissingReqEntry) -> u32 {
    match entry {
        MissingReqEntry::Carry { .. } => 0,
        MissingReqEntry::WearAny { order, .. } => order,
    }
}

pub(crate) fn diagnostic_edge<'a>(
    graph: &'a TransportGraph,
    packed_edge: u32,
) -> Option<EdgeRef<'a>> {
    let index = usize::try_from(packed_edge & DIAGNOSTIC_EDGE_INDEX_MASK).ok()?;
    if packed_edge & DIAGNOSTIC_TELEPORT_BIT != 0 {
        graph.teleport(index)
    } else {
        graph.edge(index)
    }
}

pub(crate) async fn missing_entries_equal(
    left: MissingReqEntry,
    right: MissingReqEntry,
    graph: &TransportGraph,
) -> Result<bool, SearchCursorError> {
    match (left, right) {
        (
            MissingReqEntry::Carry {
                id: left_id,
                count: left_count,
            },
            MissingReqEntry::Carry {
                id: right_id,
                count: right_count,
            },
        ) => Ok(left_id == right_id && left_count == right_count),
        (
            MissingReqEntry::WearAny {
                packed_edge: left_edge,
                carried_too: left_carried,
                ..
            },
            MissingReqEntry::WearAny {
                packed_edge: right_edge,
                carried_too: right_carried,
                ..
            },
        ) if left_carried == right_carried => {
            let left = diagnostic_edge(graph, left_edge)
                .ok_or(SearchCursorError::ResultNotRepresentable)?
                .worn_req();
            let right = diagnostic_edge(graph, right_edge)
                .ok_or(SearchCursorError::ResultNotRepresentable)?
                .worn_req();
            if left.len() != right.len() {
                return Ok(false);
            }
            for (left_id, right_id) in left.iter().zip(right) {
                work_unit().await;
                if left_id != right_id {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

pub(crate) async fn dedup_missing_stably(
    missing: &mut Vec<MissingReqEntry>,
    graph: &TransportGraph,
) -> Result<(), SearchCursorError> {
    let mut kept = 0usize;
    let mut scanned = 0usize;
    while scanned < missing.len() {
        work_unit().await;
        let duplicate =
            kept > 0 && missing_entries_equal(missing[kept - 1], missing[scanned], graph).await?;
        if !duplicate {
            if kept != scanned {
                missing[kept] = missing[scanned];
            }
            kept += 1;
        }
        scanned += 1;
    }
    missing.truncate(kept);
    Ok(())
}

pub(crate) async fn edge_backtrace_from_predecessors(
    origin: WorldTile,
    destination: WorldTile,
    came_from: &Predecessors,
) -> Result<Vec<u32>, SearchCursorError> {
    let mut trace = came_from
        .backtrace(destination)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    let mut edge_count = 0usize;
    while let Some(step) = trace.next() {
        work_unit().await;
        if matches!(
            step,
            BacktraceStep::Transport { .. } | BacktraceStep::Teleport { .. }
        ) {
            edge_count = edge_count
                .checked_add(1)
                .ok_or(SearchCursorError::ResultNotRepresentable)?;
        }
    }
    if trace.current_tile() != origin {
        return Err(SearchCursorError::ResultNotRepresentable);
    }

    let mut edges = Vec::new();
    edges
        .try_reserve_exact(edge_count)
        .map_err(|_| SearchCursorError::Allocation)?;
    let mut trace = came_from
        .backtrace(destination)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    while let Some(step) = trace.next() {
        work_unit().await;
        let packed = match step {
            BacktraceStep::Transport { index, .. } => {
                let index =
                    u32::try_from(index).map_err(|_| SearchCursorError::ResultNotRepresentable)?;
                if index & DIAGNOSTIC_TELEPORT_BIT != 0 {
                    return Err(SearchCursorError::ResultNotRepresentable);
                }
                index
            }
            BacktraceStep::Teleport { index, .. } => {
                let index =
                    u32::try_from(index).map_err(|_| SearchCursorError::ResultNotRepresentable)?;
                if index & DIAGNOSTIC_TELEPORT_BIT != 0 {
                    return Err(SearchCursorError::ResultNotRepresentable);
                }
                index | DIAGNOSTIC_TELEPORT_BIT
            }
            BacktraceStep::Walk { .. } | BacktraceStep::EssenceReturn { .. } => continue,
        };
        edges.push(packed);
    }
    if edges.len() != edge_count || trace.current_tile() != origin {
        return Err(SearchCursorError::ResultNotRepresentable);
    }
    Ok(edges)
}

pub(crate) struct MissingReqAccumulator {
    required: HashMap<i32, i32>,
    missing: Vec<MissingReqEntry>,
    worn_ids: usize,
    next_order: u32,
    max_requests: usize,
    max_carry_ids: usize,
    max_worn_ids: usize,
}

impl MissingReqAccumulator {
    pub(crate) fn new(
        max_requests: usize,
        max_carry_ids: usize,
        max_worn_ids: usize,
        edge_count: usize,
    ) -> Result<Self, SearchCursorError> {
        // Each traversed edge contributes at most one WearAny entry.
        // Carried requirements are folded into one row per item ID.
        let max_requests = max_requests.min(
            max_carry_ids
                .checked_add(edge_count)
                .ok_or(SearchCursorError::ResultNotRepresentable)?,
        );
        let mut required = HashMap::<i32, i32>::new();
        required
            .try_reserve(max_carry_ids)
            .map_err(|_| SearchCursorError::Allocation)?;
        let mut missing = Vec::new();
        missing
            .try_reserve_exact(max_requests)
            .map_err(|_| SearchCursorError::Allocation)?;
        Ok(Self {
            required,
            missing,
            worn_ids: 0,
            next_order: 0,
            max_requests,
            max_carry_ids,
            max_worn_ids,
        })
    }

    /// Update one demand row of `self.required`, failing once the carry-ID
    /// cap is exceeded.
    fn update_demand(
        &mut self,
        id: i32,
        apply: impl FnOnce(i32) -> i32,
    ) -> Result<(), SearchCursorError> {
        let demand = missing_demand_slot(&mut self.required, id)?;
        *demand = apply(*demand);
        if self.required.len() > self.max_carry_ids {
            return Err(SearchCursorError::ResultNotRepresentable);
        }
        Ok(())
    }

    pub(crate) async fn include_edge<'a>(
        &mut self,
        edge: EdgeFactsRef<'a>,
        packed_edge: u32,
        carried_too: bool,
        state: &WorldState,
    ) -> Result<(), SearchCursorError> {
        let order = self.next_order;
        self.next_order = self
            .next_order
            .checked_add(1)
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        for &(id, count) in edge.item_returns() {
            work_unit().await;
            self.update_demand(id, |demand| demand.saturating_sub(count).max(0))?;
        }
        for &(id, packed_count) in edge.consumed_req() {
            work_unit().await;
            self.update_demand(id, |demand| {
                edge.required_supply_before(id, packed_count, demand)
            })?;
        }
        for &(id, count) in edge.item_req() {
            work_unit().await;
            self.update_demand(id, |demand| demand.max(count))?;
        }
        if !edge.worn_req().is_empty() {
            let mut worn = false;
            for id in edge.worn_req() {
                work_unit().await;
                if state.worn.contains(id) {
                    worn = true;
                    break;
                }
            }
            if !worn {
                self.worn_ids = self
                    .worn_ids
                    .checked_add(edge.worn_req().len())
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
                if self.worn_ids > self.max_worn_ids {
                    return Err(SearchCursorError::ResultNotRepresentable);
                }
                push_missing_req(
                    &mut self.missing,
                    MissingReqEntry::WearAny {
                        packed_edge,
                        order,
                        carried_too,
                    },
                    self.max_requests,
                )?;
            }
        }
        Ok(())
    }

    pub(crate) async fn finish(
        mut self,
        state: &WorldState,
        graph: &TransportGraph,
    ) -> Result<Vec<MissingReqEntry>, SearchCursorError> {
        let mut all_required_held = self.missing.is_empty();
        if all_required_held {
            for (&id, &count) in &self.required {
                work_unit().await;
                if state.inv.get(&id).copied().unwrap_or(0) < count {
                    all_required_held = false;
                    break;
                }
            }
        }
        if all_required_held {
            return Ok(self.missing);
        }
        for (id, count) in self.required {
            work_unit().await;
            if count > 0 {
                push_missing_req(
                    &mut self.missing,
                    MissingReqEntry::Carry { id, count },
                    self.max_requests,
                )?;
            }
        }
        sort_missing_stably(&mut self.missing, graph).await?;
        dedup_missing_stably(&mut self.missing, graph).await?;
        Ok(self.missing)
    }
}

/// The sort key a missing-requirement entry orders by: carry rows sort
/// before worn gates by id, worn gates by their first worn id and whether
/// they were carried too.
fn missing_entry_sort_key(graph: &TransportGraph, request: MissingReqEntry) -> (i32, i32) {
    match request {
        MissingReqEntry::Carry { id, .. } => (id, 0),
        MissingReqEntry::WearAny {
            packed_edge,
            carried_too,
            ..
        } => (
            diagnostic_edge(graph, packed_edge)
                .and_then(|edge| edge.worn_req().first().copied())
                .unwrap_or(0),
            1 + i32::from(carried_too),
        ),
    }
}
