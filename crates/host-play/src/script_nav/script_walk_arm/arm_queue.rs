use super::*;
use crate::walk_permissions::DangerDecision;
use api::quest_progress::EvidenceStamp;
use api::snapshot::GameSnapshot;
use api::snapshot::SnapshotView;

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
        let Some(route) = self.advisory_request(
            snapshot,
            request,
            &authority,
            evidence,
            session_permissions,
            manual_bank_fetch,
        ) else {
            return;
        };
        park_advisory_request(
            &self.navs, &self.name, snapshot, route, &authority, evidence,
        );
    }

    /// The advisory route request, or `None` once the assessment is refused.
    fn advisory_request(
        &mut self,
        snapshot: &GameSnapshot,
        mut request: script::native::WalkRequest,
        authority: &script::native::HostAuthority,
        evidence: EvidenceStamp,
        session_permissions: Option<script::native::WalkPermissions>,
        manual_bank_fetch: Option<bool>,
    ) -> Option<ScriptRouteRequest> {
        let (world, from) = self.advisory_gate(snapshot, &request, authority, evidence)?;
        self.advisory_state(
            snapshot,
            request.evidence.take(),
            request.required_after,
            authority,
            evidence,
        )?;
        let (exclusions, mut options, decision) = match self.advisory_plan(
            &world,
            from,
            &request,
            session_permissions,
            manual_bank_fetch,
        ) {
            Ok(planned) => planned,
            Err(detail) => {
                refuse_advisory(
                    &self.navs, &self.name, snapshot, authority, evidence, &detail,
                );
                return None;
            }
        };
        let admission =
            self.advisory_admission(snapshot, &world, decision, request.allow, authority);
        let radius = i32::from(request.radius);
        let live_geometry = if radius > 0 {
            request
                .loc_id
                .and_then(|id| capture_loc_geometry(snapshot, request.target, radius, id))
        } else {
            None
        };
        options.bank_preferences = self.bank_preferences();
        let state = super::super::observe_route_world_state(&world, snapshot, self.state.take());
        let bank = std::mem::take(&mut self.bank);
        Some(ScriptRouteRequest {
            candidate_goals: request.candidate_goals,
            generation: admission.generation,
            request_id: authority.request_id().get(),
            world,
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
            bank_origin: bank.origin,
            bank: bank.rows,
            live_geometry,
            exclusions: (!exclusions.is_empty()).then(|| Arc::new(exclusions)),
            completion: RouteCompletion::default(),
        })
    }

    /// The world and observed tile an advisory request routes from. A missing
    /// world or tile, invalid evidence and a refused protection each refuse
    /// the assessment and yield `None`.
    fn advisory_gate(
        &self,
        snapshot: &GameSnapshot,
        request: &script::native::WalkRequest,
        authority: &script::native::HostAuthority,
        evidence: EvidenceStamp,
    ) -> Option<(Arc<NavWorld>, WorldTile)> {
        let (Some(world), Some((x, z, level))) = (self.world.clone(), self.here) else {
            refuse_advisory(
                &self.navs,
                &self.name,
                snapshot,
                authority,
                evidence,
                "Advisory route unavailable: no navigation world or observed player",
            );
            return None;
        };
        if request.required_after.run != authority.run()
            || request.arrival == ArrivalKind::Area && request.loc_id.is_some()
        {
            refuse_advisory(
                &self.navs,
                &self.name,
                snapshot,
                authority,
                evidence,
                "Advisory route request has invalid evidence or arrival authority",
            );
            return None;
        }
        if request.protect {
            if let Some(detail) =
                advisory_protection_refusal(&world, snapshot, request, authority, evidence)
            {
                refuse_advisory(
                    &self.navs, &self.name, snapshot, authority, evidence, &detail,
                );
                return None;
            }
        }
        Some((world, WorldTile { x, z, level }))
    }

    /// Takes the arm's state and attaches the request's captured quest
    /// evidence. An allocation failure refuses the assessment.
    fn advisory_state(
        &mut self,
        snapshot: &GameSnapshot,
        explicit: Option<Arc<dyn api::quest_progress::EvidenceProvider>>,
        required_after: EvidenceStamp,
        authority: &script::native::HostAuthority,
        evidence: EvidenceStamp,
    ) -> Option<()> {
        let state = route_world_state(snapshot, self.state.take());
        let quest_evidence = self.advisory_quest_evidence(snapshot, explicit, required_after);
        match patch_route_quest_evidence(state, quest_evidence) {
            Ok(state) => {
                self.state = Some(state);
                Some(())
            }
            Err(_) => {
                refuse_advisory(
                    &self.navs,
                    &self.name,
                    snapshot,
                    authority,
                    evidence,
                    "Advisory route allocation failed",
                );
                None
            }
        }
    }

    /// The exclusions, options and danger decision of an advisory request,
    /// with its exclusions resolved against the arm's state.
    fn advisory_plan(
        &self,
        world: &NavWorld,
        from: WorldTile,
        request: &script::native::WalkRequest,
        session_permissions: Option<script::native::WalkPermissions>,
        manual_bank_fetch: Option<bool>,
    ) -> Result<(ScriptRouteExclusions, FindOptions, DangerDecision), String> {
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
        let empty = WorldState::empty();
        let state = self.state.as_deref().unwrap_or(&empty);
        let exclusions = resolve_route_exclusions(world, from, request.target, state, exclusions)?;
        Ok((exclusions, options, decision))
    }

    /// The bot's shared bank preferences, read under the navs lock.
    pub(super) fn bank_preferences(&self) -> api::named_banks::BankPreferences {
        self.navs
            .lock()
            .expect("navs mutex poisoned")
            .get(&self.name)
            .map_or_default(|bot| bot.bank_preferences)
    }

    /// The quest evidence an advisory request captures from its bot's context.
    fn advisory_quest_evidence(
        &self,
        snapshot: &GameSnapshot,
        explicit: Option<Arc<dyn api::quest_progress::EvidenceProvider>>,
        required_after: EvidenceStamp,
    ) -> Option<nav_planner::quest_gates::QuestEvidence> {
        let context = self
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .get(&self.name)
            .and_then(|bot| bot.quest_context.clone());
        captured_route_quests(context.as_ref(), snapshot, explicit, required_after)
    }

    /// The admission an advisory request carries, captured from the bot's
    /// current condition and its protected food.
    fn advisory_admission(
        &self,
        snapshot: &GameSnapshot,
        world: &NavWorld,
        decision: DangerDecision,
        allow: script::native::WalkAllow,
        authority: &script::native::HostAuthority,
    ) -> crate::admission::Admission {
        let navs = self.navs.lock().expect("navs mutex poisoned");
        let bot = navs.get(&self.name);
        let input = crate::admission::capture_excluding(
            snapshot,
            crate::admission::CaptureFlags {
                map_members: self.state.as_deref().is_some_and(|state| state.map_members),
                off_debt: bot.is_some_and(|bot| bot.walk_guard_off.is_some()),
            },
            bot.and_then(|bot| bot.condition.current()),
            Some(world),
            authority.protected_items().unwrap_or(&[]),
        );
        // A v1 card keeps frozen danger routing on the machine-owned
        // native walks too, as on its compiled walks (`compiled_options`).
        let compat_v1 = bot.is_some_and(|bot| bot.compat_v1);
        let food_credit = crate::script_runtime::walk_permissions::walk_may_eat(
            decision,
            crate::script_runtime::walk_permissions::FoodGate {
                allow_food: allow.food,
                compat_v1,
            },
        );
        let mut allow = allow;
        allow.food = food_credit;
        crate::admission::Admission::from_decision(
            decision,
            allow,
            input,
            authority.request_id().get(),
            compat_v1,
        )
    }
}

