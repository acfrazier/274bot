//! Split from the monolithic router; see [`super`] for the module docs.
use super::outcome::SearchCursorError;
use super::reconstruct::wildy_step_ok;
use super::route_errors::INTERACT_RADIUS;
use super::route_errors::STEPS;
use super::search_options::GateRelaxation;
use super::sync::work_unit;
use super::sync::SYNCHRONOUS_WORK;
use super::target_costs::ReverseProof;
use super::target_costs::REVERSE_PROOF_BUDGET;
use super::*;

/// The gates a search may cross. Routing is strict; each diagnosis relaxes
/// only the gate family named by that diagnosis.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Relax {
    /// Every requirement holds, including quest-stage gates.
    Strict,
    /// The BankBudget diagnosis ([`find_missing_item_reqs`]): only the
    /// `item_req`/`worn_req` gates are ignored; `worn_all_req` stays strict.
    CarryWorn,
    /// The quest-evidence diagnosis ([`find_unresolved_quest_gates`]): a
    /// stage gate the evidence leaves `Unknown` is crossed; `False` closes.
    UnknownQuest,
    /// The actionable-quest diagnosis: every snapshot requirement stays
    /// strict; each non-`True` stage gate must be implied by an
    /// API-established window.
    ActionableQuest(GateRelaxation),
    /// Entrance diagnosis names exclusions, unknown absence observations,
    /// and missing conjunctive worn items. Other positive gates stay strict.
    EntranceExclusions,
    /// Both diagnosis arms' fallback: `item_req`/`worn_req` gates are ignored
    /// and `Unknown` stage gates crossed, so a crossing that needs a fetched
    /// item and a journal read together is visible to each arm. Every other
    /// requirement, including `worn_all_req`, stays strict.
    CarryWornUnknownQuest,
}

impl Relax {
    /// Initial zone exemptions for the shared first pass.
    ///
    /// Strict and strict-item passes try `ZoneExempt::NONE` first so danger
    /// grants stay fallback permissions. Missing-item diagnoses (`CarryWorn`,
    /// `CarryWornUnknownQuest`) run after strict routing under `granted` failed,
    /// so they evaluate under `granted` rather than taking unheld-item detours
    /// around already-permitted danger zones.
    pub(crate) const fn initial_zone_exemptions(self, granted: ZoneExempt) -> ZoneExempt {
        match self {
            Self::CarryWorn | Self::CarryWornUnknownQuest => granted,
            Self::Strict
            | Self::UnknownQuest
            | Self::ActionableQuest(_)
            | Self::EntranceExclusions => ZoneExempt::NONE,
        }
    }
}
/// Whether an enabled edge can return inventory under these gates.
pub(crate) fn inventory_can_grow(
    graph: &TransportGraph,
    state: &WorldState,
    relax: Relax,
    allow_teleports: bool,
) -> bool {
    graph
        .edges()
        .chain(graph.teleports().filter(|_| allow_teleports))
        .any(|edge| !edge.item_returns().is_empty() && edge_allowed(state, edge, relax))
}

pub(super) async fn inventory_can_grow_scan(
    graph: &TransportGraph,
    state: &WorldState,
    relax: Relax,
    allow_teleports: bool,
) -> bool {
    for edge in graph
        .edges()
        .chain(graph.teleports().filter(|_| allow_teleports))
    {
        work_unit().await;
        if !edge.item_returns().is_empty() && edge_allowed(state, edge, relax) {
            return true;
        }
    }
    false
}

