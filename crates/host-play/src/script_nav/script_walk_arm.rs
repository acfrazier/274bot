use super::*;

impl ScriptWalkArm {
    /// Advisory routing shares normalization, hard authority and assessment,
    /// but owns neither a follow route nor the native walk/event budget.
    pub(crate) fn queue_native_assess(
        mut self,
        snapshot: &GameSnapshot,
        request: script::native::WalkRequest,
        authority: script::native::HostAuthority,
        evidence: api::quest_progress::EvidenceStamp,
        session_permissions: Option<script::native::WalkPermissions>,
        manual_bank_fetch: Option<bool>,
    ) {
        if !authority.live() {
            return;
        }
        let refusal = |detail: &str| {
            log_walk_arm(&self.name, || {
                format!(
                    "assess-request refused tick={} request_id={} detail={detail}",
                    snapshot.tick(),
                    authority.request_id().get()
                )
            });
            let receipt = script::native::AssessReceipt {
                request_id: authority.request_id().get(),
                evidence,
                assessment: None,
                route_ticks: 0,
                food_route: None,
                refusal: Some(script::native::WalkRefusal::NoRouteWithinBounds {
                    tried: 0,
                    last: None,
                }),
                detail: Some(Arc::from(format!(
                    "{detail}; food exposure: walking hunt-range fallback"
                ))),
            };
            let displaced = {
                let mut navs = self
                    .navs
                    .lock()
                    .expect("navigation state mutex is not poisoned");
                let bot = navs.entry(self.name.clone()).or_default();
                bot.advisory_request_id = authority.request_id().get();
                let has_advisory = bot
                    .pending_route
                    .as_ref()
                    .and_then(|demand| demand.kind())
                    .is_some_and(|kind| matches!(kind, RouteDemandKind::Advisory { .. }));
                let displaced = has_advisory.then(|| bot.pending_route.take()).flatten();
                bot.assess_result = Some(Box::new((authority.clone(), receipt)));
                displaced
            };
            if let Some(displaced) = displaced {
                (*displaced).signal_completion();
            }
        };
        let (Some(world), Some((x, z, level))) = (self.world.as_ref(), self.here) else {
            refusal("Advisory route unavailable: no navigation world or observed player");
            return;
        };
        if request.required_after.run != authority.run()
            || request.arrival == ArrivalKind::Area && request.loc_id.is_some()
        {
            refusal("Advisory route request has invalid evidence or arrival authority");
            return;
        }
        if request.protect {
            let view = SnapshotView::new(Some(snapshot), evidence);
            let admission = crate::script_runtime::admission::condition_tables(world)
                .map(|(tables, _)| {
                    script::combat::WalkGuard::begin_with_protected(
                        &request,
                        &view,
                        tables,
                        authority.clone_protected_items(),
                    )
                })
                .unwrap_or(Err(script::combat::guard::GuardRefusal::Tables));
            if let Err(reason) = admission {
                refusal(&format!("Walk protection: {reason:?}"));
                return;
            }
        }
        let state = route_world_state(snapshot, self.state.take());
        let context = self
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .get(&self.name)
            .and_then(|bot| bot.quest_context.clone());
        let quest_evidence = captured_route_quests(
            context.as_ref(),
            snapshot,
            request.evidence,
            request.required_after,
        );
        self.state = match patch_route_quest_evidence(state, quest_evidence) {
            Ok(state) => Some(state),
            Err(_) => {
                refusal("Advisory route allocation failed");
                return;
            }
        };
        let from = WorldTile { x, z, level };
        let radius = i32::from(request.radius);
        let (exclusions, mut options, decision) = native_walk_danger(
            &self.navs,
            &self.name,
            (&request.avoid, &request.cross, request.options),
            session_permissions,
            None,
        );
        if let Some(allow) = manual_bank_fetch {
            options.allow_bank_fetch = allow;
        }
        options.bank_preferences = self
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .get(&self.name)
            .map_or_default(|bot| bot.bank_preferences);
        let empty = WorldState::empty();
        let state = self.state.as_deref().unwrap_or(&empty);
        let exclusions =
            match resolve_route_exclusions(world, from, request.target, state, exclusions) {
                Ok(resolved) => resolved,
                Err(detail) => {
                    refusal(&detail);
                    return;
                }
            };
        let admission = {
            let navs = self.navs.lock().expect("navs mutex poisoned");
            let bot = navs.get(&self.name);
            let input = crate::admission::capture_excluding(
                snapshot,
                state.map_members,
                bot.and_then(|bot| bot.condition.current()),
                bot.is_some_and(|bot| bot.walk_guard_off.is_some()),
                Some(world),
                authority.protected_items().unwrap_or(&[]),
            );
            // A v1 card keeps frozen danger routing on the machine-owned
            // native walks too, as on its compiled walks (`compiled_options`).
            let compat_v1 = bot.is_some_and(|bot| bot.compat_v1);
            let food_credit = crate::script_runtime::walk_permissions::walk_may_eat_at_net_line(
                decision,
                request.allow.food,
                compat_v1,
            );
            let mut allow = request.allow;
            allow.food = food_credit;
            crate::admission::Admission::from_decision(
                decision,
                allow,
                input,
                authority.request_id().get(),
                compat_v1,
            )
        };
        let live_geometry = if radius > 0 {
            request
                .loc_id
                .and_then(|id| capture_loc_geometry(snapshot, request.target, radius, id))
        } else {
            None
        };
        let state = super::observe_route_world_state(world, snapshot, self.state);
        let request = ScriptRouteRequest {
            candidate_goals: request.candidate_goals,
            generation: admission.generation,
            request_id: authority.request_id().get(),
            world: Arc::clone(world),
            from,
            to: request.target,
            radius,
            loc_id: request.loc_id,
            arrival: request.arrival,
            opts: options,
            admission,
            state,
            prereq_catalog: None,
            compat_tile_intent: false,
            bank_origin: self.bank.origin,
            bank: self.bank.rows,
            live_geometry,
            exclusions: (!exclusions.is_empty()).then(|| Arc::new(exclusions)),
            completion: RouteCompletion::default(),
        };
        let request_id = request.request_id;
        let to = request.to;
        let demand = RouteDemand::Pending {
            request: Box::new(request),
            kind: RouteDemandKind::Advisory {
                authority: authority.clone(),
                evidence,
            },
        };
        let (queued, displaced) = {
            let mut navs = self
                .navs
                .lock()
                .expect("navigation state mutex is not poisoned");
            let bot = navs.entry(self.name.clone()).or_default();
            let replaceable = bot
                .pending_route
                .as_ref()
                .and_then(|pending| pending.kind())
                .is_some_and(|kind| matches!(kind, RouteDemandKind::Advisory { .. }));
            let displaced = replaceable.then(|| bot.pending_route.take()).flatten();
            let queued = bot.pending_route.is_none();
            if queued {
                bot.advisory_request_id = request_id;
                bot.assess_result = None;
                bot.pending_route = Some(Box::new(demand));
            }
            (queued, displaced)
        };
        let displaced_advisory = displaced.is_some();
        if let Some(displaced) = displaced {
            (*displaced).signal_completion();
        }
        if queued {
            log_walk_arm(&self.name, || {
                format!(
                    "assess-request queued tick={} request_id={request_id} from={from:?} to={to:?} radius={radius} displaced_advisory={displaced_advisory}",
                    snapshot.tick()
                )
            });
        }
        if !queued {
            refusal("Advisory route work is already pending for this slot");
        }
    }

