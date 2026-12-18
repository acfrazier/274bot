use super::*;
use crate::walk_permissions::DangerDecision;
use api::quest_progress::EvidenceStamp;
use api::snapshot::GameSnapshot;
use api::snapshot::SnapshotView;

/// The compat walk state a native route reads from its bot under one lock.
struct NativeCompat {
    off_debt: bool,
    condition: Option<api::condition::BotCondition>,
    compat_v1: bool,
    policy: Option<(FindOptions, Option<Arc<ScriptRouteExclusions>>)>,
}

impl ScriptWalkArm {
    pub(crate) fn queue_native_route(
        mut self,
        snapshot: &GameSnapshot,
        mut request: script::native::WalkRequest,
        authority: script::native::HostAuthority,
        session_permissions: Option<script::native::WalkPermissions>,
        manual_bank_fetch: Option<bool>,
        bank_pick: Option<&Arc<script::combat::risk::RouteAssessment>>,
    ) -> bool {
        if let Err(detail) = native_entry(&request, &authority) {
            self.refuse_native_with_detail(authority, detail);
            return false;
        }
        self.state = Some(route_world_state(snapshot, self.state.take()));
        let compat = self.native_compat_state(authority.run());
        let bank_grant = match self.native_bank_grant(bank_pick, &authority, request.target) {
            Ok(grant) => grant,
            Err(detail) => {
                self.refuse_native_with_detail(authority, detail);
                return false;
            }
        };
        let (exclusions, mut options, decision) =
            self.native_route_danger(&request, session_permissions, &compat, bank_grant);
        let explicit_guard = request.protect || request.food_guard || request.cure_guard;
        let allow = native_food_credit(decision, &mut request, compat.compat_v1);
        let guard =
            match self.native_guard_for(snapshot, &request, &authority, explicit_guard, &compat) {
                Ok(guard) => guard,
                Err(reason) => {
                    self.refuse_native_with_detail(
                        authority,
                        Some(Arc::from(format!("Walk protection: {reason:?}"))),
                    );
                    return false;
                }
            };
        apply_native_options(&mut options, manual_bank_fetch, &compat, request.options);
        let admission = self.native_admission(snapshot, decision, allow, &compat, &authority);
        if self
            .native_attach_quests(snapshot, request.evidence.take(), request.required_after)
            .is_err()
        {
            self.refuse_native(authority);
            return false;
        }
        let dialogue_prefer = request.dialogue_prefer.take();
        let ask = native_route_ask(request, exclusions, options, decision, admission, authority);
        let queued = self.queue_route_impl(ask, Some(snapshot), RouteCompletion::default());
        if queued {
            self.attach_native_guard(guard, dialogue_prefer);
        }
        queued
    }

    /// The compat walk state of this bot under the navs lock.
    fn native_compat_state(&self, run: api::selected::RunKey) -> NativeCompat {
        self.navs
            .lock()
            .expect("navs mutex poisoned")
            .get(&self.name)
            .map_or(
                NativeCompat {
                    off_debt: false,
                    condition: None,
                    compat_v1: false,
                    policy: None,
                },
                |bot| NativeCompat {
                    off_debt: bot.guard.walk_guard_off.is_some(),
                    condition: bot.guard.condition.current().copied(),
                    compat_v1: bot.compat_v1,
                    policy: bot.compat_walk_native_policy(run),
                },
            )
    }

    /// The bank pick's grant for this access walk. `Err` carries the refusal
    /// detail when the pick no longer owns the walk.
    fn native_bank_grant(
        &self,
        bank_pick: Option<&Arc<script::combat::risk::RouteAssessment>>,
        authority: &script::native::HostAuthority,
        target: WorldTile,
    ) -> Result<Option<crate::script_runtime::bank::BankWalkGrant>, Option<Arc<str>>> {
        let Some(assessment) = bank_pick else {
            return Ok(None);
        };
        match self.bank_pick_grant(assessment, authority.run(), target) {
            Some(grant) => Ok(Some(grant)),
            None => Err(Some(Arc::from("Bank pick no longer owns this access walk"))),
        }
    }

