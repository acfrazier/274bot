//! Per-phase drive, rolls, batches, fallbacks and cycle recording.

use super::*;

impl TickCycle {
    pub(super) fn drive_phase(
        &mut self,
        signals: &CycleSignals<'_>,
        fresh: Option<AnimClass>,
        edge: bool,
        policy: &mut TickPolicy,
    ) -> CycleStep {
        let tick = signals.tick;
        match self.phase {
            Phase::Native {
                roll_due,
                fallback,
                pending,
            } => self.drive_native(
                signals,
                fresh,
                edge,
                NativeCarry {
                    roll_due,
                    fallback,
                    pending,
                },
                policy,
            ),
            Phase::Idle { .. } => self.drive_idle(signals, policy),
            Phase::Sent {
                sent,
                blind,
                mut null_edge,
            } => {
                if !edge
                    && tick == sent.saturating_add(1)
                    && self.spec.delay_drop
                    && null_edge
                    && self.evidence.success(tick, tick)
                {
                    self.record_cycle(policy, Verdict::Delayed, CycleReason::Delayed, tick);
                    self.phase = Phase::Idle {
                        since: tick,
                        fallback: None,
                        pending: None,
                    };
                    return self.drive_idle(signals, policy);
                }
                if edge && tick == sent.saturating_add(1) {
                    let act_evidence =
                        self.spec.act_silent || self.evidence.contains_act(tick, tick);
                    if is_landing(fresh, act_evidence) {
                        let act = match self.spec.shape {
                            Shape::Ending => {
                                ActState::Owed(Obligation::due(ObligationKind::EndingClick, 1, 1))
                            }
                            Shape::Continuing if act_evidence => {
                                if self.spec.act_silent {
                                    ActState::Assumed
                                } else {
                                    ActState::Done
                                }
                            }
                            Shape::Continuing => ActState::Owed(Obligation::due(
                                ObligationKind::Act,
                                0,
                                1i8.saturating_sub(self.spec.act_min_d.min(i8::MAX as u8) as i8),
                            )),
                        };
                        self.phase = Phase::Armed {
                            armed: tick,
                            roll_due: tick.saturating_add(2),
                            act,
                            late: false,
                            null_edge: false,
                        };
                        return self.service_act(tick, edge, policy);
                    }
                    if self.spec.delay_drop && fresh == Some(AnimClass::Null) {
                        if self.evidence.success(tick, tick) {
                            self.record_cycle(policy, Verdict::Delayed, CycleReason::Delayed, tick);
                            self.phase = Phase::Idle {
                                since: tick,
                                fallback: None,
                                pending: None,
                            };
                            return self.drive_idle(signals, policy);
                        }
                        null_edge = true;
                    }
                    self.phase = Phase::Sent {
                        sent,
                        blind,
                        null_edge,
                    };
                    return CycleStep::Wait;
                }

                if edge && tick == sent.saturating_add(2) {
                    if is_late_landing(
                        self.spec.shape,
                        fresh,
                        self.evidence.contains_act(tick, tick),
                    ) {
                        if self.spec.shape == Shape::Continuing {
                            self.end_cycle(Verdict::Slip, CycleReason::LateBatch, tick, policy);
                            self.start_fallback(tick);
                            return self.fallback_step(tick);
                        }
                        self.phase = Phase::Armed {
                            armed: tick,
                            roll_due: tick.saturating_add(2),
                            act: ActState::Owed(Obligation::due(ObligationKind::EndingClick, 1, 1)),
                            late: true,
                            null_edge: false,
                        };
                        return CycleStep::Wait;
                    }
                    self.end_cycle(Verdict::Lost, CycleReason::NoLanding, tick, policy);
                    self.start_fallback(tick);
                    return self.fallback_step(tick);
                }
                CycleStep::Wait
            }
            Phase::Armed {
                armed,
                roll_due,
                act,
                late,
                null_edge,
            } => self.drive_armed(
                signals,
                fresh,
                edge,
                ArmedCarry {
                    armed,
                    roll_due,
                    act,
                    late,
                    null_edge,
                },
                policy,
            ),
        }
    }

