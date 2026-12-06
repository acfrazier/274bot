//! Survival custody: cancellation, poison stand/retreat and parked-step reconciliation.

use super::*;
use crate::gatherer::oneop::OneOpArgs;
use crate::native::ActionError;

mod park;
mod poison;

impl Quester {
    pub(super) fn capture_prayer_cleanup(&mut self) {
        let raised = self
            .step
            .as_ref()
            .map_or_else(RaisedPrayers::empty, |step| step.prayer_cleanup());
        self.prayer_cleanup_owned.merge(raised);
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
    }
    pub(super) fn guarded_survival_step(&self) -> bool {
        self.step.is_some()
            && self
                .current_step()
                .is_some_and(|step| matches!(step.kind.as_ref(), "walk" | "combat"))
    }

    pub(super) fn survival_report(&self) -> crate::survival::SurvivalReport {
        self.survival
            .report()
            .with_action(self.step.as_ref().and_then(|step| step.survival_action()))
    }

    fn survival_transfer_in_flight(&self) -> bool {
        self.step
            .as_ref()
            .is_some_and(|step| step.transfer_in_flight())
            || self.provisioner.transfer_in_flight()
    }

    fn interrupt_survival_transfer(&mut self, tick: &mut NativeTick<'_>) {
        if self.survival_interrupting {
            return;
        }
        if let Some(step) = &mut self.step {
            if step.transfer_in_flight() {
                step.interrupt_transfer(tick.actions);
                self.survival_interrupting = true;
                return;
            }
        }
        if self.provisioner.transfer_in_flight() {
            self.provisioner.interrupt_transfer(tick.actions);
            self.survival_interrupting = true;
        }
    }

    fn cancel_detached_work_for_survival(&mut self, tick: &mut NativeTick<'_>) {
        let mut cancelled_read = self.journal.take().is_some();
        cancelled_read |= self.journal_drain.take().is_some();
        if let Some(mut reader) = self.custom_reader.take() {
            reader.cancel(tick.actions);
            cancelled_read = true;
        }
        self.custom_read_after = None;
        if cancelled_read {
            self.needs_read = true;
            self.read_after_kill = None;
        }
        if let Some(mut admission) = self.pair_admission.take() {
            admission.cancel(tick.actions);
            self.pair_admitted = false;
        }
        self.pair_admission_since = None;
        self.pair_begin_since = None;
        self.gang_reader.cancel();
    }

    /// Drop the Provisioner's runs for survival, keeping the prayers its
    /// acquisition run raised for the owned prayer cleanup.
    fn cancel_provisioner_for_survival(&mut self) {
        self.prayer_cleanup_owned
            .merge(self.provisioner.prayer_cleanup());
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
        self.provisioner.cancel();
    }

    fn cancel_step_for_survival(&mut self, tick: &mut NativeTick<'_>) {
        self.capture_prayer_cleanup();
        if let Some(mut step) = self.step.take() {
            step.cancel(tick.actions);
        }
        self.cancel_provisioner_for_survival();
        self.last_outcome = None;
        self.cancel_detached_work_for_survival(tick);
        self.advances = false;
        self.attempts = 0;
        self.settling = false;
        self.settle_deadline = Duration::ZERO;
        self.needs_read = true;
        self.progress = None;
        // Survival, not a restart: the step it cancels resumes at its own
        // ordered cursor once progress is read again (`adopt_progress`).
        self.survival_resume = true;
        self.parked_step = None;
        if self.waiting.take().is_some() {
            self.dirty = true;
        }
        self.clear_last_error();
        self.dirty = true;
    }

    fn cancel_prayer_clear_for_survival(&mut self, tick: &mut NativeTick<'_>) {
        if let Some(handle) = self.clear_prayers.take() {
            tick.actions.cancel(handle);
        }
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
    }

