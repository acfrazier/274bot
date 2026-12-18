use super::*;

pub(super) struct SafetyGate {
    pub(super) food_or_cure_available: bool,
    pub(super) escape_stop: bool,
}

impl Combat {
    /// The stale-HP rule for a pending bite: its count drop shows the server
    /// ran it, and it settles only once Hitpoints rose (the heal), fell (a
    /// hit landed first) or the food's own delay passed
    /// ([`eat::heal`]). `None` means the bite is still waiting.
    pub(super) fn eat_verdict(
        &self,
        frame: &Frame<'_>,
        id: i32,
        pending: PendingRow,
    ) -> Option<eat::Outcome> {
        if arbiter::count(frame, id) >= i32::from(pending.baseline) {
            return None;
        }
        let Some(food) = self.tables.food(id) else {
            return Some(eat::Outcome::NoHeal);
        };
        match eat::heal(
            self.eat_hp,
            arbiter::stat(frame, 3).0,
            u16::from(pending.age),
            food,
        ) {
            eat::Heal::Pending => None,
            eat::Heal::Rose => Some(eat::Outcome::Healed),
            eat::Heal::Fell => Some(eat::Outcome::Fell),
            eat::Heal::Unseen => Some(eat::Outcome::NoHeal),
        }
    }
    /// One survival log line for a finished bite.
    pub(super) fn log_eat(&self, frame: &Frame<'_>, id: i32, outcome: eat::Outcome) {
        let Some(food) = self.tables.food(id) else {
            return;
        };
        let (hp, hp_max) = arbiter::stat(frame, 3);
        eat::Bite {
            eater: eat::Eater::Combat,
            outcome,
            food_id: food.item_id,
            heal: food.heal,
            hp_before: i32::from(self.eat_hp),
            hp_max,
            basis: self.eat_basis,
            hp_after: hp,
        }
        .log();
    }
    pub(super) fn shield(&self, frame: &Frame<'_>) -> bool {
        let Some(item) = self
            .tables
            .selected()
            .item_by_alias("antidragonbreathshield")
        else {
            return false;
        };
        frame
            .equipment
            .iter()
            .any(|row| row.slot == 5 && row.def.id == item.id)
    }
    pub(super) fn antifire(&self, tick: u16) -> bool {
        self.flags & ANTIFIRE != 0 && elapsed(tick, self.antifire_sip) < 600
    }
    /// The Fight-to-Flee line of a Guardian event fight (design V11D 5.3):
    /// true when the fight must hand over now. It needs the escape priced
    /// (`escape_walk != 0`). With no unreserved food it holds at or below
    /// the line; food that remains keeps the ordinary bite tiers. A request
    /// without an [`EscapeReserve`] never stops here.
    pub(super) fn escape_stop(
        &self,
        frame: &Frame<'_>,
        tick: u16,
        danger: Option<i32>,
        cx: &ActionContext<'_>,
    ) -> bool {
        let Some(reserve) = self.request.escape_reserve else {
            return false;
        };
        if self.escape_walk == 0 {
            return true;
        }
        let food_left = self.request.allow.food
            && arbiter::food_by_excluding(frame, &self.tables, None, cx.protected_items(), |_| {
                true
            })
            .is_some();
        if food_left {
            return false;
        }
        arbiter::stat(frame, 3).0 <= self.escape_cost(tick, danger, reserve, cx).flee_hp()
    }
    /// The inputs of the Fight-to-Flee line for this observation.
    pub(super) fn escape_cost(
        &self,
        tick: u16,
        danger: Option<i32>,
        reserve: EscapeReserve,
        cx: &ActionContext<'_>,
    ) -> super::super::EscapeCost {
        let schedule = self.projected_schedule();
        let poisoned = cx.condition().filter(|condition| {
            matches!(
                condition.poison,
                PoisonState::Onset { .. } | PoisonState::Poisoned { .. }
            )
        });
        let outlook = poisoned.map(|condition| {
            poison_math::remaining(
                condition.poison,
                crate::survival::math::exposure(&self.threats, &self.tables, tick),
                tick,
                cx.poison_unknown_pulse(),
            )
        });
        let cure_lock = i32::from(poisoned.is_some() && cx.cure_poison() != CurePoison::Never) * 3;
        let interval = self
            .threats
            .iter(tick)
            .map(|threat| threat.rate)
            .filter(|rate| *rate > 0)
            .fold(reserve.interval.max(1), u8::min);
        super::super::EscapeCost {
            hit: reserve.hit.max(danger.unwrap_or(0)),
            interval: i32::from(interval),
            walk: i32::from(self.escape_walk),
            lock: if schedule.locked(tick) {
                i32::from(schedule.input_lock.wrapping_sub(tick))
            } else {
                0
            } + cure_lock,
            poison_fire: outlook.map_or(0, |outlook| i32::from(outlook.per_fire_now)),
            poison_fires: outlook.map_or(0, |outlook| i32::from(outlook.fires)),
            poison_total: outlook.map_or(0, |outlook| i32::from(outlook.total)),
        }
    }
    pub(super) fn safety_end(
        &mut self,
        frame: &Frame<'_>,
        tick: u16,
        danger: Option<i32>,
        emergency: i32,
        gate: SafetyGate,
    ) {
        let SafetyGate {
            food_or_cure_available,
            escape_stop,
        } = gate;
        if self.phase == Phase::Escape || self.phase == Phase::WindDown {
            return;
        }
        let no_food = (danger != Some(0)
            && arbiter::stat(frame, 3).0 <= emergency
            && !food_or_cure_available)
            || escape_stop;
        let no_fire = self.flags & SHIELD_OVERRIDE != 0
            && !self.shield(frame)
            && !self.antifire(tick)
            && (!self.request.allow.equipment
                || self
                    .tables
                    .selected()
                    .item_by_alias("antidragonbreathshield")
                    .is_none_or(|item| arbiter::count(frame, item.id) == 0))
            && (!self.request.allow.potions
                || arbiter::potion_id(frame, &self.tables, PotionKind::Antifire).is_none());
        if no_food || no_fire {
            let reason = AbortReason::Unprotected(if no_fire {
                Unprotected::Dragonfire
            } else {
                Unprotected::NoFood
            });
            match self.request.fallback {
                Fallback::Retreat { .. } => {
                    self.phase = Phase::Escape;
                    self.schedule.terminal();
                }
                Fallback::Fight if !no_fire => {}
                _ => self.finish(CombatEnd::Aborted(reason), tick),
            }
        }
    }
    pub(super) fn push(&self, plan: &mut TickPlan, row: PlanRow) -> bool {
        let free = self
            .pending
            .iter()
            .filter(|pending| pending.row.kind == RowKind::Empty)
            .count();
        let reserve =
            if matches!(self.phase, Phase::Engage | Phase::Fight) && !row.terminal(&self.tables) {
                2
            } else {
                0
            };
        if usize::from(plan.len) + 1 + usize::from(reserve != 0) > free {
            return false;
        }
        plan.push(row, reserve, &self.tables)
    }
    pub(super) fn cure_row(
        &self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        danger: Option<i32>,
        eat_floor: i32,
        cx: &ActionContext<'_>,
    ) -> bool {
        let decision = cure::cure_choice(
            &CureInputs {
                cond: cx.condition(),
                danger,
                exposure: crate::survival::math::exposure(&self.threats, &self.tables, tick),
                policy: cx.cure_poison(),
                route_refused_for_poison: false,
                inventory: frame.inventory,
                tables: &self.tables,
                schedule: &self.schedule,
                clue_reserve: false,
                tick,
                q_unknown: cx.poison_unknown_pulse(),
                eat_floor,
            },
            cx.protected_items(),
        );
        let row = match decision {
            CureDecision::Drink { item, kind, .. } => {
                PlanRow::new(RowKind::Drink, item, kind as u8)
            }
            CureDecision::EatFruit { item, .. } => PlanRow::new(RowKind::CureFruit, item, 0),
            CureDecision::None | CureDecision::Needed { .. } => return false,
        };
        self.push(plan, row)
    }

