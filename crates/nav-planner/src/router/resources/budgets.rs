//! The metered resource budget: which resource ids a route can carry, the
//! balance rows the search interns, and the `Budget` implementations the
//! kernel search drives crossings and reconstruction through.
use std::collections::{HashMap, HashSet};

use api_read::selected::Truth;
use api_read::snapshot::WorldTile;

use super::keys::ResourceKey;
use super::keys::SearchKey;
use super::route::Predecessors;
use super::table::PackedSearchTable;
use crate::router::edge_relax::edge_allowed;
use crate::router::edge_relax::Relax;
use crate::router::sync::dedup_sorted_by_cooperative;
use crate::router::sync::sort_unstable_by_cooperative;
use crate::router::sync::work_unit;
use crate::router::sync::SYNCHRONOUS_WORK;
use crate::transport::EdgeFacts;
use crate::transport::EdgeFactsRef;
use crate::transport::TransportGraph;
use crate::world_state::WorldState;

pub(in crate::router) const RESOURCE_LIMIT: usize = 64;
pub(in crate::router) const BALANCE_LIMIT: usize = 4096;

pub(in crate::router) trait Budget {
    type Key: SearchKey;
    const METERED: bool;
    fn start(&self, tile: WorldTile) -> Self::Key;
    fn allowed<'a>(&self, state: &WorldState, edge: impl EdgeFacts<'a>, relax: Relax) -> bool;
    async fn cross<'a>(
        &mut self,
        key: Self::Key,
        edge: EdgeFactsRef<'a>,
        state: &WorldState,
        relax: Relax,
    ) -> Result<Option<Self::Key>, ()>;
    fn finish(self, tree: PackedSearchTable, reached: HashMap<WorldTile, u32>) -> Predecessors;
}

pub(in crate::router) struct Unmetered;
impl Budget for Unmetered {
    type Key = WorldTile;
    fn start(&self, tile: WorldTile) -> WorldTile {
        tile
    }
    const METERED: bool = false;
    fn allowed<'a>(&self, state: &WorldState, edge: impl EdgeFacts<'a>, relax: Relax) -> bool {
        edge_allowed(state, edge, relax)
    }
    async fn cross<'a>(
        &mut self,
        key: WorldTile,
        _: EdgeFactsRef<'a>,
        _: &WorldState,
        _: Relax,
    ) -> Result<Option<WorldTile>, ()> {
        Ok(Some(key))
    }
    fn finish(self, tree: PackedSearchTable, _: HashMap<WorldTile, u32>) -> Predecessors {
        Predecessors::Tiles(tree)
    }
}

pub(in crate::router) struct ResourceBudget {
    ids: Vec<i32>,
    balances: Vec<[i32; RESOURCE_LIMIT]>,
    intern: HashMap<[i32; RESOURCE_LIMIT], u32>,
}

pub(crate) async fn can_carry<'a>(
    edge: EdgeFactsRef<'a>,
    state: &WorldState,
    returned: &HashSet<i32>,
) -> bool {
    for &(id, count) in edge.item_req() {
        work_unit().await;
        if state.inv.get(&id).copied().unwrap_or(0) < count && !returned.contains(&id) {
            return false;
        }
    }
    for &(id, packed_count) in edge.consumed_req() {
        work_unit().await;
        let carried = state.inv.get(&id).copied().unwrap_or(0);
        if carried < edge.consumption_count(id, packed_count, carried) && !returned.contains(&id) {
            return false;
        }
    }
    true
}

/// Total route edges: walk edges plus, when `teleports` is set, teleport edges.
#[inline]
fn route_edge_count(graph: &TransportGraph, teleports: bool) -> usize {
    graph.edge_count() + if teleports { graph.teleport_count() } else { 0 }
}

pub(in crate::router) fn fixed_allowed<'a>(
    state: &WorldState,
    edge: impl EdgeFacts<'a>,
    relax: Relax,
) -> bool {
    let fixed_requirements = match relax {
        Relax::Strict | Relax::UnknownQuest | Relax::ActionableQuest(_) => {
            state.fixed_reqs_allow(edge)
        }
        Relax::EntranceExclusions => state.fixed_reqs_allow_ignoring_exclusions(edge),
        Relax::CarryWorn | Relax::CarryWornUnknownQuest => {
            unreachable!("unmetered diagnosis")
        }
    };
    fixed_requirements
        && state.worn_req_allows(edge)
        && (relax == Relax::EntranceExclusions || state.worn_all_req_allows(edge))
        && match relax {
            Relax::Strict => state.quest_gates_admit(edge),
            Relax::EntranceExclusions => state.quest_gates(edge) == Truth::True,
            Relax::UnknownQuest => state.quest_gates(edge) != Truth::False,
            Relax::ActionableQuest(relaxation) => relaxation.allows(state, edge),
            Relax::CarryWorn | Relax::CarryWornUnknownQuest => {
                unreachable!("unmetered diagnosis")
            }
        }
}

