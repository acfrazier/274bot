use super::*;

impl Play {
    pub fn map_focus(&self, name: &str) -> Option<FocusToken> {
        self.slots
            .arms
            .get(name)
            .filter(|arm| !arm.stop.load(Ordering::Acquire))
            .map(|arm| FocusToken::capture(arm))
    }

    fn script_blocks_walk(&self, name: &str) -> bool {
        matches!(
            self.script_state(name),
            script::RunState::Starting
                | script::RunState::Running
                | script::RunState::Paused
                | script::RunState::Stopping
        )
    }

    fn slot_status(&self, name: &str) -> Option<crate::SlotStatus> {
        crate::play_status::lock_statuses(&self.statuses)
            .iter()
            .find(|s| s.username == name)
            .cloned()
    }

    /// One place for Walk eligibility and its reason codes. The panel renders
    /// them; it does not decide them.
    pub fn walk_eligibility(&self, name: &str) -> WalkSlotStatus {
        if self.map_focus(name).is_none() {
            return WalkSlotStatus::Excluded(WalkExclude::NotLoggedIn);
        }
        let Some(status) = self.slot_status(name) else {
            return WalkSlotStatus::Excluded(WalkExclude::NotLoggedIn);
        };
        if !status.connected && !status.ingame {
            return WalkSlotStatus::Excluded(WalkExclude::NotLoggedIn);
        }
        let Some((x, z, level)) = status.ready_tile() else {
            return WalkSlotStatus::Excluded(WalkExclude::NoPosition);
        };
        if self.script_blocks_walk(name) {
            return WalkSlotStatus::Excluded(WalkExclude::RunningScript);
        }
        WalkSlotStatus::Eligible(WalkSlotReady {
            origin: Tile { x, z, level },
        })
    }

    fn validate_map_command(
        &self,
        command: &MapCommand,
        current: &MapContext,
        kind: ActionKind,
    ) -> Result<String, ActionError> {
        command.check(current, kind)?;
        self.connection
            .require_bot_operation()
            .map_err(|_| ActionError::Unauthorized)?;
        let name = command
            .slot_name(self.slots.focused.as_deref())?
            .to_string();
        if self.map_focus(&name).is_none() {
            return Err(ActionError::NoFocus);
        }
        if kind == ActionKind::Walk && self.script_blocks_walk(&name) {
            return Err(ActionError::RunningScript);
        }
        let statuses = crate::play_status::lock_statuses(&self.statuses);
        if !statuses
            .iter()
            .any(|s| s.username == name && s.ready_tile().is_some())
        {
            return Err(ActionError::NoOrigin);
        }
        if let Some(world) = self.nav.world.as_ref() {
            if nav_planner::producer::identity(world)
                .map(|identity| identity.pack())
                .ok()
                != Some(current.nav)
            {
                return Err(ActionError::Stale);
            }
        }
        Ok(name)
    }
    pub fn map_walk(
        &self,
        command: MapCommand,
        current: &MapContext,
        snapshot: &GameSnapshot,
        facts: MapWalkFacts<'_>,
    ) -> Result<WalkActionOutcome, ActionError> {
        self.map_walk_with_snapshot(
            command,
            current,
            Some(snapshot),
            facts.state,
            facts.bank,
            facts.input,
            facts.arms,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Borrow the manual-arm owner registry without storing another registry or allocating a dispatch context."
    )]
    /// Dispatch from a validated status origin even before a frame is present.
    /// A missing snapshot cannot create prerequisite context for a gated route.
    pub fn map_walk_with_snapshot(
        &self,
        mut command: MapCommand,
        current: &MapContext,
        snapshot: Option<&GameSnapshot>,
        state: &WorldState,
        bank: &BankRows,
        input: RiskInput,
        arms: &WalkArms,
    ) -> Result<WalkActionOutcome, ActionError> {
        let walk = self.manual_walk_command(&mut command, current)?;
        self.register_manual_arm(&walk.name, arms);
        // Map walks and marked group walks both dispatch here; the manual
        // prerequisite state below keeps the observations.
        let manual_walk =
            ManualWalkRoute::new(walk.world, state, snapshot, &walk.start, &walk.name);
        let route_generation = crate::walk_map::next_map_route_generation();
        let (outer, handover_enabled) = manual_outer_walk(
            walk.destination,
            walk.options,
            route_generation,
            walk.globals,
            walk.decision,
        );
        let slot: std::sync::Arc<str> = std::sync::Arc::from(walk.name.as_str());
        let manual_prereq = |route: &Route| {
            manual_prereq_context(
                &ManualPrereqFacts {
                    manual_walk: &manual_walk,
                    world: walk.world,
                    outer: outer.clone(),
                    handover_enabled,
                    start: walk.start.clone(),
                    slot: std::sync::Arc::clone(&slot),
                },
                route,
            )
        };
        let admission = Admission::manual(walk.decision, input, route_generation);
        let result = command.walk_on_with_manual(
            walk.world,
            current,
            &walk.name,
            WalkOnFacts {
                state: manual_walk.route_state(),
                bank,
                admission,
                arms,
            },
            manual_prereq,
        );
        match result {
            Ok(route) => Ok(WalkActionOutcome::Walking(route)),
            Err(ActionError::NoPath) => {
                let facts = ManualHandoverFacts {
                    world: walk.world,
                    route_state: manual_walk.route_state(),
                    origin: walk.origin,
                    destination: walk.destination,
                    options: walk.options,
                    handover_enabled,
                    outer,
                };
                if let Some(proof) = manual_prereq_handover_gates(
                    &facts,
                    manual_walk.run(),
                    manual_walk.catalog(),
                    snapshot,
                ) {
                    if let Some(outcome) = start_manual_prereq_handover(
                        facts,
                        proof,
                        route_generation,
                        &walk.name,
                        &walk.start,
                        arms,
                    ) {
                        return Ok(outcome);
                    }
                }
                Err(ActionError::NoPath)
            }
            Err(error) => Err(error),
        }
    }