    pub(super) fn drive_idle(
        &mut self,
        signals: &CycleSignals<'_>,
        policy: &mut TickPolicy,
    ) -> CycleStep {
        if signals.target_ready && !signals.menu_open && self.checked_request_id().is_none() {
            self.start_batch(signals, false, policy)
        } else {
            CycleStep::Wait
        }
    }

    pub(super) fn drive_native(
        &mut self,
        signals: &CycleSignals<'_>,
        fresh: Option<AnimClass>,
        edge: bool,
        carry: NativeCarry,
        policy: &mut TickPolicy,
    ) -> CycleStep {
        let NativeCarry {
            mut roll_due,
            mut fallback,
            pending,
        } = carry;
        let tick = signals.tick;
        let pending_asked = pending.is_some_and(|obligation| obligation.asked())
            || fallback.is_some_and(|obligation| obligation.asked());
        let success = fresh == Some(AnimClass::Null)
            && self.spec.depletes
            && self.evidence.success(tick, tick);
        let rolled = is_rolled(
            fresh,
            RollFacts {
                act_line: self.evidence.contains_act(tick, tick),
                success,
            },
        );

        if fallback.is_some_and(|obligation| obligation.is_due_now()) && edge && rolled {
            fallback = None;
        }

        if edge {
            if let Some(due) = roll_due {
                if rolled && tick <= due {
                    if self.spec.depletes && success {
                        self.phase = Phase::Idle {
                            since: tick,
                            fallback: fallback.filter(Obligation::asked),
                            pending,
                        };
                        return self.drive_idle(signals, policy);
                    }
                    if !signals.menu_open && !pending_asked {
                        self.phase = Phase::Native {
                            roll_due: None,
                            fallback,
                            pending,
                        };
                        if fallback.is_some_and(|obligation| obligation.is_due_now()) {
                            return self.fallback_step(tick);
                        }
                        return self.start_batch(signals, false, policy);
                    }
                    self.phase = Phase::Native {
                        roll_due: None,
                        fallback,
                        pending,
                    };
                    return self
                        .service_fallback(tick, policy)
                        .unwrap_or(CycleStep::Wait);
                }
                if tick == due
                    && !rolled
                    && self.spec.roll_signal != RollSignal::Always
                    && !signals.menu_open
                    && !pending_asked
                {
                    self.phase = Phase::Native {
                        roll_due: None,
                        fallback,
                        pending,
                    };
                    if fallback.is_some_and(|obligation| obligation.is_due_now()) {
                        return self.fallback_step(tick);
                    }
                    return self.start_batch(signals, true, policy);
                }
                if tick == due && !rolled && self.spec.roll_signal == RollSignal::Always {
                    roll_due = None;
                }
                if tick > due && !rolled {
                    roll_due = None;
                }
            } else if rolled {
                if self.spec.depletes && success {
                    self.phase = Phase::Idle {
                        since: tick,
                        fallback: fallback.filter(Obligation::asked),
                        pending,
                    };
                    return self.drive_idle(signals, policy);
                }
                if !signals.menu_open && !pending_asked {
                    self.phase = Phase::Native {
                        roll_due: None,
                        fallback,
                        pending,
                    };
                    if fallback.is_some_and(|obligation| obligation.is_due_now()) {
                        return self.fallback_step(tick);
                    }
                    return self.start_batch(signals, false, policy);
                }
            }

            if fresh == Some(AnimClass::Cast) {
                roll_due =
                    Some(tick.saturating_add(u64::from(self.spec.native_arm.saturating_sub(1))));
            }
        }

        self.phase = Phase::Native {
            roll_due,
            fallback,
            pending,
        };
        if let Some(step) = self.service_fallback(tick, policy) {
            return step;
        }
        CycleStep::Wait
    }

