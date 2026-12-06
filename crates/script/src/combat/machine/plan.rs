use super::*;

enum PlanFlow {
    Continue,
    Stop,
    Replan,
}

fn prep_flow(outcome: PrepPlanOutcome) -> Option<PlanFlow> {
    match outcome {
        PrepPlanOutcome::Continue => None,
        PrepPlanOutcome::ReturnPlan => Some(PlanFlow::Stop),
        PrepPlanOutcome::Replan => Some(PlanFlow::Replan),
    }
}

impl Combat {
    pub(super) fn plan(
        &mut self,
        frame: &Frame<'_>,
        tick: u16,
        cx: &mut ActionContext<'_>,
    ) -> Result<TickPlan, ActionError> {
        let mut plan = TickPlan::default();
        let mut threat = self.plan_threat(frame, tick, cx);
        match self.plan_head(&mut plan, frame, tick, cx, &threat)? {
            PlanFlow::Continue => {}
            PlanFlow::Stop => return Ok(plan),
            PlanFlow::Replan => return self.plan(frame, tick, cx),
        }
        let prayer = self.plan_protect_prayer(&mut plan, frame, tick, cx, &mut threat);
        match self.plan_mid(&mut plan, frame, tick, cx, &threat, &prayer)? {
            PlanFlow::Replan => return self.plan(frame, tick, cx),
            PlanFlow::Continue | PlanFlow::Stop => {}
        }
        Ok(plan)
    }
    fn plan_threat(&mut self, frame: &Frame<'_>, tick: u16, cx: &ActionContext<'_>) -> PlanThreat {
        let (hp, hp_max) = arbiter::stat(frame, 3);
        let danger = self.threats.danger(
            frame,
            &self.tables,
            tick,
            policy::Defences {
                shield: self.shield(frame),
                antifire: self.antifire(tick),
            },
        );
        let burst = self.threats.burst(
            frame,
            &self.tables,
            tick,
            policy::Defences {
                shield: self.shield(frame),
                antifire: self.antifire(tick),
            },
        );
        let poison_fire =
            crate::survival::math::poison_fire(cx.condition(), &self.threats, &self.tables, tick);
        if policy::bite_tier(hp, hp_max, danger, burst, poison_fire, 0)
            == policy::BiteTier::Critical
        {
            self.release_stale_bite(frame, tick);
        }
        PlanThreat {
            hp,
            hp_max,
            danger,
            burst,
            poison_fire,
            lines: select::lines(danger, hp_max).with_poison(poison_fire),
        }
    }
    fn plan_head(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &mut ActionContext<'_>,
        threat: &PlanThreat,
    ) -> Result<PlanFlow, ActionError> {
        let food_available =
            self.emergency_food_available(frame, threat.danger, cx.protected_items());
        let escape_stop = self.escape_stop(frame, tick, threat.danger, cx);
        let cure_scheduled = self.cure_row(plan, frame, tick, threat.danger, threat.lines.eat, cx);
        let cure_pending = cure_scheduled || self.pending_poison_cure();
        let gate = SafetyGate {
            food_or_cure_available: food_available || cure_pending,
            escape_stop,
        };
        self.safety_end(frame, tick, threat.danger, threat.lines.emergency, gate);
        if cure_scheduled {
            return Ok(PlanFlow::Stop);
        }
        if self.phase == Phase::WindDown {
            self.plan_wind_down(plan, frame, tick, cx, threat);
            return Ok(PlanFlow::Stop);
        }
        if self.phase == Phase::Escape {
            return Ok(if self.plan_escape(plan, frame, tick, cx, threat)? {
                PlanFlow::Replan
            } else {
                PlanFlow::Stop
            });
        }
        self.plan_emergency_eat(plan, frame, tick, cx, threat);
        if plan.closed(&self.tables) {
            return Ok(PlanFlow::Stop);
        }
        Ok(PlanFlow::Continue)
    }
    fn plan_emergency_eat(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &ActionContext<'_>,
        threat: &PlanThreat,
    ) {
        // Emergency uses the original danger, before free reducers project it.
        if (threat.danger != Some(0) || threat.poison_fire > 0)
            && threat.hp
                <= threat.lines.emergency.max(policy::critical_floor(
                    threat.danger,
                    threat.burst,
                    threat.hp_max,
                    threat.poison_fire,
                ))
        {
            self.eat(
                plan,
                frame,
                tick,
                (threat.danger, threat.burst),
                threat.poison_fire,
                cx.protected_items(),
            );
        }
    }
    fn plan_mid(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &mut ActionContext<'_>,
        threat: &PlanThreat,
        prayer: &PrayerPlanState,
    ) -> Result<PlanFlow, ActionError> {
        if !plan.closed(&self.tables)
            && (threat.danger != Some(0) || threat.poison_fire > 0)
            && threat.hp <= threat.lines.eat
        {
            self.eat(
                plan,
                frame,
                tick,
                (threat.danger, threat.burst),
                threat.poison_fire,
                cx.protected_items(),
            );
        }
        if plan.closed(&self.tables) {
            return Ok(PlanFlow::Stop);
        }
        // A sticky target beyond lost_radius is dropped after a grace; interrupt
        // the server's queued chase before the terminal report (design-combat.md
        // §1.1, §2.6; combat-s3a-ReviewCombatFable.md F5).
        if self.flags & LOST != 0 && self.engaged.is_some() && self.phase != Phase::WindDown {
            self.plan_leash(plan, frame, tick, cx)?;
            return Ok(PlanFlow::Stop);
        }
        if self.phase == Phase::Fight {
            self.switch_start(frame, tick);
        }
        if self.active == Style::Ranged {
            if !self.ranged_prepare(frame, tick) {
                return Ok(PlanFlow::Replan);
            }
            if self.pending_wear(3) || self.pending_wear(13) {
                return Ok(PlanFlow::Stop);
            }
        }
        self.plan_stance(plan, frame, tick, cx, threat, prayer)
    }
    fn plan_leash(
        &mut self,
        plan: &TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        if plan.len == 0 && self.flags & LEASH_WALKED == 0 {
            if let Some(destination) = self.leash_cancel_tile(frame) {
                self.walk(destination, tick, cx, false)?;
                self.flags |= LEASH_WALKED;
            }
        }
        Ok(())
    }
    fn plan_stance(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &mut ActionContext<'_>,
        threat: &PlanThreat,
        prayer: &PrayerPlanState,
    ) -> Result<PlanFlow, ActionError> {
        // The client can briefly show a moved weapon in neither inventory nor equipment
        // while it applies the separate inventory and equipment updates.
        if matches!(self.phase, Phase::Prep | Phase::Engage) {
            if let Some(flow) = prep_flow(self.check_prep_missing_weapon(frame, tick)) {
                return Ok(flow);
            }
        }
        if self.phase == Phase::Prep {
            if let Some(flow) = prep_flow(self.plan_prep(plan, frame, tick, cx, threat)?) {
                return Ok(flow);
            }
        }
        if self.phase == Phase::Engage {
            self.plan_engage(plan, frame, tick, cx)?;
            return Ok(PlanFlow::Stop);
        }
        self.plan_fight_potions_and_prayers(plan, frame, tick, cx, threat, prayer);
        if plan.closed(&self.tables) {
            return Ok(PlanFlow::Stop);
        }
        self.plan_fight_offensives_and_attack(plan, frame, tick, cx, prayer);
        Ok(PlanFlow::Continue)
    }

