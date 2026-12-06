//! Driving one tick cycle edge or wake.

use super::*;

impl TickCycle {
    /// Drive one edge or wake without allocation.
    pub(crate) fn drive(
        &mut self,
        signals: &CycleSignals<'_>,
        policy: &mut TickPolicy,
    ) -> CycleStep {
        let previous_tick = self.last_tick;
        let edge = previous_tick.checked_add(1) == Some(signals.tick);
        let skipped = signals.tick > previous_tick && !edge;
        let delta = signals.tick.saturating_sub(previous_tick);
        if delta != 0 {
            self.evidence.rebase(delta);
            self.rebase_obligations(delta);
            self.last_tick = signals.tick;
        }

        let fresh = if edge {
            match signals.anim {
                Some(animation) if animation.serial != self.anim_serial => {
                    self.anim_serial = animation.serial;
                    Some(animation.class)
                }
                _ => None,
            }
        } else if skipped {
            if let Some(animation) = signals.anim {
                self.anim_serial = animation.serial;
            }
            None
        } else {
            None
        };
        self.evidence.observe(signals, edge);

        if let Some(step) = self.consume_dispatch_receipt(signals.receipt, policy) {
            if signals.content_refusal {
                policy.disable(OffReason::ContentRefusal);
                return self.off_step(signals.tick, OffReason::ContentRefusal, policy);
            }
            return step;
        }
        if let Some(step) = self.consume_checked_receipt(signals.checked_receipt, policy) {
            if signals.content_refusal {
                policy.disable(OffReason::ContentRefusal);
                return self.off_step(signals.tick, OffReason::ContentRefusal, policy);
            }
            return step;
        }

        if signals.content_refusal {
            return self.handle_content_refusal(policy);
        }

        if skipped {
            return self.handle_skipped_edge(signals, policy);
        }

        let off_reason = policy.refresh_off(signals.tick);
        if signals.fletch {
            let live = matches!(self.phase, Phase::Sent { .. } | Phase::Armed { .. });
            if live {
                self.end_cycle(Verdict::Lost, CycleReason::Fletch, signals.tick, policy);
                self.start_fallback(signals.tick);
                return self.fallback_step(signals.tick);
            }
            if matches!(self.phase, Phase::Native { .. } | Phase::Idle { .. })
                && off_reason.is_none()
            {
                self.start_fallback(signals.tick);
            }
        }

        if let Some(reason) = off_reason {
            return self.off_step(signals.tick, reason, policy);
        }

        self.drive_phase(signals, fresh, edge, policy)
    }

    /// The consumer calls this only after its emission succeeds.
    pub(crate) fn note_emit(&mut self, tick: u64, step: CycleStep, request_id: u64) {
        let Some(request_id) = NonZeroU64::new(request_id) else {
            return;
        };
        self.last_emit_tick = tick;
        match (step, &mut self.phase) {
            (CycleStep::Batch, Phase::Sent { .. }) => {
                self.pending_batch_id = Some(request_id);
                self.cycle_started_tick = Some(tick);
            }
            (
                CycleStep::Click,
                Phase::Armed {
                    act: ActState::Owed(obligation),
                    ..
                },
            ) if obligation.request_id.is_none() => {
                obligation.request_id = Some(request_id);
            }
            (
                CycleStep::Click,
                Phase::Native {
                    fallback: Some(obligation),
                    ..
                },
            ) if obligation.request_id.is_none() => {
                obligation.request_id = Some(request_id);
            }
            _ => {}
        }
    }

    /// Pause a live cycle for the consumer's existing eat path.
    pub(crate) fn pause(&mut self, policy: &mut TickPolicy) {
        let old = self.phase;
        let (mut pending, fallback) = match old {
            Phase::Native {
                pending, fallback, ..
            }
            | Phase::Idle {
                pending, fallback, ..
            } => (pending, fallback.filter(Obligation::asked)),
            _ => (None, None),
        };
        if matches!(old, Phase::Sent { .. } | Phase::Armed { .. }) {
            self.record_cycle(policy, Verdict::Paused, CycleReason::Paused, self.last_tick);
            if let Phase::Armed {
                act: ActState::Owed(obligation),
                ..
            } = old
            {
                if obligation.asked() {
                    pending = Some(obligation);
                }
            }
        }
        self.phase = Phase::Native {
            roll_due: None,
            fallback,
            pending,
        };
    }

}
