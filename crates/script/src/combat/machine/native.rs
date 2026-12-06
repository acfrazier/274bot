use super::*;
use api::quest_progress::EvidenceStamp;

impl NativeMachine for Combat {
    type Args = (Arc<CombatRequest>, Arc<CombatTables>, PvpGlobals);
    type Output = CombatReport;
    fn begin(
        (request, tables, globals): Self::Args,
        cx: &mut ActionContext<'_>,
    ) -> Result<Self, ActionError> {
        Self::check_slices(&request)?;
        let pvp_source = Self::pvp_source_for(&request, globals)?;
        Self::check_facts(&request, &tables, cx)?;
        let provisional = Self::opening_candidate(&request, &tables)?;
        let begin_frame = Self::begin_frame(&request, &tables, cx)?;
        let mut machine = Self::new_machine(request, tables, pvp_source, provisional, cx)?;
        machine.settle_opening_style(cx, begin_frame.as_ref())?;
        machine.seed_begin(cx, begin_frame.as_ref());
        Ok(machine)
    }
    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<CombatReport, ActionError>> {
        if self
            .pending_walk
            .and_then(|id| cx.walk_receipt(id.get()))
            .is_some_and(|receipt| receipt.end == WalkEnd::UserInput)
        {
            return Poll::Ready(Err(ActionError::UserInput));
        }
        let snapshot = cx.snapshot();
        let Some(frame) =
            Frame::borrow(snapshot).map(|frame| frame.with_wilderness(cx.wilderness()))
        else {
            return Poll::Pending;
        };
        let Some(chat) = snapshot.chat_lines(self.chat_since) else {
            return Poll::Pending;
        };
        let evidence = cx.evidence();
        // Dispatch happened against the preceding poll's snapshot. Do not
        // overwrite its plan until every receipt is available.
        if self.is_duplicate(evidence) || !self.receipts(cx) {
            return Poll::Pending;
        }
        let tick = evidence.tick as u16;
        self.observe_tick(&frame, evidence, tick);
        let stand_failures_before_receipt = self.stand_walk_failures;
        if let Some(done) = self.handle_walk_receipt(cx, &frame, evidence) {
            return done;
        }
        self.observe_and_advance(
            cx,
            &frame,
            &chat,
            evidence,
            tick,
            stand_failures_before_receipt,
        )
    }
    fn cancel(&mut self) {
        self.schedule.terminal();
        self.pending_walk = None;
    }
}