/// Whether `state` proves `edge`'s requirements under `relax`.
pub(crate) fn edge_allowed<'a>(state: &WorldState, edge: impl EdgeFacts<'a>, relax: Relax) -> bool {
    match relax {
        Relax::Strict => state.allows(edge),
        Relax::CarryWorn => state.allows_without_carry_worn(edge),
        Relax::UnknownQuest => {
            state.snapshot_allows(edge) && state.quest_gates(edge) != Truth::False
        }
        Relax::ActionableQuest(relaxation) => {
            state.snapshot_allows(edge) && relaxation.allows(state, edge)
        }
        Relax::EntranceExclusions => {
            state.snapshot_allows_ignoring_exclusions(edge)
                && state.quest_gates(edge) == Truth::True
        }
        Relax::CarryWornUnknownQuest => {
            state.fixed_reqs_allow(edge)
                && state.worn_all_req_allows(edge)
                && state.quest_gates(edge) != Truth::False
        }
    }
}

pub(crate) fn proof_edge_allowed<'a>(
    state: &WorldState,
    edge: impl EdgeFacts<'a>,
    relax: Relax,
    inventory_can_grow: bool,
) -> bool {
    if inventory_can_grow
        && matches!(
            relax,
            Relax::Strict
                | Relax::UnknownQuest
                | Relax::ActionableQuest(_)
                | Relax::EntranceExclusions
        )
    {
        resources::fixed_allowed(state, edge, relax)
    } else {
        edge_allowed(state, edge, relax)
    }
}

/// Slashable webs declare both knife `oplocu` and worn-blade `oploc1` edges.
/// When both pass the live state, mirror `slash_checker` by suppressing the
/// knife choice in routing, independent of pack edge order.
pub(crate) fn prefer_worn_slash_for_web<'a>(
    graph: &TransportGraph,
    edge: impl EdgeFacts<'a>,
    state: &WorldState,
    relax: Relax,
) -> bool {
    if !matches!(
        relax,
        Relax::Strict | Relax::ActionableQuest(_) | Relax::EntranceExclusions
    ) || !edge.is_slashable_web()
        || edge.option() != 0
        || edge.item_req().is_empty()
    {
        return false;
    }
    select_web_action(
        graph
            .rows_at(edge.at())
            .filter_map(|index| graph.edge(index as usize)),
        edge,
        |candidate| edge_allowed(state, candidate, relax),
    )
    .is_some_and(|selected| selected.option() == 1)
}

/// The outcome and peak scratch of one search's backward proof.
#[derive(Clone, Copy, Default)]
pub(crate) struct ReverseReport {
    pub(crate) proof: ReverseProof,
    pub(crate) seen: usize,
    pub(crate) queue: usize,
}

/// The forward search's gates, as its backward proofs borrow them.
#[derive(Clone, Copy)]
pub(crate) struct ProofGates<'a> {
    pub(crate) collision: &'a WorldCollision,
    pub(crate) graph: &'a TransportGraph,
    pub(crate) state: &'a WorldState,
    pub(crate) essence: Option<&'a EssenceSession>,
    pub(crate) from: WorldTile,
    pub(crate) use_teleports: bool,
    pub(crate) allow_wilderness: bool,
    pub(crate) relax: Relax,
    pub(crate) inventory_can_grow: bool,
    pub(crate) zones: Option<&'a ZoneFilter<'a>>,
    pub(crate) cooperative_storage: bool,
}

/// One goal set's backward proof: not yet started, then live closure
/// scratch until the proof decides, then only its report.
#[derive(Default)]
pub(crate) struct ReverseRun<'a> {
    started: bool,
    /// Backward steps taken since the proof started.
    steps: usize,
    pub(crate) closure: Option<ReverseClosure<'a>>,
    report: ReverseReport,
}