    pub(super) fn plan_wind_down(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &mut ActionContext<'_>,
        threat: &PlanThreat,
    ) {
        let obs = prayer_observation(frame);
        if self.baseline_on & BASELINE_READY == 0 {
            return;
        }
        for click in self
            .sweep
            .candidates(self.tables.selected(), &obs)
            .filter(|click| self.raised_prayers.contains(click.varp))
        {
            if !self.pending_id(RowKind::Prayer, click.button_com) {
                self.push(plan, PlanRow::new(RowKind::Prayer, click.button_com, 0));
            }
        }
        if plan.len == 0
            && self.flags & TERMINAL_FOOD == 0
            && threat.hp > 0
            && (threat.danger != Some(0) || threat.poison_fire > 0)
            && threat.hp <= threat.lines.eat
        {
            self.eat(
                plan,
                frame,
                tick,
                (threat.danger, threat.burst),
                threat.poison_fire,
                cx.protected_items(),
            );
        }
        if plan.len == 0 && !self.pending_row(RowKind::Prayer) {
            self.ranged_sweep(plan, frame, tick, cx);
        }
    }

    pub(super) fn observe_retreat(
        &mut self,
        frame: &Frame<'_>,
        tick: u16,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        let Fallback::Retreat { tile } = self.request.fallback else {
            unreachable!("escape requires retreat");
        };
        let mut arrived = distance(frame.here, tile) <= 1;
        if let Some((retreat, id)) = self.retreat.as_mut().zip(self.pending_walk) {
            let id = id.get();
            let mut receipt = cx
                .walk_receipt(id)
                .filter(|receipt| {
                    retreat
                        .recovery
                        .correlates(receipt, WalkRecoveryFrame::new(cx))
                })
                .cloned();
            if receipt.is_none() && !arrived {
                if cx.walk_unsent(id) {
                    // A hold can discard a queued request before the host sees
                    // it. Re-issue this attempt, not a fresh plan.
                    self.pending_walk = None;
                    retreat.recovery.suspend_follow();
                } else if cx.after_hold() != AfterHold::Settling
                    && cx.eligible_ticks().saturating_sub(retreat.escape_since)
                        >= RETREAT_ATTEMPT_TICKS
                {
                    receipt = Some(WalkReceipt {
                        goal: None,
                        request_id: id,
                        evidence: cx.evidence(),
                        end: WalkEnd::Failed,
                        blocked: None,
                        detail: Some(
                            format!("retreat walk timed out after {RETREAT_ATTEMPT_TICKS} ticks")
                                .into(),
                        ),
                        refusal: None,
                        assessment: None,
                        prereq_allow: None,
                    });
                }
            }
            if let Some(receipt) = receipt {
                self.pending_walk = None;
                cx.cancel_request(id);
                match retreat
                    .recovery
                    .observe(receipt, WalkRecoveryFrame::new(cx), false)
                {
                    Some(Err(failure)) => return self.end_retreat_failure(failure, arrived, tick),
                    Some(Ok(_)) => arrived = true,
                    None => {}
                }
            }
        }
        if arrived {
            if let Some(id) = self.pending_walk.take() {
                cx.cancel_request(id.get());
            }
            self.finish(CombatEnd::Aborted(AbortReason::Retreated), tick);
        }
        Ok(())
    }

