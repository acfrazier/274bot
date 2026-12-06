use super::*;
use crate::gatherer::oneop::{OneOp, OneOpArgs, OneOpKind};
use crate::native::NativeTick;

impl Gatherer {
    pub(super) fn survival_eat_floor(&self, tick: &NativeTick<'_>) -> i32 {
        if self.settings().eat_below != 0 {
            return self.settings().eat_below;
        }
        let Some(stats) = tick.cx.snapshot().stats() else {
            return 0;
        };
        stats
            .value
            .iter()
            .find(|stat| stat.index == 3)
            .map_or(0, |hp| hp.base.saturating_add(1) / 2)
    }

    pub(super) fn finish_survival_transfer(&mut self) {
        self.cancel_active();
        self.needs_validate = true;
        self.rebaseline_gameplay = true;
        self.survival_deferred = true;
        self.set_event("survival transfer interrupted at boundary");
    }

    pub(super) fn begin_survival_click(
        &mut self,
        mut args: OneOpArgs,
        tick: &mut NativeTick<'_>,
    ) -> bool {
        if !tick.cx.may_continue_this_tick() || !self.fence.reserve(1) {
            self.survival_deferred = true;
            return false;
        }
        if let Some(close) = OneOpArgs::close_modal_if_open(tick.cx.snapshot()) {
            args = close;
        }
        let kind = args.kind;
        match tick.actions.begin::<OneOp>(args, &mut tick.cx) {
            Ok(handle) => {
                if let Some(cycle) = &mut self.parked_cycle {
                    cycle.pause(&mut self.tick_policy);
                }
                self.active = Active::Tend(handle);
                self.survival_tend = true;
                self.survival_deferred = false;
                self.survival.record_sent(kind, &tick.cx);
                self.set_event(match (kind, self.survival.report().decision) {
                    (OneOpKind::CloseModal, _) => "closing a page before survival",
                    (_, crate::survival::Decision::Drinking) => "drinking at boundary",
                    _ => "eating at boundary",
                });
            }
            Err(error) => self.action_failure(error),
        }
        true
    }

    pub(super) fn poll_survival(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let before = self.survival.report();
        let was_parked = self.survival.parked().is_some();
        let eat_floor = self.survival_eat_floor(tick);
        let want = self
            .survival
            .want(&tick.cx, crate::survival::step::Upkeep::floor(eat_floor));
        if was_parked && self.survival.parked().is_none() {
            self.survival_resumed(tick);
        }
        let wanted = self.survival_act(want, tick);
        if self.survival.report() != before {
            self.dirty = true;
        }
        wanted
    }

    /// The un-park resumes work the way `Interrupt::Resume` does
    /// (design A6.5 item 2). The park was not idle gathering, so the
    /// no-yield window restarts too.
    fn survival_resumed(&mut self, tick: &NativeTick<'_>) {
        self.needs_validate = true;
        self.rebaseline_gameplay = true;
        self.scratch.last_yield_tick = tick.cx.evidence().tick;
    }

    /// Acts on what survival wants this frame. Returns whether survival
    /// holds the frame (a click, a hold, or a park).
    fn survival_act(
        &mut self,
        want: crate::survival::step::SurvivalWant,
        tick: &mut NativeTick<'_>,
    ) -> bool {
        match want {
            crate::survival::step::SurvivalWant::Nothing => {
                if self.active_matches_none() {
                    self.survival_deferred = false;
                }
                self.survival.parked().is_some()
            }
            crate::survival::step::SurvivalWant::Hold => {
                self.survival_deferred = true;
                true
            }
            crate::survival::step::SurvivalWant::Click(args) => {
                self.survival_click(args, tick);
                true
            }
            crate::survival::step::SurvivalWant::Need(need) => {
                self.survival_need(need, tick);
                true
            }
        }
    }

    fn survival_click(&mut self, args: OneOpArgs, tick: &mut NativeTick<'_>) {
        if matches!(self.active, Active::Tend(_)) {
            self.survival_deferred = true;
        } else if matches!(self.active, Active::Walk(_)) {
            self.survival.defer();
            self.survival_deferred = true;
        } else if self.active_transfer_in_flight() {
            self.interrupt_active_transfer(tick);
            self.survival.defer();
            self.survival_deferred = true;
        } else {
            self.clear_for_survival();
            self.begin_survival_click(args, tick);
        }
    }

    fn survival_need(
        &mut self,
        need: crate::survival::math::SurvivalNeed,
        tick: &mut NativeTick<'_>,
    ) {
        if matches!(self.active, Active::Walk(_) | Active::Tend(_)) {
            self.survival_deferred = true;
        } else if self.active_transfer_in_flight() {
            self.interrupt_active_transfer(tick);
            self.survival_deferred = true;
        } else {
            self.clear_for_survival();
            self.survival.park(need, &tick.cx);
        }
    }

    /// Survival takes the frame from any owner that is not mid-operation.
    fn clear_for_survival(&mut self) {
        if !self.active_matches_none() {
            self.cancel_active();
            self.needs_validate = true;
            self.rebaseline_gameplay = true;
        }
    }
}
