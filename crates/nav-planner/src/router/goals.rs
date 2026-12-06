//! Split from the monolithic router; see [`super`] for the module docs.
use super::edge_relax::ProofGates;
use super::edge_relax::ReverseReport;
use super::edge_relax::ReverseRun;
use super::*;

pub(crate) enum FirstTargets<'a> {
    Inline(&'a [WorldTile]),
    Indexed(HashSet<WorldTile>),
}

impl<'a> FirstTargets<'a> {
    pub(crate) fn new(targets: &'a [WorldTile]) -> Self {
        if targets.len() <= 8 {
            Self::Inline(targets)
        } else {
            Self::Indexed(targets.iter().copied().collect())
        }
    }
    pub(crate) async fn new_cooperative(
        targets: &'a [WorldTile],
    ) -> Result<Self, SearchCursorError> {
        if targets.len() <= 8 {
            return Ok(Self::Inline(targets));
        }
        let mut indexed = HashSet::new();
        indexed
            .try_reserve(targets.len())
            .map_err(|_| SearchCursorError::Allocation)?;
        for &target in targets {
            work_unit().await;
            indexed.insert(target);
        }
        Ok(Self::Indexed(indexed))
    }
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Inline(targets) => targets.len(),
            Self::Indexed(targets) => targets.len(),
        }
    }

    pub(crate) fn contains(&self, tile: &WorldTile) -> bool {
        match self {
            Self::Inline(targets) => targets.contains(tile),
            Self::Indexed(targets) => targets.contains(tile),
        }
    }
}

pub(crate) enum Goals<'a> {
    Single {
        to: WorldTile,
        cost: Option<TargetCost>,
    },
    /// A preferred and a fallback goal set, each with its own budget and
    /// backward proof ([`FirstGoals`]); boxed, as its two proofs' inline
    /// state dwarfs the other shapes.
    First(Box<FirstGoals<'a>>),
    Many {
        unique: &'a HashMap<WorldTile, usize>,
        costs: &'a mut [Result<TargetCost, TargetError>],
        remaining: usize,
    },
    /// The cheapest goal of a set, searched without zones: the first goal
    /// to settle ends the search, as for [`Goals::Single`].
    Nearest {
        targets: FirstTargets<'a>,
        found: Option<(WorldTile, TargetCost)>,
    },
    /// Exhausts the source-reachable graph while recording zone-blocked
    /// transitions; used only for refusal attribution.
    Frontier {
        targets: FirstTargets<'a>,
        blockers: &'a mut HashSet<u16>,
    },
}

/// What one settled node decided for the search.
pub(crate) enum Settle {
    Continue,
    /// Stop with the node counted: it decided the goals.
    Stop,
    /// Stop without counting the node: no goal set may spend it.
    Spent,
}

impl Goals<'_> {
    pub(crate) fn target_count(&self) -> Option<usize> {
        match self {
            Self::Single { .. } => Some(1),
            Self::First(first) => first
                .preferred
                .targets
                .len()
                .checked_add(first.fallback.targets.len()),
            Self::Many { unique, .. } => Some(unique.len()),
            Self::Nearest { targets, .. } | Self::Frontier { targets, .. } => Some(targets.len()),
        }
    }
    pub(crate) fn is_target(&self, tile: WorldTile) -> bool {
        match self {
            Self::Single { to, .. } => *to == tile,
            Self::First(first) => {
                first.preferred.targets.contains(&tile) || first.fallback.targets.contains(&tile)
            }
            Self::Many { unique, .. } => unique.contains_key(&tile),
            Self::Nearest { targets, .. } | Self::Frontier { targets, .. } => {
                targets.contains(&tile)
            }
        }
    }
    pub(crate) fn is_frontier(&self) -> bool {
        matches!(self, Self::Frontier { .. })
    }

    pub(crate) async fn record_blockers(&mut self, blockers: impl Iterator<Item = u16>) {
        if let Self::Frontier {
            blockers: recorded, ..
        } = self
        {
            for blocker in blockers {
                work_unit().await;
                recorded.insert(blocker);
            }
        }
    }

    // These shapes cannot yield. Keep the proof-backed First future out of
    // their per-node path: its inline state would otherwise be copied twice
    // even when the selected shape never polls it.
    pub(crate) fn settle_non_first(&mut self, tile: WorldTile, cost: TargetCost) -> Settle {
        let done = match self {
            Goals::Single { to, cost: found } => {
                if *to == tile {
                    *found = Some(cost);
                    true
                } else {
                    false
                }
            }
            Goals::First(_) => unreachable!("first goals settle with their cooperative proof"),
            Goals::Many {
                unique,
                costs,
                remaining,
            } => {
                if let Some(&index) = unique.get(&tile) {
                    if costs[index] == Err(TargetError::NotSettled) {
                        costs[index] = Ok(cost);
                        *remaining -= 1;
                    }
                }
                *remaining == 0
            }
            Goals::Nearest { targets, found } => {
                if targets.contains(&tile) {
                    *found = Some((tile, cost));
                }
                found.is_some()
            }
            Goals::Frontier { targets, .. } => targets.contains(&tile),
        };
        if done {
            Settle::Stop
        } else {
            Settle::Continue
        }
    }

    /// Everything reachable has settled, `settled` nodes in all.
    pub(crate) async fn exhausted(&mut self, settled: usize) -> Result<(), SearchCursorError> {
        if let Goals::First(first) = self {
            first.exhausted(settled).await?;
        }
        Ok(())
    }

    /// The backward proofs' final report, dropping their scratch.
    pub(crate) fn finish_proofs(&mut self) -> ReverseReport {
        match self {
            Goals::First(first) => first.finish_proofs(),
            Goals::Single { .. }
            | Goals::Nearest { .. }
            | Goals::Many { .. }
            | Goals::Frontier { .. } => ReverseReport::default(),
        }
    }
}