    /// Validate the walk command and gather its routing facts: the slot name,
    /// the bound nav world, the walk permissions, the resolved danger decision
    /// (which may rewrite the command's zone options), the endpoints and the
    /// isolate-start handle.
    fn manual_walk_command(
        &self,
        command: &mut MapCommand,
        current: &MapContext,
    ) -> Result<ManualWalkCommand<'_>, ActionError> {
        let name = self.validate_map_command(command, current, ActionKind::Walk)?;
        let world = self.nav.world.as_ref().ok_or(ActionError::NoNavigation)?;
        let globals = self.walk_globals();
        let decision = command.resolve_manual_danger(globals);
        Ok(ManualWalkCommand {
            name,
            world,
            globals,
            decision,
            options: command.options(),
            destination: command.destination(),
            origin: command.origin(),
            start: self.script_start_handle(),
        })
    }

    /// Latch the slot's manual arm in the shared arms registry and point the
    /// bot's `manual_arm` at it, so later walk frames keep the armed route.
    fn register_manual_arm(&self, name: &str, arms: &WalkArms) {
        let manual = arms
            .lock()
            .expect("arms mutex poisoned")
            .entry(name.to_string())
            .or_insert_with(|| {
                std::sync::Arc::new(crate::SharedMutex::new(crate::WalkArm::default()))
            })
            .clone();
        let mut navs = self.nav.navs.lock().expect("navs mutex poisoned");
        let bot = navs.entry(name.to_string()).or_default();
        bot.manual_arm = Some(std::sync::Arc::downgrade(&manual));
    }

    /// Consume a destination plan into one `map_walk` per requested slot.
    /// Ineligible slots are excluded with host reason codes; eligible slots
    /// each get their own command and origin.
    pub fn map_walk_group(
        &self,
        plan: MapWalkPlan,
        dest: &MapContext,
        slots: &[WalkSlotRequest<'_>],
        arms: &WalkArms,
    ) -> GroupWalkReport {
        let mut outcomes = Vec::with_capacity(slots.len());
        let legacy_zones_unavailable = self
            .nav
            .world
            .as_deref()
            .is_some_and(|world| world.graph.zones.is_none());
        let profile = self.server_profile();
        for req in slots {
            let status = self.walk_eligibility(req.name);
            let origin = crate::play_status::lock_statuses(&self.statuses)
                .iter()
                .find(|s| s.username == req.name)
                .and_then(|s| s.ready_tile())
                .map(|(x, z, level)| Tile { x, z, level });
            let result = WalkRequest {
                slot: Some(req.name),
                origin,
                destination: Some(plan.destination),
                options: plan.options,
                map_members: req.state.map_members,
                members: profile
                    .as_ref()
                    .map_or(&crate::WorldMembersFact::Unknown, |p| p.world_members()),
            }
            .run(|| {
                let ready = match status {
                    WalkSlotStatus::Eligible(ready) => ready,
                    WalkSlotStatus::Excluded(reason) => {
                        return Err(match reason {
                            WalkExclude::NotLoggedIn => ActionError::NoFocus,
                            WalkExclude::NoPosition => ActionError::NoOrigin,
                            WalkExclude::RunningScript => ActionError::RunningScript,
                        })
                    }
                };
                let command = plan.command(req.name, ready.origin);
                let current = MapContext {
                    focus: self.map_focus(req.name),
                    nav: dest.nav,
                    overlay: dest.overlay,
                    generation: dest.generation,
                };
                self.map_walk_with_snapshot(
                    command,
                    &current,
                    req.snapshot,
                    req.state,
                    req.bank,
                    req.risk_input,
                    arms,
                )
            });
            let kind = match (status, result) {
                (WalkSlotStatus::Excluded(reason), _) => WalkSlotOutcomeKind::Excluded(reason),
                (_, Ok(WalkActionOutcome::Walking(_))) => WalkSlotOutcomeKind::Walking,
                (_, Ok(WalkActionOutcome::PrerequisiteStarted)) => {
                    WalkSlotOutcomeKind::PrerequisiteStarted
                }
                (_, Err(error)) => WalkSlotOutcomeKind::Failed(error),
            };
            outcomes.push(WalkSlotOutcome {
                name: req.name.to_string(),
                kind,
            });
        }
        GroupWalkReport {
            outcomes,
            legacy_zones_unavailable,
        }
    }

    /// Same Local+loopback rule as [`crate::walk_map::debug_teleport_authorized`].
    pub fn map_teleport_authorized(&self) -> bool {
        crate::walk_map::debug_teleport_authorized(
            self.connection.profile_class(),
            self.connection.game_host(),
        )
    }
    pub fn map_teleport(
        &self,
        command: MapCommand,
        current: &MapContext,
    ) -> Result<(), ActionError> {
        let name = self.validate_map_command(&command, current, ActionKind::Teleport)?;
        debug_authorized(self.connection.profile_class(), self.connection.game_host())?;
        // Keep the existing CLIENT_CHEAT queue and its session lock. Recheck and
        // enqueue together, so disconnect cannot clear it then receive old work.
        let statuses = crate::play_status::lock_statuses(&self.statuses);
        if !statuses
            .iter()
            .any(|s| s.username == name && s.ready_tile().is_some())
        {
            return Err(ActionError::NoOrigin);
        }
        let mut queues = self.scripting.cheats.lock().expect("cheats mutex poisoned");
        let queue = queues.get_mut(&name).ok_or(ActionError::NoFocus)?;
        queue.push_back(teleport_command(command.destination())?);
        drop(queues);
        drop(statuses);
        self.wake(&name);
        Ok(())
    }
}
pub(super) fn debug_authorized(class: crate::ProfileClass, host: &str) -> Result<(), ActionError> {
    if crate::walk_map::debug_teleport_authorized(class, host) {
        Ok(())
    } else {
        Err(ActionError::Unauthorized)
    }
}
pub(super) fn teleport_command(t: Tile) -> Result<String, ActionError> {
    if !(0..4).contains(&t.level) || t.x < 0 || t.z < 0 {
        return Err(ActionError::InvalidCoordinates);
    }
    Ok(api::interact::tele_args(t.level, t.x, t.z))
}