/// The carry/return/held totals `accumulate_totals` builds while scanning the
/// route edges for a metered budget.
struct CarryTotals {
    totals: HashMap<i32, i64>,
    held: HashMap<i32, i32>,
    ids: Vec<i32>,
}

impl ResourceBudget {
    pub(in crate::router) async fn new(
        graph: &TransportGraph,
        state: &WorldState,
        teleports: bool,
        relax: Relax,
    ) -> Result<Option<Self>, ()> {
        if matches!(relax, Relax::CarryWorn | Relax::CarryWornUnknownQuest) {
            return Ok(None);
        }
        if !has_paid_hop(graph, state, teleports, relax).await {
            return Ok(None);
        }
        let (carry_rows, return_rows) = count_carry_rows(graph, teleports).await?;
        let possible_returns =
            collect_possible_returns(graph, state, teleports, relax, return_rows).await?;
        let CarryTotals { totals, held, ids } = accumulate_totals(
            graph,
            state,
            teleports,
            relax,
            &possible_returns,
            carry_rows,
        )
        .await?;
        if resources_enough(state, &totals, &held, &possible_returns).await {
            return Ok(None);
        }
        build_interned_budget(state, ids).await
    }

    fn count(&self, balance: &[i32; RESOURCE_LIMIT], state: &WorldState, id: i32) -> i32 {
        self.ids.binary_search(&id).map_or_else(
            |_| state.inv.get(&id).copied().unwrap_or(0),
            |index| balance[index],
        )
    }

    /// Spend the edge's consumed requirements from `balance`. `Err(())` means
    /// a requirement is unpayable and the crossing is skipped.
    async fn spend_consumed(
        &mut self,
        edge: EdgeFactsRef<'_>,
        balance: &mut [i32; RESOURCE_LIMIT],
    ) -> Result<(), ()> {
        for &(id, packed_count) in edge.consumed_req() {
            work_unit().await;
            let Ok(index) = self.ids.binary_search(&id) else {
                return Err(());
            };
            let count = edge.consumption_count(id, packed_count, balance[index]);
            if balance[index] < count {
                return Err(());
            }
            balance[index] -= count;
        }
        Ok(())
    }

    /// Add the edge's returned resources back into `balance`.
    async fn add_returns(
        &mut self,
        edge: EdgeFactsRef<'_>,
        balance: &mut [i32; RESOURCE_LIMIT],
    ) -> Result<(), ()> {
        for &(id, count) in edge.item_returns() {
            work_unit().await;
            let index = self.ids.binary_search(&id).map_err(|_| ())?;
            balance[index] = balance[index].saturating_add(count);
        }
        Ok(())
    }

    /// Intern `balance`, returning its row index and growing the intern table
    /// when the balance is new. `Err(())` means the balance limit is reached.
    fn intern_balance(&mut self, balance: [i32; RESOURCE_LIMIT]) -> Result<u32, ()> {
        if let Some(&index) = self.intern.get(&balance) {
            return Ok(index);
        }
        if self.balances.len() == BALANCE_LIMIT {
            return Err(());
        }
        self.balances.try_reserve(1).map_err(|_| ())?;
        self.intern.try_reserve(1).map_err(|_| ())?;
        let index = u32::try_from(self.balances.len()).map_err(|_| ())?;
        self.balances.push(balance);
        self.intern.insert(balance, index);
        Ok(index)
    }
}

/// Whether any admissible route edge carries a consumed requirement: the
/// first paid hop that can make returns available.
async fn has_paid_hop(
    graph: &TransportGraph,
    state: &WorldState,
    teleports: bool,
    relax: Relax,
) -> bool {
    let sync_mode = SYNCHRONOUS_WORK.get();
    for index in 0..route_edge_count(graph, teleports) {
        if !sync_mode {
            work_unit().await;
        }
        let Some((_, consumed, _)) = graph.route_edge_carry_lens(index) else {
            continue;
        };
        if consumed == 0 {
            continue;
        }
        if let Some(edge) = graph.route_edge(index) {
            if edge_allowed(state, edge, relax) {
                return true;
            }
        }
    }
    false
}