impl<'a> ReverseRun<'a> {
    /// Starts the proof from `seeds` if it has not started, then steps it
    /// until it has taken `steps` backward steps. A decision drops the
    /// closure's scratch and is returned once.
    pub(crate) async fn run_to(
        &mut self,
        gates: ProofGates<'a>,
        seeds: &'a [WorldTile],
        steps: usize,
    ) -> Result<Option<ReverseProof>, SearchCursorError> {
        if !self.started {
            self.started = true;
            let mut closure = ReverseClosure::new(gates, seeds).await?;
            for &seed in seeds {
                work_unit().await;
                let proof = {
                    let admission = std::pin::pin!(closure.admit(seed));
                    admission.await?
                };
                if let Some(proof) = proof {
                    self.report = closure.report(proof);
                    return Ok(Some(proof));
                }
            }
            self.closure = Some(closure);
        }
        while self.steps < steps {
            let Some(closure) = self.closure.as_mut() else {
                return Ok((self.report.proof != ReverseProof::Open).then_some(self.report.proof));
            };
            self.steps += 1;
            if let Some(proof) = closure.step().await? {
                self.report = closure.report(proof);
                self.closure = None;
                return Ok(Some(proof));
            }
        }
        Ok(None)
    }
    /// The final report, dropping live scratch: a closure still running
    /// when its set or the search stops is [`ReverseProof::Open`].
    pub(crate) fn finish(&mut self) -> ReverseReport {
        if let Some(closure) = self.closure.take() {
            self.report = closure.report(ReverseProof::Open);
        }
        self.report
    }
}

/// Backward closure of a goal set over a superset of the forward search's
/// moves. Walk predecessors are exact: `p` precedes `q` when the forward
/// [`step_ok`] and wilderness entry gate admit the step `p -> q`. Transport
/// and essence-return predecessors (the standable take-offs within
/// [`INTERACT_RADIUS`] of each usable edge landing in the closure) are added
/// whenever the walk frontier empties, by one scan of the packed edge list (a
/// few thousand edges) rather than a per-search index. Avoidance rectangles
/// only remove forward moves and are ignored.
///
/// Admitting the origin, or the landing of a teleport the forward search can
/// take from the origin, proves a goal reachable. Any other usable teleport
/// landing in the closure makes every tile a potential predecessor, so a
/// closure holding one cannot prove anything unreachable. Otherwise a closure
/// that empties without meeting the origin is closed under every forward
/// predecessor, so no forward path reaches the goal set.
pub(crate) struct ReverseClosure<'a> {
    collision: &'a WorldCollision,
    graph: &'a TransportGraph,
    state: &'a WorldState,
    essence: Option<&'a EssenceSession>,
    from: WorldTile,
    use_teleports: bool,
    allow_wilderness: bool,
    relax: Relax,
    inventory_can_grow: bool,
    zones: Option<&'a ZoneFilter<'a>>,
    targets: &'a [WorldTile],
    /// Landings of the gated teleports usable from `from` itself.
    landings: HashSet<WorldTile>,
    seen: HashSet<WorldTile>,
    queue: VecDeque<WorldTile>,
}

impl<'a> ReverseClosure<'a> {
    pub(crate) async fn new(
        gates: ProofGates<'a>,
        targets: &'a [WorldTile],
    ) -> Result<Self, SearchCursorError> {
        let ProofGates {
            collision,
            graph,
            state,
            essence,
            from,
            use_teleports,
            allow_wilderness,
            relax,
            inventory_can_grow,
            zones,
            cooperative_storage,
        } = gates;
        let mut landings = HashSet::new();
        if use_teleports {
            landings
                .try_reserve(graph.teleport_count())
                .map_err(|_| SearchCursorError::Allocation)?;
            let level = graph.wilderness.level(from);
            for edge in graph.teleports() {
                work_unit().await;
                if proof_edge_allowed(state, edge, relax, inventory_can_grow)
                    && TransportGraph::teleport_legal_at_level(level, edge)
                    && wildy_step_ok(graph, from, edge.to(), allow_wilderness)
                {
                    landings.insert(edge.to());
                }
            }
        }
        let mut seen = HashSet::new();
        let mut queue = VecDeque::new();
        if cooperative_storage {
            seen.try_reserve(REVERSE_PROOF_BUDGET + 1)
                .map_err(|_| SearchCursorError::Allocation)?;
            queue
                .try_reserve(REVERSE_PROOF_BUDGET + 1)
                .map_err(|_| SearchCursorError::Allocation)?;
        }
        Ok(Self {
            collision,
            graph,
            state,
            essence,
            from,
            use_teleports,
            allow_wilderness,
            relax,
            inventory_can_grow,
            zones,
            targets,
            landings,
            seen,
            queue,
        })
    }

