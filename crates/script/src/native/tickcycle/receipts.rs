//! Receipt consumption, refusals and skipped-edge handling for a tick cycle.

use super::*;

impl TickCycle {
    pub(super) fn rebase_obligations(&mut self, delta: u64) {
        if delta > 127 {
            return;
        }
        let count = delta as u8;
        match &mut self.phase {
            Phase::Native {
                fallback, pending, ..
            }
            | Phase::Idle {
                fallback, pending, ..
            } => {
                for obligation in [fallback, pending].into_iter().flatten() {
                    for _ in 0..count {
                        obligation.rebase();
                    }
                }
            }
            Phase::Armed {
                act: ActState::Owed(obligation),
                ..
            } => {
                for _ in 0..count {
                    obligation.rebase();
                }
            }
            _ => {}
        }
    }

    pub(super) fn consume_dispatch_receipt(
        &mut self,
        receipt: Option<(u64, &ServerOrderedDispatch)>,
        policy: &mut TickPolicy,
    ) -> Option<CycleStep> {
        let (dispatch_tick, receipt) = receipt?;
        if self.pending_batch_id != NonZeroU64::new(receipt.request_id) {
            return None;
        }
        self.pending_batch_id = None;
        policy.add_wire_events(receipt.wire_events);
        if matches!(self.phase, Phase::Sent { .. }) && receipt.dispatched_prefix <= 1 {
            let reason = if receipt.dispatched_prefix == 0 {
                CycleReason::HostRefused
            } else {
                CycleReason::LoneOpener
            };
            self.end_cycle(Verdict::Lost, reason, dispatch_tick, policy);
            self.start_fallback(self.last_tick);
            return Some(self.fallback_step(self.last_tick));
        }
        None
    }

    pub(super) fn consume_checked_receipt(
        &mut self,
        checked: Option<(u64, bool)>,
        policy: &mut TickPolicy,
    ) -> Option<CycleStep> {
        let (request_id, accepted) = checked?;
        let request_id = NonZeroU64::new(request_id)?;
        match self.phase {
            Phase::Armed {
                act: ActState::Owed(obligation),
                ..
            } if obligation.request_id == Some(request_id) => {
                self.consume_armed_act(obligation, accepted, policy)
            }
            Phase::Native {
                fallback: Some(obligation),
                ..
            }
            | Phase::Idle {
                fallback: Some(obligation),
                ..
            } if obligation.request_id == Some(request_id) => {
                self.consume_fallback_receipt(obligation.kind, accepted, policy)
            }
            Phase::Native {
                pending: Some(obligation),
                ..
            }
            | Phase::Idle {
                pending: Some(obligation),
                ..
            } if obligation.request_id == Some(request_id) => {
                self.consume_pending_receipt(accepted, policy)
            }
            _ => None,
        }
    }

    /// The checked receipt of an armed act. An accepted continuing Act is only
    /// a recovered host click, so it marks the cycle late; a refused one ends
    /// the cycle as failed and starts its fallback.
    fn consume_armed_act(
        &mut self,
        obligation: Obligation,
        accepted: bool,
        policy: &mut TickPolicy,
    ) -> Option<CycleStep> {
        if accepted {
            policy.add_wire_events(2);
            // A continuing Act is only a recovered host click: its receipt
            // cannot prove the original terminal row executed in time.
            let recovered_act =
                self.spec.shape == Shape::Continuing && obligation.kind == ObligationKind::Act;
            if let Phase::Armed { act, late, .. } = &mut self.phase {
                *act = ActState::Done;
                *late = *late || recovered_act;
            }
            None
        } else {
            self.end_cycle(
                Verdict::Lost,
                CycleReason::ActFailed,
                self.last_tick,
                policy,
            );
            if let Phase::Native { pending, .. } = &mut self.phase {
                *pending = None;
            }
            self.start_fallback(self.last_tick);
            Some(self.fallback_step(self.last_tick))
        }
    }