    pub(super) fn end_retreat_failure(
        &mut self,
        failure: WalkRecoveryFailure,
        arrived: bool,
        tick: u16,
    ) -> Result<(), ActionError> {
        let end = if failure.is_death() {
            CombatEnd::Died
        } else {
            let host_detail = match &failure {
                WalkRecoveryFailure::Receipt(receipt) => receipt.detail.clone(),
                WalkRecoveryFailure::Interrupted(_) => None,
            };
            let error = failure.into_action_error();
            if error == ActionError::UserInput {
                return Err(error);
            }
            CombatEnd::Aborted(if arrived {
                AbortReason::Retreated
            } else {
                // The compact CombatReport carries the stable terminal code;
                // the slot log carries the last route's actual diagnostic.
                let detail: &dyn std::fmt::Display = match (&host_detail, &error) {
                    (Some(detail), _)
                    | (None, ActionError::Blocked(detail) | ActionError::Failed(detail)) => detail,
                    (None, _) => &error,
                };
                api::host_log!(
                    api::hostlog::Category::ScriptLifecycle,
                    api::hostlog::Level::Warn,
                    "combat retreat failed: {detail}"
                );
                AbortReason::RetreatFailed
            })
        };
        self.finish(end, tick);
        Ok(())
    }

    pub(super) fn plan_escape(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &mut ActionContext<'_>,
        threat: &PlanThreat,
    ) -> Result<bool, ActionError> {
        let Fallback::Retreat { tile } = self.request.fallback else {
            unreachable!("escape requires retreat");
        };
        if self.retreat.is_none() {
            if let Some(id) = self.pending_walk.take() {
                // This request belongs to the fight that the retreat replaces.
                cx.cancel_request(id.get());
            }
        }
        if cx.after_hold() == AfterHold::Settling {
            return Ok(false);
        }
        if self.request.allow.retaliate_toggle && retaliate_on(frame) {
            self.escape_retaliate(plan, tick);
            return Ok(false);
        }
        self.escape_eat(plan, frame, tick, cx, threat);
        if plan.len == 0 && self.pending_walk.is_none() {
            return self.escape_walk(tile, tick, cx);
        }
        Ok(false)
    }
    fn escape_retaliate(&self, plan: &mut TickPlan, tick: u16) {
        if !self.pending_row(RowKind::Retaliate) && self.schedule.ready(OpKind::Retaliate, tick) {
            self.push(plan, PlanRow::new(RowKind::Retaliate, 0, 0));
        }
    }
    fn escape_eat(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &ActionContext<'_>,
        threat: &PlanThreat,
    ) {
        if threat.hp > 0
            && (threat.danger != Some(0) || threat.poison_fire > 0)
            && threat.hp <= threat.lines.eat
        {
            self.eat(
                plan,
                frame,
                tick,
                (threat.danger, threat.burst),
                threat.poison_fire,
                cx.protected_items(),
            );
        }
    }
    fn escape_walk(
        &mut self,
        tile: api::WorldTile,
        tick: u16,
        cx: &mut ActionContext<'_>,
    ) -> Result<bool, ActionError> {
        let attempt = match self.retreat.as_mut() {
            Some(retreat) => match retreat.recovery.next(WalkRecoveryFrame::new(cx)) {
                Poll::Pending => return Ok(false),
                Poll::Ready(Err(failure)) => {
                    self.end_retreat_failure(failure, false, tick)?;
                    return Ok(true);
                }
                Poll::Ready(Ok(attempt)) => attempt,
            },
            None => WalkAttempt::Initial,
        };
        self.walk(tile, tick, cx, false)?;
        let retreat = self.retreat.get_or_insert_with(Default::default);
        retreat.escape_since = cx.eligible_ticks();
        retreat.recovery.submitted(
            attempt,
            WalkRecoveryFrame::new(cx),
            self.pending_walk.map(NonZeroU64::get),
        );
        Ok(false)
    }

