use super::*;

impl Combat {
    pub(super) fn ranged(&self) -> &RangedState {
        let StyleState::Ranged(state) = &self.style_state else {
            unreachable!("ranged mechanics require the ranged style");
        };
        state
    }

    pub(super) fn ranged_mut(&mut self) -> &mut RangedState {
        let StyleState::Ranged(state) = &mut self.style_state else {
            unreachable!("ranged mechanics require the ranged style");
        };
        state
    }

    pub(super) fn ammo_count(&self, frame: &Frame<'_>) -> i32 {
        frame
            .inventory
            .iter()
            .chain(frame.equipment)
            .filter(|row| row.def.id == self.ranged().ammo_pick)
            .fold(0i32, |count, row| count.saturating_add(row.count))
    }

    pub(super) fn ranged_prepare(&mut self, frame: &Frame<'_>, tick: u16) -> bool {
        // A converging switch owns the style's exhaustion (the target style is
        // the answer to it) and a settle holds it for its first `Idle` tick
        // (T1 runs there), so nothing below may abort the engagement meanwhile.
        let weapon = self
            .weapon_for(Style::Ranged, frame)
            .and_then(|id| ranged::weapon(&self.tables, id));
        let Some(weapon) = weapon else {
            return self.ranged_missing_weapon(frame, tick);
        };
        let thrown = ranged::thrown(weapon);
        let slot = if thrown { 3 } else { 13 };
        if self.pending_wear(slot) {
            return true;
        }
        let ammo = self.ranged_ammo(frame);
        let usable = ammo.is_some_and(|id| {
            ranged::accepts(&self.tables, weapon, id) && self.ammo_held(frame, id)
        });
        let shift = u32::from(slot) * 3;
        let failed = (self.prep_failures >> shift) & 3 >= 2;
        if !usable || failed {
            return self.ranged_unusable(frame, tick, thrown);
        }
        self.ranged_mut().ammo_pick = ammo.expect("usable ammo");
        true
    }
    fn ranged_ammo(&self, frame: &Frame<'_>) -> Option<i32> {
        match self.pending_ranged_need(Style::Ranged, frame) {
            Some(RangedNeed::Thrown { weapon }) => Some(weapon),
            Some(RangedNeed::Quiver { ammo, .. }) => Some(ammo),
            None => None,
        }
    }
    fn ammo_held(&self, frame: &Frame<'_>, id: i32) -> bool {
        frame
            .equipment
            .iter()
            .chain(
                frame
                    .inventory
                    .iter()
                    .filter(|_| self.request.allow.equipment),
            )
            .any(|row| row.def.id == id && row.count > 0)
    }
    fn ranged_missing_weapon(&mut self, frame: &Frame<'_>, tick: u16) -> bool {
        let prep = self.phase == Phase::Prep;
        if self.exhaustion_deferred(frame) {
            return true;
        }
        self.finish(
            CombatEnd::Aborted(if prep {
                AbortReason::PrepFailed(PrepItem::Weapon)
            } else {
                AbortReason::Unprotected(Unprotected::NoAmmo)
            }),
            tick,
        );
        false
    }
    fn ranged_unusable(&mut self, frame: &Frame<'_>, tick: u16, thrown: bool) -> bool {
        if self.exhaustion_deferred(frame) {
            return true;
        }
        let reason = if self.phase == Phase::Prep {
            AbortReason::PrepFailed(if thrown {
                PrepItem::Weapon
            } else {
                PrepItem::Ammo
            })
        } else {
            AbortReason::Unprotected(Unprotected::NoAmmo)
        };
        self.finish(CombatEnd::Aborted(reason), tick);
        false
    }

    pub(super) fn ranged_choice(
        &self,
        frame: &Frame<'_>,
    ) -> Option<&api::game_data::RangedModeFact> {
        let weapon = frame
            .equipment
            .iter()
            .find(|row| row.slot == 3 && row.count > 0)?;
        let tab = self.tables.weapon_style(weapon.def.id)?.tab?;
        if frame.combat_tab != self.tables.combat_tab_root(tab) {
            return None;
        }
        self.tables
            .selected()
            .ranged_modes()
            .iter()
            .find(|row| row.tab == tab as u8 && row.mode == self.request.ranged_style as u8)
    }