    /// The checked receipt of a fallback click: a fallback's own outcome is
    /// counted, and the fallback obligation is cleared either way.
    fn consume_fallback_receipt(
        &mut self,
        kind: ObligationKind,
        accepted: bool,
        policy: &mut TickPolicy,
    ) -> Option<CycleStep> {
        if kind == ObligationKind::Fallback {
            if accepted {
                policy.add_wire_events(2);
                policy.stats.fallback_clicks = policy.stats.fallback_clicks.saturating_add(1);
            } else {
                policy.stats.fallback_failed = policy.stats.fallback_failed.saturating_add(1);
            }
        }
        match &mut self.phase {
            Phase::Native { fallback, .. } | Phase::Idle { fallback, .. } => *fallback = None,
            _ => unreachable!(),
        }
        None
    }

    /// The checked receipt of a pending act: an accepted one counts its wire
    /// events, and the pending obligation is cleared either way.
    fn consume_pending_receipt(
        &mut self,
        accepted: bool,
        policy: &mut TickPolicy,
    ) -> Option<CycleStep> {
        if accepted {
            policy.add_wire_events(2);
        }
        match &mut self.phase {
            Phase::Native { pending, .. } | Phase::Idle { pending, .. } => *pending = None,
            _ => unreachable!(),
        }
        None
    }

    pub(super) fn handle_content_refusal(&mut self, policy: &mut TickPolicy) -> CycleStep {
        let tick = self.last_tick;
        let live = matches!(self.phase, Phase::Sent { .. } | Phase::Armed { .. });
        if live {
            self.end_cycle(Verdict::Lost, CycleReason::ContentRefusal, tick, policy);
            self.start_fallback(tick);
        } else if let Phase::Native {
            roll_due, fallback, ..
        } = &mut self.phase
        {
            *roll_due = None;
            *fallback = fallback.filter(Obligation::asked);
        }
        policy.disable(OffReason::ContentRefusal);
        self.off_step(tick, OffReason::ContentRefusal, policy)
    }

    pub(super) fn handle_skipped_edge(
        &mut self,
        signals: &CycleSignals<'_>,
        policy: &mut TickPolicy,
    ) -> CycleStep {
        let tick = signals.tick;
        match self.phase {
            Phase::Sent { .. } => {
                self.phase = Phase::Native {
                    roll_due: None,
                    fallback: None,
                    pending: None,
                };
                self.record_cycle(policy, Verdict::Unobserved, CycleReason::SkippedEdge, tick);
            }
            Phase::Armed { act, .. } => {
                let pending = match act {
                    ActState::Owed(obligation) if obligation.asked() => Some(obligation),
                    _ => None,
                };
                self.phase = Phase::Native {
                    roll_due: None,
                    fallback: None,
                    pending,
                };
                self.record_cycle(policy, Verdict::Unobserved, CycleReason::SkippedEdge, tick);
            }
            Phase::Native {
                fallback, pending, ..
            } => {
                let fallback = match fallback {
                    Some(obligation) if obligation.asked() => Some(obligation),
                    Some(_) => {
                        policy.stats.fallback_failed =
                            policy.stats.fallback_failed.saturating_add(1);
                        None
                    }
                    None => None,
                };
                self.phase = Phase::Native {
                    roll_due: None,
                    fallback,
                    pending,
                };
            }
            Phase::Idle { .. } => {
                // A proven depleting outcome stays idle while the runner walks
                // to a replacement; only a live cycle is unobserved on a skip.
            }
        }

        // The higher-priority skipped-edge disposition does not hide a fletch
        // from an unresolved Asked action. Preserve it and create one recovery.
        if signals.fletch && self.has_asked_obligation() {
            self.start_fallback(tick);
            return self.fallback_step(tick);
        }
        CycleStep::Wait
    }

    pub(super) fn has_asked_obligation(&self) -> bool {
        self.checked_request_id().is_some()
    }

    pub(super) fn off_step(
        &mut self,
        tick: u64,
        reason: OffReason,
        policy: &mut TickPolicy,
    ) -> CycleStep {
        if let Some(step) = self.service_fallback(tick, policy) {
            return step;
        }
        CycleStep::Native(reason)
    }
}