    pub(super) fn plan_protect_prayer(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &ActionContext<'_>,
        threat: &mut PlanThreat,
    ) -> PrayerPlanState {
        let (points, base) = arbiter::stat(frame, 5);
        let allowed = self.baseline_on & BASELINE_READY != 0 && self.request.allow.prayer;
        let wanted = allowed
            .then(|| {
                policy::wanted_protect(
                    &self.threats,
                    frame,
                    &self.tables,
                    tick,
                    policy::Defences {
                        shield: self.shield(frame),
                        antifire: self.antifire(tick),
                    },
                )
            })
            .flatten();
        let observation = prayer_observation(frame);
        let mut mask = Self::active_prayer_mask(frame);
        if let Some(protect) =
            wanted.filter(|row| base >= row.level && observation.is_off(row.varp))
        {
            if points == 0 {
                self.drink_or_recover(
                    plan,
                    PotionKind::Prayer,
                    frame,
                    tick,
                    Recovery::new(
                        threat.lines.drink_gate,
                        threat.danger,
                        threat.burst,
                        threat.poison_fire,
                    ),
                    cx.protected_items(),
                );
            }
            if points > 0
                && self.prayer_ready(protect.varp, tick)
                && !self.pending_id(RowKind::Prayer, protect.button_com)
                && self.push(plan, PlanRow::new(RowKind::Prayer, protect.button_com, 1))
            {
                self.project_prayer(&mut mask, protect.varp, true);
                self.refresh_protect_threat(threat, frame, tick, protect.varp);
            }
        }
        PrayerPlanState {
            allowed,
            points,
            base,
            mask,
            observation,
            wanted_varp: wanted.map(|row| row.varp),
        }
    }
    fn refresh_protect_threat(
        &self,
        threat: &mut PlanThreat,
        frame: &Frame<'_>,
        tick: u16,
        varp: i32,
    ) {
        let style = self.protect_style(varp);
        threat.danger = self.threats.danger_with(
            &self.tables,
            tick,
            policy::Defences {
                shield: self.shield(frame),
                antifire: self.antifire(tick),
            },
            style,
        );
        threat.burst = self.threats.burst_with(
            &self.tables,
            tick,
            policy::Defences {
                shield: self.shield(frame),
                antifire: self.antifire(tick),
            },
            style,
        );
        threat.lines = select::lines(threat.danger, threat.hp_max).with_poison(threat.poison_fire);
    }
    fn protect_style(&self, varp: i32) -> Option<StyleObs> {
        for tier in 0..3 {
            if self
                .tables
                .prayer(PrayerRole::Protect, tier)
                .is_some_and(|row| row.varp == varp)
            {
                return Some(match tier {
                    0 => StyleObs::Magic,
                    1 => StyleObs::Ranged,
                    _ => StyleObs::Melee,
                });
            }
        }
        None
    }

    fn active_prayer_mask(frame: &Frame<'_>) -> u16 {
        frame
            .varps
            .iter()
            .filter(|row| {
                row.value == 1
                    && (api::prayer::PRAYER_VARP0..api::prayer::PRAYER_VARP0 + 15)
                        .contains(&row.index)
            })
            .fold(0u16, |mask, row| {
                mask | (1 << (row.index - api::prayer::PRAYER_VARP0))
            })
    }
    fn weapon_absent(frame: &Frame<'_>, id: i32) -> bool {
        arbiter::count(frame, id) == 0
            && !frame
                .equipment
                .iter()
                .any(|row| row.slot == 3 && row.def.id == id)
    }
    pub(super) fn check_prep_missing_weapon(
        &mut self,
        frame: &Frame<'_>,
        tick: u16,
    ) -> PrepPlanOutcome {
        let weapon = self.desired(3, frame);
        let missing =
            self.request.allow.equipment && weapon.is_some_and(|id| Self::weapon_absent(frame, id));
        if missing {
            if self.pending_wear(3) && !self.prep_missing_weapon_observed {
                self.prep_missing_weapon_observed = true;
                return PrepPlanOutcome::ReturnPlan;
            }
            self.finish(
                CombatEnd::Aborted(AbortReason::PrepFailed(weapon_prep_item(self.active))),
                tick,
            );
            return PrepPlanOutcome::Replan;
        }
        self.prep_missing_weapon_observed = false;
        PrepPlanOutcome::Continue
    }
}