    pub(crate) fn queue_native_route(
        mut self,
        snapshot: &GameSnapshot,
        mut request: script::native::WalkRequest,
        authority: script::native::HostAuthority,
        session_permissions: Option<script::native::WalkPermissions>,
        manual_bank_fetch: Option<bool>,
        bank_pick: Option<&Arc<script::combat::risk::RouteAssessment>>,
    ) -> bool {
        if !authority.live() {
            return false;
        }
        if request.required_after.run != authority.run() {
            self.refuse_native(authority);
            return false;
        }
        if request.arrival == ArrivalKind::Area && request.loc_id.is_some() {
            self.refuse_native_with_detail(
                authority,
                Some(Arc::from("Area arrival cannot be combined with loc_id")),
            );
            return false;
        }
        self.state = Some(route_world_state(snapshot, self.state.take()));
        {
            let mut navs = self.navs.lock().expect("navs mutex poisoned");
            let bot = navs.entry(self.name.clone()).or_default();
            if let Some(escape) = bot.slot_escape() {
                bot.refuse_native_with_detail(
                    authority,
                    Some(Arc::from(crate::admission::escape_reason(escape))),
                );
                bot.native_end_risk = Some(Box::new(NativeEndRisk {
                    assessment: None,
                    refusal: Some(script::native::WalkRefusal::EscapeInProgress),
                    escape: Some(escape),
                    blocked: None,
                }));
                return false;
            }
        }
        // A v1 card keeps frozen danger routing on the machine-owned native
        // walks too (Banking.open's stand walk), as on its compiled walks.
        let (off_debt, condition, compat_v1, compat_policy) = self
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .get(&self.name)
            .map_or((false, None, false, None), |bot| {
                (
                    bot.walk_guard_off.is_some(),
                    bot.condition.current().copied(),
                    bot.compat_v1,
                    bot.compat_walk_native_policy(authority.run()),
                )
            });
        let bank_grant = if let Some(assessment) = bank_pick {
            let grant = self.world.as_ref().and_then(|world| {
                let nav = nav_planner::producer::identity(world).ok()?;
                self.navs
                    .lock()
                    .expect("navs mutex poisoned")
                    .get(&self.name)?
                    .bank_pick
                    .walk_grant(assessment, authority.run(), nav, request.target)
            });
            let Some(grant) = grant else {
                self.refuse_native_with_detail(
                    authority,
                    Some(Arc::from("Bank pick no longer owns this access walk")),
                );
                return false;
            };
            Some(grant)
        } else {
            None
        };
        let (exclusions, mut options, mut decision) = native_walk_danger(
            &self.navs,
            &self.name,
            (&request.avoid, &request.cross, request.options),
            session_permissions,
            compat_policy
                .as_ref()
                .and_then(|(_, exclusions)| exclusions.as_deref()),
        );
        if let Some(grant) = bank_grant {
            // Re-plan from current observations, under the pick's own decision.
            decision = grant.decision;
            options.zones = decision.zones();
        }
        let route_food = crate::script_runtime::walk_permissions::walk_may_eat_at_net_line(
            decision,
            request.allow.food,
            compat_v1,
        );
        let mut allow = request.allow;
        allow.food = route_food;
        let explicit_guard = request.protect || request.food_guard || request.cure_guard;
        if !explicit_guard {
            request.allow.food = route_food;
        }
        let guard = if !compat_v1 || explicit_guard {
            let view = SnapshotView::new(
                Some(snapshot),
                EvidenceStamp {
                    run: authority.run(),
                    tick: u64::from(snapshot.tick()),
                    sequence: 0,
                },
            );
            let tables = if let Some(world) = self.world.as_deref() {
                crate::script_runtime::admission::combat_tables_for_estimate(world)
            } else {
                script::combat::guard::shared_tables().ok()
            };
            let admission = match tables {
                Some(tables) if request.protect => script::combat::WalkGuard::begin_with_protected(
                    &request,
                    &view,
                    tables,
                    authority.clone_protected_items(),
                ),
                Some(tables) => script::combat::WalkGuard::begin_food_only_with_protected(
                    &request,
                    &view,
                    tables,
                    authority.clone_protected_items(),
                ),
                None => Err(script::combat::guard::GuardRefusal::Tables),
            };
            match admission {
                Ok(guard) => Some(guard),
                Err(script::combat::guard::GuardRefusal::Tables) if !explicit_guard => None,
                Err(reason) => {
                    self.refuse_native_with_detail(
                        authority,
                        Some(Arc::from(format!("Walk protection: {reason:?}"))),
                    );
                    return false;
                }
            }
        } else {
            None
        };
        if let Some(allow) = manual_bank_fetch {
            options.allow_bank_fetch = allow;
        }
        if let Some((original, _)) = compat_policy.as_ref() {
            options.allow_teleports = original.allow_teleports
                && request.options.allow_teleports != script::native::WalkBit::Forbid;
            options.allow_wilderness = original.allow_wilderness
                && request.options.allow_wilderness != script::native::WalkBit::Forbid;
            options.allow_bank_fetch = original.allow_bank_fetch;
        }
        let admission = crate::admission::Admission::from_decision(
            decision,
            allow,
            crate::admission::capture_excluding(
                snapshot,
                self.state.as_ref().is_some_and(|state| state.map_members),
                condition.as_ref(),
                off_debt,
                self.world.as_deref(),
                authority.protected_items().unwrap_or(&[]),
            ),
            0,
            compat_v1,
        );
        let context = self
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .get(&self.name)
            .and_then(|bot| bot.quest_context.clone());
        let evidence = self.world.as_ref().and_then(|_| {
            captured_route_quests(
                context.as_ref(),
                snapshot,
                request.evidence,
                request.required_after,
            )
        });
        let state = self.state.take().expect("request state was captured");
        self.state = match patch_route_quest_evidence(state, evidence) {
            Ok(state) => Some(state),
            Err(_) => {
                self.refuse_native(authority);
                return false;
            }
        };
        let request_id = authority.request_id().get();
        let queued = self.queue_route_impl(
            RouteAsk {
                radius: i32::from(request.radius),
                retarget: true,
                exclusions,
                authority: Some(authority),
                loc_id: request.loc_id,
                arrival: request.arrival,
                request_admission: Some(admission),
                candidate_goals: request.candidate_goals,
                ..RouteAsk::new(
                    request.target.x,
                    request.target.z,
                    request.target.level,
                    options,
                    request_id,
                    decision,
                )
            },
            Some(snapshot),
            RouteCompletion::default(),
        );
        if queued {
            if let Some(bot) = self
                .navs
                .lock()
                .expect("navs mutex poisoned")
                .get_mut(&self.name)
            {
                if bot.walk_guard.is_none() {
                    bot.walk_guard = guard;
                }
                bot.route_dialogue_prefer = request.dialogue_prefer;
            }
        }
        queued
    }

