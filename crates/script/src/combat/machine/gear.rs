use super::*;

/// Share of the base level the boost may decay to before another dose is worth
/// its tick.
const BOOST_FLOOR: f64 = 0.1;

/// Whether the boost has decayed back into the floor band: the frozen
/// `boostFaded` expression (`boost = effective - base; boost <= floor * base`).
fn boost_faded(base: f64, effective: f64, floor: f64) -> bool {
    let boost = effective - base;
    base > 0.0 && boost >= 0.0 && boost <= floor * base
}

impl Combat {
    pub(super) fn attack_row(&self, plan: &TickPlan, frame: &Frame<'_>) -> PlanRow {
        let rate = plan
            .iter()
            .find(|row| row.kind == RowKind::Wear && row.aux == 3)
            .and_then(|row| self.tables.weapon_style(row.id))
            .map_or_else(
                || self.rate(frame),
                |weapon| {
                    self.style_rate(
                        self.switch.pending().unwrap_or(self.active),
                        weapon.attackrate,
                    )
                },
            );
        PlanRow::new(
            RowKind::Attack,
            actor_token(self.engaged.expect("planned engaged actor")),
            rate,
        )
    }
    pub(super) fn boost_kinds(&self) -> &'static [PotionKind] {
        match self.active {
            Style::Ranged => &[PotionKind::Ranging, PotionKind::SuperDefence],
            Style::Mage => &[PotionKind::Magic, PotionKind::SuperDefence],
            Style::Melee => &[
                PotionKind::SuperAttack,
                PotionKind::SuperStrength,
                PotionKind::SuperDefence,
            ],
        }
    }
    pub(super) fn boost(&self, frame: &Frame<'_>) -> Option<PotionKind> {
        if !self.request.allow.potions {
            return None;
        }
        let kinds = self.boost_kinds();
        kinds.iter().copied().find(|kind| {
            let Some(family) = self.tables.potion(*kind) else {
                return false;
            };
            let Some(stat) = family.stat else {
                return false;
            };
            let (effective, base) = arbiter::stat(frame, stat.index() as i32);
            let ceiling = base + family.constant + base * family.percent / 100;
            boost_faded(f64::from(base), f64::from(effective), BOOST_FLOOR)
                && effective < ceiling
                && arbiter::potion_id(frame, &self.tables, *kind).is_some()
        })
    }
    /// The item the wear repair wants in `slot`: the pending style's kit while a
    /// switch converges, otherwise the active style's (PVP-DESIGN-1026 §4.1).
    pub(super) fn desired(&self, slot: u8, frame: &Frame<'_>) -> Option<i32> {
        self.desired_for(self.switch.pending().unwrap_or(self.active), slot, frame)
    }
    /// The active style's own kit row, for every helper that runs on `active`.
    pub(super) fn active_desired(&self, slot: u8, frame: &Frame<'_>) -> Option<i32> {
        self.desired_for(self.active, slot, frame)
    }
    pub(super) fn wear(&self, plan: &mut TickPlan, frame: &Frame<'_>, tick: u16) {
        if !self.request.allow.equipment || !self.schedule.ready(OpKind::Wear, tick) {
            return;
        }
        let converging = self.switch.pending().is_some();
        for slot in switch::wear_order(converging) {
            if self.wear_skipped(slot) {
                continue;
            }
            if converging
                && slot == 5
                && self
                    .desired(3, frame)
                    .is_some_and(|id| !self.worn(frame, 3, id))
            {
                continue;
            }
            if let Some(id) = self.desired(slot, frame) {
                if !self.worn(frame, slot, id)
                    && arbiter::count(frame, id) > 0
                    && !self
                        .pending
                        .iter()
                        .any(|pending| pending.row.kind == RowKind::Wear && pending.row.aux == slot)
                {
                    self.push(plan, PlanRow::new(RowKind::Wear, id, slot));
                }
            }
        }
    }
    /// Whether `id` is worn in `slot` on this frame.
    pub(super) fn worn(&self, frame: &Frame<'_>, slot: u8, id: i32) -> bool {
        frame
            .equipment
            .iter()
            .any(|row| row.slot == i32::from(slot) && row.def.id == id)
    }
    pub(super) fn wear_skipped(&self, slot: u8) -> bool {
        let state = (self.prep_failures >> (u32::from(slot) * 3)) & 7;
        state & 4 != 0 && state & 3 >= 2
    }
    pub(super) fn style_varp(&self) -> Option<i32> {
        if self.active == Style::Ranged {
            self.tables.selected().ranged_mode_varp()
        } else {
            self.tables.melee_mode_varp()
        }
    }
}