    pub(super) fn drive_armed(
        &mut self,
        signals: &CycleSignals<'_>,
        fresh: Option<AnimClass>,
        edge: bool,
        carry: ArmedCarry,
        policy: &mut TickPolicy,
    ) -> CycleStep {
        let ArmedCarry {
            armed,
            roll_due,
            mut act,
            late,
            mut null_edge,
        } = carry;
        let tick = signals.tick;

        // A continuing act first observed after its landing edge is ambiguous.
        // If a recovered Act receipt already resolved the one click obligation,
        // that late line cannot justify asking for another recovery click.
        if self.spec.shape == Shape::Continuing
            && !late
            && tick > armed
            && self.evidence.contains_act(tick, tick)
            && !self.evidence.contains_act(armed, tick)
        {
            self.end_cycle(Verdict::Slip, CycleReason::LateAct, tick, policy);
            self.start_fallback(tick);
            return self.fallback_step(tick);
        }

        if edge && tick == roll_due {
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
                return self.finish_armed_roll(
                    signals,
                    tick,
                    ArmedRoll { late, success },
                    if late {
                        Self::late_slip_reason(self.spec.shape)
                    } else {
                        CycleReason::OnSchedule
                    },
                    policy,
                );
            }
            if fresh == Some(AnimClass::Null) && !success {
                null_edge = true;
                self.phase = Phase::Armed {
                    armed,
                    roll_due,
                    act,
                    late,
                    null_edge,
                };
                return CycleStep::Wait;
            }
            if self.spec.roll_signal != RollSignal::Always && !signals.menu_open {
                let (verdict, reason) = if late {
                    (Verdict::Slip, Self::late_slip_reason(self.spec.shape))
                } else {
                    (Verdict::Unobserved, CycleReason::PredictedRoll)
                };
                self.record_cycle(policy, verdict, reason, tick);
                if policy.refresh_off(tick).is_some() {
                    self.phase = Phase::Native {
                        roll_due: None,
                        fallback: None,
                        pending: self.asked_act(act),
                    };
                    return CycleStep::Native(OffReason::UnstableTiming);
                }
                self.phase = Phase::Native {
                    roll_due: None,
                    fallback: None,
                    pending: self.asked_act(act),
                };
                if late && self.spec.shape == Shape::Continuing {
                    return CycleStep::Wait;
                }
                return self.start_batch(signals, true, policy);
            }
        }

        if !edge
            && tick == roll_due
            && (null_edge || self.evidence.product_contains(roll_due, tick))
            && (self.evidence.success(roll_due, tick)
                || self.evidence.product_contains(roll_due, tick))
        {
            return self.finish_unobserved_roll(signals, tick, late, act, policy);
        }