    /// Re-find an estimated endpoint against newly observed live geometry
    /// without replacing the owning script action; the caller removes the old
    /// follow first and only calls this with no worker/bank session active.
    /// `danger` is the walk's own decision.
    pub(crate) fn refresh_route_in_snapshot(
        mut self,
        snapshot: &GameSnapshot,
        ask: RouteAsk,
    ) -> bool {
        self.queue_route_impl(ask, Some(snapshot), RouteCompletion::default())
    }

    pub(crate) fn publish_refusal(
        &self,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
        request_id: u64,
    ) {
        let mut navs = self.navs.lock().expect("navs mutex poisoned");
        let bot = navs.entry(self.name.clone()).or_default();
        // Do not bump route_generation or clear a retained route / bank-fetch.
        bot.note_failure(
            bot.route_generation,
            request_id,
            to,
            radius,
            allow_teleports,
        );
    }

    /// A native walk the host will not arm gets its typed `Refused` terminal
    /// and never publishes through the Load walk outcome: that guard is
    /// released only by an isolate snapshot a compiled slot never posts.
    fn refuse_native(&self, authority: script::native::HostAuthority) {
        self.refuse_native_with_detail(authority, None);
    }

    fn refuse_native_with_detail(
        &self,
        authority: script::native::HostAuthority,
        detail: Option<Arc<str>>,
    ) {
        if !authority.live() {
            return;
        }
        let mut navs = self.navs.lock().expect("navs mutex poisoned");
        navs.entry(self.name.clone())
            .or_default()
            .refuse_native_with_detail(authority, detail);
    }

