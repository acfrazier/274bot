use super::*;

impl Combat {
    pub(super) fn plan_prep(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &mut ActionContext<'_>,
        threat: &PlanThreat,
    ) -> Result<PrepPlanOutcome, ActionError> {
        if self.shield_conflict(frame) {
            self.finish(
                CombatEnd::Aborted(AbortReason::PrepFailed(PrepItem::Shield)),
                tick,
            );
            return Ok(PrepPlanOutcome::Replan);
        }
        self.wear(plan, frame, tick);
        self.style(plan, frame, tick);
        if let Some(outcome) = self.prep_ranged_gate(plan, frame, tick) {
            return Ok(outcome);
        }
        if self.active == Style::Mage && self.magic_prepare(plan, frame, tick, cx) {
            return Ok(PrepPlanOutcome::ReturnPlan);
        }
        self.retaliate(plan, frame, tick);
        self.prep_potions(plan, frame, tick, cx, threat);
        if plan.closed(&self.tables)
            || self.pending_row(RowKind::Wear)
            || self.pending_row(RowKind::Drink)
        {
            return Ok(PrepPlanOutcome::ReturnPlan);
        }
        // Only completed or in-plan equipment permits engagement.
        if self.missing_equipment(plan, frame) && self.request.allow.equipment {
            return Ok(PrepPlanOutcome::ReturnPlan);
        }
        self.phase = Phase::Engage;
        Ok(PrepPlanOutcome::Continue)
    }
    fn shield_conflict(&self, frame: &Frame<'_>) -> bool {
        let weapon = self.desired(3, frame);
        self.flags & SHIELD_OVERRIDE != 0 && weapon.is_some_and(|id| self.is_two_handed(id))
    }
    fn is_two_handed(&self, id: i32) -> bool {
        self.tables
            .selected()
            .item_by_id(id)
            .is_some_and(|item| item.is_two_handed())
    }
    fn prep_ranged_gate(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
    ) -> Option<PrepPlanOutcome> {
        // Ranged Prep waits for the exact tab and observed style echo.
        if self.active != Style::Ranged {
            return None;
        }
        if let Some(reason) = self.ranged_readiness_abort(frame, Some(plan)) {
            self.finish(CombatEnd::Aborted(AbortReason::PrepReadiness(reason)), tick);
            return Some(PrepPlanOutcome::Replan);
        }
        (!self.ranged_ready(frame)).then_some(PrepPlanOutcome::ReturnPlan)
    }
    fn prep_potions(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &ActionContext<'_>,
        threat: &PlanThreat,
    ) {
        if self.flags & SHIELD_OVERRIDE != 0
            && (!self.antifire(tick) || elapsed(tick, self.antifire_sip) >= 590)
        {
            self.drink_or_recover(
                plan,
                PotionKind::Antifire,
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
        if self.flags & BOOST_WORTH != 0 {
            if let Some(kind) = self.boost(frame) {
                self.drink_or_recover(
                    plan,
                    kind,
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
        }
    }
    fn missing_equipment(&self, plan: &TickPlan, frame: &Frame<'_>) -> bool {
        (0..14).any(|slot| self.wear_missing(slot, plan, frame))
    }
    fn wear_missing(&self, slot: u8, plan: &TickPlan, frame: &Frame<'_>) -> bool {
        let Some(id) = self.desired(slot, frame) else {
            return false;
        };
        !self.equipped_in_slot(frame, slot, id)
            && !self.wear_skipped(slot)
            && arbiter::count(frame, id) > 0
            && !self.planned_wear(plan, slot, id)
    }
    fn equipped_in_slot(&self, frame: &Frame<'_>, slot: u8, id: i32) -> bool {
        frame
            .equipment
            .iter()
            .any(|row| row.slot == i32::from(slot) && row.def.id == id)
    }
    fn planned_wear(&self, plan: &TickPlan, slot: u8, id: i32) -> bool {
        plan.iter()
            .any(|row| row.kind == RowKind::Wear && row.aux == slot && row.id == id)
    }

    pub(super) fn plan_engage(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        self.style(plan, frame, tick);
        self.retaliate(plan, frame, tick);
        if self.active == Style::Mage {
            if self.magic_prepare(plan, frame, tick, cx) {
                return Ok(());
            }
            if self.magic().mode == Some(CastMode::Manual) {
                self.manual_cast(plan, frame, tick);
                return Ok(());
            }
        }
        if self.engaged.is_some()
            && self.flags2 & PVP_HOLD == 0
            && (plan.len != 0
                || (!self.pending_row(RowKind::Attack)
                    && self.schedule.ready(OpKind::Attack, tick)))
        {
            let attack = self.attack_row(plan, frame);
            self.push(plan, attack);
        } else if plan.len == 0 && self.engaged.is_none() && self.pending_walk.is_none() {
            if let Some(tile) = self
                .request
                .stand
                .filter(|tile| !select::stand_reached(*tile, frame.local))
            {
                self.walk(tile, tick, cx, true)?;
            }
        }
        Ok(())
    }

    pub(super) fn plan_fight_potions_and_prayers(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &mut ActionContext<'_>,
        threat: &PlanThreat,
        prayer: &PrayerPlanState,
    ) {
        if self.request.allow.prayer
            && (prayer.wanted_varp.is_some() || prayer.mask != 0)
            && policy::prayer_sip_due(prayer.points, prayer.base)
        {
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
        let cycle_room = !self.schedule.cycle.known
            || !reached(tick.wrapping_add(2), self.schedule.cycle.deadline);
        if cycle_room && self.flags & BOOST_WORTH != 0 && self.target_above_quarter(frame) {
            if let Some(kind) = self.boost(frame) {
                self.drink_or_recover(
                    plan,
                    kind,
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
        }
        if cycle_room
            && self.flags & SHIELD_OVERRIDE != 0
            && (!self.antifire(tick) || elapsed(tick, self.antifire_sip) >= 590)
        {
            self.drink_or_recover(
                plan,
                PotionKind::Antifire,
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
    }

    pub(super) fn plan_fight_offensives_and_attack(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &mut ActionContext<'_>,
        prayer: &PrayerPlanState,
    ) {
        let mut mask = prayer.mask;
        let offensives = self.offensive_prayers(frame, tick, prayer);
        self.push_offensive_prayers(plan, &offensives, &mut mask, prayer, tick);
        self.drop_unwanted_prayers(plan, &offensives, &mut mask, prayer);
        self.wear(plan, frame, tick);
        self.style(plan, frame, tick);
        self.retaliate(plan, frame, tick);
        if self.active == Style::Mage && self.switch.pending().is_none() {
            if self.magic_prepare(plan, frame, tick, cx) {
                return;
            }
            if self.magic().mode == Some(CastMode::Manual) {
                self.manual_cast(plan, frame, tick);
                return;
            }
        }
        self.push_attack(plan, frame, tick);
    }
    fn offensive_prayers(
        &self,
        frame: &Frame<'_>,
        tick: u16,
        prayer: &PrayerPlanState,
    ) -> [Option<&api::game_data::PrayerFact>; 2] {
        let offense = self.active == Style::Melee
            && self.flags & BOOST_WORTH != 0
            && prayer.allowed
            && (frame.local.player.actor.in_combat || self.threats.iter(tick).next().is_some())
            && prayer.points > 0
            && (prayer.points > policy::prayer_sip_floor(prayer.base)
                || arbiter::potion_id(frame, &self.tables, PotionKind::Prayer).is_some());
        if offense && self.active == Style::Melee {
            [
                self.offensive_prayer(PrayerRole::Strength, prayer.base, &prayer.observation),
                self.offensive_prayer(PrayerRole::Attack, prayer.base, &prayer.observation),
            ]
        } else {
            [None, None]
        }
    }
    fn push_offensive_prayers(
        &self,
        plan: &mut TickPlan,
        offensives: &[Option<&api::game_data::PrayerFact>; 2],
        mask: &mut u16,
        prayer: &PrayerPlanState,
        tick: u16,
    ) {
        for row in offensives.iter().flatten() {
            if *mask & prayer_bit(row.varp) == 0
                && prayer.observation.is_off(row.varp)
                && self.prayer_ready(row.varp, tick)
                && !self.pending_id(RowKind::Prayer, row.button_com)
                && self.push(plan, PlanRow::new(RowKind::Prayer, row.button_com, 1))
            {
                self.project_prayer(mask, row.varp, true);
            }
        }
    }
    fn drop_unwanted_prayers(
        &self,
        plan: &mut TickPlan,
        offensives: &[Option<&api::game_data::PrayerFact>; 2],
        mask: &mut u16,
        prayer: &PrayerPlanState,
    ) {
        for row in self.tables.selected().prayers() {
            if *mask & (1 << (row.varp - api::prayer::PRAYER_VARP0)) == 0
                || !self.raised_prayers.contains(row.varp)
                || self.pending_id(RowKind::Prayer, row.button_com)
            {
                continue;
            }
            let keep = prayer.allowed
                && (prayer.wanted_varp == Some(row.varp)
                    || offensives
                        .iter()
                        .flatten()
                        .any(|best| best.varp == row.varp));
            if !keep && self.push(plan, PlanRow::new(RowKind::Prayer, row.button_com, 0)) {
                self.project_prayer(mask, row.varp, false);
            }
        }
    }
    fn push_attack(&self, plan: &mut TickPlan, frame: &Frame<'_>, tick: u16) {
        let mismatch = self
            .engaged
            .is_some_and(|actor| Self::target_differs(actor, frame));
        if !plan.closed(&self.tables)
            && self.engaged.is_some()
            && self.flags2 & PVP_HOLD == 0
            && (plan.len != 0
                || (!self.pending_row(RowKind::Attack)
                    && (self.schedule.restore_ready(tick)
                        || mismatch
                        || self.schedule.stale_ready(tick, self.rate(frame)))))
        {
            let attack = self.attack_row(plan, frame);
            self.push(plan, attack);
        }
    }
    fn target_differs(actor: ActorRef, frame: &Frame<'_>) -> bool {
        frame
            .in_combat
            .target
            .is_some_and(|target| !actor.matches(target))
    }
}
