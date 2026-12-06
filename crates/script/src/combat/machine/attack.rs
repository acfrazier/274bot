use super::*;

impl Combat {
    pub(super) fn style(&mut self, plan: &mut TickPlan, frame: &Frame<'_>, tick: u16) {
        // A converging switch emits no style row (PVP-DESIGN-1026 §4.4).
        if self.switch.pending().is_some() {
            return;
        }
        if self.active == Style::Ranged {
            self.ranged_style(plan, frame, tick);
            return;
        }
        self.melee_style(plan, frame, tick);
    }
    fn melee_style(&mut self, plan: &mut TickPlan, frame: &Frame<'_>, tick: u16) -> Option<()> {
        let wanted = self.request.melee_mode?;
        if plan.contains(RowKind::Style)
            || self.pending_row(RowKind::Style)
            || !self.schedule.ready(OpKind::Style, tick)
        {
            return None;
        }
        let worn = self.melee_worn_tab(frame)?;
        if self.style_blocked_by_wear(plan, worn) {
            return None;
        }
        let observed = self.observed_melee_mode(frame);
        let choice = self.tables.melee_mode(worn, wanted, observed)?;
        if observed != Some(choice.slot) {
            self.push(
                plan,
                PlanRow::new(
                    RowKind::Style,
                    choice.button,
                    choice.slot | ((choice.actual as u8) << 2),
                ),
            );
        } else if let StyleState::Melee(state) = &mut self.style_state {
            state.mode_fallback = (choice.actual != wanted).then_some(choice.actual);
        }
        Some(())
    }
    fn melee_worn_tab(&self, frame: &Frame<'_>) -> Option<CombatTab> {
        let worn = match frame.equipment.iter().find(|row| row.slot == 3) {
            Some(row) => self.tables.weapon_style(row.def.id)?.tab?,
            None => CombatTab::Unarmed,
        };
        let root = self.tables.combat_tab_root(worn)?;
        (frame.combat_tab == Some(root)).then_some(worn)
    }
    fn style_blocked_by_wear(&self, plan: &TickPlan, worn: CombatTab) -> bool {
        if plan.iter().any(|row| {
            row.kind == RowKind::Wear && row.aux == 3 && self.weapon_tab_differs(row.id, worn)
        }) {
            return true;
        }
        // A preceding wear may still be waiting for its new exact tab.
        self.pending
            .iter()
            .any(|pending| pending.row.kind == RowKind::Wear && pending.row.aux == 3)
    }
    fn weapon_tab_differs(&self, id: i32, worn: CombatTab) -> bool {
        self.tables
            .weapon_style(id)
            .is_none_or(|style| style.tab != Some(worn))
    }
    fn observed_melee_mode(&self, frame: &Frame<'_>) -> Option<u8> {
        let varp = self.tables.melee_mode_varp()?;
        frame
            .varps
            .iter()
            .find(|row| row.index == varp)
            .and_then(|row| u8::try_from(row.value).ok())
    }
    pub(super) fn retaliate(&self, plan: &mut TickPlan, frame: &Frame<'_>, tick: u16) {
        let wanted = self.request.retaliate
            && !(self.active == Style::Mage
                && (self.request.spells.is_some() || self.magic().mode == Some(CastMode::Manual)));
        if !plan.contains(RowKind::Retaliate)
            && self.request.allow.retaliate_toggle
            && retaliate_on(frame) != wanted
            && self.flags & SKIP_RETALIATE == 0
            && self.schedule.ready(OpKind::Retaliate, tick)
            && !self.pending_row(RowKind::Retaliate)
        {
            self.push(plan, PlanRow::new(RowKind::Retaliate, 0, u8::from(wanted)));
        }
    }
    pub(super) fn target_above_quarter(&self, frame: &Frame<'_>) -> bool {
        self.engaged
            .is_none_or(|actor| self.actor_above_quarter(actor, frame))
    }
    fn actor_above_quarter(&self, actor: ActorRef, frame: &Frame<'_>) -> bool {
        match actor.kind {
            ActorKind::Npc => frame
                .npcs
                .iter()
                .find(|row| row.index == usize::from(actor.index))
                .is_some_and(|row| {
                    row.total_health <= 0 || row.health.saturating_mul(4) > row.total_health
                }),
            ActorKind::Player => frame
                .players
                .iter()
                .find(|row| row.index == usize::from(actor.index))
                .is_some_and(|row| {
                    row.actor.total_health <= 0
                        || row.actor.health.saturating_mul(4) > row.actor.total_health
                }),
        }
    }
    fn npc_type_key(id: Option<usize>) -> i32 {
        id.map_or(-1, |id| id as i32)
    }
    pub(super) fn leash_cancel_tile(&self, frame: &Frame<'_>) -> Option<api::WorldTile> {
        let stand = self.request.stand?;
        // The fight spot is read from the network tile, as every other
        // arrival check is: a rendered tile that lags behind it would send a
        // walk to a spot the player already reached, and that walk gives no
        // driver movement to cancel the chase.
        if !select::stand_reached(stand, frame.local) {
            return Some(stand);
        }
        let actor = self.engaged?;
        let target = match actor.kind {
            ActorKind::Npc => frame
                .npcs
                .iter()
                .find(|row| {
                    row.index == usize::from(actor.index)
                        && Self::npc_type_key(row.r#type) == self.engaged_type()
                })
                .map(|row| row.network),
            ActorKind::Player => frame
                .players
                .iter()
                .find(|row| {
                    row.index == usize::from(actor.index)
                        && self.player_ident().is_some()
                        && row.actor.name.as_deref().map(select::ident::fnv1a)
                            == self.player_ident()
                })
                .map(|row| row.network),
        }?;
        // A walk back to an already-reached stand produces no driver movement;
        // move just beyond its radius to cancel the live server chase instead.
        let away_x = (frame.here.x - target.x).signum();
        let away_z = (frame.here.z - target.z).signum();
        [
            (away_x * 2, away_z * 2),
            (away_x * 2, 0),
            (0, away_z * 2),
            (2, 0),
            (-2, 0),
            (0, 2),
            (0, -2),
        ]
        .into_iter()
        .find_map(|(dx, dz)| {
            if dx == 0 && dz == 0 {
                return None;
            }
            let x = frame.here.x + dx;
            let z = frame.here.z + dz;
            ((0..=16383).contains(&x) && (0..=16383).contains(&z)).then_some(api::WorldTile {
                x,
                z,
                level: frame.here.level,
            })
        })
        .or(Some(stand))
    }
    pub(super) fn approach_walk_pending(&self) -> bool {
        self.approach_walk_pending
    }

    pub(super) fn set_approach_walk_pending(&mut self, pending: bool) {
        self.approach_walk_pending = pending;
    }

    pub(super) fn observe_approach_failure(
        &mut self,
        receipt: &crate::native::WalkReceipt,
        tick: u64,
    ) -> bool {
        let retry = self.approach_recovery.observe_receipt(receipt);
        if retry {
            let attempt = self.approach_recovery.retry_attempt_number();
            let detail = receipt.failure_detail();
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "quester-approach-retry tick={tick} attempt={attempt}/{} end={:?} detail={detail:?}",
                QUEST_WALK_MAX_ATTEMPTS,
                receipt.end,
            );
        }
        retry
    }

