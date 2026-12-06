use super::native::actor_in_combat;
use super::*;

impl Combat {
    pub(super) fn receipts(&mut self, cx: &ActionContext<'_>) -> bool {
        if self.plan_first_id == 0 {
            return true;
        }
        let Some(accepted) = self.accepted_prefix(cx) else {
            return false;
        };
        let fight = self.flags & PLAN_FIGHT != 0;
        let rate = self.plan_rate();
        let mut stage = self.staged_pending;
        for index in 0..usize::from(self.plan.len) {
            let slot = stage.trailing_zeros() as usize;
            stage &= !(1 << slot);
            self.admit_receipt(index, slot, accepted, fight, rate);
        }
        self.plan_first_id = 0;
        self.staged_pending = 0;
        true
    }
    fn accepted_prefix(&self, cx: &ActionContext<'_>) -> Option<u64> {
        let mut accepted = 0;
        for index in 0..u64::from(self.plan.len) {
            let receipt = cx.interaction_receipt(self.plan_first_id + index)?;
            if receipt.accepted && accepted == index {
                accepted += 1;
            }
        }
        Some(accepted)
    }
    fn admit_receipt(&mut self, index: usize, slot: usize, accepted: u64, fight: bool, rate: u8) {
        let row = self.plan.rows[index];
        if row.kind == RowKind::Arm {
            self.pending[slot] = PendingRow::default();
            if index < accepted as usize {
                self.emitted_arm(row, fight);
            }
            return;
        }
        if index >= accepted as usize {
            self.pending[slot] = PendingRow::default();
            return;
        }
        if row.kind != RowKind::Attack {
            // A newly accepted clearing input cancels any previous
            // installed/pending interaction, but not this plan's terminal.
            self.clear_stale_attacks();
        }
        if fight
            && !matches!(row.kind, RowKind::Attack | RowKind::Cast)
            && self.flags & RESTORE_COUNTED == 0
        {
            self.counters.restorations = self.counters.restorations.saturating_add(1);
            self.flags |= RESTORE_COUNTED;
        }
        let effect = input_effect(&self.tables, self.active, row);
        self.schedule
            .admitted(op_kind(row.kind), self.emitted_tick, rate, fight, effect);
        self.record_admitted(row, fight);
    }
    fn emitted_arm(&mut self, row: PlanRow, fight: bool) {
        if let Some(arm) = &mut self.magic_mut().arm {
            arm.emitted();
            self.magic_mut().arm_since = self.emitted_tick;
            self.magic_mut().arm_wait = row.aux & arbiter::ARM_WAIT_MASK;
        }
        if row.aux & arbiter::ARM_SIDE_TAB_FLAG == 0 {
            self.schedule.clear(self.emitted_tick, 1, fight);
        }
    }
    fn clear_stale_attacks(&mut self) {
        for (slot, pending) in self.pending.iter_mut().enumerate() {
            if self.staged_pending & (1 << slot) == 0 && pending.row.kind == RowKind::Attack {
                *pending = PendingRow::default();
            }
        }
    }
    fn record_admitted(&mut self, row: PlanRow, fight: bool) {
        match row.kind {
            RowKind::Prayer => self.record_prayer_admitted(row),
            RowKind::Wear if !fight => self.prep_failures |= 4 << (u32::from(row.aux) * 3),
            RowKind::Retaliate if !fight => self.flags |= PREP_RETALIATE,
            RowKind::Drink => self.record_drink_admitted(row, fight),
            RowKind::Style => self.record_style_admitted(row),
            RowKind::Cast => {
                self.flags |= ENGAGEMENT_ATTACK;
                self.flags &= !RESTORE_COUNTED;
            }
            RowKind::Attack => self.record_attack_admitted(),
            _ => {}
        }
    }
    fn record_drink_admitted(&mut self, row: PlanRow, fight: bool) {
        if !fight && row.aux <= PotionKind::Antifire as u8 {
            self.prep_failures |= 1 << (POTION_PREP_SHIFT + u32::from(row.aux));
        }
        if potion_kind(row.aux) == PotionKind::Antifire {
            self.antifire_sip = self.emitted_tick;
        }
    }
    fn record_style_admitted(&mut self, row: PlanRow) {
        if let StyleState::Melee(state) = &mut self.style_state {
            if let Some(mode) = MeleeMode::from_code((row.aux >> 2) & 3) {
                state.mode_fallback = (Some(mode) != self.request.melee_mode).then_some(mode);
            }
        }
    }
    fn record_attack_admitted(&mut self) {
        self.flags |= ENGAGEMENT_ATTACK;
        self.flags &= !RESTORE_COUNTED;
        if self.schedule.clear_valid && self.schedule.last_clear == self.emitted_tick {
            self.schedule.restore_due = self.emitted_tick;
        }
    }
    fn record_prayer_admitted(&mut self, row: PlanRow) {
        let varp = self.prayer_varp(row.id).expect("planned prayer component");
        let displaced = self.prayer_displaced(varp, row.aux != 0);
        self.baseline_on &= !(displaced | prayer_bit(varp));
        self.raised_prayers.accepted(varp, row.aux != 0, displaced);
        if row.aux != 0 {
            let bit = (varp - api::prayer::PRAYER_VARP0) as usize;
            self.prayer_ready[bit] = self.emitted_tick.wrapping_add(3) as u8;
            self.prayer_ready_mask |= 1 << bit;
            if (0..3)
                .filter_map(|tier| self.tables.prayer(PrayerRole::Protect, tier))
                .any(|fact| fact.varp == varp)
            {
                self.counters.switches = self.counters.switches.saturating_add(1);
            }
        } else if self.phase == Phase::WindDown {
            if let Some((index, fact)) = self
                .tables
                .selected()
                .prayers()
                .iter()
                .enumerate()
                .find(|(_, fact)| fact.varp == varp)
            {
                self.sweep.accepted(super::super::prayer::SweepClick {
                    index,
                    varp,
                    button_com: fact.button_com,
                });
            }
        }
    }
    pub(super) fn settle(&mut self, frame: &Frame<'_>, tick: u16) {
        self.settle_food(frame, tick);
        let observation = self.settle_prayers(frame);
        self.settle_swing(frame, tick);
        for slot in 0..self.pending.len() {
            self.settle_pending(frame, tick, slot, &observation);
        }
    }
    fn settle_food(&mut self, frame: &Frame<'_>, tick: u16) {
        let total = frame
            .inventory
            .iter()
            .filter(|item| self.timed_food(item.def.id))
            .fold(0u16, |total, item| {
                total.saturating_add(item.count.clamp(0, i32::from(u16::MAX)) as u16)
            });
        if total < self.food_total {
            self.advance_eat_ready(tick);
        }
        self.food_total = total;
    }
    fn timed_food(&self, id: i32) -> bool {
        self.tables
            .food(id)
            .is_some_and(|food| food.eat_delay_arg.is_some())
    }
    fn settle_prayers(&mut self, frame: &Frame<'_>) -> api::prayer::PrayerObservation {
        let timed_out = self
            .pending
            .iter()
            .filter(|pending| {
                pending.row.kind == RowKind::Prayer && pending.row.aux == 0 && pending.age >= 3
            })
            .filter_map(|pending| self.prayer_varp(pending.row.id))
            .fold(0u32, |mask, varp| {
                mask | (1 << (varp - api::prayer::PRAYER_VARP0))
            });
        let observation = prayer_observation(frame);
        self.sweep.observe(&observation, timed_out);
        for row in self.tables.selected().prayers() {
            if observation.is_off(row.varp) && !self.pending_id(RowKind::Prayer, row.button_com) {
                self.raised_prayers.accepted(row.varp, false, 0);
            }
        }
        observation
    }
    fn settle_swing(&mut self, frame: &Frame<'_>, tick: u16) {
        let onset = match &mut self.style_state {
            StyleState::Ranged(state) => super::super::style::ranged::onset(
                frame.local,
                self.engaged,
                &self.tables,
                &mut state.anim_update,
            ),
            StyleState::Melee(state) => super::super::style::melee::onset(
                &frame.local.player.actor,
                self.engaged,
                &self.tables,
                &mut state.anim_id,
                &mut state.anim_frame,
            ),
            StyleState::Magic(_) => false,
        };
        if onset
            && (!self.schedule.clear_valid
                || (reached(tick, self.schedule.last_clear) && tick != self.schedule.last_clear))
        {
            self.counters.swings = self.counters.swings.saturating_add(1);
            self.flags2 |= PVP_SWING;
            self.schedule.observe_swing(tick, self.rate(frame));
        }
    }
    fn settle_pending(
        &mut self,
        frame: &Frame<'_>,
        tick: u16,
        slot: usize,
        observation: &api::prayer::PrayerObservation,
    ) {
        let pending = self.pending[slot];
        let row = pending.row;
        if row.kind == RowKind::Empty {
            return;
        }
        let kind = op_kind(row.kind);
        let (settled, eat_outcome) = self.row_settled(frame, tick, pending);
        if settled {
            self.pending[slot] = PendingRow::default();
            self.count_settled(frame, row, eat_outcome);
            if !self.pending_row(row.kind) {
                self.schedule.settle(kind);
            }
            return;
        }
        self.pending[slot].age = pending.age.saturating_add(1);
        if !Self::pending_expired(self.pending[slot], row.kind) {
            return;
        }
        self.expire_pending(frame, slot, row, observation);
    }
    fn row_settled(
        &self,
        frame: &Frame<'_>,
        tick: u16,
        pending: PendingRow,
    ) -> (bool, Option<eat::Outcome>) {
        let row = pending.row;
        match row.kind {
            RowKind::Eat => {
                let outcome = self.eat_verdict(frame, row.id, pending);
                (outcome.is_some(), outcome)
            }
            RowKind::CureFruit => (
                arbiter::count(frame, row.id) < i32::from(pending.baseline),
                None,
            ),
            RowKind::Drink => (
                arbiter::doses(frame, &self.tables, potion_kind(row.aux)) < pending.baseline,
                None,
            ),
            RowKind::Prayer => (
                self.prayer_varp(row.id)
                    .is_some_and(|varp| Self::varp_echo(frame, varp, i32::from(row.aux != 0))),
                None,
            ),
            RowKind::Wear => (
                frame
                    .equipment
                    .iter()
                    .any(|item| item.slot == i32::from(row.aux) && item.def.id == row.id),
                None,
            ),
            RowKind::Style => (
                self.style_varp()
                    .is_some_and(|varp| Self::varp_echo(frame, varp, i32::from(row.aux & 3))),
                None,
            ),
            RowKind::Retaliate => (
                frame.varps.iter().any(|value| {
                    value.index == super::super::OPTION_NODEF
                        && value.value == i32::from(row.aux == 0)
                }),
                None,
            ),
            RowKind::Attack => (self.attack_settled(frame, tick, row), None),
            RowKind::Pickup => (self.ammo_count(frame) > self.ranged().pickup_baseline, None),
            RowKind::Cast | RowKind::Arm | RowKind::Empty => (false, None),
        }
    }
    fn attack_settled(&self, frame: &Frame<'_>, tick: u16, row: PlanRow) -> bool {
        self.engaged
            .is_some_and(|actor| actor_token(actor) == row.id)
            && (self.schedule.interaction == Interaction::Installed
                || self
                    .engaged
                    .is_some_and(|actor| actor_in_combat(actor, frame)))
            && (!self.schedule.clear_valid
                || (reached(tick, self.schedule.last_clear) && tick != self.schedule.last_clear))
    }
    fn count_settled(
        &mut self,
        frame: &Frame<'_>,
        row: PlanRow,
        eat_outcome: Option<eat::Outcome>,
    ) {
        match row.kind {
            RowKind::Eat => {
                self.counters.food = self.counters.food.saturating_add(1);
                if let Some(outcome) = eat_outcome {
                    self.log_eat(frame, row.id, outcome);
                }
            }
            RowKind::Drink => self.count_drink(row),
            RowKind::Pickup => self.counters.ammo = self.counters.ammo.saturating_add(1),
            RowKind::Attack => self.schedule.interaction = Interaction::Installed,
            RowKind::Wear => self.prep_failures &= !(7 << (u32::from(row.aux) * 3)),
            RowKind::Retaliate => self.flags &= !PREP_RETALIATE,
            RowKind::Cast => self.schedule.interaction = Interaction::Installed,
            _ => {}
        }
    }
    fn count_drink(&mut self, row: PlanRow) {
        match potion_kind(row.aux) {
            PotionKind::Prayer => {
                self.counters.prayer = self.counters.prayer.saturating_add(1);
            }
            PotionKind::Antifire => {
                self.counters.antifire = self.counters.antifire.saturating_add(1);
                self.flags |= ANTIFIRE;
            }
            PotionKind::Antipoison | PotionKind::SuperAntipoison => {}
            _ => self.counters.boost = self.counters.boost.saturating_add(1),
        }
    }
    fn expire_pending(
        &mut self,
        frame: &Frame<'_>,
        slot: usize,
        row: PlanRow,
        observation: &api::prayer::PrayerObservation,
    ) {
        let kind = op_kind(row.kind);
        self.pending[slot] = PendingRow::default();
        if row.kind == RowKind::Eat {
            self.log_eat(frame, row.id, eat::Outcome::NotRun);
        }
        if row.kind == RowKind::Prayer && row.aux != 0 {
            if let Some(varp) = self.prayer_varp(row.id) {
                if observation.is_off(varp) {
                    self.raised_prayers.accepted(varp, false, 0);
                }
            }
        }
        if !self.pending_row(row.kind) {
            self.schedule.timeout(kind);
        }
        self.count_unsettled(row, kind);
    }
    fn count_unsettled(&mut self, row: PlanRow, kind: OpKind) {
        let failures = self.schedule.unsettled[kind.index()];
        match row.kind {
            RowKind::Cast if failures >= 2 => self.deselect(true),
            RowKind::Cast => {}
            RowKind::Wear => self.refuse_wear(row),
            RowKind::Drink
                if failures >= 2
                    && (1..=5).contains(&row.aux)
                    && self.prep_failures & (1 << (POTION_PREP_SHIFT + u32::from(row.aux)))
                        != 0 =>
            {
                self.prep_failures |= 1 << (POTION_SKIP_SHIFT + u32::from(row.aux));
            }
            RowKind::Retaliate if failures >= 2 && self.flags & PREP_RETALIATE != 0 => {
                self.flags |= SKIP_RETALIATE
            }
            RowKind::Pickup => {}
            _ if failures >= 3 => self.flags |= FAILED_ATTACK,
            _ => {}
        }
    }
    fn refuse_wear(&mut self, row: PlanRow) {
        let shift = u32::from(row.aux) * 3;
        let count = (((self.prep_failures >> shift) & 3) + 1).min(3);
        self.prep_failures = (self.prep_failures & !(3 << shift)) | (count << shift);
        if self.switch.pending().is_some() {
            // A refused wear of a pending kit is the switch's to
            // judge (`Failed`), never the engagement's.
        } else if count >= 2 && row.aux == 3 {
            self.flags |= FAILED_WEAPON;
        } else if count >= 2 && row.aux == 5 && self.flags & SHIELD_OVERRIDE != 0 {
            self.flags |= FAILED_SHIELD;
        } else if count >= 3 && !self.wear_skipped(row.aux) {
            self.flags |= FAILED_ATTACK;
        }
    }
    fn pending_expired(pending: PendingRow, kind: RowKind) -> bool {
        let window = match kind {
            RowKind::Eat => EAT_OBSERVATION_WINDOW_TICKS,
            RowKind::Drink
            | RowKind::CureFruit
            | RowKind::Wear
            | RowKind::Retaliate
            | RowKind::Style
            | RowKind::Pickup => 4,
            RowKind::Prayer | RowKind::Attack => 8,
            RowKind::Cast => 10,
            RowKind::Arm => unreachable!("arm receipts settle independently"),
            RowKind::Empty => unreachable!("pending row"),
        };
        pending.age >= window
    }
    fn varp_echo(frame: &Frame<'_>, varp: i32, value: i32) -> bool {
        frame
            .varps
            .iter()
            .any(|row| row.index == varp && row.value == value)
    }
}
