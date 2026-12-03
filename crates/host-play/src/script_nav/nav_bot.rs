use super::*;

impl NavBot {
    /// Arm request-scoped door-crossing observation after a compat route queues.
    pub(crate) fn arm_door_crossing(&mut self, request_id: u64, enabled: bool) {
        if self.walk_request_id == request_id {
            self.track_door_crossing = enabled && request_id != 0;
        }
    }

    /// Whether the installed route still belongs to the opted-in walk.
    pub(crate) fn tracks_door_crossing(&self) -> bool {
        self.track_door_crossing
            && self.route_request_id != 0
            && self.route_request_id == self.walk_request_id
            && self.native_walk.is_none()
    }

    /// Retain policy only after the host accepted this exact Load request.
    pub(crate) fn retain_compat_walk(
        &mut self,
        request_id: u64,
        mut options: script::native::WalkOptions,
        prereq_allow: script::native::PrereqAllow,
    ) -> bool {
        let Some(context) = self.quest_context.as_ref() else {
            return false;
        };
        let Some(key) = self.requested_route else {
            return false;
        };
        if request_id == 0 || request_id != self.walk_request_id || self.native_walk.is_some() {
            return false;
        }
        if let Some(live) = self.compat_walk.as_ref() {
            return live.request_id == request_id && live.run == context.stamp.run;
        }
        let Ok(radius) = u16::try_from(key.1) else {
            return false;
        };
        let Some(admission) = self.admission.as_deref() else {
            return false;
        };
        options.allow_teleports = script::native::WalkBit::from(Some(key.2));
        options.allow_wilderness = script::native::WalkBit::from(Some(key.3));
        // Only a permission is carried: any all-zone grant (the override or a
        // request) is `Allow`, and the decision re-derives which one it was.
        options.allow_danger_zones = if admission.grants != ZoneExempt::NONE {
            script::native::WalkBit::Allow
        } else {
            script::native::WalkBit::Inherit
        };
        let exclusions = self.requested_exclusions.clone();
        let (avoid, cross) = exclusions.as_ref().map_or_else(
            || (Box::default(), Box::default()),
            |exclusions| {
                (
                    exclusions
                        .avoid_wire
                        .iter()
                        .filter_map(|entry| match entry {
                            script::interact::InspectAvoidWire::Catalog(name) => {
                                Some(Arc::<str>::from(name.as_str()))
                            }
                            _ => None,
                        })
                        .collect(),
                    exclusions.cross.clone().into_boxed_slice(),
                )
            },
        );
        self.compat_walk = Some(Box::new(CompatWalk {
            run: context.stamp.run,
            request_id,
            generation: self.route_generation,
            key,
            exclusions,
            outer: Some(script::native::OuterWalk {
                identity: script::native::OuterIdentity::Compat { request_id },
                target: key.0,
                radius,
                arrival: self.route_arrival,
                avoid,
                cross,
                options,
                allow_bank_fetch: key.4,
                prereq_allow,
            }),
        }));
        true
    }

    pub(crate) fn compat_walk_request_id(&self) -> Option<u64> {
        self.compat_walk.as_ref().map(|walk| walk.request_id)
    }

    pub(crate) fn compat_walk_run(&self) -> Option<api::selected::RunKey> {
        self.compat_walk.as_ref().map(|walk| walk.run)
    }

    pub(crate) fn compat_walk_context_current(&self) -> bool {
        self.compat_walk.as_ref().is_some_and(|walk| {
            self.quest_context
                .as_ref()
                .is_some_and(|context| context.stamp.run == walk.run)
        })
    }

    pub(crate) fn compat_walk_direct_terminal(&self) -> bool {
        self.compat_walk.as_ref().is_some_and(|walk| {
            walk.outer.is_some()
                && self.walk_outcome_seq != 0
                && walk.generation == self.walk_outcome_generation
                && walk.request_id == self.walk_outcome_request_id
        })
    }

    pub(super) fn compat_walk_native_policy(
        &self,
        run: api::selected::RunKey,
    ) -> Option<(FindOptions, Option<Arc<ScriptRouteExclusions>>)> {
        let walk = self.compat_walk.as_ref()?;
        if walk.run != run || walk.outer.is_some() || !self.compat_walk_context_current() {
            return None;
        }
        Some((
            FindOptions {
                allow_teleports: walk.key.2,
                allow_wilderness: walk.key.3,
                allow_bank_fetch: walk.key.4,
                zones: walk.key.5,
                ..Default::default()
            },
            walk.exclusions.clone(),
        ))
    }