    fn begin_survival_click(&mut self, mut args: OneOpArgs, tick: &mut NativeTick<'_>) {
        if !tick.cx.may_continue_this_tick() {
            self.survival_deferred = true;
            return;
        }
        if let Some(close) = OneOpArgs::close_modal_if_open(tick.cx.snapshot()) {
            args = close;
        }
        let kind = args.kind;
        match tick.actions.begin::<OneOp>(args, &mut tick.cx) {
            Ok(handle) => {
                if api::hostlog::enabled(api::hostlog::Category::ScriptTrace) {
                    if let Some(((kind, deadline), snapshot)) = handle
                        .inspect(OneOp::trace_state)
                        .zip(tick.frame().snapshot())
                    {
                        api::host_log!(
                            api::hostlog::Category::ScriptTrace,
                            api::hostlog::Level::Debug,
                            "quester survival op event=begin tick={} kind={kind:?} applied=pending deadline={deadline} player_info={}",
                            tick.cx.evidence().tick,
                            snapshot.gens().player_info
                        );
                    }
                }
                self.survival_action = Some(handle);
                self.survival_deferred = false;
                self.survival.record_sent(kind, &tick.cx);
                self.dirty = true;
            }
            Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            ) => self.survival_deferred = true,
            Err(error) => {
                self.parked = true;
                self.record_failure(error);
                self.dirty = true;
            }
        }
    }

    /// Cancel the work a survival click or park replaces. A park also ends a
    /// settle wait and asks for a fresh read; it can outlast the deadline.
    fn cancel_work_for_survival(&mut self, tick: &mut NativeTick<'_>, park: bool) {
        if self.step.is_some() || park {
            self.cancel_step_for_survival(tick);
        } else if self.provisioner.has_run() {
            self.cancel_provisioner_for_survival();
            self.cancel_detached_work_for_survival(tick);
        } else {
            self.cancel_detached_work_for_survival(tick);
        }
    }

    pub(super) fn poll_survival(&mut self, tick: &mut NativeTick<'_>) {
        let before = self.survival.report();
        let was_parked = self.survival.parked().is_some();
        let (here, here_inside, _) = self.danger_sides(tick);
        if let (Some(here), Some(false)) = (here, here_inside) {
            let scope = self.danger_scope();
            self.poison_stop.record_safe(here, scope);
        }
        let want = self.survival.want(
            &tick.cx,
            crate::survival::step::Upkeep {
                eat_floor: 0,
                hazard: self.selected_hazard.hazard,
            },
        );
        self.warn_undeclared_hazard(tick);
        if was_parked && self.survival.parked().is_none() {
            // The un-park resumes like `Interrupt::Resume`: a fresh read, no
            // step.
            self.needs_read = true;
            self.park_page_ticks = 0;
            self.park_page_seen = false;
            if let Some(stopped) = self.poison_stop.end_stop() {
                tick.output.log(
                    api::hostlog::Level::Info,
                    &format!(
                        "quester poison stop ended: the poison can no longer kill; resuming ({})",
                        stopped.reason
                    ),
                );
                self.dirty = true;
            }
        }
        self.apply_survival_want(want, tick);
        if self.survival.report() != before {
            self.dirty = true;
        }
    }

    pub(super) fn apply_survival_want(
        &mut self,
        want: crate::survival::step::SurvivalWant,
        tick: &mut NativeTick<'_>,
    ) {
        if self.survival_action.is_some() {
            return;
        }
        match want {
            crate::survival::step::SurvivalWant::Nothing => self.release_survival_want(tick),
            crate::survival::step::SurvivalWant::Hold => self.survival_deferred = true,
            crate::survival::step::SurvivalWant::Click(args) => {
                self.cancel_prayer_clear_for_survival(tick);
                if self.guarded_survival_step() || self.survival_transfer_in_flight() {
                    self.defer_survival_want(tick);
                } else {
                    self.cancel_work_for_survival(tick, false);
                    self.begin_survival_click(args, tick);
                }
            }
            crate::survival::step::SurvivalWant::Need(_) if self.poison_stop.busy() => {}
            crate::survival::step::SurvivalWant::Need(need) => {
                if let Some(plan) = self.poison_stop_plan(need, tick) {
                    self.apply_poison_stop(plan, need, tick);
                } else if self.guarded_survival_step() {
                    self.survival_deferred = true;
                } else if self.survival_transfer_in_flight() {
                    self.defer_survival_want(tick);
                } else {
                    self.park_for_survival(need, None, tick);
                }
            }
        }
    }

    /// No survival want is left: a poison stop that ended resumes the step, and
    /// the deferral lifts unless an interruption holds it.
    fn release_survival_want(&mut self, tick: &mut NativeTick<'_>) {
        if self.poison_stop.need_gone() {
            tick.output.log(
                api::hostlog::Level::Info,
                "quester poison stop ended before the stop: the poison can no longer kill; resuming",
            );
            self.needs_read = true;
            self.dirty = true;
        }
        if !self.survival_interrupting {
            self.survival_deferred = false;
        }
    }

    /// The want waits for the guarded or transferring step to finish: an active
    /// transfer is interrupted first.
    fn defer_survival_want(&mut self, tick: &mut NativeTick<'_>) {
        if !self.guarded_survival_step() && self.survival_transfer_in_flight() {
            self.interrupt_survival_transfer(tick);
        }
        self.survival.defer();
        self.survival_deferred = true;
    }

    /// Park on a survival need. A D8 poison stop also records where it
    /// stopped and logs the reason once.
    fn park_for_survival(
        &mut self,
        need: crate::survival::math::SurvivalNeed,
        stopped: Option<super::super::poison_stop::Stopped>,
        tick: &mut NativeTick<'_>,
    ) {
        self.cancel_prayer_clear_for_survival(tick);
        self.cancel_work_for_survival(tick, true);
        self.survival.park(need, &tick.cx);
        self.park_page_ticks = 0;
        self.park_page_seen = false;
        self.park_bound_hp = tick
            .cx
            .condition()
            .map_or(0, |condition| i32::from(condition.hp));
        self.log_hazard_park_bound("edge", tick);
        if let Some(stopped) = stopped {
            tick.output.log(
                api::hostlog::Level::Warn,
                &format!("quester poison stop: {}", stopped.reason),
            );
            self.poison_stop.stop(stopped);
            self.dirty = true;
        }
    }

    /// The player's tile, whether it is inside the stage's danger area, and
    /// whether the running walk step's target is (D8, `poison_stop`).
    pub(super) fn finish_survival_transfer(&mut self, tick: &mut NativeTick<'_>) -> bool {
        if !self.survival_interrupting || self.survival_transfer_in_flight() {
            return false;
        }
        self.survival_interrupting = false;
        if self.step.is_some() {
            self.cancel_step_for_survival(tick);
        } else if self.provisioner.has_run() {
            self.cancel_provisioner_for_survival();
            self.cancel_detached_work_for_survival(tick);
        }
        self.survival_deferred = true;
        true
    }
}