    fn refuse(
        &self,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
        request_id: u64,
        native: Option<&script::native::HostAuthority>,
        detail: Option<Arc<str>>,
    ) {
        match native {
            Some(authority) => self.refuse_native_with_detail(authority.clone(), detail),
            None => self.publish_refusal(to, radius, allow_teleports, request_id),
        }
    }

    /// Queue one walk toward `(x, z, level)` with `opts`; search runs through
    /// the shared route-work service over [`NavWorld`]. With `allow_bank_fetch`,
    /// a strict find that fails only for missing item or worn requirements
    /// latches a [`PendingBankFetch`] session. Refused synchronously only when
    /// there is no player tile, no nav world, or a route/session is queued.
    /// Returns whether the request was queued, not whether a path exists.
    pub(crate) fn queue_route_in_snapshot(
        mut self,
        snapshot: &GameSnapshot,
        to: WorldTile,
        opts: FindOptions,
        radius: i32,
        retarget: bool,
        request_id: u64,
    ) -> bool {
        let (opts, danger) = crate::script_runtime::walk_permissions::compiled_options(
            &self.navs, &self.name, opts, false,
        );
        self.queue_route_impl(
            RouteAsk {
                radius,
                retarget,
                ..RouteAsk::new(to.x, to.z, to.level, opts, request_id, danger)
            },
            Some(snapshot),
            RouteCompletion::default(),
        )
    }