    pub(crate) fn report(&self, proof: ReverseProof) -> ReverseReport {
        ReverseReport {
            proof,
            seen: self.seen.capacity(),
            queue: self.queue.capacity(),
        }
    }

    #[inline]
    pub(crate) async fn zone_step_ok(&self, from: WorldTile, to: WorldTile) -> bool {
        let Some(zones) = self.zones else {
            return true;
        };
        let mut blocked = zones.blocking_transition_at(&self.graph.wilderness, from, to, &|| {
            self.targets.contains(&to)
        });
        if SYNCHRONOUS_WORK.get() {
            return blocked.next().is_none();
        }
        let mut is_blocked = false;
        while blocked.next().is_some() {
            work_unit().await;
            is_blocked = true;
        }
        !is_blocked
    }

    /// Admit a predecessor. `Some` ends the proof: the origin (or a teleport
    /// landing it can reach directly) precedes the goals, or the closure
    /// outgrew [`REVERSE_PROOF_BUDGET`].
    #[inline]
    pub(crate) async fn admit(
        &mut self,
        tile: WorldTile,
    ) -> Result<Option<ReverseProof>, SearchCursorError> {
        if !self.seen.insert(tile) {
            return Ok(None);
        }
        if tile == self.from
            || (!self.landings.is_empty()
                && self.landings.contains(&tile)
                && self.zone_step_ok(self.from, tile).await)
        {
            return Ok(Some(ReverseProof::Reachable));
        }
        if self.seen.len() > REVERSE_PROOF_BUDGET {
            return Ok(Some(ReverseProof::Abandoned));
        }
        self.queue.push_back(tile);
        Ok(None)
    }

    /// Expand the oldest frontier tile's walk predecessors, or cross
    /// transports once the walk frontier is empty.
    pub(crate) async fn step(&mut self) -> Result<Option<ReverseProof>, SearchCursorError> {
        let Some(tile) = self.queue.pop_front() else {
            return self.cross_transports().await;
        };
        let sync_mode = SYNCHRONOUS_WORK.get();
        for d in STEPS {
            if !sync_mode {
                work_unit().await;
            }
            let before = WorldTile {
                x: tile.x - d.0,
                z: tile.z - d.1,
                level: tile.level,
            };
            if self.seen.contains(&before) {
                continue;
            }
            if step_ok(self.collision, before, d)
                && wildy_step_ok(self.graph, before, tile, self.allow_wilderness)
                && (self.zones.is_none() || self.zone_step_ok(before, tile).await)
            {
                if let Some(proof) = std::pin::pin!(self.admit(before)).await? {
                    return Ok(Some(proof));
                }
            }
        }
        Ok(None)
    }

    /// Admit every transport and essence-return take-off whose landing is in
    /// the closure. Nothing new means the closure is complete.
    pub(crate) async fn cross_transports(
        &mut self,
    ) -> Result<Option<ReverseProof>, SearchCursorError> {
        if self.cross_usable_teleports().await? {
            return Ok(Some(ReverseProof::Abandoned));
        }
        let admitted = self.seen.len();
        if let Some(proof) = self.cross_edge_rows().await? {
            return Ok(Some(proof));
        }
        if let Some(proof) = self.cross_essence_returns().await? {
            return Ok(Some(proof));
        }
        Ok((self.seen.len() == admitted).then_some(ReverseProof::Unreachable))
    }