    pub(crate) fn compat_walk_is_following(
        &self,
        request_id: u64,
        key: (WorldTile, i32, bool, bool, bool),
        exclusions: &ScriptRouteExclusions,
    ) -> bool {
        let same_exclusions = |original: Option<&ScriptRouteExclusions>| {
            original.map_or_else(
                || exclusions.is_empty(),
                |original| {
                    original.avoid_wire == exclusions.avoid_wire
                        && original.cross == exclusions.cross
                },
            )
        };
        if let Some(walk) = self.compat_walk.as_ref() {
            return self.compat_walk_context_current()
                && walk.request_id == request_id
                && (walk.key.0, walk.key.1, walk.key.2, walk.key.3, walk.key.4) == key
                && same_exclusions(walk.exclusions.as_deref());
        }
        self.native_walk.is_none()
            && self.walk_request_id == request_id
            && self.requested_route.is_some_and(|original| {
                (original.0, original.1, original.2, original.3, original.4) == key
            })
            && same_exclusions(self.requested_exclusions.as_deref())
            && (self.has_route() || self.route_work_pending())
    }

    pub(crate) fn retire_compat_walk(&mut self, request_id: u64) -> bool {
        if self.compat_walk_request_id() != Some(request_id) {
            return false;
        }
        self.compat_walk = None;
        true
    }

    pub(crate) fn compat_walk_refusal(
        &self,
    ) -> Option<&Arc<api::prereq_knowledge::RefusalObservation>> {
        let walk = self.compat_walk.as_ref()?;
        if walk.outer.is_none()
            || walk.generation != self.walk_outcome_generation
            || walk.request_id != self.walk_outcome_request_id
        {
            return None;
        }
        match self.native_walk_failure.as_ref()? {
            (request, script::native::WalkEnd::GateRefused(observation))
                if *request == walk.request_id =>
            {
                Some(observation)
            }
            _ => None,
        }
    }

    /// The observation must be recorded before this ownership transfer.
    pub(crate) fn take_compat_walk_handover(
        &mut self,
        here: WorldTile,
    ) -> Option<script::native::WalkHandover> {
        if !self.compat_walk_context_current() {
            return None;
        }
        let walk = self.compat_walk.as_mut()?;
        if walk.generation != self.walk_outcome_generation
            || walk.request_id != self.walk_outcome_request_id
        {
            return None;
        }
        let (request, failure) = self.native_walk_failure.as_ref()?;
        if *request != walk.request_id {
            return None;
        }
        let entry = match failure {
            script::native::WalkEnd::NeedsStep(gates) => {
                script::native::HandoverEntry::NeedsStep(Arc::clone(gates))
            }
            script::native::WalkEnd::GateRefused(observation)
                if observation.fact.observed.run == walk.run =>
            {
                script::native::HandoverEntry::GateRefused(Arc::clone(observation))
            }
            _ => return None,
        };
        let outer = walk.outer.take()?;
        crate::script_runtime::script_walk::owe_walk_guard_off(self);
        self.route_generation = self.route_generation.wrapping_add(1);
        self.route_ticket = None;
        self.pending_route = None;
        self.clear_route();
        self.traveller.clear();
        self.bank_fetch = None;
        self.requested_route = None;
        self.route_quest_evidence = None;
        self.walk_request_id = 0;
        self.native_walk_failure = None;
        self.clear_walk_outcome();
        Some(script::native::WalkHandover { outer, entry, here })
    }

    pub(crate) fn compat_walk_handed_over(&self) -> bool {
        self.compat_walk
            .as_ref()
            .is_some_and(|walk| walk.outer.is_none())
    }

    /// Publish the wrapper's one logical terminal, never an inner native ID.
    pub(crate) fn complete_compat_walk(
        &mut self,
        request_id: u64,
        end: script::native::WalkEnd,
        detail: Option<Arc<str>>,
    ) -> bool {
        if self.compat_walk_request_id() != Some(request_id) {
            return false;
        }
        let walk = self.compat_walk.take().expect("matched compatibility walk");
        crate::script_runtime::script_walk::owe_walk_guard_off(self);
        self.route_generation = self.route_generation.wrapping_add(1);
        self.route_ticket = None;
        self.pending_route = None;
        self.clear_route();
        self.traveller.clear();
        self.bank_fetch = None;
        self.requested_route = None;
        self.native_walk = None;
        self.route_dialogue_prefer = None;
        self.native_walk_failure = None;
        self.route_quest_evidence = None;
        self.walk_request_id = 0;
        let (target, radius, teleports, ..) = walk.key;
        let blocked = matches!(
            &end,
            script::native::WalkEnd::Stalled(stall)
                if stall.why == script::native::WalkStallReason::EndBlocked
        );
        if blocked
            || matches!(
                &end,
                script::native::WalkEnd::Arrived | script::native::WalkEnd::RouteEnded
            )
        {
            self.note_route_end(
                self.route_generation,
                request_id,
                EndedRoute {
                    to: target,
                    radius,
                    allow_teleports: teleports,
                },
                blocked,
            );
        } else {
            self.note_failure(self.route_generation, request_id, target, radius, teleports);
        }
        if end == script::native::WalkEnd::UserInput {
            self.walk_outcome_cancel_reason = script::native::WalkCancelReason::UserInput;
        }
        self.walk_outcome_detail = detail;
        true
    }

