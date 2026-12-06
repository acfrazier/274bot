//! Engagement of the combat machine: starting or re-starting a fight, and settling the report
//! that ends one.
use super::super::super::compile::{StepContext, StepOutcome};
use super::*;
use crate::combat::{AbortReason, Target};
use crate::native::WalkAttempt;
use std::task::Poll;

impl CombatRun {
    /// Mirror the live attempt's stand-approach count. The run outlives one
    /// fight attempt: a kill-budget end starts the next attempt from this
    /// count, so the three-failure bound is the step's, not the attempt's.
    pub(super) fn observe_stand_walks(&mut self) {
        let Some(Action::Combat(handle)) = self.action.as_ref() else {
            return;
        };
        if let Some(failures) = handle.inspect(|machine| machine.stand_walk_failures()) {
            self.stand_walk_failures = failures;
        }
    }

    pub(super) fn capture_prayer_cleanup(&mut self) {
        match self.action.as_ref() {
            Some(Action::Combat(handle)) => {
                self.raised_prayers = handle.prayer_cleanup();
            }
            Some(Action::AbortHold(handle)) => {
                self.raised_prayers.merge(handle.machine_prayer_cleanup());
            }
            _ => {}
        }
    }

    pub(super) fn begin_combat(&mut self, cx: &mut StepContext<'_, '_>) -> Result<(), ActionError> {
        self.finish_target_index = None;
        self.finish_ticks_elapsed = 0;
        self.finish_last_tick = None;
        let handle = cx.tick.actions.begin::<Combat>(
            (
                Arc::clone(&self.request),
                Arc::clone(&self.tables),
                cx.tick
                    .pvp_globals
                    .unwrap_or_else(crate::native::PvpGlobals::fail_closed),
            ),
            &mut cx.tick.cx,
        )?;
        handle.seed_stand_walk_failures(self.stand_walk_failures);
        self.phase = Phase::Combat;
        self.action = Some(Action::Combat(handle));
        Ok(())
    }

    /// A fight report ends the current attempt: a kill goes to loot or the finish, a non-kill end
    /// re-engages within its budget, and an abort starts the abort walk.
    pub(super) fn on_combat_report(
        &mut self,
        report: CombatReport,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.action = None;
        self.raised_prayers = RaisedPrayers::empty();
        if matches!(report.end, CombatEnd::Killed) {
            self.kills = self.kills.saturating_add(1);
        }
        self.last_report = Some(report);
        self.refresh_outcome();
        self.trace_event = Some(StepTraceEvent::CombatSubOperationEnd {
            target: self.request.target.clone(),
            end: report.end,
        });
        match report.end {
            // A configured finish owns the post-kill dialogue; other runs proceed
            // to loot only after the combat machine reports `Killed`
            // (design-combat.md §2.3, §5; combat-s3a-ReviewCombatFable.md F5).
            CombatEnd::Killed if self.finish.is_some() => {
                self.enter_finish_wait(cx.tick.cx.evidence().tick);
                Poll::Pending
            }
            CombatEnd::Killed => self.enter_loot(cx),
            CombatEnd::TargetGone => self.on_target_gone(cx),
            CombatEnd::NoTarget | CombatEnd::Budget => {
                if self.ends_instead_of_reengaging(cx) {
                    self.finish(cx)
                } else {
                    self.rebegin_after_nonkill(cx, false)
                }
            }
            CombatEnd::Died => self.finish(cx),
            CombatEnd::Aborted(AbortReason::Unattackable)
                if matches!(&self.request.target, Target::Attacker { .. })
                    && has_live_attacker(&cx.tick.cx.snapshot(), &self.tables) != Some(true) =>
            {
                // Preserve the caller-owned walk-out when no live attacker
                // remains; otherwise use the same guarded escape as other aborts.
                self.finish(cx)
            }
            CombatEnd::Aborted(_) => {
                self.abort_escape = AbortEscape::new();
                self.abort_recovery = WalkRecovery::new(ABORT_WALK_ALTERNATIVES);
                self.begin_abort_safety_walk(report, WalkAttempt::Initial, cx)
            }
        }
    }

    /// True when no until, win or until-drop condition remains to re-engage for, or when one of
    /// them is already satisfied: the step ends instead of re-engaging.
    pub(super) fn ends_instead_of_reengaging(&self, cx: &StepContext<'_, '_>) -> bool {
        (self.until.is_none() && self.win.is_none() && self.until_drop.is_none())
            || self.should_stop(cx)
    }

    /// The target left its place: the step returns to its stand and re-engages from there, within
    /// the non-kill budget.
    pub(super) fn on_target_gone(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if self.ends_instead_of_reengaging(cx) {
            return self.finish(cx);
        }
        if !self.reserve_nonkill_reengagement() {
            return self.reengagement_budget_failure();
        }
        let Some(stand) = self.request.stand else {
            return self.rebegin_combat(cx, true);
        };
        self.return_recovery.reset();
        match self.begin_return_to_stand(stand, WalkAttempt::Initial, cx) {
            Ok(()) => Poll::Pending,
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    pub(super) fn outcome_for(
        report: CombatReport,
        target_gone_restarts: u8,
        kills: u32,
    ) -> StepOutcome {
        StepOutcome {
            progress: None,
            evidence: report.evidence,
            receipt: Some(Arc::new(CombatReceipt {
                report,
                target_gone_restarts,
                kills,
            })),
        }
    }

    pub(super) fn refresh_outcome(&mut self) {
        let Some(report) = self.last_report else {
            self.last_outcome = None;
            return;
        };
        self.last_outcome = Some(Self::outcome_for(
            report,
            self.target_gone_restarts,
            self.kills,
        ));
    }

    pub(super) fn rebegin_combat(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        target_gone: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match self.begin_combat(cx) {
            Ok(()) => {
                if target_gone {
                    self.target_gone_restarts = self.target_gone_restarts.saturating_add(1);
                    self.refresh_outcome();
                }
                Poll::Pending
            }
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    pub(super) fn reserve_nonkill_reengagement(&mut self) -> bool {
        if self.nonkill_reengagements >= self.reengage_budget {
            return false;
        }
        self.nonkill_reengagements += 1;
        true
    }

    pub(super) fn rebegin_after_nonkill(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        target_gone: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if !self.reserve_nonkill_reengagement() {
            return self.reengagement_budget_failure();
        }
        self.rebegin_combat(cx, target_gone)
    }

    pub(super) fn reengagement_budget_failure(&self) -> Poll<Result<StepOutcome, ActionError>> {
        let detail = self.last_report.as_ref().map_or_else(
            || "combat re-engagement budget exhausted without a report".to_owned(),
            |report| format!("combat re-engagement budget exhausted; last report: {report:?}"),
        );
        Poll::Ready(Err(ActionError::Failed(Arc::from(detail))))
    }
}
