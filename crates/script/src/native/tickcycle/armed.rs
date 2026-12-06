//! The armed roll and act drive of one tick cycle.

use super::phases::{is_rolled, ArmedRoll, RollFacts};
use super::*;

impl TickCycle {
    pub(super) fn drive_armed(
        &mut self,
        signals: &CycleSignals<'_>,
        fresh: Option<AnimClass>,
        edge: bool,
        carry: ArmedCarry,
        policy: &mut TickPolicy,
    ) -> CycleStep {
        let tick = signals.tick;
        if let Some(step) = self.armed_continuing_slip(carry, tick, policy) {
            return step;
        }
        if edge && tick == carry.roll_due {
            if let Some(step) = self.armed_predicted_roll(signals, fresh, carry, policy) {
                return step;
            }
        }
        if !edge
            && tick == carry.roll_due
            && (carry.null_edge || self.evidence.product_contains(carry.roll_due, tick))
            && (self.evidence.success(carry.roll_due, tick)
                || self.evidence.product_contains(carry.roll_due, tick))
        {
            return self.finish_unobserved_roll(signals, tick, carry.late, carry.act, policy);
        }
        if edge && tick == carry.roll_due.saturating_add(1) {
            if let Some(step) = self.armed_bounded_roll(signals, fresh, carry, policy) {
                return step;
            }
        }
        if let Some(step) = self.armed_act_expired(carry, tick, edge, policy) {
            return step;
        }
        self.phase = Phase::Armed {
            armed: carry.armed,
            roll_due: carry.roll_due,
            act: carry.act,
            late: carry.late,
            null_edge: carry.null_edge,
        };
        self.service_act(tick, edge, policy)
    }

    /// A continuing act first observed after its landing edge is ambiguous.
    /// If a recovered Act receipt already resolved the one click obligation,
    /// that late line cannot justify asking for another recovery click.
    fn armed_continuing_slip(
        &mut self,
        carry: ArmedCarry,
        tick: u64,
        policy: &mut TickPolicy,
    ) -> Option<CycleStep> {
        if self.spec.shape == Shape::Continuing
            && !carry.late
            && tick > carry.armed
            && self.evidence.contains_act(tick, tick)
            && !self.evidence.contains_act(carry.armed, tick)
        {
            self.end_cycle(Verdict::Slip, CycleReason::LateAct, tick, policy);
            self.start_fallback(tick);
            return Some(self.fallback_step(tick));
        }
        None
    }

    /// The roll due on this edge: a landed roll settles the cycle, a null edge
    /// waits for its unobserved roll, and a predicted roll records its verdict.
    fn armed_predicted_roll(
        &mut self,
        signals: &CycleSignals<'_>,
        fresh: Option<AnimClass>,
        carry: ArmedCarry,
        policy: &mut TickPolicy,
    ) -> Option<CycleStep> {
        let tick = signals.tick;
        let success = self.spec.depletes
            && fresh == Some(AnimClass::Null)
            && self.evidence.success(tick, tick);
        if is_rolled(
            fresh,
            RollFacts {
                act_line: self.evidence.contains_act(tick, tick),
                success,
            },
        ) {
            let reason = if carry.late {
                Self::late_slip_reason(self.spec.shape)
            } else {
                CycleReason::OnSchedule
            };
            return Some(self.finish_armed_roll(
                signals,
                tick,
                ArmedRoll {
                    late: carry.late,
                    success,
                },
                reason,
                policy,
            ));
        }
        if fresh == Some(AnimClass::Null) && !success {
            self.phase = Phase::Armed {
                armed: carry.armed,
                roll_due: carry.roll_due,
                act: carry.act,
                late: carry.late,
                null_edge: true,
            };
            return Some(CycleStep::Wait);
        }
        if self.spec.roll_signal != RollSignal::Always && !signals.menu_open {
            let (verdict, reason) = self.late_verdict(carry.late, CycleReason::PredictedRoll);
            self.record_cycle(policy, verdict, reason, tick);
            let unstable = policy.refresh_off(tick).is_some();
            self.settle_native(carry.act);
            if unstable {
                return Some(CycleStep::Native(OffReason::UnstableTiming));
            }
            if carry.late && self.spec.shape == Shape::Continuing {
                return Some(CycleStep::Wait);
            }
            return Some(self.start_batch(signals, true, policy));
        }
        None
    }

    /// The roll due one tick after its window: a landed roll is late, a roll
    /// still in the product is recorded, and a missing Always roll loses the cycle.
    fn armed_bounded_roll(
        &mut self,
        signals: &CycleSignals<'_>,
        fresh: Option<AnimClass>,
        carry: ArmedCarry,
        policy: &mut TickPolicy,
    ) -> Option<CycleStep> {
        let tick = signals.tick;
        let success = self.spec.depletes
            && fresh == Some(AnimClass::Null)
            && self.evidence.success(tick, tick);
        if is_rolled(
            fresh,
            RollFacts {
                act_line: self.evidence.contains_act(tick, tick),
                success,
            },
        ) {
            return Some(self.finish_armed_roll(
                signals,
                tick,
                ArmedRoll {
                    late: true,
                    success,
                },
                CycleReason::LateRoll,
                policy,
            ));
        }
        if self.evidence.product_contains(carry.roll_due, tick) {
            let (verdict, reason) = self.late_verdict(carry.late, CycleReason::BoundedRoll);
            self.record_cycle(policy, verdict, reason, tick);
            if carry.late && self.spec.shape == Shape::Ending {
                self.start_fallback(tick);
                return Some(self.fallback_step(tick));
            }
            self.settle_native(carry.act);
            return Some(CycleStep::Wait);
        }
        if self.spec.roll_signal == RollSignal::Always {
            self.end_cycle(Verdict::Lost, CycleReason::MissingRoll, tick, policy);
            self.start_fallback(tick);
            return Some(self.fallback_step(tick));
        }
        None
    }

    /// An owed act whose window closed on this edge ends the cycle as failed.
    fn armed_act_expired(
        &mut self,
        carry: ArmedCarry,
        tick: u64,
        edge: bool,
        policy: &mut TickPolicy,
    ) -> Option<CycleStep> {
        if let ActState::Owed(obligation) = carry.act {
            if obligation.expired() && edge {
                self.end_cycle(Verdict::Lost, CycleReason::ActFailed, tick, policy);
                self.start_fallback(tick);
                return Some(self.fallback_step(tick));
            }
        }
        None
    }

    /// The phase after a roll settles: native, with no roll due, no fallback
    /// and the act carried as pending when it was asked.
    fn settle_native(&mut self, act: ActState) {
        self.phase = Phase::Native {
            roll_due: None,
            fallback: None,
            pending: self.asked_act(act),
        };
    }

    /// A roll that did not land on schedule: a late one slips, an on-time one
    /// is recorded as unobserved under `unobserved`.
    fn late_verdict(&self, late: bool, unobserved: CycleReason) -> (Verdict, CycleReason) {
        if late {
            (Verdict::Slip, Self::late_slip_reason(self.spec.shape))
        } else {
            (Verdict::Unobserved, unobserved)
        }
    }
}