    pub(crate) fn has_route(&self) -> bool {
        self.route.is_some() || self.compact_route.is_some()
    }

    /// Whether the slot has route or advisory work that needs a pump turn.
    pub(crate) fn route_work_pending(&self) -> bool {
        self.route_ticket.is_some() || self.pending_route.is_some()
    }

    /// Host walking work in progress: a followed route, route work waiting for
    /// a pump turn or worker, a bank fetch, or a carried walk. A registered
    /// native walk owner is not part of it; it stays live after its route
    /// arrives.
    pub(crate) fn walk_work_live(&self) -> bool {
        self.has_route()
            || self.route_work_pending()
            || self.bank_fetch.is_some()
            || self.carried_walk.is_some()
    }

    /// An admitted walk may have neither path installed while its worker
    /// runs. An advisory or an already-ended owner does not own the guard.
    pub(crate) fn walk_observation_active(&self) -> bool {
        self.has_route()
            || self.bank_fetch.is_some()
            || self.admission_pending
            || self.route_ticket.as_ref().is_some_and(|owner| {
                owner.active && matches!(owner.kind, RouteDemandKind::Walk { .. })
            })
            || self
                .pending_route
                .as_ref()
                .and_then(|demand| demand.kind())
                .is_some_and(|kind| matches!(kind, RouteDemandKind::Walk { .. }))
    }

    /// Abandon the walk's route work (its accepted ticket and queued demand)
    /// when bank work takes over the nav entry or the walk is revoked or ended.
    /// A live advisory and its result stay; only an already-revoked advisory is
    /// dropped without a receipt, since nobody awaits it.
    pub(crate) fn supersede_walk_route_work(&mut self) {
        if self
            .route_ticket
            .as_ref()
            .is_some_and(|owner| owner.kind.walk_cleanup_discards())
        {
            if let Some(mut owner) = self.route_ticket.take() {
                owner.abandon(Cancellation::Superseded);
            }
        }
        if self
            .pending_route
            .as_ref()
            .and_then(|demand| demand.kind())
            .is_none_or(|kind| kind.walk_cleanup_discards())
        {
            self.pending_route = None;
        }
        log_walk_arm_bot(|| {
            format!(
                "walk-cleanup kept_advisory_ticket={} kept_advisory_pending={} assess_result={:?} advisory_request_id={}",
                self.route_ticket.is_some(),
                self.pending_route.is_some(),
                self.assess_result
                    .as_ref()
                    .map(|result| result.1.request_id),
                self.advisory_request_id
            )
        });
    }

    /// The host ends all advisory route work of the slot (a pause, relog or end
    /// of run): live work gets one correlated refusal receipt, revoked work is
    /// dropped without one. The caller must not clear `assess_result` after.
    pub(crate) fn cancel_advisory_route_work(&mut self, detail: &str) {
        let from_ticket = if self
            .route_ticket
            .as_ref()
            .is_some_and(|owner| matches!(owner.kind, RouteDemandKind::Advisory { .. }))
        {
            self.route_ticket.take().map(|mut owner| {
                owner.abandon(Cancellation::ScopeInvalidated);
                owner.kind.clone()
            })
        } else {
            None
        };
        let from_pending = if self
            .pending_route
            .as_ref()
            .and_then(|demand| demand.kind())
            .is_some_and(|kind| matches!(kind, RouteDemandKind::Advisory { .. }))
        {
            self.pending_route.take().and_then(|demand| {
                let kind = demand.kind();
                (*demand).signal_completion();
                kind
            })
        } else {
            None
        };
        // At most one advisory is current: the one the slot last queued.
        for kind in [from_ticket, from_pending].into_iter().flatten() {
            if let RouteDemandKind::Advisory {
                authority,
                evidence,
            } = kind
            {
                if authority.live() && self.advisory_request_id == authority.request_id().get() {
                    self.assess_result = Some(Box::new((
                        authority.clone(),
                        advisory_refusal(&authority, evidence, detail),
                    )));
                }
            }
        }
    }

    /// Native request IDs belong to their run, within the bound compiled slot.
    pub(super) fn route_work_scope(&self, kind: &RouteDemandKind) -> Option<Scope> {
        let slot_scope = self
            .work_scope
            .filter(|scope| matches!(scope, Scope::Slot(_)))?;
        let scope = match kind {
            RouteDemandKind::Walk {
                authority: Some(authority),
            }
            | RouteDemandKind::Advisory { authority, .. } => Scope::Run(authority.run()),
            RouteDemandKind::Walk { authority: None } => slot_scope,
        };
        slot_scope.contains(&scope).then_some(scope)
    }
    pub(crate) fn route_destination(&self) -> Option<WorldTile> {
        self.compact_route
            .as_ref()
            .map(RoutePath::destination)
            .or_else(|| self.route.as_ref().map(|route| route.dest))
    }

