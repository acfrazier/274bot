use super::*;

impl Combat {
    pub(crate) fn survival_report(&self) -> Option<crate::survival::SurvivalReport> {
        let cure_drink = self.pending.iter().any(|pending| {
            pending.row.kind == RowKind::Drink
                && matches!(
                    potion_kind(pending.row.aux),
                    PotionKind::Antipoison | PotionKind::SuperAntipoison
                )
        });
        let decision = if cure_drink {
            crate::survival::Decision::Drinking
        } else if self.pending_row(RowKind::Eat) || self.pending_row(RowKind::CureFruit) {
            crate::survival::Decision::Eating
        } else {
            return None;
        };
        Some(crate::survival::SurvivalReport {
            decision,
            owner: crate::survival::Owner::Combat,
            ..crate::survival::SurvivalReport::default()
        })
    }

    pub(super) fn pending_row(&self, kind: RowKind) -> bool {
        self.pending.iter().any(|pending| pending.row.kind == kind)
    }
    pub(super) fn pending_poison_cure(&self) -> bool {
        self.pending.iter().any(|pending| {
            pending.row.kind == RowKind::CureFruit
                || (pending.row.kind == RowKind::Drink
                    && matches!(
                        potion_kind(pending.row.aux),
                        PotionKind::Antipoison | PotionKind::SuperAntipoison
                    ))
        })
    }
    pub(super) fn pending_wear(&self, slot: u8) -> bool {
        self.pending
            .iter()
            .any(|pending| pending.row.kind == RowKind::Wear && pending.row.aux == slot)
    }
    pub(super) fn pending_id(&self, kind: RowKind, id: i32) -> bool {
        self.pending
            .iter()
            .any(|pending| pending.row.kind == kind && pending.row.id == id)
    }
    pub(super) fn effect(&self, row: PlanRow) -> super::super::schedule::InputEffect<'_> {
        input_effect(&self.tables, self.active, row)
    }
    pub(super) fn projected_schedule(&self) -> Schedule {
        let mut schedule = self.schedule;
        if self.plan_first_id != 0 {
            for row in self.plan.iter() {
                if row.kind == RowKind::Arm && row.aux & arbiter::ARM_SIDE_TAB_FLAG != 0 {
                    continue;
                }
                schedule.admitted(
                    op_kind(row.kind),
                    self.emitted_tick,
                    self.plan_rate(),
                    self.flags & PLAN_FIGHT != 0,
                    self.effect(row),
                );
                if row.kind == RowKind::Attack
                    && schedule.clear_valid
                    && schedule.last_clear == self.emitted_tick
                {
                    schedule.restore_due = self.emitted_tick;
                }
            }
        }
        schedule
    }
    pub(super) fn plan_rate(&self) -> u8 {
        self.plan
            .iter()
            .find(|row| row.kind == RowKind::Attack)
            .map_or(4, |row| row.aux)
    }
    pub(super) fn prayer_varp(&self, button: i32) -> Option<i32> {
        self.tables
            .selected()
            .prayers()
            .iter()
            .find(|row| row.button_com == button)
            .map(|row| row.varp)
    }
}