    pub(super) fn ranged_readiness_abort(
        &mut self,
        frame: &Frame<'_>,
        plan: Option<&TickPlan>,
    ) -> Option<PrepReadiness> {
        if self.active != Style::Ranged {
            return None;
        }
        let Some(root_matches) = self.readiness_root(frame, plan) else {
            self.ranged_mut().readiness_wait = RangedReadinessWait::Inactive;
            return None;
        };
        if root_matches && self.ranged_ready(frame) {
            self.ranged_mut().readiness_wait = RangedReadinessWait::Inactive;
            return None;
        }

        // `counters.ticks` advances once per fresh combat observation; the
        // poll's evidence guard prevents same-tick re-polls aging this wait.
        let since = match (root_matches, self.ranged().readiness_wait) {
            (false, RangedReadinessWait::CombatRoot { since })
            | (true, RangedReadinessWait::StyleEcho { since }) => since,
            _ => self.counters.ticks,
        };
        self.ranged_mut().readiness_wait = if root_matches {
            RangedReadinessWait::StyleEcho { since }
        } else {
            RangedReadinessWait::CombatRoot { since }
        };
        if self.counters.ticks.saturating_sub(since) < PREP_READINESS_TICKS - 1 {
            return None;
        }

        self.ranged_mut().readiness_wait = RangedReadinessWait::Inactive;
        Some(if root_matches {
            PrepReadiness::StyleEchoMissing
        } else if frame.combat_tab.is_none() {
            PrepReadiness::CombatRootMissing
        } else {
            PrepReadiness::CombatRootWrong
        })
    }
    fn readiness_root(&self, frame: &Frame<'_>, plan: Option<&TickPlan>) -> Option<bool> {
        if self.phase != Phase::Prep {
            return None;
        }
        let ammo_id = self.ranged().ammo_pick;
        let weapon = frame
            .equipment
            .iter()
            .find(|row| row.slot == 3 && row.count > 0)?;
        if ammo_id < 0
            || self
                .active_desired(3, frame)
                .is_some_and(|id| id != weapon.def.id)
            || !frame.equipment.iter().any(|row| {
                row.def.id == ammo_id && row.count > 0 && (row.slot == 3 || row.slot == 13)
            })
            || self.pending_row(RowKind::Wear)
            || plan.is_some_and(|plan| plan.contains(RowKind::Wear))
        {
            return None;
        }
        let expected_root = self
            .tables
            .weapon_style(weapon.def.id)
            .and_then(|style| style.tab)
            .and_then(|tab| self.tables.combat_tab_root(tab));
        Some(expected_root.is_some() && frame.combat_tab == expected_root)
    }
    pub(super) fn ranged_ready(&self, frame: &Frame<'_>) -> bool {
        if self.pending_row(RowKind::Wear)
            || self
                .active_desired(3, frame)
                .is_some_and(|id| !Self::equipped_weapon(frame, id))
            || !frame.equipment.iter().any(|row| {
                row.def.id == self.ranged().ammo_pick
                    && row.count > 0
                    && (row.slot == 3 || row.slot == 13)
            })
        {
            return false;
        }
        let Some(choice) = self.ranged_choice(frame) else {
            return false;
        };
        self.style_echo(frame, choice) && !self.pending_row(RowKind::Style)
    }
    fn equipped_weapon(frame: &Frame<'_>, id: i32) -> bool {
        frame
            .equipment
            .iter()
            .any(|row| row.slot == 3 && row.def.id == id && row.count > 0)
    }
    fn style_echo(&self, frame: &Frame<'_>, choice: &api::game_data::RangedModeFact) -> bool {
        let Some(varp) = self.style_varp() else {
            return false;
        };
        frame
            .varps
            .iter()
            .any(|row| row.index == varp && row.value == i32::from(choice.slot))
    }

    pub(super) fn ranged_style(&self, plan: &mut TickPlan, frame: &Frame<'_>, tick: u16) {
        if self.pending_row(RowKind::Wear)
            || self.pending_row(RowKind::Style)
            || plan.contains(RowKind::Style)
            || !self.schedule.ready(OpKind::Style, tick)
        {
            return;
        }
        let Some(choice) = self.ranged_choice(frame) else {
            return;
        };
        if plan.iter().any(|row| {
            row.kind == RowKind::Wear && row.aux == 3 && self.wear_tab_differs(row.id, choice)
        }) {
            return;
        }
        if !self.style_echo(frame, choice) {
            self.push(
                plan,
                PlanRow::new(RowKind::Style, choice.button, choice.slot),
            );
        }
    }
    fn wear_tab_differs(&self, id: i32, choice: &api::game_data::RangedModeFact) -> bool {
        self.tables
            .weapon_style(id)
            .and_then(|fact| fact.tab)
            .map(|tab| tab as u8)
            != Some(choice.tab)
    }
    fn no_npc_row(frame: &Frame<'_>, actor: ActorRef) -> bool {
        !frame.npcs.iter().any(|npc| {
            npc.index == usize::from(actor.index) && (npc.total_health <= 0 || npc.health > 0)
        })
    }

    pub(super) fn ranged_sweep(
        &mut self,
        plan: &mut TickPlan,
        frame: &Frame<'_>,
        tick: u16,
        cx: &ActionContext<'_>,
    ) {
        if self.active != Style::Ranged {
            return;
        }
        if self.end != Some(CombatEnd::Killed)
            || self.request.tactic != Tactic::Open
            || self.ranged().ammo_pick < 0
            || self.ranged().sweep_attempts >= 4
        {
            self.ranged_mut().sweep_done = true;
            return;
        }
        // Killed is latched from observed zero health, not disappearance. Ignore
        // its residual event row, but never ignore a respawn reusing the slot.
        let corpse = self
            .engaged
            .filter(|actor| actor.kind == ActorKind::Npc && Self::no_npc_row(frame, *actor));
        let danger = self.threats.danger_except(
            &self.tables,
            tick,
            policy::Defences {
                shield: self.shield(frame),
                antifire: self.antifire(tick),
            },
            select::active_protect(frame, &self.tables),
            corpse,
        );
        if danger != Some(0) {
            self.ranged_mut().sweep_done = true;
            return;
        }
        if self.pending_row(RowKind::Pickup) || !self.schedule.ready(OpKind::Pickup, tick) {
            return;
        }
        let snapshot = cx.snapshot();
        let (Some(ground), Some(reach)) = (snapshot.ground_items(), snapshot.reach()) else {
            return;
        };
        let next = ground
            .value
            .iter()
            .filter(|row| {
                row.def.id == self.ranged().ammo_pick
                    && row.count > 0
                    && distance(frame.here, row.tile) <= 2
                    && crate::reach_rules::flood::walkable_onto(reach.value, row.tile)
            })
            .min_by_key(|row| (distance(frame.here, row.tile), row.tile.x, row.tile.z));
        if let Some(item) = next {
            self.push(plan, PlanRow::new(RowKind::Pickup, pack_tile(item.tile), 0));
        } else {
            self.ranged_mut().sweep_done = true;
        }
    }
}