    pub(crate) fn route_path_for_follow(&self) -> Option<RoutePath> {
        self.compact_route.clone().or_else(|| {
            self.route
                .as_ref()
                .map(|route| RoutePath::legacy(Arc::clone(route)))
        })
    }

    pub(crate) fn install_route_path(&mut self, route: RoutePath) {
        self.poison_hold = None;
        match route {
            RoutePath::Legacy(route) => {
                self.route = Some(route);
                self.compact_route = None;
            }
            compact @ RoutePath::Compact { .. } => {
                self.route = None;
                self.compact_route = Some(compact);
            }
        }
    }

    pub(crate) fn publish_compact_route(
        &mut self,
        generation: u64,
        request_id: u64,
        identity: WorkIdentity,
        revision: InputRevision,
        allow_teleports: bool,
        handover: CompactRouteHandover,
    ) -> bool {
        let CompactRouteHandover {
            route,
            pending,
            custody,
            quest_evidence,
        } = handover;
        let Some(plan) = route.plan() else {
            return false;
        };
        if self.route_generation != generation
            || self.walk_request_id != request_id
            || plan.identity() != identity
            || plan.revision() != revision
        {
            return false;
        }
        self.traveller.clear();
        self.install_route_path(route);
        self.route_result_custody = Some(custody);
        self.map_route_generation = crate::walk_map::next_map_route_generation();
        self.route_request_id = request_id;
        self.bank_fetch = pending;
        self.allow_teleports = allow_teleports;
        self.route_quest_evidence = quest_evidence;
        true
    }