    /// Queue a walk with the request's frozen avoid rectangles and zone names.
    /// `opts` and `danger` come from [`crate::script_runtime::walk_permissions::compiled_options`].
    pub(crate) fn queue_fixed_route_in_snapshot_avoiding(
        mut self,
        snapshot: &GameSnapshot,
        to: WorldTile,
        opts: FindOptions,
        request_id: u64,
        exclusions: ScriptRouteExclusions,
        danger: DangerDecision,
    ) -> bool {
        self.queue_route_impl(
            RouteAsk {
                exclusions,
                ..RouteAsk::new(to.x, to.z, to.level, opts, request_id, danger)
            },
            Some(snapshot),
            RouteCompletion::default(),
        )
    }

    /// [`Self::queue_route_in_snapshot`] for a walk with request exclusions.
    /// `opts` and `danger` come from [`crate::script_runtime::walk_permissions::compiled_options`].
    pub(crate) fn queue_route_in_snapshot_avoiding(
        mut self,
        snapshot: &GameSnapshot,
        ask: RouteAsk,
    ) -> bool {
        self.queue_route_impl(ask, Some(snapshot), RouteCompletion::default())
    }

    fn gate_route(&self, bot: &mut NavBot, gate: RouteGate<'_>) -> Option<bool> {
        let RouteGate {
            to,
            radius,
            key,
            exclusions,
            retarget,
            request_id,
            native,
            loc_id,
            arrival,
            compat_tile_intent,
        } = gate;
        if native.is_some() && bot.native_walk.as_ref().is_some_and(|owner| !owner.live()) {
            // The owner cancelled or replaced its previous walk: that follow
            // (and any bank session it latched) is abandoned, not in flight.
            crate::script_runtime::script_walk::abort_walk_on_bot(bot);
        }
        let refuse = |bot: &mut NavBot| match native {
            Some(owner) => bot.refuse_native_with_detail(
                owner.clone(),
                Some(Arc::from(format!(
                    "native walk refused: route admission is blocked by active work; \
                     {:?} target {to:?}, radius {radius}",
                    arrival
                ))),
            ),
            None => bot.note_failure(bot.route_generation, request_id, to, radius, key.2),
        };
        if bot.bank_fetch.is_some() || (!retarget && (bot.has_route() || bot.route_work_pending()))
        {
            log_walk_arm(&self.name, || {
                format!(
                    "queue_route refused-in-flight dest={to:?} r={radius} request_id={request_id} \
                     bank_fetch={} retarget={retarget} route={} route_work_pending={}",
                    bot.bank_fetch.is_some(),
                    bot.has_route(),
                    bot.route_work_pending()
                )
            });
            refuse(bot);
            return Some(false);
        }
        if bot.requested_route == Some(key)
            && bot.requested_exclusions.as_deref() == exclusions.as_deref()
            && bot.route_loc_id == loc_id
            && bot.route_arrival == arrival
            && bot.route_compat_tile_intent == compat_tile_intent
            && (bot.route_work_pending() || bot.has_route())
        {
            // Same-id retransmission and legacy request_id 0 keep the
            // in-flight find. A later distinct nonzero wait is refused
            // without restarting search or reassigning the armed id.
            if request_id != 0 && request_id != bot.walk_request_id {
                log_walk_arm(&self.name, || {
                    format!(
                        "queue_route coalesced-refused-distinct-id dest={to:?} r={radius} \
                         request_id={request_id} armed_id={}",
                        bot.walk_request_id
                    )
                });
                refuse(bot);
                return Some(false);
            }
            log_walk_arm(&self.name, || {
                format!(
                    "queue_route coalesced dest={to:?} r={radius} request_id={request_id} \
                     generation={}",
                    bot.route_generation
                )
            });
            return Some(true);
        }
        None
    }