    /// The bank pick's grant for this access walk, when the pick still owns it.
    fn bank_pick_grant(
        &self,
        assessment: &Arc<script::combat::risk::RouteAssessment>,
        run: api::selected::RunKey,
        target: WorldTile,
    ) -> Option<crate::script_runtime::bank::BankWalkGrant> {
        let world = self.world.as_ref()?;
        let nav = nav_planner::producer::identity(world).ok()?;
        self.navs
            .lock()
            .expect("navs mutex poisoned")
            .get(&self.name)?
            .aux
            .bank_pick
            .walk_grant(assessment, run, nav, target)
    }

    /// The exclusions, options and danger decision of a native walk. A bank
    /// pick's grant re-plans the walk under its own decision.
    fn native_route_danger(
        &self,
        request: &script::native::WalkRequest,
        session_permissions: Option<script::native::WalkPermissions>,
        compat: &NativeCompat,
        bank_grant: Option<crate::script_runtime::bank::BankWalkGrant>,
    ) -> (ScriptRouteExclusions, FindOptions, DangerDecision) {
        let (exclusions, mut options, mut decision) = native_walk_danger(
            &self.navs,
            (&self.name, self.world.as_deref()),
            (&request.avoid, &request.cross, request.options),
            session_permissions,
            compat
                .policy
                .as_ref()
                .and_then(|(_, exclusions)| exclusions.as_deref()),
        );
        if let Some(grant) = bank_grant {
            decision = grant.decision;
            options.zones = decision.zones();
        }
        (exclusions, options, decision)
    }

    /// The protected walk guard for a native walk. `Ok(None)` is a compat walk
    /// without protection tables, which runs unguarded.
    fn native_guard_for(
        &self,
        snapshot: &GameSnapshot,
        request: &script::native::WalkRequest,
        authority: &script::native::HostAuthority,
        explicit_guard: bool,
        compat: &NativeCompat,
    ) -> Result<Option<script::combat::WalkGuard>, script::combat::guard::GuardRefusal> {
        if compat.compat_v1 && !explicit_guard {
            return Ok(None);
        }
        self.native_walk_guard(snapshot, request, authority, explicit_guard)
    }

    /// The protected walk guard for a native walk.
    fn native_walk_guard(
        &self,
        snapshot: &GameSnapshot,
        request: &script::native::WalkRequest,
        authority: &script::native::HostAuthority,
        explicit_guard: bool,
    ) -> Result<Option<script::combat::WalkGuard>, script::combat::guard::GuardRefusal> {
        let view = SnapshotView::new(
            Some(snapshot),
            EvidenceStamp {
                run: authority.run(),
                tick: u64::from(snapshot.tick()),
                sequence: 0,
            },
        );
        let tables = match self.world.as_deref() {
            Some(world) => crate::script_runtime::admission::combat_tables_for_estimate(world),
            None => script::combat::guard::shared_tables().ok(),
        };
        let admission = match tables {
            Some(tables) if request.protect => script::combat::WalkGuard::begin_with_protected(
                request,
                &view,
                tables,
                authority.clone_protected_items(),
            ),
            Some(tables) => script::combat::WalkGuard::begin_food_only_with_protected(
                request,
                &view,
                tables,
                authority.clone_protected_items(),
            ),
            None => Err(script::combat::guard::GuardRefusal::Tables),
        };
        match admission {
            Ok(guard) => Ok(Some(guard)),
            Err(script::combat::guard::GuardRefusal::Tables) if !explicit_guard => Ok(None),
            Err(reason) => Err(reason),
        }
    }

    /// The admission a native walk carries: its danger decision, its food
    /// credit and the bot's condition at arm time.
    fn native_admission(
        &self,
        snapshot: &GameSnapshot,
        decision: DangerDecision,
        allow: script::native::WalkAllow,
        compat: &NativeCompat,
        authority: &script::native::HostAuthority,
    ) -> crate::admission::Admission {
        let input = crate::admission::capture_excluding(
            snapshot,
            crate::admission::CaptureFlags {
                map_members: self.state.as_ref().is_some_and(|state| state.map_members),
                off_debt: compat.off_debt,
            },
            compat.condition.as_ref(),
            self.world.as_deref(),
            authority.protected_items().unwrap_or(&[]),
        );
        crate::admission::Admission::from_decision(decision, allow, input, 0, compat.compat_v1)
    }