    pub(crate) fn publish_compact_route_failure(
        &mut self,
        generation: u64,
        request_id: u64,
        detail: Option<Arc<str>>,
        missing: Vec<MissingCarry>,
        native_failure: Option<script::native::WalkEnd>,
        blocked: Box<[ZoneKey]>,
    ) {
        if self.route_generation != generation || self.walk_request_id != request_id {
            return;
        }
        if let Some((to, radius, allow_teleports, ..)) = self.requested_route {
            if self.armed_outcome_may_publish(request_id) {
                if matches!(
                    native_failure.as_ref(),
                    Some(script::native::WalkEnd::NoPath)
                ) {
                    self.note_no_path(generation, request_id, to, radius, allow_teleports);
                } else {
                    self.note_failure(generation, request_id, to, radius, allow_teleports);
                }
            }
        }
        self.note_missing_carry(generation, request_id, missing);
        if self.walk_outcome_generation == generation && self.walk_outcome_request_id == request_id
        {
            let native_refused = matches!(
                native_failure.as_ref(),
                Some(script::native::WalkEnd::Refused)
            );
            self.native_walk_failure = native_failure.map(|end| (request_id, end));
            self.walk_outcome_detail = detail;
            self.native_walk_blocked = if native_refused {
                (!blocked.is_empty()).then(|| (request_id, Arc::<[ZoneKey]>::from(blocked)))
            } else {
                None
            };
        }
        self.requested_route = None;
    }
    pub(crate) fn route_projection(&self) -> Option<crate::walk_map::RouteProjectionPath<'_>> {
        self.compact_route
            .as_ref()
            .map(RoutePath::projection)
            .or_else(|| {
                self.route
                    .as_deref()
                    .map(crate::walk_map::RouteProjectionPath::Legacy)
            })
    }

    pub(crate) fn clear_route(&mut self) {
        self.route = None;
        self.compact_route = None;
        self.poison_hold = None;
    }

    /// A plain increment from 1. It never wraps in practice: see the 63-bit
    /// lifetime note at `script::native::ledger::ObservedWalkOutcome`.
    fn bump_walk_outcome_seq(&mut self) {
        self.manual_walk_cancelled_detail = false;
        self.walk_outcome_seq += 1;
    }

    pub(crate) fn ordinary_movement_owned(&self, tick: u16) -> bool {
        self.compat_walk_handed_over()
            || self.native_walk.as_ref().is_some_and(|owner| owner.live())
            || self.has_route()
            || self.bank_fetch.is_some()
            || self.slot_escape().is_some()
            || self
                .walk_guard_off
                .as_ref()
                .is_some_and(|off| off.blocks_nav(tick))
            || self.combat_prayer_off.is_some()
    }

    pub(crate) fn slot_escape(&self) -> Option<script::combat::guard::Escape> {
        self.admission
            .as_deref()
            .and_then(|admission| admission.escape)
            .filter(|escape| crate::admission::escape_live(*escape))
            .or_else(|| {
                self.manual_arm
                    .as_ref()?
                    .upgrade()?
                    .lock()
                    .ok()?
                    .admission
                    .as_deref()?
                    .escape
                    .filter(|escape| crate::admission::escape_live(*escape))
            })
    }

    /// End the native walk this bot follows: its still-live owner gets `end`
    /// on the next observation; a revoked owner is owed nothing.
    pub(crate) fn end_native_walk(&mut self, end: script::native::WalkEnd) {
        crate::script_runtime::script_walk::owe_walk_guard_off(self);
        self.route_dialogue_prefer = None;
        if let Some(owner) = self.native_walk.take() {
            self.native_walk_failure = None;
            self.walk_outcome_detail = None;
            if owner.live() {
                self.native_end_risk = Some(Box::new(NativeEndRisk {
                    assessment: self.assessment.clone(),
                    refusal: self
                        .risk_refusal
                        .as_deref()
                        .filter(|(request, _)| *request == owner.request_id().get())
                        .map(|(_, refusal)| refusal.clone()),
                    escape: self
                        .admission
                        .as_deref()
                        .and_then(|admission| admission.escape),
                    blocked: self
                        .native_walk_blocked
                        .as_ref()
                        .filter(|(request, _)| *request == owner.request_id().get())
                        .map(|(_, keys)| Arc::clone(keys)),
                }));
                self.native_end = Some((owner, end));
            }
            self.native_walk_blocked = None;
        }
    }

    /// A native walk the host refused to arm: nothing was routed for it.
    pub(crate) fn refuse_native_with_detail(
        &mut self,
        owner: script::native::HostAuthority,
        detail: Option<Arc<str>>,
    ) {
        self.native_walk_blocked = None;
        self.walk_outcome_detail = None;
        if owner.live() {
            let request_id = owner.request_id().get();
            self.native_end_risk = None;
            self.native_end = Some((owner, script::native::WalkEnd::Refused));
            if self
                .native_end
                .as_ref()
                .is_some_and(|(owner, _)| owner.request_id().get() == request_id)
            {
                self.walk_outcome_request_id = request_id;
                self.walk_outcome_detail = detail;
            }
        }
    }

    /// The terminal a follow failure owes a native walk beyond `Failed`: a host
    /// send refusal is `Refused`, an unworkable leg is `Blocked`, and an
    /// unproven crossing names the gates to acquire or blocks honestly.
    pub(crate) fn note_native_follow_failure(&mut self, outcome: &nav_executor::TravelOutcome) {
        if self.walk_request_id == 0
            || self.route_request_id != self.walk_request_id
            || self.walk_outcome_request_id != self.walk_request_id
            || self.walk_outcome_generation != self.route_generation
        {
            return;
        }
        use api::selected::Truth;
        let end = match outcome {
            nav_executor::TravelOutcome::Stalled {
                at,
                aiming,
                why,
                tries,
                ..
            } => Some(script::native::WalkEnd::Stalled(Arc::new(
                script::native::WalkStall {
                    at: *at,
                    aiming: *aiming,
                    why: match why {
                        nav_executor::HopFailure::Expired => {
                            script::native::WalkStallReason::Expired
                        }
                        nav_executor::HopFailure::Dropped => {
                            script::native::WalkStallReason::Dropped
                        }
                        nav_executor::HopFailure::EndBlocked => {
                            script::native::WalkStallReason::EndBlocked
                        }
                    },
                    tries: *tries,
                },
            ))),
            nav_executor::TravelOutcome::Relocated { from, at } => Some(
                script::native::WalkEnd::Relocated(Arc::new(script::native::WalkRelocation {
                    from: *from,
                    at: *at,
                })),
            ),
            nav_executor::TravelOutcome::Refused { .. } => Some(script::native::WalkEnd::Refused),
            nav_executor::TravelOutcome::Blocked { .. }
            | nav_executor::TravelOutcome::EntranceRefused { .. } => {
                Some(script::native::WalkEnd::Blocked)
            }
            nav_executor::TravelOutcome::GateRefused {
                leg,
                crossing,
                gates,
                matched,
                ..
            } => {
                let observation = self.route_path_for_follow().and_then(|path| {
                    path.prereq_content().and_then(|content| {
                        content.refusal_observation(*leg, *crossing, gates, *matched)
                    })
                });
                Some(observation.map_or(
                    script::native::WalkEnd::Blocked,
                    script::native::WalkEnd::GateRefused,
                ))
            }
            nav_executor::TravelOutcome::EvidenceUnproven {
                verdict: Truth::Unknown,
                unresolved,
                ..
            } => Some(script::native::WalkEnd::NeedsEvidence(Arc::clone(
                unresolved,
            ))),
            nav_executor::TravelOutcome::EvidenceUnproven { .. } => {
                Some(script::native::WalkEnd::Blocked)
            }
            _ => None,
        };
        self.native_walk_failure = end.map(|end| (self.walk_request_id, end));
        if self
            .native_walk
            .as_ref()
            .is_some_and(|owner| owner.live() && owner.request_id().get() == self.walk_request_id)
        {
            self.walk_outcome_detail = match outcome {
                // The typed stall keeps its fields in the receipt; a refused
                // agility crossing names that refusal in the detail, which the
                // receipt prefers.
                nav_executor::TravelOutcome::Stalled {
                    at,
                    aiming,
                    why,
                    tries,
                    last_refusal: Some(refusal),
                } => Some(Arc::from(format!(
                    "walk stalled ({why:?}) at {at:?}, aiming at {aiming:?}, tries: {tries}, \
                     last refusal: {refusal}"
                ))),
                nav_executor::TravelOutcome::Stalled { .. }
                | nav_executor::TravelOutcome::Relocated { .. } => None,
                _ => Some(Arc::from(format!("native follow failed: {outcome:?}"))),
            };
        }
    }

    /// Older armed-route results may publish only after the current wait
    /// refusal has been copied into a snapshot, or when they *are* that wait.
    pub(in crate::script_runtime) fn armed_outcome_may_publish(&self, request_id: u64) -> bool {
        self.walk_live_refusal_id == 0 || request_id == self.walk_live_refusal_id
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    /// A snapshot carrying outcome `posted_seq` reached the isolate: the live
    /// refusal guard is released only if that was the latest outcome, and a
    /// newer one stays guarded until posted.
    pub(crate) fn mark_walk_outcome_posted(&mut self, posted_seq: u64) {
        if self.walk_outcome_seq == posted_seq {
            self.walk_live_refusal_id = 0;
            // The final crossing can arrive on the same tick as the terminal
            // outcome. Keep it until the matching snapshot is accepted.
            if self
                .door_crossing
                .as_ref()
                .is_some_and(|(request_id, _)| *request_id == self.walk_outcome_request_id)
            {
                self.door_crossing = None;
            }
            if self.native_walk.is_none() {
                self.native_walk_blocked = None;
                self.walk_outcome_detail = None;
            }
        }
    }
    pub(crate) fn note_failure(
        &mut self,
        generation: u64,
        request_id: u64,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
    ) {
        self.note_failure_kind(generation, request_id, to, radius, allow_teleports, false);
    }

    /// Publish a failure whose route search proved NoPath.
    pub(crate) fn note_no_path(
        &mut self,
        generation: u64,
        request_id: u64,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
    ) {
        self.note_failure_kind(generation, request_id, to, radius, allow_teleports, true);
    }

    fn note_failure_kind(
        &mut self,
        generation: u64,
        request_id: u64,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
        no_path: bool,
    ) {
        if request_id == 0 && self.walk_live_refusal_id != 0 {
            log_walk_arm_bot(|| {
                format!(
                    "note_failure skipped legacy-id dest={to:?} r={radius} request_id={request_id} \
                     live_refusal_id={}",
                    self.walk_live_refusal_id
                )
            });
            return;
        }
        log_walk_arm_bot(|| {
            format!(
                "note_failure generation={generation} walk_request_id={} request_id={request_id} \
                 dest={to:?} r={radius} allow_teleports={allow_teleports} seq={}",
                self.walk_request_id,
                self.walk_outcome_seq.wrapping_add(1)
            )
        });
        self.bump_walk_outcome_seq();
        self.walk_outcome_generation = generation;
        self.walk_outcome_request_id = request_id;
        self.walk_outcome_failed = true;
        self.walk_outcome_blocked = false;
        self.walk_outcome_no_path = no_path;
        self.walk_outcome_cancel_reason = script::native::WalkCancelReason::None;
        self.walk_outcome_x = to.x;
        self.walk_outcome_z = to.z;
        self.walk_outcome_level = to.level;
        self.walk_outcome_radius = radius;
        self.walk_outcome_allow_teleports = allow_teleports;
        // A failure raised here names no short: only the strict find's own
        // diagnosis attaches a shopping list, and it lands after this.
        self.native_walk_blocked = None;
        self.walk_outcome_detail = None;
        self.walk_missing_carry.clear();
        if request_id != 0 && request_id != self.walk_request_id {
            self.walk_live_refusal_id = request_id;
        } else {
            self.walk_live_refusal_id = 0;
        }
    }

    /// The armed walk's route reached its end: publish a settled, not failed,
    /// outcome for `request_id` (frozen `'closest'` or `'blocked'`,
    /// `WalkExecutor.ts:316-325`, `1092-1094`), and its isolate wait settles
    /// true.
    pub(in crate::script_runtime) fn note_route_end(
        &mut self,
        generation: u64,
        request_id: u64,
        ended: EndedRoute,
        blocked: bool,
    ) {
        let EndedRoute {
            to,
            radius,
            allow_teleports,
        } = ended;
        log_walk_arm_bot(|| {
            format!(
                "note_route_end generation={generation} request_id={request_id} dest={to:?} \
                 r={radius} seq={}",
                self.walk_outcome_seq.wrapping_add(1)
            )
        });
        self.bump_walk_outcome_seq();
        self.walk_outcome_generation = generation;
        self.walk_outcome_request_id = request_id;
        self.walk_outcome_failed = false;
        self.walk_outcome_blocked = blocked;
        self.walk_outcome_no_path = false;
        self.walk_outcome_cancel_reason = script::native::WalkCancelReason::None;
        self.walk_outcome_x = to.x;
        self.walk_outcome_z = to.z;
        self.walk_outcome_level = to.level;
        self.walk_outcome_radius = radius;
        self.walk_outcome_allow_teleports = allow_teleports;
        self.native_walk_blocked = None;
        // The request arm clears stale detail. Keep this route's host detail
        // for its correlated terminal receipt.
        self.walk_missing_carry.clear();
        self.walk_live_refusal_id = 0;
    }

    pub(crate) fn clear_walk_outcome(&mut self) {
        // AbortWalk releases the current operation, not the script run:
        // preserve its published UserInput terminal until an isolate sees it.
        if self.walk_outcome_cancel_reason == script::native::WalkCancelReason::UserInput {
            return;
        }
        self.reset_walk_outcome();
    }

    pub(super) fn reset_walk_outcome(&mut self) {
        self.bump_walk_outcome_seq();
        self.walk_outcome_failed = false;
        self.walk_outcome_blocked = false;
        self.walk_outcome_no_path = false;
        self.walk_outcome_generation = self.route_generation;
        self.walk_outcome_request_id = 0;
        self.walk_outcome_x = 0;
        self.walk_outcome_z = 0;
        self.walk_outcome_level = 0;
        self.walk_outcome_radius = 0;
        self.route_compat_tile_intent = false;
        self.walk_outcome_allow_teleports = false;
        self.native_walk_blocked = None;
        self.walk_outcome_detail = None;
        self.walk_live_refusal_id = 0;
        self.walk_outcome_cancel_reason = script::native::WalkCancelReason::None;
        // The family posts a present empty vector: a routed outcome names no
        // short, and the clear is never omitted.
        self.walk_missing_carry.clear();
    }

    pub(crate) fn walking_decision_is_current(&self, observed_seq: u64) -> bool {
        observed_seq >= self.manual_takeover_watermark
    }

    /// The cancel reason a compiled card observes for the latest walk outcome.
    /// A manual takeover always moves the sequence but publishes `UserInput`
    /// only for a correlated request; its own outcome still becomes the
    /// watermark, so the compiled side reads `UserInput` for it.
    pub(crate) fn compiled_walk_cancel_reason(&self) -> script::native::WalkCancelReason {
        let takeover_outcome = self.manual_takeover_watermark != 0
            && self.walk_outcome_seq == self.manual_takeover_watermark;
        if takeover_outcome
            || self.walk_outcome_cancel_reason == script::native::WalkCancelReason::UserInput
        {
            script::native::WalkCancelReason::UserInput
        } else {
            script::native::WalkCancelReason::None
        }
    }

    /// Cancel active follow/work without sending anything over the human move.
    /// Route generation fences every late route and bank completion.
    pub(crate) fn cancel_for_manual_input(&mut self) {
        let current = self
            .requested_route
            // A live outer family may outlast an already-settled route leg.
            .filter(|_| {
                self.walk_request_id != 0 && self.walk_outcome_request_id != self.walk_request_id
            })
            .map(|(to, radius, teleports, _, _, _)| {
                (
                    self.walk_request_id,
                    to,
                    radius,
                    teleports,
                    self.route_generation,
                )
            });
        let carried = self.carried_walk.as_deref().and_then(|walk| {
            let (request_id, to, radius, allow_teleports) = match &walk.request {
                script::interact::InteractReq::Walk {
                    x,
                    z,
                    level,
                    allow_teleports,
                    request_id,
                    ..
                } => (
                    *request_id,
                    WorldTile {
                        x: *x,
                        z: *z,
                        level: *level,
                    },
                    0,
                    *allow_teleports,
                ),
                script::interact::InteractReq::WalkNear {
                    x,
                    z,
                    level,
                    radius,
                    allow_teleports,
                    request_id,
                    ..
                } => (
                    *request_id,
                    WorldTile {
                        x: *x,
                        z: *z,
                        level: *level,
                    },
                    *radius,
                    *allow_teleports,
                ),
                _ => return None,
            };
            Some((
                request_id,
                to,
                radius,
                allow_teleports,
                walk.route_generation,
            ))
        });
        let identity = current.or(carried);
        let native_owner = self.native_walk.is_some();
        crate::script_runtime::script_walk::abort_walk_on_bot_with_end(
            self,
            script::native::WalkEnd::UserInput,
        );
        // Route-less walking families still advance the dispatch fence, but
        // cannot manufacture a correlated receipt for legacy request id zero.
        self.bump_walk_outcome_seq();
        self.manual_takeover_watermark = self.walk_outcome_seq;
        if let Some((request_id, to, radius, teleports, generation)) =
            identity.filter(|(request_id, ..)| *request_id != 0)
        {
            self.walk_outcome_generation = generation;
            self.walk_outcome_request_id = request_id;
            self.walk_outcome_failed = true;
            self.walk_outcome_blocked = false;
            self.walk_outcome_no_path = false;
            self.walk_outcome_cancel_reason = script::native::WalkCancelReason::UserInput;
            self.walk_outcome_x = to.x;
            self.walk_outcome_z = to.z;
            self.walk_outcome_level = to.level;
            self.walk_outcome_radius = radius;
            self.walk_outcome_allow_teleports = teleports;
            // Native terminals travel directly to their typed owner; this
            // isolate-only guard has no compiled-slot release path.
            self.walk_live_refusal_id = if native_owner { 0 } else { request_id };
        }
        self.manual_walk_cancelled_detail = true;
    }

    /// Whether a script walk is armed, in flight or following.
    pub(crate) fn script_walk_armed(&self) -> bool {
        self.compat_walk.is_some()
            || self.has_route()
            || self.bank_fetch.is_some()
            || self.route_work_pending()
            || self.requested_route.is_some()
            || self.walk_request_id != 0
    }

    /// Record the shopping list of the failure this attempt published. Only
    /// the outcome live when the diagnosis lands carries one; a superseded
    /// worker or an unpublished refusal leaves its list cleared.
    pub(crate) fn note_missing_carry(
        &mut self,
        generation: u64,
        request_id: u64,
        missing: Vec<MissingCarry>,
    ) {
        if self.route_generation != generation
            || !self.walk_outcome_failed
            || self.walk_outcome_generation != generation
            || self.walk_outcome_request_id != request_id
        {
            return;
        }
        self.walk_missing_carry = missing;
    }

    pub(crate) fn publish_route(
        &mut self,
        generation: u64,
        request_id: u64,
        allow_teleports: bool,
        outcome: RouteOutcome,
    ) {
        // Superseded workers and aborted/restarted runs keep a newer
        // route_generation. A late NoPath for the same dest must not publish.
        if self.route_generation != generation {
            log_walk_arm_bot(|| {
                format!(
                    "publish_route discard-stale-generation published={generation} \
                     live={} request_id={request_id} outcome={}",
                    self.route_generation,
                    walk_arm_outcome_tag(&outcome)
                )
            });
            return;
        }
        let (route, pending) = match outcome {
            RouteOutcome::Routed(route) => {
                log_walk_arm_bot(|| {
                    format!(
                        "publish_route Routed request_id={request_id} walk_request_id={} \
                         route_dest={:?}",
                        self.walk_request_id, route.dest
                    )
                });
                (Arc::new(route), None)
            }
            RouteOutcome::BankSession { pending, route } => {
                log_walk_arm_bot(|| {
                    format!(
                        "publish_route BankSession request_id={request_id} walk_request_id={} \
                         route_dest={:?} session_steps={} session_dest={:?}",
                        self.walk_request_id,
                        route.dest,
                        pending.steps.len(),
                        pending.dest
                    )
                });
                (Arc::new(route), Some(pending))
            }
            outcome @ (RouteOutcome::NoPath | RouteOutcome::IncompleteSearch { .. }) => {
                log_walk_arm_bot(|| {
                    let search_result = match &outcome {
                        RouteOutcome::NoPath => RouteSearchResultKind::NoPath,
                        RouteOutcome::IncompleteSearch { search_result } => *search_result,
                        RouteOutcome::Routed(_) | RouteOutcome::BankSession { .. } => {
                            unreachable!()
                        }
                    };
                    format!(
                        "publish_route search_result={search_result} request_id={request_id} \
                         walk_request_id={} may_publish={}",
                        self.walk_request_id,
                        self.armed_outcome_may_publish(request_id)
                    )
                });
                if let Some((to, radius, allow_teleports, ..)) = self.requested_route {
                    if self.armed_outcome_may_publish(request_id) {
                        self.note_no_path(generation, request_id, to, radius, allow_teleports);
                    }
                }
                // The retained route belongs to the previous request. A later
                // request for this failed destination must be allowed to retry.
                self.requested_route = None;
                return;
            }
        };
        self.traveller.clear();
        self.poison_hold = None;
        self.route = Some(route);
        self.compact_route = None;
        self.map_route_generation = crate::walk_map::next_map_route_generation();
        self.route_request_id = request_id;
        self.bank_fetch = pending;
        self.allow_teleports = allow_teleports;
    }
}