    /// One usable teleport landing in the closure with a seen take-off (or
    /// no take-off at all) abandons the proof: every tile could precede it.
    async fn cross_usable_teleports(&self) -> Result<bool, SearchCursorError> {
        if !self.use_teleports {
            return Ok(false);
        }
        for edge in self.graph.teleports() {
            work_unit().await;
            if self.seen.contains(&edge.to())
                && edge
                    .takeoff()
                    .is_none_or(|takeoff| self.seen.contains(&takeoff))
                && proof_edge_allowed(self.state, edge, self.relax, self.inventory_can_grow)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Admit every ordinary edge row whose landing (or player delta) is in
    /// the closure, returning the first proof a take-off admits.
    async fn cross_edge_rows(&mut self) -> Result<Option<ReverseProof>, SearchCursorError> {
        for index in 0..self.graph.edge_count() {
            work_unit().await;
            let edge = self.graph.edge(index).expect("edge index in range");
            if (edge.player_delta().is_some() || self.seen.contains(&edge.to()))
                && proof_edge_allowed(self.state, edge, self.relax, self.inventory_can_grow)
            {
                if let Some(proof) = self.admit_edge_takeoffs(index).await? {
                    return Ok(Some(proof));
                }
            }
        }
        Ok(None)
    }

    /// Admit every essence-return portal take-off when the closure holds
    /// the session's return tile, returning the first proof one admits.
    async fn cross_essence_returns(&mut self) -> Result<Option<ReverseProof>, SearchCursorError> {
        let Some(session) = self.essence else {
            return Ok(None);
        };
        if !self.seen.contains(&session.return_tile) {
            return Ok(None);
        }
        for &portal in ESSENCE_MINE_PORTALS {
            work_unit().await;
            if let Some(proof) = self.admit_takeoffs(portal, session.return_tile).await? {
                return Ok(Some(proof));
            }
        }
        Ok(None)
    }

    /// Mirror forward footprint admission, including rotated force-approach
    /// sides and source wall faces. Radius-only predecessors are not a proof.
    pub(crate) async fn admit_edge_takeoffs(
        &mut self,
        index: usize,
    ) -> Result<Option<ReverseProof>, SearchCursorError> {
        let (min, max) = self.graph.takeoff_bounds(index);
        for x in min.x..=max.x {
            for z in min.z..=max.z {
                work_unit().await;
                let takeoff = WorldTile {
                    x,
                    z,
                    level: min.level,
                };
                if !self.graph.admissible_from(self.collision, index, takeoff) {
                    continue;
                }
                let edge = self.graph.edge(index).expect("edge index in range");
                let Some(to) = edge.landing_from(takeoff) else {
                    continue;
                };
                if (edge.player_delta().is_some() && !self.seen.contains(&to))
                    || !wildy_step_ok(self.graph, takeoff, to, self.allow_wilderness)
                    || !self.zone_step_ok(takeoff, to).await
                {
                    continue;
                }
                if let Some(proof) = std::pin::pin!(self.admit(takeoff)).await? {
                    return Ok(Some(proof));
                }
            }
        }
        Ok(None)
    }

    /// The forward search takes an edge at `at` from any standable tile
    /// within [`INTERACT_RADIUS`] on `at`'s level.
    pub(crate) async fn admit_takeoffs(
        &mut self,
        at: WorldTile,
        to: WorldTile,
    ) -> Result<Option<ReverseProof>, SearchCursorError> {
        for dx in -INTERACT_RADIUS..=INTERACT_RADIUS {
            for dz in -INTERACT_RADIUS..=INTERACT_RADIUS {
                work_unit().await;
                let takeoff = WorldTile {
                    x: at.x + dx,
                    z: at.z + dz,
                    level: at.level,
                };
                if self.collision.standable(takeoff)
                    && wildy_step_ok(self.graph, takeoff, to, self.allow_wilderness)
                    && self.zone_step_ok(takeoff, to).await
                {
                    if let Some(proof) = std::pin::pin!(self.admit(takeoff)).await? {
                        return Ok(Some(proof));
                    }
                }
            }
        }
        Ok(None)
    }
}
