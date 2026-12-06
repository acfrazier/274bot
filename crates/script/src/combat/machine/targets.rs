use super::native::actor_in_combat;
use super::*;

impl Combat {
    pub(super) fn rate(&self, frame: &Frame<'_>) -> u8 {
        if self.active == Style::Mage {
            return magic::CAST_TICKS as u8;
        }
        let base = frame
            .equipment
            .iter()
            .find(|row| row.slot == 3)
            .and_then(|row| self.tables.weapon_style(row.def.id))
            .map_or(4, |row| row.attackrate.max(1));
        self.style_rate(self.active, base)
    }
    /// The attack interval of a weapon with `base` rate when used for `style`.
    pub(super) fn style_rate(&self, style: Style, base: u8) -> u8 {
        if style == Style::Ranged {
            ranged::rate(base, self.request.ranged_style)
        } else {
            base.max(1)
        }
    }
    /// Engage `actor`. A player is engaged only when the one candidate check
    /// (`select::player_candidate`: the attack label and the zone gate) passes
    /// on this frame; otherwise this is a no-op that counts `pvp_blocked`
    /// and leaves the row a threat. It never reads the opt-in.
    pub(super) fn engage(&mut self, actor: ActorRef, frame: &Frame<'_>) -> bool {
        if actor.kind == ActorKind::Player {
            let Some(row) = frame
                .players
                .iter()
                .find(|row| row.index == usize::from(actor.index))
            else {
                return false;
            };
            if select::player_candidate(row, frame, &self.tables).is_err() {
                self.counters.pvp_blocked = self.counters.pvp_blocked.saturating_add(1);
                return false;
            }
        }
        if self.engaged != Some(actor) {
            self.reset_target_attack();
        }
        self.engaged = Some(actor);
        self.flags &= !LOST;
        let identity = match actor.kind {
            ActorKind::Npc => frame
                .npcs
                .iter()
                .find(|row| row.index == usize::from(actor.index))
                .and_then(|row| row.r#type)
                .map(|id| (EngagementKind::Npc, id as i32)),
            ActorKind::Player => frame
                .players
                .iter()
                .find(|row| row.index == usize::from(actor.index))
                .and_then(|row| row.actor.name.as_deref())
                .map(|name| (EngagementKind::Player, select::ident::fnv1a(name))),
        };
        (self.identity_kind, self.identity) = identity.unwrap_or((EngagementKind::None, 0));
        self.schedule.interaction = Interaction::Unknown;
        self.resolve_worth(frame);
        true
    }
    pub(super) fn reset_target_attack(&mut self) {
        if let StyleState::Magic(state) = &mut self.style_state {
            state.reset_for_engagement();
        }
        for pending in &mut self.pending {
            if pending.row.kind == RowKind::Attack {
                *pending = PendingRow::default();
            }
        }
        self.schedule.settle(OpKind::Attack);
    }

    pub(super) fn reselect_npc_target(&mut self, frame: &Frame<'_>, tick: u16) {
        // Only authored NPC selection depends on the executable style's reach.
        // Keep player engagement, self-defence and suspended-target policy.
        if matches!(
            self.request.target,
            Target::Npc { .. } | Target::ExactNpc { .. }
        ) && self
            .engaged
            .is_none_or(|actor| actor.kind == ActorKind::Npc)
            && self.suspended.is_none()
        {
            self.observe_target(frame, tick, true);
        }
    }

    pub(super) fn carries_boost(&self) -> bool {
        match self.request.kits.get(self.active) {
            Some(kit) => kit.carry.iter().any(|(id, _)| self.boost_carried(*id)),
            None => false,
        }
    }
    fn boost_carried(&self, id: i32) -> bool {
        self.boost_kinds()
            .iter()
            .any(|kind| self.boost_family_holds(*kind, id))
    }
    fn boost_family_holds(&self, kind: PotionKind, id: i32) -> bool {
        match self.tables.potion(kind) {
            Some(family) => family.doses.iter().flatten().any(|dose| dose.id == id),
            None => false,
        }
    }
    pub(super) fn request_worth(&self) -> bool {
        self.carries_boost() || select::requested_worth(&self.request, &self.tables)
    }
    pub(super) fn resolve_worth(&mut self, frame: &Frame<'_>) {
        let carries_boost = self.carries_boost();

        let worth = select::offensives_worth(
            self.engaged,
            self.engaged_type(),
            &self.tables,
            carries_boost,
        ) || (self.engaged.is_none()
            && select::requested_worth(&self.request, &self.tables));
        if worth {
            // A target picked after Prep handed off still earns its opening
            // drink before Engage can issue the first attack.
            if self.flags & BOOST_WORTH == 0 && self.phase == Phase::Engage {
                self.phase = Phase::Prep;
            }
            self.flags |= BOOST_WORTH;
        } else {
            self.flags &= !BOOST_WORTH;
        }
        if self
            .tables
            .npc(self.engaged_type())
            .is_some_and(|row| row.dragonfire.is_some())
        {
            self.flags |= SHIELD_OVERRIDE;
        } else {
            self.flags &= !SHIELD_OVERRIDE;
        }
        if self.rhand_pick[self.active.index()] < 0 {
            self.pick_weapons(frame);
        }
    }
    /// Resolve the right-hand pick of every style that has no kit
    /// (PVP-DESIGN-1026 §4.2). A style with a kit wears the kit's rows only.
    pub(super) fn pick_weapons(&mut self, frame: &Frame<'_>) {
        for style in Style::ALL {
            if self.request.kits.get(style).is_none() {
                self.rhand_pick[style.index()] = self.pick_weapon(style, frame);
            }
        }
    }
    pub(super) fn pick_weapon(&self, style: Style, frame: &Frame<'_>) -> i32 {
        match style {
            Style::Mage => self.best_staff(frame),
            Style::Ranged => self.best_ranged_weapon(frame),
            Style::Melee => switch::best_melee_weapon(&self.tables, frame),
        }
    }
    pub(super) fn observe_target(&mut self, frame: &Frame<'_>, tick: u16, reselect: bool) {
        let seed = u64::from(tick) ^ self.sequence;
        if self.engaged.is_none() || reselect {
            self.reselect_target(frame, seed, reselect);
        }
        let (present, killed, refused) = self.observe_engaged(frame);
        if killed {
            if !self.resume_suspended(frame) {
                self.finish(CombatEnd::Killed, tick);
            }
            return;
        }
        if let Some(reason) = refused {
            if !self.resume_suspended(frame) {
                self.finish(CombatEnd::Aborted(AbortReason::PvpRefused(reason)), tick);
            }
            return;
        }
        if self.engaged.is_some() && !present {
            self.observe_lost_engaged(frame, tick);
            return;
        }
        if present {
            self.flags &= !(LOST | LEASH_WALKED);
        }
        if self.engaged.is_none() {
            self.observe_no_target(frame, tick);
        }
        self.enter_fight_if_engaged(frame, tick);
        self.fight_back_intruder(frame, tick);
    }
    fn reselect_target(&mut self, frame: &Frame<'_>, seed: u64, reselect: bool) {
        if let Some(actor) = select::pick_target(
            &self.request,
            self.switch.pending().unwrap_or(self.active),
            frame,
            &self.threats,
            &self.tables,
            seed,
        ) {
            if self.engaged != Some(actor) {
                self.engage(actor, frame);
            }
        } else if reselect && self.engaged.take().is_some() {
            self.reset_target_attack();
            self.identity_kind = EngagementKind::None;
            self.identity = 0;
            self.flags &= !LOST;
        }
    }
    fn observe_engaged(&mut self, frame: &Frame<'_>) -> (bool, bool, Option<PvpRefusal>) {
        let Some(actor) = self.engaged else {
            return (false, false, None);
        };
        match actor.kind {
            ActorKind::Npc => {
                let (present, killed) = self.observe_npc_target(frame, actor);
                (present, killed, None)
            }
            ActorKind::Player => self.observe_player_target(frame, actor),
        }
    }
    fn observe_npc_target(&mut self, frame: &Frame<'_>, actor: ActorRef) -> (bool, bool) {
        let Some(row) = frame
            .npcs
            .iter()
            .find(|row| row.index == usize::from(actor.index))
        else {
            return (false, false);
        };
        let ty = row.r#type.map_or(-1, |id| id as i32);
        let same = ty == self.engaged_type();
        let listed = match &self.request.target {
            // An NPC fought as an intruder is not listed, and it
            // stays the engaged target while the listed one is
            // suspended behind it.
            Target::Npc { types, .. } => types.contains(&ty) || self.suspended.is_some(),
            Target::ExactNpc { npc_type, .. } => ty == *npc_type || self.suspended.is_some(),
            _ => same,
        };
        let present = listed
            && row
                .actions
                .iter()
                .flatten()
                .any(|action| action == "Attack")
            && distance(row.network, self.request.stand.unwrap_or(frame.here))
                <= i32::from(self.request.lost_radius);
        let killed = same && row.total_health > 0 && row.health == 0;
        if present && !same {
            self.identity_kind = EngagementKind::Npc;
            self.identity = ty;
            self.schedule.interaction = Interaction::Unknown;
            self.resolve_worth(frame);
        }
        (present, killed)
    }
    fn observe_player_target(
        &self,
        frame: &Frame<'_>,
        actor: ActorRef,
    ) -> (bool, bool, Option<PvpRefusal>) {
        let Some(row) = frame.players.iter().find(|row| {
            row.index == usize::from(actor.index)
                && self.player_ident().is_some()
                && row.actor.name.as_deref().map(select::ident::fnv1a) == self.player_ident()
        }) else {
            return (false, false, None);
        };
        let present = distance(row.network, self.request.stand.unwrap_or(frame.here))
            <= i32::from(self.request.lost_radius);
        let killed = row.actor.total_health > 0 && row.actor.health == 0;
        let refused = if present && !killed {
            select::player_candidate(row, frame, &self.tables).err()
        } else {
            None
        };
        (present, killed, refused)
    }
    fn observe_lost_engaged(&mut self, frame: &Frame<'_>, tick: u16) {
        if self.flags & LOST == 0 {
            self.lost_since = tick;
            self.flags |= LOST;
        } else if elapsed(tick, self.lost_since) >= 3 && !self.resume_suspended(frame) {
            self.finish(CombatEnd::TargetGone, tick);
        }
    }
    fn observe_no_target(&mut self, frame: &Frame<'_>, tick: u16) {
        if self.phase != Phase::Escape && select::stand_pending(&self.request, frame) {
            // Walking to the stand is not lost-target time. Leave the
            // clock unarmed until arrival, even if polls skip ticks.
            // Only failed walks spend the step's approach counter.
            self.flags &= !LOST;
        } else {
            self.stand_walk_failures = 0;
            if self.flags & LOST == 0 {
                self.lost_since = tick;
                self.flags |= LOST;
            } else if elapsed(tick, self.lost_since) >= 15 {
                self.finish(CombatEnd::NoTarget, tick);
            }
        }
    }
    fn enter_fight_if_engaged(&mut self, frame: &Frame<'_>, tick: u16) {
        if self.phase == Phase::Engage
            && self.flags & ENGAGEMENT_ATTACK != 0
            && self
                .engaged
                .is_some_and(|actor| actor_in_combat(actor, frame) || self.threatens(actor, tick))
        {
            self.phase = Phase::Fight;
        }
    }
    fn threatens(&self, actor: ActorRef, tick: u16) -> bool {
        self.threats.iter(tick).any(|threat| threat.actor == actor)
    }
    fn fight_back_intruder(&mut self, frame: &Frame<'_>, tick: u16) {
        if matches!(self.request.target, Target::Npc { .. })
            && self.request.intruder.player == IntruderRule::FightBack
            && self.suspended.is_none()
            && self
                .engaged
                .is_some_and(|actor| actor.kind == ActorKind::Npc)
        {
            let player = self
                .threats
                .iter(tick)
                .find(|threat| threat.actor.kind == ActorKind::Player)
                .map(|threat| threat.actor);
            if let Some(actor) = player {
                let (was, was_type) = (self.engaged, self.engaged_type());
                if self.engage(actor, frame) {
                    self.suspended = was;
                    self.suspended_type = was_type;
                    self.counters.intruders = self.counters.intruders.saturating_add(1);
                    self.phase = Phase::Fight;
                }
            }
        }
    }
    pub(super) fn resume_suspended(&mut self, frame: &Frame<'_>) -> bool {
        let Some(actor) = self.suspended.take() else {
            return false;
        };
        if !self.suspended_listed(frame, actor) {
            return false;
        }
        api::host_log!(
            api::hostlog::Category::ScriptTrace,
            api::hostlog::Level::Debug,
            "combat resumes the suspended target {actor:?} after {:?}",
            self.engaged,
        );
        // The intruder is dead or gone: the refusals it caused ended with
        // it, so the run of unanswered windows starts again.
        self.single_way_lines = 0;
        self.flags2 &= !SW_WINDOW;
        self.engage(actor, frame);
        self.restore_spell_cursor();
        self.phase = Phase::Fight;
        true
    }
    fn suspended_listed(&self, frame: &Frame<'_>, actor: ActorRef) -> bool {
        let ty = usize::try_from(self.suspended_type).ok();
        for row in frame.npcs.iter() {
            if row.index == usize::from(actor.index)
                && row.r#type == ty
                && !(row.total_health > 0 && row.health == 0)
                && row
                    .actions
                    .iter()
                    .flatten()
                    .any(|action| action == "Attack")
            {
                return true;
            }
        }
        false
    }
    pub(super) fn advance_eat_ready(&mut self, tick: u16) {
        let ready = tick.wrapping_add(2);
        if self.flags & OBSERVED == 0 || reached(ready, self.eat_ready) {
            self.eat_ready = ready;
        }
    }
}