/// One goal set of a first-goal search: its first goal to settle, the
/// settles it may spend, and its backward proof.
pub(crate) struct GoalSet<'a> {
    targets: FirstTargets<'a>,
    seeds: &'a [WorldTile],
    pub(crate) found: Option<(WorldTile, TargetCost)>,
    ordered: bool,
    found_rank: Option<usize>,
    /// The initial budget while the proof is open, then the full budget
    /// after reachability or abandonment.
    budget: usize,
    proof: ReverseRun<'a>,
    /// Why no goal of the set can settle within its budget.
    pub(crate) closed: Option<RouteError>,
}

impl<'a> GoalSet<'a> {
    /// An empty set is closed from the start.
    pub(crate) async fn new(
        targets: &'a [WorldTile],
        budget: usize,
        ordered: bool,
    ) -> Result<Self, SearchCursorError> {
        Ok(Self {
            targets: FirstTargets::new_cooperative(targets).await?,
            seeds: targets,
            found: None,
            ordered,
            found_rank: None,
            budget,
            proof: ReverseRun::default(),
            closed: targets.is_empty().then_some(RouteError::NoPath),
        })
    }

    pub(crate) fn live(&self) -> bool {
        self.found.is_none() && self.closed.is_none()
    }

    pub(crate) fn close(&mut self, error: RouteError) {
        self.closed = Some(error);
        self.proof.finish();
    }

    /// Record the first settled goal for the ordinary first-goal policy.
    pub(crate) fn accept(&mut self, tile: WorldTile, cost: TargetCost) -> bool {
        if !self.live() || !self.targets.contains(&tile) {
            return false;
        }
        self.found = Some((tile, cost));
        self.proof.finish();
        true
    }

    /// Resolve input rank only when an ordered search settles a goal.
    pub(crate) async fn accept_ordered(&mut self, tile: WorldTile, cost: TargetCost) -> bool {
        let mut rank = 0;
        for &target in self.seeds {
            work_unit().await;
            if target == tile {
                break;
            }
            rank += 1;
        }
        if let Some((_, old)) = self.found {
            if old.ticks < cost.ticks
                || (old.ticks == cost.ticks && self.found_rank.is_some_and(|old| old <= rank))
            {
                return false;
            }
        }
        self.found_rank = Some(rank);
        self.found = Some((tile, cost));
        self.proof.finish();
        true
    }

    /// Run one backward step per settle so far. Reachability or abandonment
    /// permits the full bounded search. Only unreachability closes the set.
    pub(crate) async fn prove_to(
        &mut self,
        gates: ProofGates<'a>,
        steps: usize,
        reachable_budget: usize,
    ) -> Result<(), SearchCursorError> {
        match self.proof.run_to(gates, self.seeds, steps).await? {
            Some(ReverseProof::Reachable | ReverseProof::Abandoned) => {
                self.budget = self.budget.max(reachable_budget);
            }
            Some(ReverseProof::Unreachable) => self.close(RouteError::NoPath),
            _ => {}
        }
        Ok(())
    }
}