/// The route state of a map or marked group walk. With a dispatched snapshot
/// it carries that snapshot's completed loc observations, attached under the
/// lease of the world the walk routes on (§5.4), so an observed open gate
/// admits its direct row. Without a snapshot, or on a pack with no state
/// variables, the slot state is used as given.
fn map_walk_route_state<'a>(
    world: &Arc<NavWorld>,
    state: &'a WorldState,
    snapshot: Option<&GameSnapshot>,
) -> Cow<'a, WorldState> {
    match snapshot {
        Some(snapshot) if world.graph.has_state_vars() => Cow::Owned(
            crate::script_runtime::snapshot_route_state(world, state.clone(), snapshot),
        ),
        _ => Cow::Borrowed(state),
    }
}

/// The observed route state a manual map walk routes on: the snapshot-merged
/// state plus the script wall's manual route observation for the slot.
struct ManualWalkRoute<'a> {
    observed: Cow<'a, WorldState>,
    manual_route: Option<(
        api::selected::RunKey,
        Option<Arc<api::prereq_steps::PrereqCatalog>>,
        WorldState,
    )>,
}

impl<'a> ManualWalkRoute<'a> {
    fn new(
        world: &Arc<NavWorld>,
        state: &'a WorldState,
        snapshot: Option<&GameSnapshot>,
        start: &crate::ScriptStartHandle,
        name: &str,
    ) -> Self {
        let observed = map_walk_route_state(world, state, snapshot);
        let manual_route =
            snapshot.and_then(|snapshot| start.manual_route_state(name, snapshot, &observed));
        Self {
            observed,
            manual_route,
        }
    }

