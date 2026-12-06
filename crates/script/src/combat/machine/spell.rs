use super::*;

impl Combat {
    pub(super) fn resolve_magic_mode(&mut self, frame: &Frame<'_>) {
        if self.magic().mode.is_none() {
            let rhand = self
                .active_desired(3, frame)
                .or_else(|| Self::wielded_weapon(frame));
            self.magic_mut().mode = Some(magic::resolve(&self.request, &self.tables, rhand));
        }
    }
    fn wielded_weapon(frame: &Frame<'_>) -> Option<i32> {
        frame
            .equipment
            .iter()
            .find(|row| row.slot == 3)
            .map(|row| row.def.id)
    }
    pub(super) fn observe_magic(&mut self, frame: &Frame<'_>, tick: u16) {
        if self.active != Style::Mage {
            return;
        }
        let Some(index) = self.magic().selected else {
            return;
        };
        let spell = &self.tables.selected().spells()[usize::from(index)];
        let runes = magic::rune_count(spell, frame, &self.tables);
        let spent = runes
            .is_some_and(|(count, _)| self.magic().rune_seen && count < self.magic().rune_base);
        // Rune consumption is the cast acknowledgement even when the server
        // sends a failedspell_impact without a target damage mask.
        let accepted_cast = if self.magic().mode == Some(CastMode::Manual) {
            self.pending_id(RowKind::Cast, i32::from(index))
        } else {
            self.magic().armed && self.flags & ENGAGEMENT_ATTACK != 0
        };
        if spent && accepted_cast {
            self.magic_mut().last_launched = Some(index);
            self.counters.casts = self.counters.casts.saturating_add(1);
            self.flags2 |= PVP_SWING;
            if self.magic().mode == Some(CastMode::Autocast) {
                self.schedule.observe_swing(tick, magic::CAST_TICKS as u8);
            } else {
                self.schedule.interaction = Interaction::Installed;
            }
            if self.magic().mode == Some(CastMode::Manual) {
                // The order is the listed target's (Chronozon needs each blast
                // once). A blocker is fought with the first castable spell, so
                // its runes are not spent on blasts the listed target still needs.
                if !self.blocker_engaged() {
                    self.magic_mut().cursor = self.magic().cursor.wrapping_add(1);
                }
                self.clear_pending_cast();
            }
        }
        self.magic_mut().rune_base = runes.map_or(0, |(count, _)| count);
        self.magic_mut().rune_seen = runes.is_some();
    }
    pub(super) fn choose_spell(&mut self, frame: &Frame<'_>) -> bool {
        let mode = self.magic().mode.expect("magic mode resolved");
        let rejected = self.magic().rejected;
        let selected = if self.request.spells.is_some() {
            self.ordered_spell(frame, rejected)
        } else {
            magic::strongest(frame, &self.tables, self.engaged, mode, rejected)
        };
        if selected != self.magic().selected {
            self.deselect(false);
            self.magic_mut().selected = selected;
            if let Some(index) = selected {
                let spell = &self.tables.selected().spells()[usize::from(index)];
                let runes = magic::rune_count(spell, frame, &self.tables);
                self.magic_mut().rune_base = runes.map_or(0, |(count, _)| count);
                self.magic_mut().rune_seen = runes.is_some();
            }
        }
        selected.is_some()
    }
    fn ordered_spell(&mut self, frame: &Frame<'_>, rejected: u32) -> Option<u8> {
        let order_len = usize::from(self.magic().spell_order_len);
        let cursor = usize::from(self.magic().cursor);
        let mut selected = None;
        for offset in 0..order_len {
            let order_cursor = (cursor + offset) % order_len;
            let index = self.magic().spell_order[order_cursor];
            let spell = &self.tables.selected().spells()[usize::from(index)];
            if rejected & (1 << index) == 0
                && magic::castable(spell, frame, &self.tables, self.engaged)
            {
                self.magic_mut().cursor = order_cursor as u8;
                selected = Some(index);
                break;
            }
        }
        if selected.is_none() && self.request.fallback_spells {
            return magic::strongest(
                frame,
                &self.tables,
                self.engaged,
                CastMode::Manual,
                rejected,
            );
        }
        selected
    }
    /// Returns true while magic preparation owns this tick's style work.
    pub(super) fn magic_prepare(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &ActionContext<'_>,
    ) -> bool {
        if self.pending_row(RowKind::Wear)
            || plan.contains(RowKind::Wear)
            || self.pending_row(RowKind::Arm)
        {
            return true;
        }
        self.resolve_magic_mode(frame);
        if self.pending_row(RowKind::Cast) {
            return self.magic().mode == Some(CastMode::Manual);
        }
        if !self.choose_spell(frame) {
            return self.magic_no_spell(frame, tick);
        }
        if self.magic().mode == Some(CastMode::Manual) {
            return false;
        }
        self.autocast_prepare(plan, frame, tick, cx)
    }
    fn magic_no_spell(&mut self, frame: &Frame<'_>, tick: u16) -> bool {
        let ordered_mask = self.magic().ordered_mask;
        let rejected = self.magic().rejected;
        let mode = self.magic().mode.expect("magic mode resolved");
        let rune_exhausted =
            self.tables
                .selected()
                .spells()
                .iter()
                .enumerate()
                .any(|(index, spell)| {
                    let ordered = self.request.spells.is_none()
                        || self.request.fallback_spells
                        || ordered_mask & (1u32 << index) != 0;
                    ordered
                        && rejected & (1u32 << index) == 0
                        && (mode == CastMode::Manual || spell.autocast_selectable)
                        && magic::eligible(spell, frame, &self.tables, self.engaged)
                });
        if rune_exhausted && self.exhaustion_deferred(frame) {
            // A settle holds the exhaustion for its first `Idle` tick,
            // where T1 switches (design §4.4).
            return true;
        }
        let reason = if rune_exhausted {
            AbortReason::Unprotected(Unprotected::NoRunes)
        } else if mode == CastMode::Manual {
            AbortReason::Unresponsive
        } else {
            AbortReason::PrepFailed(PrepItem::Arm)
        };
        self.finish(CombatEnd::Aborted(reason), tick);
        true
    }
    fn autocast_prepare(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &ActionContext<'_>,
    ) -> bool {
        let tables = Arc::clone(&self.tables);
        let Some(controls) = tables.selected().autocast_controls() else {
            self.finish(
                CombatEnd::Aborted(AbortReason::PrepFailed(PrepItem::Arm)),
                tick,
            );
            return true;
        };
        let Some(side) = cx.snapshot().active_side_tab() else {
            return true;
        };
        let Some(root) = frame.combat_tab else {
            return true;
        };
        let Some(value) = frame
            .varps
            .iter()
            .find(|row| row.index == controls.magic_varp)
        else {
            return true;
        };
        let obs = ArmObservation {
            ingame: true,
            active_side_tab: side.value,
            combat_tab_root: root,
            magic_varp_value: value.value,
        };
        self.autocast_arm(plan, tick, cx, controls, obs)
    }
    fn autocast_arm(
        &mut self,
        plan: &mut TickPlan,
        tick: u16,
        cx: &ActionContext<'_>,
        controls: &api::game_data::AutocastControls,
        obs: ArmObservation,
    ) -> bool {
        if self.arm_observed_armed(cx, controls, obs) {
            return false;
        }
        // Borrow only the style field: arming also reads the shared tables.
        let StyleState::Magic(state) = &mut self.style_state else {
            unreachable!("magic preparation requires magic state")
        };
        state.armed = false;
        if plan.len != 0 {
            return true;
        }
        if state.arm.is_none() {
            let spell = &self.tables.selected().spells()
                [usize::from(state.selected.expect("selected spell"))];
            let component = self.tables.selected().spell_button_com(&spell.name);
            state.arm = Some(Arm::new(component));
            state.arm_wait = 0;
        }
        let timeout =
            state.arm_wait != 0 && elapsed(tick, state.arm_since) >= u16::from(state.arm_wait);
        let step = state
            .arm
            .as_mut()
            .expect("active arm")
            .poll(obs, controls, timeout);
        match step {
            ArmStep::Emit(request, ms) => {
                let row = Self::arm_row(request, ms.div_ceil(600) as u8);
                self.push(plan, row);
                true
            }
            ArmStep::Wait => true,
            ArmStep::Done(Ok(())) => {
                state.arm = None;
                state.armed = true;
                false
            }
            ArmStep::Done(Err(failure)) => {
                let item = if matches!(failure, super::super::arm::ArmFailure::StaffMissing) {
                    PrepItem::Staff
                } else {
                    PrepItem::Arm
                };
                self.finish(CombatEnd::Aborted(AbortReason::PrepFailed(item)), tick);
                true
            }
        }
    }
    /// True when the observed autocast controls already show this spell armed:
    /// the first observation may settle it, and a later one keeps it armed.
    fn arm_observed_armed(
        &mut self,
        cx: &ActionContext<'_>,
        controls: &api::game_data::AutocastControls,
        obs: ArmObservation,
    ) -> bool {
        let StyleState::Magic(state) = &mut self.style_state else {
            unreachable!("magic preparation requires magic state")
        };
        if !state.initial_arm_checked {
            state.initial_arm_checked = true;
            let spell = &self.tables.selected().spells()
                [usize::from(state.selected.expect("selected spell"))];
            if obs.magic_varp_value == controls.armed_value
                && magic::observed_autocast_spell_matches(
                    cx.snapshot(),
                    controls,
                    obs.active_side_tab,
                    obs.combat_tab_root,
                    spell,
                )
            {
                state.arm = None;
                state.arm_since = 0;
                state.arm_wait = 0;
                state.armed = true;
                return true;
            }
        }
        state.armed && obs.magic_varp_value == controls.armed_value
    }
    fn arm_row(request: InteractReq, wait: u8) -> PlanRow {
        match request {
            InteractReq::SideTab { .. } => {
                PlanRow::new(RowKind::Arm, 0, wait | arbiter::ARM_SIDE_TAB_FLAG)
            }
            InteractReq::IfButton { component_id } => {
                PlanRow::new(RowKind::Arm, component_id, wait)
            }
            _ => unreachable!("shared arm emits controls only"),
        }
    }
    /// A manual cast is an attack too: it waits out the PvP hold (a single-way
    /// or duel-start line) exactly as an attack row does.
    pub(super) fn manual_cast(&self, plan: &mut TickPlan, _frame: &Frame<'_>, tick: u16) {
        if !plan.closed(&self.tables)
            && self.engaged.is_some()
            && self.flags2 & PVP_HOLD == 0
            && !self.pending_row(RowKind::Cast)
            && self.schedule.ready(OpKind::Cast, tick)
            && (!self.schedule.cycle.known || reached(tick, self.schedule.cycle.deadline))
        {
            if let Some(index) = self.magic().selected {
                self.push(plan, PlanRow::new(RowKind::Cast, i32::from(index), 0));
            }
        }
    }
}