/// A first-goal search's preferred and fallback goal sets. The preferred
/// set runs the search: its proof steps once per settle and lifts or ends
/// it, and its first goal to settle ends it. The fallback set records its
/// first goal on the way, decided at every point exactly as a search over
/// the fallback alone would decide it (Dijkstra's settle order does not
/// depend on the goals). Within its unproven budget that needs no proof;
/// when one of its goals settles past that budget, or the preferred set
/// stops without a goal, its proof starts, caught up to one step per settle
/// spent. The preferred proof has decided by then, so only one proof's
/// scratch is live at a time.
pub(crate) struct FirstGoals<'a> {
    gates: ProofGates<'a>,
    reachable_budget: usize,
    pub(crate) preferred: GoalSet<'a>,
    pub(crate) fallback: GoalSet<'a>,
}

impl<'a> FirstGoals<'a> {
    pub(crate) async fn new_cooperative(
        gates: ProofGates<'a>,
        targets: &'a [WorldTile],
        fallback: &'a [WorldTile],
        budget: usize,
        reachable_budget: usize,
        ordered: bool,
    ) -> Result<Self, SearchCursorError> {
        let budget = if ordered { reachable_budget } else { budget };
        let mut preferred = GoalSet::new(targets, budget, ordered).await?;
        preferred.prove_to(gates, 0, reachable_budget).await?;
        Ok(Self {
            gates,
            reachable_budget,
            preferred,
            fallback: GoalSet::new(fallback, budget, false).await?,
        })
    }

    pub(crate) async fn settle(
        &mut self,
        tile: WorldTile,
        cost: TargetCost,
    ) -> Result<Settle, SearchCursorError> {
        let settled = cost.settled_at;
        if let Some(decision) = self.settle_ordered_found(tile, cost).await? {
            return Ok(decision);
        }
        if settled > self.preferred.budget {
            self.preferred.close(RouteError::BudgetExhausted);
            self.decide_fallback(settled - 1, settled).await?;
            return Ok(Settle::Spent);
        }
        if self.accept_preferred(tile, cost).await {
            return Ok(
                if self.preferred.ordered && self.preferred.found_rank != Some(0) {
                    Settle::Continue
                } else {
                    Settle::Stop
                },
            );
        }
        self.settle_unaccepted(tile, cost, settled).await
    }

    /// An ordered search with a goal already found decides the settle by
    /// the incumbent: `true` when this settle is handled here and the search
    /// stops or continues on the found rank.
    async fn settle_ordered_found(
        &mut self,
        tile: WorldTile,
        cost: TargetCost,
    ) -> Result<Option<Settle>, SearchCursorError> {
        if !self.preferred.ordered {
            return Ok(None);
        }
        let Some((_, found)) = self.preferred.found else {
            return Ok(None);
        };
        if cost.ticks > found.ticks || cost.settled_at > self.preferred.budget {
            return Ok(Some(Settle::Stop));
        }
        if self.preferred.targets.contains(&tile) {
            self.preferred.accept_ordered(tile, cost).await;
        }
        Ok(Some(self.settle_ordered_decision()))
    }

    /// The decision an ordered found-settle reports: the first rank stops,
    /// later ranks continue.
    fn settle_ordered_decision(&self) -> Settle {
        if self.preferred.found_rank == Some(0) {
            Settle::Stop
        } else {
            Settle::Continue
        }
    }

    /// Accept one preferred settle under the ordered or ordinary policy.
    async fn accept_preferred(&mut self, tile: WorldTile, cost: TargetCost) -> bool {
        if self.preferred.ordered {
            self.preferred.live()
                && self.preferred.targets.contains(&tile)
                && self.preferred.accept_ordered(tile, cost).await
        } else {
            self.preferred.accept(tile, cost)
        }
    }