        if edge && tick == roll_due.saturating_add(1) {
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
                return self.finish_armed_roll(
                    signals,
                    tick,
                    ArmedRoll {
                        late: true,
                        success,
                    },
                    CycleReason::LateRoll,
                    policy,
                );
            }
            if self.evidence.product_contains(roll_due, tick) {
                let (verdict, reason) = if late {
                    (Verdict::Slip, Self::late_slip_reason(self.spec.shape))
                } else {
                    (Verdict::Unobserved, CycleReason::BoundedRoll)
                };
                self.record_cycle(policy, verdict, reason, tick);
                if late && self.spec.shape == Shape::Ending {
                    self.start_fallback(tick);
                    return self.fallback_step(tick);
                }
                self.phase = Phase::Native {
                    roll_due: None,
                    fallback: None,
                    pending: self.asked_act(act),
                };
                return CycleStep::Wait;
            }
            if self.spec.roll_signal == RollSignal::Always {
                self.end_cycle(Verdict::Lost, CycleReason::MissingRoll, tick, policy);
                self.start_fallback(tick);
                return self.fallback_step(tick);
            }
        }

        if let ActState::Owed(obligation) = act {
            if obligation.expired() && edge {
                self.end_cycle(Verdict::Lost, CycleReason::ActFailed, tick, policy);
                self.start_fallback(tick);
                return self.fallback_step(tick);
            }
            act = ActState::Owed(obligation);
        }
        self.phase = Phase::Armed {
            armed,
            roll_due,
            act,
            late,
            null_edge,
        };
        self.service_act(tick, edge, policy)
    }

    pub(super) fn finish_unobserved_roll(
        &mut self,
        signals: &CycleSignals<'_>,
        tick: u64,
        late: bool,
        act: ActState,
        policy: &mut TickPolicy,
    ) -> CycleStep {
        self.record_cycle(
            policy,
            if late {
                Verdict::Slip
            } else {
                Verdict::Unobserved
            },
            if late {
                Self::late_slip_reason(self.spec.shape)
            } else {
                CycleReason::BoundedRoll
            },
            tick,
        );
        if policy.refresh_off(tick).is_some() {
            self.phase = Phase::Native {
                roll_due: None,
                fallback: None,
                pending: self.asked_act(act),
            };
            return CycleStep::Native(OffReason::UnstableTiming);
        }
        if self.spec.depletes && self.evidence.success(tick, tick) {
            self.phase = Phase::Idle {
                since: tick,
                fallback: None,
                pending: self.asked_act(act),
            };
            return self.drive_idle(signals, policy);
        }
        self.phase = Phase::Native {
            roll_due: None,
            fallback: None,
            pending: self.asked_act(act),
        };
        if late && self.spec.shape == Shape::Continuing {
            return CycleStep::Wait;
        }
        if !signals.menu_open {
            return self.start_batch(signals, true, policy);
        }
        CycleStep::Wait
    }

    pub(super) fn finish_armed_roll(
        &mut self,
        signals: &CycleSignals<'_>,
        tick: u64,
        roll: ArmedRoll,
        reason: CycleReason,
        policy: &mut TickPolicy,
    ) -> CycleStep {
        let ArmedRoll { late, success } = roll;
        let pending = match self.phase {
            Phase::Armed { act, .. } => self.asked_act(act),
            _ => None,
        };
        self.record_cycle(
            policy,
            if late {
                Verdict::Slip
            } else {
                Verdict::Verified
            },
            reason,
            tick,
        );
        if let Some(reason) = policy.refresh_off(tick) {
            self.phase = Phase::Native {
                roll_due: None,
                fallback: None,
                pending,
            };
            return CycleStep::Native(reason);
        }
        if self.spec.depletes && success {
            self.phase = Phase::Idle {
                since: tick,
                fallback: None,
                pending,
            };
            return self.drive_idle(signals, policy);
        }
        self.phase = Phase::Native {
            roll_due: None,
            fallback: None,
            pending,
        };
        if signals.menu_open {
            CycleStep::Wait
        } else {
            self.start_batch(signals, false, policy)
        }
    }

    pub(super) fn service_act(
        &mut self,
        tick: u64,
        edge: bool,
        _policy: &mut TickPolicy,
    ) -> CycleStep {
        match self.phase {
            Phase::Armed {
                act: ActState::Owed(obligation),
                ..
            } if obligation.is_due_now()
                && (obligation.kind != ObligationKind::EndingClick || edge)
                && self.last_emit_tick != tick =>
            {
                CycleStep::Click
            }
            _ => CycleStep::Wait,
        }
    }

    pub(super) fn fallback_step(&mut self, tick: u64) -> CycleStep {
        match self.phase {
            Phase::Native {
                fallback: Some(obligation),
                ..
            } if obligation.is_due_now() && self.last_emit_tick != tick => CycleStep::Click,
            _ => CycleStep::Wait,
        }
    }

    pub(super) fn service_fallback(
        &mut self,
        tick: u64,
        policy: &mut TickPolicy,
    ) -> Option<CycleStep> {
        let Phase::Native {
            fallback: Some(obligation),
            roll_due,
            pending,
        } = self.phase
        else {
            return None;
        };
        if obligation.expired() {
            policy.stats.fallback_failed = policy.stats.fallback_failed.saturating_add(1);
            self.phase = Phase::Native {
                roll_due,
                fallback: None,
                pending,
            };
            return Some(CycleStep::Wait);
        }
        if obligation.is_due_now() && self.last_emit_tick != tick {
            return Some(CycleStep::Click);
        }
        None
    }

    pub(super) fn start_batch(
        &mut self,
        signals: &CycleSignals<'_>,
        blind: bool,
        policy: &mut TickPolicy,
    ) -> CycleStep {
        if !signals.batch_permitted || self.checked_request_id().is_some() {
            return CycleStep::Wait;
        }
        let tick = signals.tick;
        self.evidence = Evidence::default();
        self.cycle_started_tick = None;
        self.phase = Phase::Sent {
            sent: tick,
            blind,
            null_edge: false,
        };
        policy.cycles = policy.cycles.saturating_add(1);
        CycleStep::Batch
    }

    pub(super) fn start_fallback(&mut self, tick: u64) {
        let (pending, existing) = match self.phase {
            Phase::Native {
                fallback, pending, ..
            }
            | Phase::Idle {
                fallback, pending, ..
            } => (pending, fallback),
            Phase::Armed {
                act: ActState::Owed(obligation),
                ..
            } if obligation.asked() => (Some(obligation), None),
            _ => (None, None),
        };
        let fallback = existing.or_else(|| Some(Obligation::due(ObligationKind::Fallback, 0, 1)));
        self.phase = Phase::Native {
            roll_due: None,
            fallback,
            pending,
        };
        let _ = tick;
    }

    pub(super) fn end_cycle(
        &mut self,
        verdict: Verdict,
        reason: CycleReason,
        tick: u64,
        policy: &mut TickPolicy,
    ) {
        let pending = match self.phase {
            Phase::Armed {
                act: ActState::Owed(obligation),
                ..
            } if obligation.asked() => Some(obligation),
            Phase::Native { pending, .. } => pending,
            _ => None,
        };
        self.record_cycle(policy, verdict, reason, tick);
        self.phase = Phase::Native {
            roll_due: None,
            fallback: None,
            pending,
        };
    }

    pub(super) fn record_cycle(
        &mut self,
        policy: &mut TickPolicy,
        verdict: Verdict,
        reason: CycleReason,
        tick: u64,
    ) {
        // The roll can arrive before a recovery Act's receipt. Keep the
        // existing pending-owner and emission rules, but never certify that
        // continuing cycle as if its original terminal row had been proved.
        let (verdict, reason) = if matches!(verdict, Verdict::Verified | Verdict::Unobserved)
            && self.spec.shape == Shape::Continuing
            && matches!(self.phase, Phase::Armed { act: ActState::Owed(obligation), .. }
                if obligation.kind == ObligationKind::Act)
        {
            (Verdict::Slip, CycleReason::LateAct)
        } else {
            (verdict, reason)
        };
        let cycle_ticks = if matches!(verdict, Verdict::Verified | Verdict::Unobserved) {
            self.cycle_started_tick
                .and_then(|started| tick.checked_sub(started))
                .and_then(|duration| (duration <= u64::from(u32::MAX)).then_some(duration as u32))
        } else {
            None
        };
        policy.record(verdict, reason, tick, cycle_ticks);
        self.cycle_started_tick = None;
    }

    pub(super) fn late_slip_reason(shape: Shape) -> CycleReason {
        match shape {
            Shape::Continuing => CycleReason::LateAct,
            Shape::Ending => CycleReason::LateBatch,
        }
    }

    pub(super) fn asked_act(&self, act: ActState) -> Option<Obligation> {
        match act {
            ActState::Owed(obligation) if obligation.asked() => Some(obligation),
            _ => None,
        }
    }
}