    fn route_state(&self) -> &WorldState {
        self.manual_route
            .as_ref()
            .map_or(&self.observed, |(_, _, route_state)| route_state)
    }

    fn run(&self) -> Option<api::selected::RunKey> {
        self.manual_route.as_ref().map(|(run, _, _)| *run)
    }

    fn catalog(&self) -> Option<&api::prereq_steps::PrereqCatalog> {
        self.manual_route
            .as_ref()
            .and_then(|(_, catalog, _)| catalog.as_deref())
    }
}

/// The facts the routed walk's manual-prereq closure needs: the observed
/// route state, the routed world, the manual outer walk being cloned into
/// each context, and the slot's shared identity.
struct ManualPrereqFacts<'a, 'b> {
    manual_walk: &'a ManualWalkRoute<'b>,
    world: &'a NavWorld,
    outer: script::native::OuterWalk,
    handover_enabled: bool,
    start: crate::ScriptStartHandle,
    slot: std::sync::Arc<str>,
}

fn manual_prereq_context(
    facts: &ManualPrereqFacts<'_, '_>,
    route: &Route,
) -> Option<Box<crate::ManualWalkPrereqContext>> {
    let (Some(run), Some(catalog)) = (facts.manual_walk.run(), facts.manual_walk.catalog()) else {
        return None;
    };
    let view = nav_planner::producer::route_view(facts.world, route).ok()?;
    let gates = nav_planner::router::route_establishable_quest_gates(
        view,
        facts.manual_walk.route_state(),
    )?;
    let content = crate::script_runtime::route_prereq_content(catalog, run, gates)?;
    Some(Box::new(crate::ManualWalkPrereqContext::new(
        facts.outer.clone(),
        run,
        content,
        facts.handover_enabled,
        facts.start.clone(),
        std::sync::Arc::clone(&facts.slot),
    )))
}