    /// The settle tail when no preferred goal accepted: record a late
    /// fallback goal, step the open preferred proof, and decide the search.
    async fn settle_unaccepted(
        &mut self,
        tile: WorldTile,
        cost: TargetCost,
        settled: usize,
    ) -> Result<Settle, SearchCursorError> {
        // A late fallback goal counts only if its own proof lifts the budget.
        // Other nodes need no fallback future.
        if self.fallback.live() && self.fallback.targets.contains(&tile) {
            if settled > self.fallback.budget {
                self.decide_fallback(settled - 1, settled).await?;
            }
            self.fallback.accept(tile, cost);
        }
        // Initialization consumes the first result. A finished proof has no
        // further work or budget change, so do not construct its future again.
        if self.preferred.proof.closure.is_some() {
            self.preferred
                .prove_to(self.gates, settled, self.reachable_budget)
                .await?;
        }
        if self.preferred.live() {
            return Ok(Settle::Continue);
        }
        self.decide_fallback(settled, settled).await?;
        Ok(Settle::Stop)
    }

    /// Decides the fallback set, where that needs no further settle, after
    /// `spent` settles with settle ordinal `known` known to exist. Its proof
    /// is caught up to one step per settle spent, up to its budget, as a
    /// search over it alone would have stepped it. A proof of unreachability
    /// fails the set. A settle past its applicable budget also fails it.
    /// Otherwise it stays undecided.
    pub(crate) async fn decide_fallback(
        &mut self,
        spent: usize,
        known: usize,
    ) -> Result<(), SearchCursorError> {
        if !self.fallback.live() {
            return Ok(());
        }
        let steps = spent.min(self.fallback.budget);
        self.fallback
            .prove_to(self.gates, steps, self.reachable_budget)
            .await?;
        if self.fallback.live() && known > self.fallback.budget {
            self.fallback.close(RouteError::BudgetExhausted);
        }
        Ok(())
    }

    /// Everything reachable settled, `settled` nodes, without a preferred
    /// goal; a fallback set not stopped earlier has no goal to settle.
    pub(crate) async fn exhausted(&mut self, settled: usize) -> Result<(), SearchCursorError> {
        self.preferred.close(RouteError::NoPath);
        self.decide_fallback(settled, settled).await?;
        if self.fallback.live() {
            self.fallback.close(RouteError::NoPath);
        }
        Ok(())
    }

    /// The preferred proof's outcome, and the larger scratch of the two
    /// proofs (the fallback's starts only after the preferred one's is
    /// dropped).
    pub(crate) fn finish_proofs(&mut self) -> ReverseReport {
        let preferred = self.preferred.proof.finish();
        let fallback = self.fallback.proof.finish();
        ReverseReport {
            proof: preferred.proof,
            seen: preferred.seen.max(fallback.seen),
            queue: preferred.queue.max(fallback.queue),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SearchStop {
    Completed,
    Exhausted,
    Budget,
    Allocation,
    Deadline,
}

/// Why and where one kernel run stopped, and the capacity facts it records.
pub(crate) struct KernelStopFacts {
    pub(crate) settled: usize,
    pub(crate) stop: SearchStop,
    pub(crate) record_capacities: bool,
    pub(crate) reverse: ReverseReport,
    pub(crate) zone_mask_words: usize,
}

pub(crate) struct KernelOutcome {
    pub(crate) came_from: Predecessors,
    pub(crate) settled: usize,
    pub(crate) stop: SearchStop,
    pub(crate) capacities: SearchCapacities,
    pub(crate) proof: ReverseProof,
}

impl KernelOutcome {
    pub(crate) fn empty() -> Self {
        Self {
            came_from: Predecessors::empty(),
            settled: 0,
            stop: SearchStop::Completed,
            capacities: SearchCapacities::default(),
            proof: ReverseProof::NotRun,
        }
    }

    pub(crate) fn finish<B: Budget>(
        came_from: PackedSearchTable,
        heap: &PackedMinMaxHeap,
        resources: B,
        reached: HashMap<WorldTile, u32>,
        facts: KernelStopFacts,
    ) -> Self {
        let KernelStopFacts {
            settled,
            stop,
            record_capacities,
            reverse,
            zone_mask_words,
        } = facts;
        let table_capacity = came_from.capacity();
        let capacities = if record_capacities {
            SearchCapacities {
                distances: table_capacity,
                predecessors: table_capacity,
                settled: table_capacity,
                heap: heap.capacity(),
                reverse: reverse.seen,
                reverse_queue: reverse.queue,
                zone_mask_words,
            }
        } else {
            SearchCapacities::default()
        };
        Self {
            came_from: resources.finish(came_from, reached),
            settled,
            stop,
            capacities,
            proof: reverse.proof,
        }
    }
}