    pub(super) fn approach_action_submitted(&mut self) {
        self.approach_recovery.action_submitted();
        self.set_approach_walk_pending(true);
    }

    pub(super) fn reset_approach_recovery(&mut self) {
        self.approach_recovery.reset();
        self.set_approach_walk_pending(false);
    }

    pub(super) fn walk(
        &mut self,
        tile: api::WorldTile,
        tick: u16,
        cx: &mut ActionContext<'_>,
        approach: bool,
    ) -> Result<(), ActionError> {
        let id = cx.walk(WalkRequest {
            dialogue_prefer: None,
            target: tile,
            candidate_goals: None,
            loc_id: None,
            radius: 1,
            arrival: nav_planner::contract::ArrivalKind::Reach,
            options: Default::default(),
            required_after: cx.evidence(),
            evidence: None,
            cross: self.request.cross.as_deref().unwrap_or_default().into(),
            protect: false,
            food_guard: false,
            cure_guard: false,
            allow: Default::default(),
            avoid: Box::default(),
        })?;
        self.pending_walk = NonZeroU64::new(id);
        if approach {
            self.approach_action_submitted();
        } else {
            self.reset_approach_recovery();
        }
        self.schedule.clear(tick, 1, false);
        self.flags |= EMITTED;
        self.emitted_tick = tick;
        Ok(())
    }
}