/// The validated routing facts of one manual map walk: the slot name, the
/// bound nav world, the walk permissions, the resolved danger decision, the
/// command's endpoints and options, and the isolate-start handle.
struct ManualWalkCommand<'a> {
    name: String,
    world: &'a Arc<NavWorld>,
    globals: WalkGlobals,
    decision: DangerDecision,
    options: FindOptions,
    destination: Tile,
    origin: Tile,
    start: crate::ScriptStartHandle,
}

/// The gated-route facts a manual `NoPath` refusal hands to the
/// prerequisite-handover attempt: the routed world, the observed route state,
/// the endpoints, and the manual outer walk being handed over.
struct ManualHandoverFacts<'a> {
    world: &'a NavWorld,
    route_state: &'a WorldState,
    origin: Tile,
    destination: Tile,
    options: FindOptions,
    handover_enabled: bool,
    outer: script::native::OuterWalk,
}

/// The gated handover a `NoPath` refusal proved: the run, the actionable
/// gate count, the prereq content, and the slot's observed tile.
struct ManualHandoverProof {
    run: api::selected::RunKey,
    gate_count: usize,
    content: Arc<crate::script_runtime::RoutePrereqContent>,
    here: WorldTile,
}

/// Prove the manual prerequisite handover for a `NoPath` refusal: handover
/// enabled, a prereq-admitting outer walk, establishable windows, actionable
/// quest gates, catalog content, and a snapshot tile. `None` keeps the
/// original `NoPath` refusal.
fn manual_prereq_handover_gates(
    facts: &ManualHandoverFacts<'_>,
    route_run: Option<api::selected::RunKey>,
    route_catalog: Option<&api::prereq_steps::PrereqCatalog>,
    snapshot: Option<&GameSnapshot>,
) -> Option<ManualHandoverProof> {
    if !facts.handover_enabled
        || !(facts.outer.prereq_allow.dialogue || facts.outer.prereq_allow.quest_start)
        || !facts
            .route_state
            .establishable
            .as_ref()
            .is_some_and(|windows| !windows.is_empty())
    {
        return None;
    }
    let (run, catalog) = (route_run?, route_catalog?);
    let gates = nav_planner::router::find_actionable_quest_gates(
        nav_planner::router::SearchEnv {
            collision: &facts.world.collision,
            graph: &facts.world.graph,
            state: facts.route_state,
            avoid: &[],
        },
        world_tile(facts.origin),
        &[world_tile(facts.destination)],
        facts.options,
    )?;
    let gate_count = gates.len();
    let content = crate::script_runtime::route_prereq_content(catalog, run, gates)?;
    let (x, z, level) = snapshot.and_then(|snapshot| snapshot.tile())?;
    Some(ManualHandoverProof {
        run,
        gate_count,
        content,
        here: WorldTile { x, z, level },
    })
}

/// Start the proved manual prerequisite handover on the focused slot: a
/// `NeedsStep` handover carries the outer walk, the proven gates and the
/// observed tile; a started handover clears the stale `NoPath` arm state.
fn start_manual_prereq_handover(
    facts: ManualHandoverFacts<'_>,
    proof: ManualHandoverProof,
    route_generation: u64,
    slot_name: &str,
    start: &crate::ScriptStartHandle,
    arms: &WalkArms,
) -> Option<WalkActionOutcome> {
    let handover = script::native::WalkHandover {
        outer: facts.outer,
        entry: script::native::HandoverEntry::NeedsStep(Arc::clone(&proof.content.gates)),
        here: proof.here,
    };
    api::host_log!(
        api::hostlog::Category::NavEvent,
        api::hostlog::Level::Info,
        slot = slot_name,
        "prereq handover owner=manual entry=NeedsStep run={:?} intent_seq={} gates={} target={:?}",
        proof.run,
        route_generation,
        proof.gate_count,
        facts.destination,
    );
    if start
        .start_manual_walk_to(slot_name, handover, proof.run)
        .is_ok()
    {
        clear_manual_no_path(arms, slot_name, route_generation);
        return Some(WalkActionOutcome::PrerequisiteStarted);
    }
    None
}