    /// Queue one route request over the arm's captured [`WorldState`], so it
    /// keeps the facts of the frame that armed it. `danger` is the walk's one
    /// danger decision; a walk with no request-built admission is admitted
    /// from it.
    fn queue_route_impl(
        &mut self,
        ask: RouteAsk,
        snapshot: Option<&GameSnapshot>,
        completion: RouteCompletion,
    ) -> bool {
        let RouteAsk {
            x,
            z,
            level,
            mut opts,
            radius,
            retarget,
            request_id,
            exclusions,
            authority,
            loc_id,
            arrival,
            danger,
            request_admission,
            compat_tile_intent,
            candidate_goals,
        } = ask;
        if authority.as_ref().is_some_and(|owner| !owner.live()) {
            return false;
        }
        opts.bank_preferences = self
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .get(&self.name)
            .map_or_default(|bot| bot.bank_preferences);
        let to = WorldTile { x, z, level };
        let Some((hx, hz, hl)) = self.here else {
            log_walk_arm(&self.name, || {
                format!(
                    "queue_route refused-no-here dest={to:?} r={radius} request_id={request_id}"
                )
            });
            self.refuse(
                to,
                radius,
                opts.allow_teleports,
                request_id,
                authority.as_ref(),
                authority.as_ref().map(|_| {
                    Arc::from(format!(
                        "native walk refused: no player tile for {:?} arrival to {to:?}, radius {radius}",
                        arrival
                    ))
                }),
            );
            return false;
        };
        let Some(world) = self.world.as_ref() else {
            log_walk_arm(&self.name, || {
                format!(
                    "queue_route refused-no-world dest={to:?} r={radius} request_id={request_id}"
                )
            });
            self.refuse(
                to,
                radius,
                opts.allow_teleports,
                request_id,
                authority.as_ref(),
                authority.as_ref().map(|_| {
                    Arc::from(format!(
                        "native walk refused: no navigation world for {:?} arrival to {to:?}, radius {radius}",
                        arrival
                    ))
                }),
            );
            return false;
        };
        let from = WorldTile {
            x: hx,
            z: hz,
            level: hl,
        };
        let original_key = (
            to,
            radius,
            opts.allow_teleports,
            opts.allow_wilderness,
            opts.allow_bank_fetch,
            opts.zones,
        );
        let frozen = {
            let navs = self.navs.lock().expect("navs mutex poisoned");
            navs.get(&self.name).and_then(|bot| {
                let same_owner = bot
                    .native_walk
                    .as_ref()
                    .zip(authority.as_ref())
                    .is_some_and(|(old, new)| {
                        old.run() == new.run() && old.request_id() == new.request_id()
                    })
                    || (authority.is_none()
                        && bot.native_walk.is_none()
                        && bot.walk_request_id == request_id
                        && bot.requested_route == Some(original_key));
                same_owner
                    .then(|| {
                        bot.route_basis
                            .as_ref()
                            .map(|basis| (Arc::clone(basis), bot.requested_exclusions.clone()))
                    })
                    .flatten()
            })
        };
        let mut state = self.state.take();
        if state
            .as_ref()
            .is_none_or(|state| state.quest_evidence.is_none())
        {
            if let Some(snapshot) = snapshot {
                let context = self
                    .navs
                    .lock()
                    .expect("navs mutex poisoned")
                    .get(&self.name)
                    .and_then(|bot| bot.quest_context.clone());
                if let Some(context) = context.as_ref() {
                    let base_state = state
                        .take()
                        .unwrap_or_else(|| Arc::new(WorldState::from_snapshot(snapshot)));
                    let evidence =
                        captured_route_quests(Some(context), snapshot, None, context.stamp);
                    state = match patch_route_quest_evidence(base_state, evidence) {
                        Ok(state) => Some(state),
                        Err(_) => {
                            self.refuse(
                                to,
                                radius,
                                opts.allow_teleports,
                                request_id,
                                authority.as_ref(),
                                None,
                            );
                            return false;
                        }
                    };
                }
            }
        }
        let (mut opts, exclusions) = if let Some((basis, exclusions)) = frozen {
            let base_state = state
                .take()
                .unwrap_or_else(|| Arc::new(WorldState::empty()));
            state = match patch_route_quest_evidence(base_state, basis.quest_evidence.clone()) {
                Ok(state) => Some(state),
                Err(_) => {
                    self.refuse(
                        to,
                        radius,
                        opts.allow_teleports,
                        request_id,
                        authority.as_ref(),
                        None,
                    );
                    return false;
                }
            };
            (basis.options, exclusions)
        } else {
            let empty = WorldState::empty();
            let route_state = state.as_deref().unwrap_or(&empty);
            match resolve_route_exclusions(world, from, to, route_state, exclusions) {
                Ok(exclusions) => {
                    let exclusions = (!exclusions.is_empty()).then(|| Arc::new(exclusions));
                    (
                        FindOptions {
                            zones: danger.zones(),
                            ..opts
                        },
                        exclusions,
                    )
                }
                Err(reason) => {
                    log_walk_arm(&self.name, || {
                        format!("queue_route refused {reason} dest={to:?} request_id={request_id}")
                    });
                    if let Some(authority) = authority.as_ref() {
                        self.refuse_native_with_detail(
                            authority.clone(),
                            Some(Arc::from(reason.as_str())),
                        );
                    } else {
                        self.publish_refusal(to, radius, opts.allow_teleports, request_id);
                    }
                    return false;
                }
            }
        };
        if let Some(authority) = authority.as_ref() {
            state = match state
                .map(|captured| patch_route_coin_reserve(captured, authority.route_coin_reserve()))
                .transpose()
            {
                Ok(state) => state,
                Err(_) => {
                    self.refuse_native(authority.clone());
                    return false;
                }
            };
        }
        if let Some(snapshot) = snapshot {
            state = super::observe_route_world_state(world, snapshot, state);
        }
        let key = (
            to,
            radius,
            opts.allow_teleports,
            opts.allow_wilderness,
            opts.allow_bank_fetch,
            opts.zones,
        );
        {
            let mut navs = self.navs.lock().expect("navs mutex poisoned");
            let bot = navs.entry(self.name.clone()).or_default();
            if let Some(result) = self.gate_route(
                bot,
                RouteGate {
                    to,
                    radius,
                    key,
                    exclusions: &exclusions,
                    retarget,
                    request_id,
                    native: authority.as_ref(),
                    loc_id,
                    arrival,
                    compat_tile_intent,
                },
            ) {
                return result;
            }
        }
        let captured_input = request_admission
            .map(|admission| admission.input)
            .or_else(|| {
                snapshot.map(|snapshot| {
                    crate::admission::capture_excluding(
                        snapshot,
                        state.as_ref().is_some_and(|state| state.map_members),
                        self.navs
                            .lock()
                            .expect("navs mutex poisoned")
                            .get(&self.name)
                            .and_then(|bot| bot.condition.current().copied())
                            .as_ref(),
                        false,
                        self.world.as_deref(),
                        authority
                            .as_ref()
                            .and_then(|owner| owner.protected_items())
                            .unwrap_or(&[]),
                    )
                })
            });
        // Resolve live-scene geometry only after this request passes the
        // refusal/coalescing gates, but outside the process-wide nav mutex.
        // The second gate below closes the race with another arming thread.
        let live_geometry = if radius > 0 {
            snapshot.and_then(|snapshot| {
                loc_id.and_then(|id| capture_loc_geometry(snapshot, to, radius, id))
            })
        } else {
            None
        };
        let loc_geometry = (
            loc_id.is_some()
                && snapshot.is_some_and(|snapshot| {
                    api::query::SceneQuery::new(snapshot.scene(), None).contains(to)
                }),
            snapshot.is_some_and(|snapshot| {
                loc_id.is_some_and(|id| {
                    api::query::loc_approach::arrived_at(snapshot, from, to, radius, id).is_some()
                })
            }),
        );
        let allow_teleports = opts.allow_teleports;
        let allow_wilderness = opts.allow_wilderness;
        let allow_bank_fetch = opts.allow_bank_fetch;
        let (generation, displaced, displaced_kind) = {
            let mut navs = self.navs.lock().expect("navs mutex poisoned");
            let bot = navs.entry(self.name.clone()).or_default();
            if let Some(result) = self.gate_route(
                bot,
                RouteGate {
                    to,
                    radius,
                    key,
                    exclusions: &exclusions,
                    retarget,
                    request_id,
                    native: authority.as_ref(),
                    loc_id,
                    arrival,
                    compat_tile_intent,
                },
            ) {
                return result;
            }
            if let Some(ess) = bot.traveller.essence() {
                opts.essence = Some(ess);
            }
            let same_owner = bot
                .native_walk
                .as_ref()
                .zip(authority.as_ref())
                .is_some_and(|(old, new)| {
                    old.run() == new.run() && old.request_id() == new.request_id()
                })
                || (authority.is_none()
                    && bot.native_walk.is_none()
                    && bot.walk_request_id == request_id
                    && bot.requested_route == Some(key));
            // A walk with no request-built admission (compat, compiled and
            // watchdog walks) is admitted from its own danger decision.
            let mut admission = request_admission
                .or_else(|| {
                    same_owner
                        .then(|| bot.admission.as_deref().copied())
                        .flatten()
                })
                .unwrap_or_else(|| {
                    crate::admission::Admission::from_decision(
                        danger,
                        script::native::WalkAllow {
                            prayer: !bot.compat_v1,
                            food: !bot.compat_v1,
                            escape: !bot.compat_v1,
                        },
                        Default::default(),
                        0,
                        bot.compat_v1,
                    )
                });
            if let Some(mut input) = captured_input {
                input.poison = admission.input.poison;
                admission.input = input;
            }
            if !same_owner {
                bot.door_crossing = None;
                bot.track_door_crossing = false;
                bot.crossing_tracker = Default::default();
                bot.end_native_walk(script::native::WalkEnd::Cancelled);
                bot.route_basis = None;
                bot.assessment = None;
                bot.risk_refusal = None;
                bot.admission_pending = false;
            }
            if bot.bank_pick.walking(bot.route_generation) {
                bot.bank_pick.reset();
            }
            if bot
                .route_ticket
                .as_ref()
                .is_some_and(|owner| matches!(&owner.kind, RouteDemandKind::Walk { .. }))
            {
                bot.supersede_walk_route_work();
            }
            let displaced = bot.pending_route.take();
            let displaced_kind = displaced.as_ref().and_then(|demand| demand.kind());
            admission.input.set_off_debt(bot.walk_guard_off.is_some());
            admission.grants = opts.zones;
            admission.generation = bot.route_generation.wrapping_add(1);
            match bot.admission.as_deref_mut() {
                Some(pending) => *pending = admission,
                None => bot.admission = Some(Box::new(admission)),
            }
            if bot.bank_pick.walking(bot.route_generation) {
                bot.bank_pick.reset_for_route_replacement();
            }
            bot.route_generation = admission.generation;
            if authority.is_none() {
                if let Some(walk) = bot
                    .compat_walk
                    .as_mut()
                    .filter(|walk| walk.request_id == request_id && walk.outer.is_some())
                {
                    walk.generation = bot.route_generation;
                }
            }
            bot.manual_walk_cancelled_detail = false;
            bot.walk_request_id = request_id;
            bot.native_walk_blocked = None;
            bot.walk_outcome_detail = None;
            bot.requested_route = Some(key);
            bot.route_loc_id = loc_id;
            bot.route_arrival = arrival;
            bot.route_loc_geometry = loc_geometry;
            bot.requested_exclusions.clone_from(&exclusions);
            bot.native_walk.clone_from(&authority);
            bot.walk_protected_items = authority
                .as_ref()
                .and_then(|owner| owner.clone_protected_items());
            bot.native_walk_failure = None;
            bot.route_compat_tile_intent = compat_tile_intent;
            let request = ScriptRouteRequest {
                candidate_goals,
                generation: bot.route_generation,
                request_id,
                world: Arc::clone(world),
                from,
                to,
                radius,
                loc_id,
                arrival,
                opts,
                admission,
                state,
                prereq_catalog: bot
                    .quest_context
                    .as_ref()
                    .and_then(|context| context.prereq_catalog.clone()),
                compat_tile_intent,
                bank_origin: self.bank.origin,
                bank: self.bank.rows.clone(),
                live_geometry,
                exclusions,
                completion,
            };
            bot.pending_route = Some(Box::new(RouteDemand::Pending {
                request: Box::new(request),
                kind: RouteDemandKind::Walk { authority },
            }));
            (bot.route_generation, displaced, displaced_kind)
        };
        if let Some(displaced) = displaced {
            (*displaced).signal_completion();
        }
        if let Some(RouteDemandKind::Advisory {
            authority,
            evidence,
        }) = displaced_kind
        {
            if authority.live() {
                let mut navs = self
                    .navs
                    .lock()
                    .expect("navigation state mutex is not poisoned");
                if let Some(bot) = navs.get_mut(&self.name) {
                    if bot.advisory_request_id == authority.request_id().get() {
                        bot.assess_result = Some(Box::new((
                            authority.clone(),
                            advisory_refusal(
                                &authority,
                                evidence,
                                "Advisory route was superseded by a walk",
                            ),
                        )));
                    }
                }
            }
        }
        log_walk_arm(&self.name, || {
            format!(
                "queue_route admitted dest={to:?} r={radius} request_id={request_id} \
                 generation={generation} from={from:?} allow_teleports={} \
                 allow_wilderness={} allow_bank_fetch={}{}",
                allow_teleports,
                allow_wilderness,
                allow_bank_fetch,
                if world.graph.zones.is_none() {
                    " zones: unavailable (legacy grid pack)"
                } else {
                    ""
                }
            )
        });
        true
    }
}