pub(super) fn is_landing(fresh: Option<AnimClass>, act_evidence: bool) -> bool {
    matches!(fresh, Some(AnimClass::Fletching)) || (fresh == Some(AnimClass::Skill) && act_evidence)
}

pub(super) fn is_late_landing(shape: Shape, fresh: Option<AnimClass>, act_evidence: bool) -> bool {
    match shape {
        Shape::Continuing => {
            matches!(fresh, Some(AnimClass::Fletching | AnimClass::Cast))
                || (fresh == Some(AnimClass::Skill) && act_evidence)
        }
        Shape::Ending => fresh == Some(AnimClass::Fletching),
    }
}

/// The roll evidence one armed tick observed: whether the act line appeared and whether the
/// depleting roll succeeded.
#[derive(Clone, Copy)]
pub(super) struct RollFacts {
    act_line: bool,
    success: bool,
}

pub(super) fn is_rolled(fresh: Option<AnimClass>, roll: RollFacts) -> bool {
    fresh == Some(AnimClass::Roll)
        || (fresh == Some(AnimClass::Skill) && !roll.act_line)
        || roll.success
}

/// One armed roll's verdict inputs: whether it came late and whether it succeeded.
#[derive(Clone, Copy)]
pub(super) struct ArmedRoll {
    late: bool,
    success: bool,
}