/// Count the carry and return requirement rows across all route edges.
async fn count_carry_rows(graph: &TransportGraph, teleports: bool) -> Result<(usize, usize), ()> {
    let sync_mode = SYNCHRONOUS_WORK.get();
    let mut carry_rows = 0usize;
    let mut return_rows = 0usize;
    for index in 0..route_edge_count(graph, teleports) {
        if !sync_mode {
            work_unit().await;
        }
        let Some((items, consumed, returns)) = graph.route_edge_carry_lens(index) else {
            continue;
        };
        carry_rows = carry_rows
            .checked_add(items)
            .and_then(|rows| rows.checked_add(consumed))
            .and_then(|rows| rows.checked_add(returns))
            .ok_or(())?;
        return_rows = return_rows.checked_add(returns).ok_or(())?;
    }
    Ok((carry_rows, return_rows))
}

/// Close the set of resource ids that returned variants can make available,
/// starting from the carry rows' reservation.
async fn collect_possible_returns(
    graph: &TransportGraph,
    state: &WorldState,
    teleports: bool,
    relax: Relax,
    return_rows: usize,
) -> Result<HashSet<i32>, ()> {
    let mut possible_returns = HashSet::new();
    possible_returns.try_reserve(return_rows).map_err(|_| ())?;
    let sync_mode = SYNCHRONOUS_WORK.get();
    let total = route_edge_count(graph, teleports);
    loop {
        let mut changed = false;
        for index in 0..total {
            if !sync_mode {
                work_unit().await;
            }
            if !graph
                .route_edge_carry_lens(index)
                .is_some_and(|(_, _, returns)| returns > 0)
            {
                continue;
            }
            let Some(edge) = graph.route_edge(index) else {
                continue;
            };
            if !fixed_allowed(state, edge, relax)
                || !can_carry(EdgeFactsRef::Compact(edge), state, &possible_returns).await
            {
                continue;
            }
            for &(id, _) in edge.item_returns() {
                work_unit().await;
                if possible_returns.insert(id) {
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    Ok(possible_returns)
}
/// Accumulate the consumed totals, held peaks and candidate ids over the
/// admissible route edges, weighting relative edges by their takeoff span.
async fn accumulate_totals(
    graph: &TransportGraph,
    state: &WorldState,
    teleports: bool,
    relax: Relax,
    possible_returns: &HashSet<i32>,
    carry_rows: usize,
) -> Result<CarryTotals, ()> {
    let mut acc = CarryTotals {
        totals: HashMap::new(),
        held: HashMap::new(),
        ids: Vec::new(),
    };
    acc.totals.try_reserve(carry_rows).map_err(|_| ())?;
    acc.held.try_reserve(carry_rows).map_err(|_| ())?;
    acc.ids.try_reserve_exact(carry_rows).map_err(|_| ())?;
    let sync_mode = SYNCHRONOUS_WORK.get();
    for index in 0..route_edge_count(graph, teleports) {
        if !sync_mode {
            work_unit().await;
        }
        if !graph
            .route_edge_carry_lens(index)
            .is_some_and(|(items, consumed, returns)| items > 0 || consumed > 0 || returns > 0)
        {
            continue;
        }
        let Some(edge) = graph.route_edge(index) else {
            continue;
        };
        if !fixed_allowed(state, edge, relax)
            || !can_carry(EdgeFactsRef::Compact(edge), state, possible_returns).await
        {
            continue;
        }
        let multiplicity = edge_multiplicity(graph, EdgeFactsRef::Compact(edge), index);
        accumulate_edge(&mut acc, EdgeFactsRef::Compact(edge), multiplicity).await;
    }
    Ok(acc)
}

/// The takeoff-span weight of a relative edge: how many distinct takeoffs can
/// reuse it, or 1 for an absolute edge.
fn edge_multiplicity(graph: &TransportGraph, edge: EdgeFactsRef<'_>, index: usize) -> i64 {
    if edge.player_delta().is_some() && index < graph.edge_count() {
        let (min, max) = graph.takeoff_bounds(index);
        (i64::from(max.x) - i64::from(min.x) + 1) * (i64::from(max.z) - i64::from(min.z) + 1)
    } else {
        1
    }
}

/// Add one admissible edge's consumed totals, returned ids and held peaks into
/// the accumulator.
async fn accumulate_edge(acc: &mut CarryTotals, edge: EdgeFactsRef<'_>, multiplicity: i64) {
    for &(id, packed_count) in edge.consumed_req() {
        work_unit().await;
        let count = edge.consumption_count(id, packed_count, i32::MAX);
        let total = acc.totals.entry(id).or_default();
        *total = total.saturating_add(i64::from(count).saturating_mul(multiplicity));
        acc.ids.push(id);
    }
    for &(id, _) in edge.item_returns() {
        work_unit().await;
        acc.ids.push(id);
    }
    for &(id, count) in edge.item_req() {
        work_unit().await;
        let peak = acc.held.entry(id).or_default();
        *peak = (*peak).max(count);
    }
}

/// Whether the starting inventory already covers every consumed total and
/// held peak, so no metered budget is needed.
async fn resources_enough(
    state: &WorldState,
    totals: &HashMap<i32, i64>,
    held: &HashMap<i32, i32>,
    possible_returns: &HashSet<i32>,
) -> bool {
    let mut enough = true;
    for (&id, &total) in totals {
        work_unit().await;
        if i64::from(state.inv.get(&id).copied().unwrap_or(0))
            < total.saturating_add(i64::from(held.get(&id).copied().unwrap_or(0)))
        {
            enough = false;
            break;
        }
    }
    if enough {
        for (&id, &count) in held {
            work_unit().await;
            if state.inv.get(&id).copied().unwrap_or(0) < count
                && (totals.contains_key(&id) || possible_returns.contains(&id))
            {
                enough = false;
                break;
            }
        }
    }
    enough
}

/// Sort and dedup the candidate ids, then build the interned initial balance
/// row. `Err(())` means more ids than the resource limit allows.
async fn build_interned_budget(
    state: &WorldState,
    mut ids: Vec<i32>,
) -> Result<Option<ResourceBudget>, ()> {
    sort_unstable_by_cooperative(&mut ids, |left, right| left.cmp(right)).await;
    dedup_sorted_by_cooperative(&mut ids).await;
    if ids.len() > RESOURCE_LIMIT {
        return Err(());
    }
    let mut initial = [0; RESOURCE_LIMIT];
    for (index, id) in ids.iter().enumerate() {
        work_unit().await;
        initial[index] = state.inv.get(id).copied().unwrap_or(0).max(0);
    }
    let mut balances = Vec::new();
    balances.try_reserve_exact(1).map_err(|_| ())?;
    balances.push(initial);
    let mut intern = HashMap::new();
    intern.try_reserve(1).map_err(|_| ())?;
    intern.insert(initial, 0);
    Ok(Some(ResourceBudget {
        ids,
        balances,
        intern,
    }))
}

impl Budget for ResourceBudget {
    type Key = ResourceKey;
    fn start(&self, tile: WorldTile) -> ResourceKey {
        ResourceKey::from_parts(tile, 0)
    }
    const METERED: bool = true;
    fn allowed<'a>(&self, state: &WorldState, edge: impl EdgeFacts<'a>, relax: Relax) -> bool {
        fixed_allowed(state, edge, relax)
    }
    async fn cross<'a>(
        &mut self,
        key: ResourceKey,
        edge: EdgeFactsRef<'a>,
        state: &WorldState,
        _: Relax,
    ) -> Result<Option<ResourceKey>, ()> {
        let mut balance = self.balances[key.tie() as usize];
        for &(id, count) in edge.item_req() {
            work_unit().await;
            if self.count(&balance, state, id) < count {
                return Ok(None);
            }
        }
        if edge.consumed_req().is_empty() && edge.item_returns().is_empty() {
            return Ok(Some(key));
        }
        if self.spend_consumed(edge, &mut balance).await.is_err() {
            return Ok(None);
        }
        self.add_returns(edge, &mut balance).await?;
        let index = self.intern_balance(balance)?;
        Ok(Some(ResourceKey::from_parts(key.tile(), index)))
    }
    fn finish(self, tree: PackedSearchTable, reached: HashMap<WorldTile, u32>) -> Predecessors {
        Predecessors::Resources { tree, reached }
    }
}
