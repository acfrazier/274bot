use super::*;

impl RiskInput {
    #[inline]
    pub const fn map_members(&self) -> bool {
        self.flags & MAP_MEMBERS != 0
    }
    #[inline]
    pub fn set_map_members(&mut self, value: bool) {
        self.set_flag(MAP_MEMBERS, value);
    }
    #[inline]
    pub const fn run(&self) -> bool {
        self.flags & RUN != 0
    }
    #[inline]
    pub fn set_run(&mut self, value: bool) {
        self.set_flag(RUN, value);
    }

    /// Player.processMovement drains floor(67 + 67 * min(kg, 64) / 64)
    /// units per run tick (Player.ts:701-722). Energy packets truncate to
    /// percent (UpdateRunEnergyEncoder.ts:9-10). Weight packets truncate kg,
    /// so use the next whole kg as an upper bound. Do not credit recovery.
    pub fn available_run_ticks(energy_percent: i32, weight_kg: i32) -> u16 {
        let kg = weight_kg.saturating_add(1).clamp(0, 64);
        let drain = 67 + 67 * kg / 64;
        u16::try_from(energy_percent.clamp(0, 100) * 100 / drain)
            .expect("at most 10000 energy units divided by at least 67")
    }

    pub fn observed_run_ticks(frame: &Frame<'_>) -> u16 {
        if unique_varp(frame.varps, 173) == Some(1) {
            Self::available_run_ticks(frame.local.energy, frame.local.weight)
        } else {
            0
        }
    }
    #[inline]
    pub const fn other_prayers_on(&self) -> bool {
        self.flags & OTHER_PRAYERS_ON != 0
    }
    #[inline]
    pub fn set_other_prayers_on(&mut self, value: bool) {
        self.set_flag(OTHER_PRAYERS_ON, value);
    }
    #[inline]
    pub const fn off_debt(&self) -> bool {
        self.flags & OFF_DEBT != 0
    }
    #[inline]
    pub fn set_off_debt(&mut self, value: bool) {
        self.set_flag(OFF_DEBT, value);
    }
    #[inline]
    pub const fn worn_shield(&self) -> bool {
        self.flags & WORN_SHIELD != 0
    }
    #[inline]
    pub fn set_worn_shield(&mut self, value: bool) {
        self.set_flag(WORN_SHIELD, value);
    }
    /// A ring of recoil is worn (or its item is unknown): content
    /// `npc_combat.rs2:347-352` reflects damage to the attacking NPC, which
    /// can kill it during a walk.
    #[inline]
    pub const fn worn_recoil_ring(&self) -> bool {
        self.flags & WORN_RECOIL_RING != 0
    }
    #[inline]
    pub fn set_worn_recoil_ring(&mut self, value: bool) {
        self.set_flag(WORN_RECOIL_RING, value);
    }
    /// The enforced precondition of the single-way cluster bound: this
    /// account has no placed cannon and started no hit that can still be
    /// pending, from the observations in [`OwnActivity`]. Unset when any
    /// part is unknown, so a default input never uses the cluster bound.
    #[inline]
    pub const fn own_damage_clear(&self) -> bool {
        self.flags & OWN_DAMAGE_CLEAR != 0
    }
    #[inline]
    pub fn set_own_damage_clear(&mut self, value: bool) {
        self.set_flag(OWN_DAMAGE_CLEAR, value);
    }
    #[inline]
    pub const fn more_food(&self) -> bool {
        self.flags & MORE_FOOD != 0
    }
    #[inline]
    pub fn set_more_food(&mut self, value: bool) {
        self.set_flag(MORE_FOOD, value);
    }
    #[inline]
    pub const fn missing_facts(&self) -> bool {
        self.flags & MISSING_FACTS != 0
    }
    #[inline]
    pub fn set_missing_facts(&mut self, value: bool) {
        self.set_flag(MISSING_FACTS, value);
    }
    #[inline]
    pub const fn unattributed(&self) -> bool {
        self.flags & UNATTRIBUTED != 0
    }
    #[inline]
    pub fn set_unattributed(&mut self, value: bool) {
        self.set_flag(UNATTRIBUTED, value);
    }
    #[inline]
    pub const fn input_locked(&self) -> bool {
        self.flags & INPUT_LOCKED != 0
    }
    #[inline]
    pub fn set_input_locked(&mut self, value: bool) {
        self.set_flag(INPUT_LOCKED, value);
    }
    #[inline]
    pub const fn overflow(&self) -> bool {
        self.flags & OVERFLOW != 0
    }
    #[inline]
    pub fn set_overflow(&mut self, value: bool) {
        self.set_flag(OVERFLOW, value);
    }
    #[inline]
    fn set_flag(&mut self, flag: u16, value: bool) {
        self.flags = if value {
            self.flags | flag
        } else {
            self.flags & !flag
        };
    }

    /// Iterate the retained food kinds and their actual copied counts.
    #[inline]
    pub fn food_iter(&self) -> impl Iterator<Item = (i32, u8)> + '_ {
        self.food_ids
            .iter()
            .copied()
            .zip(self.food_counts.iter().copied())
            .take(usize::from(self.food_len.min(6)))
            .filter(|(_, count)| *count != 0)
    }

    #[inline]
    pub fn live_iter(&self) -> impl Iterator<Item = &LiveRow> {
        self.live.iter().take(usize::from(self.live_len.min(4)))
    }
}
