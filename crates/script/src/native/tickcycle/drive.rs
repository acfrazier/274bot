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
        self.rebase_clock(signals.tick, previous_tick);
        let fresh = if edge {
            self.fresh_animation(signals)
        } else {
            if skipped {
                self.record_serial(signals);
            }
            None
        };
        self.evidence.observe(signals, edge);

        if let Some(step) = self.consume_receipt(signals, policy) {
            return step;
        }
        if let Some(step) = self.drive_guard(signals, policy, skipped) {
            return step;
        }
        self.drive_phase(signals, fresh, edge, policy)
    }

    /// Advance the cycle's clock by the ticks the observed clock moved, rebasing
    /// its evidence and obligations when it moved at all.
    fn rebase_clock(&mut self, tick: u64, previous_tick: u64) {
        let delta = tick.saturating_sub(previous_tick);
        if delta != 0 {
            self.evidence.rebase(delta);
            self.rebase_obligations(delta);
            self.last_tick = tick;
        }
    }

    /// The animation class an edge first shows: one whose serial is new.
    fn fresh_animation(&mut self, signals: &CycleSignals<'_>) -> Option<AnimClass> {
        match signals.anim {
            Some(animation) if animation.serial != self.anim_serial => {
                self.anim_serial = animation.serial;
                Some(animation.class)
            }
            _ => None,
        }
    }

    /// A skipped edge only records the animation serial it shows.
    fn record_serial(&mut self, signals: &CycleSignals<'_>) {
        if let Some(animation) = signals.anim {
            self.anim_serial = animation.serial;
        }
    }

    /// The step a dispatch or checked receipt lands on this tick. A content
    /// refusal arriving with it turns the cycle off instead.
    fn consume_receipt(
        &mut self,
        signals: &CycleSignals<'_>,
        policy: &mut TickPolicy,
    ) -> Option<CycleStep> {
        let step = self
            .consume_dispatch_receipt(signals.receipt, policy)
            .or_else(|| self.consume_checked_receipt(signals.checked_receipt, policy))?;
        if signals.content_refusal {
            policy.disable(OffReason::ContentRefusal);
            return Some(self.off_step(signals.tick, OffReason::ContentRefusal, policy));
        }
        Some(step)
    }

    /// The steps that take precedence over the phase drive: a content refusal,
    /// a skipped edge, a fletch fallback, and an off window.
    fn drive_guard(
        &mut self,
        signals: &CycleSignals<'_>,
        policy: &mut TickPolicy,
        skipped: bool,
    ) -> Option<CycleStep> {
        if signals.content_refusal {
            return Some(self.handle_content_refusal(policy));
        }
        if skipped {
            return Some(self.handle_skipped_edge(signals, policy));
        }
        let off_reason = policy.refresh_off(signals.tick);
        if let Some(step) = self.fletch_step(signals, policy, off_reason) {
            return Some(step);
        }
        off_reason.map(|reason| self.off_step(signals.tick, reason, policy))
    }

    /// A fletch sighting ends a live cycle as lost and starts its fallback;
    /// an idle or native cycle starts the fallback while the window is open.
    fn fletch_step(
        &mut self,
        signals: &CycleSignals<'_>,
        policy: &mut TickPolicy,
        off_reason: Option<OffReason>,
    ) -> Option<CycleStep> {
        if !signals.fletch {
            return None;
        }
        let live = matches!(self.phase, Phase::Sent { .. } | Phase::Armed { .. });
        if live {
            self.end_cycle(Verdict::Lost, CycleReason::Fletch, signals.tick, policy);
            self.start_fallback(signals.tick);
            return Some(self.fallback_step(signals.tick));
        }
        if matches!(self.phase, Phase::Native { .. } | Phase::Idle { .. }) && off_reason.is_none() {
            self.start_fallback(signals.tick);
        }
        None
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
