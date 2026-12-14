use super::*;

impl Combat {
    /// The input lock and eat/drink clocks as the machine projects them
    /// now, for the Guardian child's hand-over to its upkeep guard.
    pub fn handoff_schedule(&self) -> Schedule {
        self.projected_schedule()
    }
    /// The fight has ended and admitted cleanup (prayers, ammunition) is
    /// finishing before the machine reports.
    pub fn winding_down(&self) -> bool {
        self.phase == Phase::WindDown
    }
    /// The bite this machine admitted and has not seen settle, for the hand-over
    /// to the upkeep guard: the guard must not issue it again.
    pub fn pending_bite(&self) -> Option<super::super::guard::PendingBite> {
        self.pending
            .iter()
            .find(|pending| pending.row.kind == RowKind::Eat)
            .map(|pending| super::super::guard::PendingBite {
                id: pending.row.id,
                tick: self.last_tick.wrapping_sub(u16::from(pending.age)),
                hp: self.eat_hp,
            })
    }
    /// Price the escape for the next observation (see
    /// [`EscapeReserve`](super::super::EscapeReserve)): the full walking-tick bound.
    pub fn set_escape_walk(&mut self, ticks: u16) {
        self.escape_walk = ticks;
    }
    pub fn input_lock(&self) -> Option<u16> {
        let schedule = self.projected_schedule();
        schedule
            .locked(self.last_tick)
            .then_some(schedule.input_lock)
    }
    pub fn interaction(&self) -> Interaction {
        self.projected_schedule().interaction
    }
    pub fn cycle(&self) -> super::super::schedule::Cycle {
        self.projected_schedule().cycle
    }
    pub fn eat_ready(&self) -> u16 {
        self.eat_ready
    }
    pub fn engaged(&self) -> Option<ActorRef> {
        self.engaged
    }
    /// Stand-approach walk failures this attempt inherited and spent. The quest
    /// step mirrors this into the run that outlives one attempt.
    pub(crate) fn stand_walk_failures(&self) -> u8 {
        self.stand_walk_failures
    }
    /// Continue a quest step's spent stand approaches: the step owns the count,
    /// so the attempt it starts keeps counting toward the same bound. Every
    /// other caller begins at zero.
    pub(crate) fn seed_stand_walk_failures(&mut self, failures: u8) {
        self.stand_walk_failures = failures;
    }
    /// Observed resource consumption counts splashes as casts, never as hits.
    pub fn casts(&self) -> u16 {
        self.counters.casts
    }
    pub fn selected_spell(&self) -> Option<u8> {
        match &self.style_state {
            StyleState::Magic(state) => state.selected,
            _ => None,
        }
    }
    pub fn last_launched_spell(&self) -> Option<u8> {
        match &self.style_state {
            StyleState::Magic(state) => state.last_launched,
            _ => None,
        }
    }
    /// An NPC that the request does not list is the engaged target: it
    /// holds the bot in single-way combat and the listed target is suspended
    /// behind it.
    pub(super) fn blocker_engaged(&self) -> bool {
        self.suspended.is_some()
            && self
                .engaged
                .is_some_and(|actor| actor.kind == ActorKind::Npc)
    }
    pub(super) fn engaged_type(&self) -> i32 {
        match self.identity_kind {
            EngagementKind::Npc => self.identity,
            _ => -1,
        }
    }
    pub(super) fn player_ident(&self) -> Option<i32> {
        match self.identity_kind {
            EngagementKind::Player => Some(self.identity),
            _ => None,
        }
    }
    pub(super) fn magic(&self) -> &MagicState {
        let StyleState::Magic(state) = &self.style_state else {
            unreachable!("magic mechanics require the magic style");
        };
        state
    }
    pub(super) fn magic_mut(&mut self) -> &mut MagicState {
        let StyleState::Magic(state) = &mut self.style_state else {
            unreachable!("magic mechanics require the magic style");
        };
        state
    }
    pub(super) fn finish(&mut self, end: CombatEnd, _tick: u16) {
        if self.end.is_some() {
            return;
        }
        self.end = Some(end);
        self.phase = Phase::WindDown;
        self.schedule.terminal();
        self.sweep = PrayerSweep::new();
        self.sweep_retries = 0;
    }
    pub(super) fn report(&self, evidence: api::quest_progress::EvidenceStamp) -> CombatReport {
        CombatReport {
            end: self.end.expect("terminal phase has a latched end"),
            evidence,
            engaged: self.engaged,
            engaged_npc_type: self.engaged_type(),
            ticks: self.counters.ticks,
            swings: self.counters.swings,
            casts: self.counters.casts,
            damage_taken: self.counters.damage,
            food: self.counters.food,
            prayer_doses: self.counters.prayer,
            boost_doses: self.counters.boost,
            antifire_doses: self.counters.antifire,
            hits_while_protected: self.counters.protected,
            protect_switches: self.counters.switches,
            intruders: self.counters.intruders,
            ammo_pickups: self.counters.ammo,
            restorations: self.counters.restorations,
            locked_ticks: self.counters.locked,
            multi_op_plans: self.counters.multi,
            melee_mode_fallback: match &self.style_state {
                StyleState::Melee(state) => state.mode_fallback,
                _ => None,
            },
            flick_resets: 0,
            flick_misses: 0,
            flick_fallback: false,
            pvp_blocked: self.counters.pvp_blocked,
            pvp_source: self.pvp_source,
            kill_line_seen: self.flags2 & PVP_KILL_LINE != 0,
            switches: self.switches,
            switch_failed: self.switch_failed,
            active_style: self.active,
        }
    }
    pub(super) fn clear_pending_cast(&mut self) {
        for pending in &mut self.pending {
            if pending.row.kind == RowKind::Cast {
                *pending = PendingRow::default();
            }
        }
        self.schedule.settle(OpKind::Cast);
    }
    pub(super) fn deselect(&mut self, reject: bool) {
        if reject {
            if let Some(index) = self.magic().selected {
                self.magic_mut().rejected |= 1 << index;
            }
        }
        {
            let state = self.magic_mut();
            state.selected = None;
            state.armed = false;
            state.arm = None;
            state.rune_seen = false;
        }
        self.clear_pending_cast();
    }
}