    /// Attaches the request's captured quest evidence to the arm's state.
    fn native_attach_quests(
        &mut self,
        snapshot: &GameSnapshot,
        explicit: Option<Arc<dyn api::quest_progress::EvidenceProvider>>,
        required_after: EvidenceStamp,
    ) -> Result<(), RouteJobError> {
        let context = self
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .get(&self.name)
            .and_then(|bot| bot.quest_context.clone());
        let evidence = self.world.as_ref().and_then(|_| {
            captured_route_quests(context.as_ref(), snapshot, explicit, required_after)
        });
        let state = self.state.take().expect("request state was captured");
        self.state = Some(patch_route_quest_evidence(state, evidence)?);
        Ok(())
    }

    /// Records the dialogue preference and the first walk guard on a queued
    /// native walk's bot.
    fn attach_native_guard(
        &self,
        guard: Option<script::combat::WalkGuard>,
        dialogue_prefer: Option<api::crossing_dialogue::AnswerPreference>,
    ) {
        let mut navs = self.navs.lock().expect("navs mutex poisoned");
        if let Some(bot) = navs.get_mut(&self.name) {
            if bot.guard.walk_guard.is_none() {
                bot.guard.walk_guard = guard;
            }
            bot.route_dialogue_prefer = dialogue_prefer;
        }
    }
}

/// The refusal a native walk's entry checks give: `Err(None)` for a walk whose
/// authority is no longer live, which is dropped silently.
fn native_entry(
    request: &script::native::WalkRequest,
    authority: &script::native::HostAuthority,
) -> Result<(), Option<Arc<str>>> {
    if !authority.live() {
        return Err(None);
    }
    if request.required_after.run != authority.run() {
        return Err(None);
    }
    if request.arrival == ArrivalKind::Area && request.loc_id.is_some() {
        return Err(Some(Arc::from(
            "Area arrival cannot be combined with loc_id",
        )));
    }
    Ok(())
}

/// The food credit of a native walk: the danger decision's food grant, which
/// also becomes the request's own food bit unless an explicit guard keeps it.
fn native_food_credit(
    decision: DangerDecision,
    request: &mut script::native::WalkRequest,
    compat_v1: bool,
) -> script::native::WalkAllow {
    let route_food = crate::script_runtime::walk_permissions::walk_may_eat(
        decision,
        crate::script_runtime::walk_permissions::FoodGate {
            allow_food: request.allow.food,
            compat_v1,
        },
    );
    let mut allow = request.allow;
    allow.food = route_food;
    let explicit_guard = request.protect || request.food_guard || request.cure_guard;
    if !explicit_guard {
        request.allow.food = route_food;
    }
    allow
}

/// Applies a native walk's manual bank-fetch override, then the compat walk's
/// original bounds.
fn apply_native_options(
    options: &mut FindOptions,
    manual_bank_fetch: Option<bool>,
    compat: &NativeCompat,
    request: script::native::WalkOptions,
) {
    if let Some(allow) = manual_bank_fetch {
        options.allow_bank_fetch = allow;
    }
    if let Some((original, _)) = compat.policy.as_ref() {
        apply_compat_bounds(options, original, request);
    }
}

/// A compat walk's original bounds win over the request's own bits, except
/// that a request may forbid a bound the original allowed.
fn apply_compat_bounds(
    options: &mut FindOptions,
    original: &FindOptions,
    request: script::native::WalkOptions,
) {
    options.allow_teleports =
        original.allow_teleports && request.allow_teleports != script::native::WalkBit::Forbid;
    options.allow_wilderness =
        original.allow_wilderness && request.allow_wilderness != script::native::WalkBit::Forbid;
    options.allow_bank_fetch = original.allow_bank_fetch;
}

/// The route ask a native walk queues with.
fn native_route_ask(
    request: script::native::WalkRequest,
    exclusions: ScriptRouteExclusions,
    options: FindOptions,
    decision: DangerDecision,
    admission: crate::admission::Admission,
    authority: script::native::HostAuthority,
) -> RouteAsk {
    let request_id = authority.request_id().get();
    RouteAsk {
        radius: i32::from(request.radius),
        retarget: true,
        exclusions,
        authority: Some(authority),
        loc_id: request.loc_id,
        arrival: request.arrival,
        request_admission: Some(admission),
        candidate_goals: request.candidate_goals,
        bypass_quest: request.options.bypass_quest.map(|(quest, stage)| {
            api::selected::QuestBypass {
                quest: Arc::from(quest),
                stage,
            }
        }),
        ..RouteAsk::new(
            request.target.x,
            request.target.z,
            request.target.level,
            options,
            request_id,
            decision,
        )
    }
}