    pub(super) fn emergency_food_available(
        &self,
        frame: &Frame<'_>,
        danger: Option<i32>,
        protected_items: &[super::super::FoodReserve],
    ) -> bool {
        if !self.request.allow.food {
            return false;
        }
        if arbiter::food_by_excluding(frame, &self.tables, None, protected_items, |food| {
            food.eat_delay_arg.is_some()
        })
        .is_some()
        {
            return true;
        }

        let (hp, max) = arbiter::stat(frame, 3);
        arbiter::food_by_excluding(frame, &self.tables, None, protected_items, |food| {
            let Some(delay) = food.message_delay else {
                return false;
            };
            let gate = match danger {
                Some(danger) => danger.saturating_mul(delay + 2).saturating_add(1),
                None => (max + 1) / 2,
            };
            food.eat_delay_arg.is_none() && hp.saturating_add(food.heal).min(max) > gate
        })
        .is_some()
    }
    /// The recovery bite: the ordinary food of the shared bite tier
    /// (`policy::food_for_tier`) that also lifts Hitpoints above the drink
    /// gate. Outside a tier there is no bite, and in the caution tier only a
    /// food that fits the missing Hitpoints is taken.
    pub(super) fn plain_food(
        &self,
        frame: &Frame<'_>,
        tick: u16,
        recovery: Recovery,
        protected_items: &[super::super::FoodReserve],
    ) -> Option<i32> {
        if !self.request.allow.food || self.pending_row(RowKind::Eat) {
            return None;
        }
        let (hp, max) = arbiter::stat(frame, 3);
        let tier = policy::bite_tier(
            hp,
            max,
            recovery.danger,
            recovery.burst,
            recovery.poison_fire,
            0,
        );
        policy::food_for_tier(
            tier,
            &policy::FoodPick {
                hp,
                hp_max: max,
                tables: &self.tables,
                gate: (recovery.gate < max).then_some(recovery.gate),
                protected_items,
            },
            frame.inventory.iter().map(|row| (row.def.id, row.count)),
            |food| food.eat_delay_arg.is_some() && self.schedule.food_ready(food, tick),
        )
    }
    /// The critical tier never waits for a heal. A pending bite that already
    /// ran (its count dropped) and is held only by the stale-Hitpoints rule
    /// ends as `no-heal-seen` once the next-food clock allows another bite, so
    /// the next bite can be planned.
    pub(super) fn release_stale_bite(&mut self, frame: &Frame<'_>, tick: u16) {
        if !self.schedule.ready(OpKind::Eat, tick) {
            return;
        }
        for slot in 0..self.pending.len() {
            let pending = self.pending[slot];
            if pending.row.kind != RowKind::Eat
                || arbiter::count(frame, pending.row.id) >= i32::from(pending.baseline)
            {
                continue;
            }
            self.pending[slot] = PendingRow::default();
            self.counters.food = self.counters.food.saturating_add(1);
            self.log_eat(frame, pending.row.id, eat::Outcome::NoHeal);
            if !self.pending_row(RowKind::Eat) {
                self.schedule.settle(OpKind::Eat);
            }
        }
    }
    pub(super) fn eat(
        &self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        (danger, burst): (Option<i32>, Option<i32>),
        poison_fire: i32,
        protected_items: &[super::super::FoodReserve],
    ) {
        if plan.contains(RowKind::Eat)
            || self.pending_row(RowKind::Eat)
            || !self.request.allow.food
            || self.schedule.unsettled[OpKind::Eat.index()] >= 3
        {
            return;
        }
        let (hp, max) = arbiter::stat(frame, 3);
        let Some(choice) = policy::eat_choice_excluding(
            frame,
            &self.tables,
            &self.schedule,
            policy::EatInputs {
                danger,
                burst,
                poison_fire,
                hp,
                hp_max: max,
                tick,
                eat_floor: 0,
                top_up: false,
            },
            protected_items,
        ) else {
            return;
        };
        plan.eat_basis = choice.basis;
        let ordinary = choice.ordinary;
        if let Some(id) = ordinary {
            if !self.push(plan, PlanRow::new(RowKind::Eat, id, 0)) {
                return;
            }
        }
        if ordinary.is_some() && !reached(tick, self.eat_ready) {
            return;
        }
        if let Some(id) = choice.combo {
            self.push(plan, PlanRow::new(RowKind::Eat, id, 0));
        }
    }
    pub(super) fn drink_or_recover(
        &self,
        plan: &mut TickPlan,
        kind: PotionKind,
        frame: &Frame<'_>,
        tick: u16,
        recovery: Recovery,
        protected_items: &[super::super::FoodReserve],
    ) {
        if plan.closed(&self.tables)
            || !self.request.allow.potions
            || (kind == PotionKind::Prayer && !self.request.allow.prayer)
            || !self.schedule.ready(OpKind::Drink, tick)
            || self.pending_row(RowKind::Drink)
            || self.prep_failures & (1 << (POTION_SKIP_SHIFT + kind as u32)) != 0
        {
            return;
        }
        let Some(id) = arbiter::potion_id(frame, &self.tables, kind) else {
            return;
        };
        let (hp, max) = arbiter::stat(frame, 3);
        let eat = plan.iter().find(|row| row.kind == RowKind::Eat);
        let projected = if reached(tick, self.eat_ready) {
            hp.saturating_add(
                eat.and_then(|row| self.tables.food(row.id))
                    .map_or(0, |food| food.heal),
            )
            .min(max)
        } else {
            hp
        };
        let urgent_potion = matches!(kind, PotionKind::Prayer | PotionKind::Antifire);
        if projected > recovery.gate || (urgent_potion && projected >= max) {
            self.push(plan, PlanRow::new(RowKind::Drink, id, kind as u8));
            return;
        }
        if !urgent_potion {
            return;
        }
        if eat.is_some() {
            if reached(tick, self.eat_ready) {
                self.push(plan, PlanRow::new(RowKind::Drink, id, kind as u8));
            }
            return;
        }
        if let Some(food) = self.plain_food(frame, tick, recovery, protected_items) {
            if self.push(plan, PlanRow::new(RowKind::Eat, food, 0)) && reached(tick, self.eat_ready)
            {
                self.push(plan, PlanRow::new(RowKind::Drink, id, kind as u8));
            }
        } else {
            self.push(plan, PlanRow::new(RowKind::Drink, id, kind as u8));
        }
    }
    pub(super) fn advance_prayer_ready(&mut self, tick: u16) {
        if self.flags & OBSERVED != 0 && elapsed(tick, self.last_tick) >= 128 {
            self.prayer_ready_mask = 0;
            return;
        }
        let mut pending = self.prayer_ready_mask;
        while pending != 0 {
            let bit = pending.trailing_zeros() as usize;
            let mask = 1 << bit;
            pending &= !mask;
            if (tick as u8).wrapping_sub(self.prayer_ready[bit]) as i8 >= 0 {
                self.prayer_ready_mask &= !mask;
            }
        }
    }
    pub(super) fn prayer_ready(&self, varp: i32, tick: u16) -> bool {
        let bit = (varp - api::prayer::PRAYER_VARP0) as usize;
        bit < 15
            && (self.prayer_ready_mask & (1 << bit) == 0
                || (tick as u8).wrapping_sub(self.prayer_ready[bit]) as i8 >= 0)
    }
    pub(super) fn project_prayer(&self, mask: &mut u16, varp: i32, on: bool) {
        if on {
            for role in [
                PrayerRole::Protect,
                PrayerRole::Strength,
                PrayerRole::Attack,
            ] {
                if (0..3)
                    .filter_map(|tier| self.tables.prayer(role, tier))
                    .any(|row| row.varp == varp)
                {
                    for row in (0..3).filter_map(|tier| self.tables.prayer(role, tier)) {
                        *mask &= !(1 << (row.varp - api::prayer::PRAYER_VARP0));
                    }
                }
            }
            *mask |= 1 << (varp - api::prayer::PRAYER_VARP0);
        } else {
            *mask &= !(1 << (varp - api::prayer::PRAYER_VARP0));
        }
    }
    pub(super) fn capture_prayer_baseline(&mut self, observation: &PrayerObservation) {
        if self.baseline_on & BASELINE_READY != 0 {
            return;
        }
        if (0..api::prayer::PRAYER_COUNT)
            .all(|index| observation.varp_observed(api::prayer::PRAYER_VARP0 + index as i32))
        {
            self.baseline_on = BASELINE_READY
                | (0..api::prayer::PRAYER_COUNT).fold(0, |mask, index| {
                    let varp = api::prayer::PRAYER_VARP0 + index as i32;
                    mask | if observation.is_on(varp) {
                        prayer_bit(varp)
                    } else {
                        0
                    }
                });
        }
    }
    pub(super) fn prayer_displaced(&self, varp: i32, on: bool) -> u16 {
        if !on {
            return 0;
        }
        let mut projected = BASELINE_READY - 1;
        self.project_prayer(&mut projected, varp, true);
        (BASELINE_READY - 1) & !projected
    }
    pub(crate) fn prayer_plan_first_id(&self) -> u64 {
        self.plan_first_id
    }
    /// Include accepted dispatches that a cancellation interrupted before poll.
    /// Planned, queued, missing and refused receipts confer no ownership.
    pub(crate) fn prayer_cleanup(&self, accepted_prefix: usize) -> RaisedPrayers {
        let mut raised = self.raised_prayers;
        if self.plan_first_id != 0 {
            for row in self.plan.iter().take(accepted_prefix) {
                if row.kind == RowKind::Prayer {
                    let varp = self.prayer_varp(row.id).expect("planned prayer component");
                    raised.accepted(
                        varp,
                        row.aux != 0,
                        self.prayer_displaced(varp, row.aux != 0),
                    );
                }
            }
        }
        raised
    }
    pub(super) fn offensive_prayer(
        &self,
        role: PrayerRole,
        base: i32,
        observation: &PrayerObservation,
    ) -> Option<&api::game_data::PrayerFact> {
        self.held_offensive_tier(role, observation)
            .or_else(|| self.affordable_offensive_tier(role, base))
    }
    fn held_offensive_tier(
        &self,
        role: PrayerRole,
        observation: &PrayerObservation,
    ) -> Option<&api::game_data::PrayerFact> {
        (0..3)
            .rev()
            .filter_map(|tier| self.tables.prayer(role, tier))
            .find(|row| {
                self.baseline_on & prayer_bit(row.varp) != 0
                    || (observation.is_on(row.varp) && !self.raised_prayers.contains(row.varp))
            })
    }
    fn affordable_offensive_tier(
        &self,
        role: PrayerRole,
        base: i32,
    ) -> Option<&api::game_data::PrayerFact> {
        (0..3)
            .rev()
            .filter_map(|tier| self.tables.prayer(role, tier))
            .find(|row| base >= row.level)
    }
}