impl Combat {
    fn check_slices(request: &CombatRequest) -> Result<(), ActionError> {
        if !matches!(request.style, Style::Melee | Style::Ranged | Style::Mage) {
            return Err(unavailable("style slice"));
        }
        if request.prayer_mode != PrayerMode::Hold {
            return Err(unavailable("flick slice"));
        }
        Ok(())
    }
    fn pvp_source_for(
        request: &CombatRequest,
        globals: PvpGlobals,
    ) -> Result<Option<select::PvpSource>, ActionError> {
        Ok(match &request.target {
            Target::Player { .. } => Some(
                select::pvp_initiation_allowed(request, globals).ok_or_else(|| {
                    api::host_log!(
                        api::hostlog::Category::ScriptLifecycle,
                        api::hostlog::Level::Info,
                        "combat: fight with a player refused ({}): request.pvp = {}, pvp.start_fights = {} (off, or not read yet)",
                        PvpRefusal::NotOptedIn,
                        request.pvp,
                        globals.start_fights
                    );
                    ActionError::PvpRefused(PvpRefusal::NotOptedIn)
                })?,
            ),
            Target::Npc { .. } | Target::Attacker { .. } | Target::ExactNpc { .. } => None,
        })
    }
    fn check_facts(
        request: &CombatRequest,
        tables: &CombatTables,
        cx: &ActionContext<'_>,
    ) -> Result<(), ActionError> {
        if request.tactic != Tactic::Open || matches!(request.fallback, Fallback::FaceTank { .. }) {
            return Err(unavailable("tactic slice"));
        }
        let expected_revision = cx.revision().as_i32();
        if tables.selected().revision() != expected_revision {
            return Err(unavailable("combat data revision"));
        }
        Self::check_npc_target(request, tables)
    }
    fn check_npc_target(request: &CombatRequest, tables: &CombatTables) -> Result<(), ActionError> {
        if let Target::Npc { types, .. } = &request.target {
            if types.is_empty() || types.iter().any(|id| tables.npc(*id).is_none()) {
                return Err(unavailable("combat npc facts"));
            }
            if !types.iter().any(|id| tables.npc_attackable(*id)) {
                return Err(unavailable("unattackable npc target"));
            }
        }
        if let Target::ExactNpc { npc_type, .. } = &request.target {
            if tables.npc(*npc_type).is_none() {
                return Err(unavailable("combat npc facts"));
            }
            if !tables.npc_attackable(*npc_type) {
                return Err(unavailable("unattackable npc target"));
            }
        }
        Ok(())
    }
    fn opening_candidate(
        request: &CombatRequest,
        tables: &CombatTables,
    ) -> Result<Style, ActionError> {
        // The first legal declared style: the opening style is settled below,
        // once the machine can read its own capabilities from the begin frame.
        let provisional = switch::opening_style(request, |_| true)
            .ok_or_else(|| unavailable("combat style capability"))?;
        if (provisional == Style::Mage || request.kits.mage.is_some())
            && (tables.selected().spells().is_empty() || tables.selected().spells().len() > 32)
        {
            return Err(unavailable("combat spell facts"));
        }
        Ok(provisional)
    }
    fn begin_frame<'f>(
        request: &CombatRequest,
        tables: &CombatTables,
        cx: &ActionContext<'f>,
    ) -> Result<Option<Frame<'f>>, ActionError> {
        let begin_frame =
            Frame::borrow(cx.snapshot()).map(|frame| frame.with_wilderness(cx.wilderness()));
        if let (Target::Player { name }, Some(frame)) = (&request.target, begin_frame.as_ref()) {
            if let Some(refusal) = select::begin_refusal(name, frame, tables) {
                return Err(ActionError::PvpRefused(refusal));
            }
        }
        Ok(begin_frame)
    }
    fn new_machine(
        request: Arc<CombatRequest>,
        tables: Arc<CombatTables>,
        pvp_source: Option<select::PvpSource>,
        provisional: Style,
        cx: &ActionContext<'_>,
    ) -> Result<Self, ActionError> {
        let ticks = if request.budget_ticks == 0 {
            1500
        } else {
            request.budget_ticks
        };
        if request.kits.mage.is_some() {
            // A bad spell order fails here, not at a later switch.
            Self::validate_spell_order(&request, &tables)?;
        }
        // An inline placeholder (no allocation) until the opening style is known.
        let style_state = Self::new_style_state(&request, &tables, Style::Melee, None, -1)?;
        let deadline = cx
            .active_now()
            .saturating_add(Duration::from_millis(u64::from(ticks) * 600));
        Ok(Self::from_request(
            request,
            tables,
            pvp_source,
            provisional,
            style_state,
            deadline,
        ))
    }
    fn settle_opening_style(
        &mut self,
        cx: &ActionContext<'_>,
        begin_frame: Option<&Frame<'_>>,
    ) -> Result<(), ActionError> {
        if let Some(frame) = begin_frame {
            self.open_style(frame);
        }
        let local_update = cx
            .snapshot()
            .local_player()
            .and_then(|local| local.value.animation_update)
            .map(|update| update.serial);
        self.style_state =
            Self::new_style_state(&self.request, &self.tables, self.active, local_update, -1)?;
        Ok(())
    }
    fn from_request(
        request: Arc<CombatRequest>,
        tables: Arc<CombatTables>,
        pvp_source: Option<select::PvpSource>,
        provisional: Style,
        style_state: StyleState,
        deadline: Duration,
    ) -> Self {
        Self {
            request,
            tables,
            identity: 0,
            identity_kind: EngagementKind::None,
            deadline,
            pending_walk: None,
            retreat: None,
            threats: ThreatSet::default(),
            schedule: Schedule::default(),
            sweep: PrayerSweep::new(),
            counters: Counters::default(),
            style_state,
            sequence: 0,
            rhand_pick: [-1; 3],
            suspended_type: -1,
            chat_since: -1,
            pvp_source,
            pvp_hold_until: 0,
            oos_retries: 0,
            single_way_lines: 0,
            single_way_until: 0,
            hit_index: u16::MAX,
            hit_health: 0,
            duel_wait_lines: 0,
            flags2: 0,
            active: provisional,
            switch: SwitchState::Idle,
            switches: 0,
            switch_failed: 0,
            failed_styles: 0,
            opp_protect: 0,
            opp_protect_prev: 0,
            last_switch_mask: 0,
            reach_ticks: 0,
            engaged: None,
            suspended: None,
            end: None,
            antifire_sip: 0,
            lost_since: 0,
            last_tick: 0,
            emitted_tick: 0,
            plan: TickPlan::default(),
            plan_first_id: 0,
            pending: [PendingRow::default(); 5],
            staged_pending: 0,
            prayer_ready: [0; 15],
            prayer_ready_mask: 0,
            baseline_on: 0,
            raised_prayers: RaisedPrayers::default(),
            eat_ready: 0,
            food_total: 0,
            eat_hp: 0,
            eat_basis: eat::Basis::default(),
            prep_failures: 0,
            approach_recovery: ReturnStallRecovery::with_max_attempts(QUEST_WALK_MAX_ATTEMPTS),
            approach_walk_pending: false,
            phase: Phase::Prep,
            prep_missing_weapon_observed: false,
            flags: 0,
            stand_walk_failures: 0,
            escape_walk: 0,
        }
    }
    fn open_style(&mut self, frame: &Frame<'_>) {
        if let Some(open) =
            switch::opening_style(&self.request, |style| self.style_usable(style, frame))
        {
            self.active = open;
        }
    }
    fn seed_begin(&mut self, cx: &ActionContext<'_>, begin_frame: Option<&Frame<'_>>) {
        // Request facts can warrant a boost before the first complete actor
        // frame is available to resolve engagement worth.
        if self.request_worth() {
            self.flags |= BOOST_WORTH;
        }
        if let Some(lines) = cx.snapshot().chat_lines(-1) {
            self.chat_since = lines
                .value
                .iter()
                .map(|row| row.sequence)
                .max()
                .unwrap_or(-1);
        }
        if let Some(frame) = begin_frame {
            self.capture_prayer_baseline(&prayer_observation(frame));
            let picked = select::pick_target(
                &self.request,
                self.active,
                frame,
                &self.threats,
                &self.tables,
                cx.run().slot ^ cx.run().run,
            );
            if let Some(actor) = picked {
                self.engage(actor, frame);
            }
            self.pick_weapons(frame);
            if self.active == Style::Mage {
                self.resolve_magic_mode(frame);
            }
            self.resolve_worth(frame);
        }
    }
    fn is_duplicate(&self, evidence: EvidenceStamp) -> bool {
        self.flags & OBSERVED != 0
            && (self.sequence == evidence.sequence || self.last_tick == evidence.tick as u16)
    }
    fn observe_tick(&mut self, frame: &Frame<'_>, evidence: EvidenceStamp, tick: u16) {
        // begin may have no frame; choose the weapon on the first complete
        // observation so Prep knows the wear request before it can drink.
        if self.flags & OBSERVED == 0 && self.rhand_pick[self.active.index()] < 0 {
            self.pick_weapons(frame);
        }
        self.capture_prayer_baseline(&prayer_observation(frame));
        if self.flags2 & PVP_HOLD != 0 && reached(tick, self.pvp_hold_until) {
            self.flags2 &= !PVP_HOLD;
        }
        self.advance_prayer_ready(tick);
        let gap = self.flags & OBSERVED == 0 || elapsed(tick, self.last_tick) > 1;
        self.sequence = evidence.sequence;
        self.last_tick = tick;
        if gap {
            self.advance_eat_ready(tick);
            self.schedule.interaction = Interaction::Unknown;
            self.schedule.cycle.known = false;
        }
        self.flags |= OBSERVED;
        let events = self.threats.observe(frame, &self.tables, tick);
        self.counters.damage = self.counters.damage.saturating_add(events.damage);
        self.counters.protected = self
            .counters
            .protected
            .saturating_add(events.positive_protected);
        self.counters.ticks = self.counters.ticks.saturating_add(1);
    }
    fn handle_walk_receipt(
        &mut self,
        cx: &ActionContext<'_>,
        frame: &Frame<'_>,
        evidence: EvidenceStamp,
    ) -> Option<Poll<Result<CombatReport, ActionError>>> {
        if self.phase == Phase::Escape {
            return None;
        }
        let receipt = self.pending_walk.and_then(|id| cx.walk_receipt(id.get()))?;
        let approach_walk = self.approach_walk_pending();
        let stand_walk = approach_walk
            && self.engaged.is_none()
            && matches!(self.phase, Phase::Prep | Phase::Engage)
            && self.request.stand.is_some();
        let stand_arrived = self
            .request
            .stand
            .is_some_and(|stand| select::stand_reached(stand, frame.local));
        self.pending_walk = None;
        self.set_approach_walk_pending(false);
        if !approach_walk {
            if stand_arrived {
                self.stand_walk_failures = 0;
            }
            return None;
        }
        // Route end can precede the rendered tile update. Accept
        // the network tile, but never turn a refusal into arrival.
        let retryable = crate::native::WalkRetryState::retryable_receipt(receipt);
        let arrived = matches!(&receipt.end, WalkEnd::Arrived)
            || (matches!(&receipt.end, WalkEnd::RouteEnded) && retryable && stand_arrived);
        if arrived {
            self.reset_approach_recovery();
            if stand_walk || stand_arrived {
                self.stand_walk_failures = 0;
            }
            return None;
        }
        if stand_walk && retryable {
            self.stand_walk_failures = self.stand_walk_failures.saturating_add(1);
        }
        let stand_exhausted = stand_walk && self.stand_walk_failures >= MAX_STAND_WALK_FAILURES;
        if !stand_exhausted && self.observe_approach_failure(receipt, evidence.tick) {
            // The observation guard above prevents another
            // plan until a later game tick. Keep the count so
            // a kill-budget end cannot buy more stand walks.
            return Some(Poll::Pending);
        }
        Some(Poll::Ready(Err(walk_failure(receipt))))
    }
    fn observe_and_advance(
        &mut self,
        cx: &mut ActionContext<'_>,
        frame: &Frame<'_>,
        chat: &api::snapshot::Observed<api::snapshot::ChatLines<'_>>,
        evidence: EvidenceStamp,
        tick: u16,
        before: u8,
    ) -> Poll<Result<CombatReport, ActionError>> {
        self.observe_chat_and_end(cx, frame, chat, evidence, tick);
        if let Err(error) = self.observe_dialogue(cx, frame, chat, tick) {
            return Poll::Ready(Err(error));
        }
        if self.schedule.locked(tick) {
            self.observe_locked(cx, frame, tick);
            return Poll::Pending;
        }
        self.schedule.unlock_observed(tick);
        self.plan = TickPlan::default();
        self.dispatch_plan(cx, frame, tick, evidence, before)
    }
    fn observe_chat_and_end(
        &mut self,
        cx: &ActionContext<'_>,
        frame: &Frame<'_>,
        chat: &api::snapshot::Observed<api::snapshot::ChatLines<'_>>,
        evidence: EvidenceStamp,
        tick: u16,
    ) {
        self.observe_magic(frame, tick);
        self.settle(frame, tick);
        let died = chat
            .value
            .iter()
            .any(|row| row.text.contains("Oh dear, you are dead"));
        if let Some(sequence) = chat.value.iter().map(|row| row.sequence).max() {
            self.chat_since = sequence;
        }
        if self.phase != Phase::WindDown && (died || arbiter::stat(frame, 3).0 <= 0) {
            self.finish(CombatEnd::Died, tick);
        } else if !matches!(self.phase, Phase::Escape | Phase::WindDown) {
            self.observe_target_end(cx, frame, chat, evidence, tick);
        }
    }
    fn observe_target_end(
        &mut self,
        cx: &ActionContext<'_>,
        frame: &Frame<'_>,
        chat: &api::snapshot::Observed<api::snapshot::ChatLines<'_>>,
        evidence: EvidenceStamp,
        tick: u16,
    ) {
        // Lost-target and fight budgets must not cut short a retreat.
        self.observe_target(frame, tick, false);
        if self.active == Style::Mage {
            for line in chat.value.iter() {
                self.magic_refusal(&line.text);
            }
        }
        if self.phase != Phase::WindDown && cx.active_now() >= self.deadline {
            self.finish(CombatEnd::Budget, tick);
        }
        if self.phase != Phase::WindDown
            && self.request.until_ticks != 0
            && self.counters.ticks >= self.request.until_ticks
        {
            self.finish(CombatEnd::Budget, tick);
        }
        if self.phase != Phase::WindDown
            && matches!(self.request.target, Target::Attacker { .. })
            && select::pick_target(
                &self.request,
                self.active,
                frame,
                &self.threats,
                &self.tables,
                evidence.tick,
            )
            .is_none()
            && select::has_unattackable_allowed(&self.request, frame, &self.threats)
        {
            self.finish(CombatEnd::Aborted(AbortReason::Unattackable), tick);
        }
        self.abort_on_failures(frame, tick);
    }
    fn abort_on_failures(&mut self, frame: &Frame<'_>, tick: u16) {
        if self.phase != Phase::WindDown {
            let failure = if self.flags & FAILED_WEAPON != 0 {
                Some(AbortReason::PrepFailed(weapon_prep_item(self.active)))
            } else if self.flags & FAILED_SHIELD != 0 {
                Some(AbortReason::PrepFailed(PrepItem::Shield))
            } else if self.flags & FAILED_ATTACK != 0 {
                Some(AbortReason::Unresponsive)
            } else {
                None
            };
            if let Some(reason) = failure {
                self.finish(CombatEnd::Aborted(reason), tick);
            }
        }
        // The request-wide deadline is checked above; this narrower wait
        // consumes only fresh observations, even while style work is locked.
        if self.phase == Phase::Prep && self.active == Style::Ranged {
            if let Some(reason) = self.ranged_readiness_abort(frame, None) {
                self.finish(CombatEnd::Aborted(AbortReason::PrepReadiness(reason)), tick);
            }
        }
    }
    fn observe_dialogue(
        &mut self,
        cx: &mut ActionContext<'_>,
        frame: &Frame<'_>,
        chat: &api::snapshot::Observed<api::snapshot::ChatLines<'_>>,
        tick: u16,
    ) -> Result<(), ActionError> {
        if !matches!(self.phase, Phase::Escape | Phase::WindDown) {
            self.switch_observe(frame, tick);
        }
        if self.phase == Phase::Escape {
            self.observe_retreat(frame, tick, cx)?;
        } else if self.player_ident().is_some() {
            if self
                .engaged
                .is_some_and(|actor| actor_in_combat(actor, frame))
            {
                self.single_way_lines = 0;
            }
            for line in chat.value.iter() {
                self.pvp_line(frame, tick, &line.text);
            }
        } else if self
            .engaged
            .is_some_and(|actor| actor.kind == ActorKind::Npc)
        {
            // The run of refusals ends only on a confirmed attack: a hit that
            // landed on the engaged NPC. The player's target is not that proof;
            // a refused click leaves the target on the refused NPC.
            if self.npc_hit_landed(frame) {
                self.single_way_lines = 0;
                self.flags2 &= !SW_WINDOW;
            }
            self.single_way_window_close(tick);
            if chat
                .value
                .iter()
                .any(|line| SINGLE_WAY_NPC_LINES.contains(&line.text.as_str()))
            {
                self.npc_single_way_refusal(frame, tick);
            }
        } else {
            self.hit_index = u16::MAX;
        }
        Ok(())
    }
    fn observe_locked(&mut self, cx: &mut ActionContext<'_>, frame: &Frame<'_>, tick: u16) {
        // Onsets/settles/ends above commit even when this tick must be silent.
        let danger = self.threats.danger(
            frame,
            &self.tables,
            tick,
            crate::combat::policy::Defences {
                shield: self.shield(frame),
                antifire: self.antifire(tick),
            },
        );
        let poison_fire =
            crate::survival::math::poison_fire(cx.condition(), &self.threats, &self.tables, tick);
        let lines = select::lines(danger, arbiter::stat(frame, 3).1).with_poison(poison_fire);
        let food_available = self.emergency_food_available(frame, danger, cx.protected_items());
        let escape_stop = self.escape_stop(frame, tick, danger, cx);
        let gate = SafetyGate {
            food_or_cure_available: food_available || self.pending_poison_cure(),
            escape_stop,
        };
        self.safety_end(frame, tick, danger, lines.emergency, gate);
        self.counters.locked = self.counters.locked.saturating_add(1);
    }
    fn dispatch_plan(
        &mut self,
        cx: &mut ActionContext<'_>,
        frame: &Frame<'_>,
        tick: u16,
        evidence: EvidenceStamp,
        before: u8,
    ) -> Poll<Result<CombatReport, ActionError>> {
        match self.plan_tick(frame, tick, cx) {
            Ok(plan) => {
                self.plan = plan;
                if plan.len == 0 {
                    self.idle_tick(cx, frame, tick, evidence, before)
                } else {
                    match self.emit(frame, tick, cx) {
                        Ok(())
                        | Err(ActionError::BudgetExhausted)
                        | Err(ActionError::Unavailable(_)) => Poll::Pending,
                        Err(error) => Poll::Ready(Err(error)),
                    }
                }
            }
            Err(error) => crate::native::defer_budget(Err(error)),
        }
    }
    fn idle_tick(
        &mut self,
        cx: &mut ActionContext<'_>,
        frame: &Frame<'_>,
        tick: u16,
        evidence: EvidenceStamp,
        before: u8,
    ) -> Poll<Result<CombatReport, ActionError>> {
        if !self.wind_down_settled(frame) {
            return Poll::Pending;
        }
        if self.sweep.report().timed_out != 0 {
            return Poll::Ready(Err(ActionError::Failed(
                "prayer cleanup did not settle".into(),
            )));
        }
        if self.end == Some(CombatEnd::TargetGone)
            && self.flags & LOST != 0
            && self.engaged.is_some()
            && self.flags & LEASH_WALKED == 0
        {
            if let Some(destination) = self.leash_cancel_tile(frame) {
                std::task::ready!(crate::native::defer_budget(self.walk(
                    destination,
                    tick,
                    cx,
                    false,
                )))?;
                self.flags |= LEASH_WALKED;
                return Poll::Pending;
            }
        }
        // A completed handle drops this machine before
        // the quest step can inspect it. If this poll
        // changed the stand count, keep the machine alive
        // for one more poll so the step mirrors the exact
        // count before it seeds the next attempt.
        if self.stand_walk_failures != before {
            return Poll::Pending;
        }
        Poll::Ready(Ok(self.report(evidence)))
    }
    fn wind_down_settled(&self, frame: &Frame<'_>) -> bool {
        self.phase == Phase::WindDown
            && self.baseline_on & BASELINE_READY != 0
            && self.sweep.pending_mask() == 0
            && !self.pending_row(RowKind::Pickup)
            && (self.active != Style::Ranged || self.ranged().sweep_done)
            && !(self.flags & TERMINAL_FOOD != 0 && self.pending_row(RowKind::Eat))
            && self
                .sweep
                .candidates(self.tables.selected(), &prayer_observation(frame))
                .find(|click| self.raised_prayers.contains(click.varp))
                .is_none()
    }
}

pub(super) fn actor_in_combat(actor: ActorRef, frame: &Frame<'_>) -> bool {
    frame
        .in_combat
        .target
        .is_some_and(|target| actor.matches(target))
}

fn walk_failure(receipt: &WalkReceipt) -> ActionError {
    match &receipt.end {
        WalkEnd::NeedsEvidence(gates) => ActionError::NeedsEvidence(Arc::clone(gates)),
        WalkEnd::Cancelled => ActionError::Cancelled,
        WalkEnd::UserInput => ActionError::UserInput,
        WalkEnd::Relocated(relocation) => ActionError::Relocated(Arc::clone(relocation)),
        _ => ActionError::Blocked(receipt.failure_detail_or_fallback()),
    }
}