/// The refusal detail when the protected walk guard cannot begin, else `None`.
fn advisory_protection_refusal(
    world: &NavWorld,
    snapshot: &GameSnapshot,
    request: &script::native::WalkRequest,
    authority: &script::native::HostAuthority,
    evidence: EvidenceStamp,
) -> Option<String> {
    let view = SnapshotView::new(Some(snapshot), evidence);
    let admission = crate::script_runtime::admission::condition_tables(world)
        .map(|(tables, _)| {
            script::combat::WalkGuard::begin_with_protected(
                request,
                &view,
                tables,
                authority.clone_protected_items(),
            )
        })
        .unwrap_or(Err(script::combat::guard::GuardRefusal::Tables));
    admission
        .err()
        .map(|reason| format!("Walk protection: {reason:?}"))
}

/// Logs an advisory refusal and publishes its typed receipt in the bot's
/// assess slot, signalling any advisory route that receipt displaces.
fn refuse_advisory(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    snapshot: &GameSnapshot,
    authority: &script::native::HostAuthority,
    evidence: EvidenceStamp,
    detail: &str,
) {
    log_walk_arm(name, || {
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
        let mut navs = navs.lock().expect("navigation state mutex is not poisoned");
        let bot = navs.entry(name.to_owned()).or_default();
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
}

/// Parks an advisory route demand in the bot's pending slot, displacing an
/// advisory demand already there. A slot holding a walk refuses this one.
fn park_advisory_request(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    snapshot: &GameSnapshot,
    request: ScriptRouteRequest,
    authority: &script::native::HostAuthority,
    evidence: EvidenceStamp,
) {
    let request_id = request.request_id;
    let to = request.to;
    let from = request.from;
    let radius = request.radius;
    let demand = RouteDemand::Pending {
        request: Box::new(request),
        kind: RouteDemandKind::Advisory {
            authority: authority.clone(),
            evidence,
        },
    };
    let (queued, displaced) = {
        let mut navs = navs.lock().expect("navigation state mutex is not poisoned");
        let bot = navs.entry(name.to_owned()).or_default();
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
        log_walk_arm(name, || {
            format!(
                "assess-request queued tick={} request_id={request_id} from={from:?} to={to:?} radius={radius} displaced_advisory={displaced_advisory}",
                snapshot.tick()
            )
        });
    } else {
        refuse_advisory(
            navs,
            name,
            snapshot,
            authority,
            evidence,
            "Advisory route work is already pending for this slot",
        );
    }
}
