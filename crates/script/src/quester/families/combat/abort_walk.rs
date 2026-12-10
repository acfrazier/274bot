//! The abort walk's episode: its arrival and failure, its expiry, and the escape pass that follows
//! the guarded hold.
use super::super::super::compile::{StepContext, StepOutcome};
use super::super::{walk_attempt, walk_failure};
use super::*;
use crate::native::WalkRecoveryFrame;
use std::task::Poll;

/// The error of a combat step whose abort walk arrived with no live attacker. It names the
/// typed abort reason after [`ABORTED_COMBAT_STEP_REASON`]. A fight left for want of food or
/// stopped by single-way combat is retryable (`Failed`): the Quester restocks from the bank
/// and fights again. Any other abort needs the caller (`Blocked`).
fn aborted_combat_error(end: Option<CombatEnd>) -> ActionError {
    let reason = match end {
        Some(CombatEnd::Aborted(reason)) => Some(reason),
        _ => None,
    };
    let message: Arc<str> = match reason {
        Some(reason) => Arc::from(format!("{ABORTED_COMBAT_STEP_REASON}: {reason:?}")),
        None => Arc::from(ABORTED_COMBAT_STEP_REASON),
    };
    match reason {
        Some(AbortReason::Unprotected(crate::combat::Unprotected::NoFood))
        | Some(AbortReason::SingleWayBlocked) => ActionError::Failed(message),
        _ => ActionError::Blocked(message),
    }
}

impl CombatRun {
    /// The next attempt of the abort walk's episode, sent on a later observed tick: the next tier,
    /// planned from the observed position.
    pub(super) fn retry_abort_walk(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let attempt = match walk_attempt(&mut self.abort_recovery, &cx.tick.cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Ok(attempt)) => attempt,
            Poll::Ready(Err(error)) => return self.abort_walk_ended(error, cx),
        };
        let Some(report) = self.last_report else {
            return Poll::Ready(Err(self.abort_failure(&ABORT_WALK_FAILED)));
        };
        self.begin_abort_safety_walk(report, attempt, cx)
    }

    /// The abort walk's episode ended without an arrival. Manual input and a missing evidence gate
    /// end the step as they are; any other failure is kept, and a live attacker is held off.
    pub(super) fn abort_walk_ended(
        &mut self,
        error: ActionError,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let has_attacker = has_live_attacker(&cx.tick.cx.snapshot(), &self.tables) == Some(true);
        match error {
            error @ (ActionError::UserInput | ActionError::Cancelled) => Poll::Ready(Err(error)),
            error @ ActionError::NeedsEvidence(_) if !has_attacker => Poll::Ready(Err(error)),
            error => {
                self.abort_escape.record_failure(error.clone());
                if has_attacker {
                    self.begin_abort_hold(cx)
                } else {
                    Poll::Ready(Err(error))
                }
            }
        }
    }

    /// Ends an escape walk that stays unsettled past its observed-tick
    /// budget. Dropping the handle revokes the host request, so the router
    /// stops following it. The walk then ends as a failed receipt, and the
    /// handlers of a failed walk start the next tier from the observed
    /// position, as for a failure the host reported.
    pub(super) fn expire_escape_walk(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let tracked = matches!(
            self.phase,
            Phase::WalkingOutAfterAbort | Phase::EscapingAfterAbortHold
        ) && matches!(self.action, Some(Action::Walk(_)));
        if !tracked || !self.abort_escape.walk_expired(cx.tick.cx.evidence().tick) {
            return Poll::Pending;
        }
        self.action = None;
        let receipt = WalkReceipt {
            goal: None,
            request_id: 0,
            evidence: cx.tick.cx.evidence(),
            end: crate::native::WalkEnd::Failed,
            blocked: None,
            detail: Some(Arc::clone(&ABORT_ESCAPE_STALLED)),
            refusal: None,
            assessment: None,
            prereq_allow: None,
        };
        if matches!(self.phase, Phase::WalkingOutAfterAbort) {
            self.on_abort_walk(receipt, cx)
        } else {
            self.on_abort_escape_walk(receipt, cx)
        }
    }

    pub(super) fn on_abort_walk(
        &mut self,
        receipt: WalkReceipt,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.action = None;
        match self
            .abort_recovery
            .observe(receipt, WalkRecoveryFrame::new(&cx.tick.cx), false)
        {
            None => {
                if let Some(failed) = self.abort_recovery.last_receipt() {
                    self.abort_escape
                        .record_failure(ActionError::Blocked(failed.failure_detail_or_fallback()));
                }
                Poll::Pending
            }
            Some(Err(failure)) => self.abort_walk_ended(walk_failure(failure), cx),
            Some(Ok(_)) => {
                if has_live_attacker(&cx.tick.cx.snapshot(), &self.tables) == Some(true) {
                    self.begin_abort_hold(cx)
                } else if self.abort_hands_back_to_caller() {
                    self.finish(cx)
                } else {
                    Poll::Ready(Err(aborted_combat_error(
                        self.last_report.map(|report| report.end),
                    )))
                }
            }
        }
    }

    pub(super) fn on_abort_escape_walk(
        &mut self,
        receipt: WalkReceipt,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.action = None;
        match receipt.into_arrival() {
            Ok(_) if self.abort_hands_back_to_caller() => {
                if has_live_attacker(&cx.tick.cx.snapshot(), &self.tables) == Some(false) {
                    self.finish(cx)
                } else {
                    self.abort_escape
                        .record_failure(ActionError::Blocked(Arc::clone(&ABORT_ESCAPE_UNSAFE)));
                    self.begin_abort_escape_walk(cx)
                }
            }
            Ok(_) => Poll::Ready(Err(ActionError::Blocked(Arc::clone(&ABORT_HOLD_ESCAPED)))),
            Err(
                error @ (ActionError::UserInput
                | ActionError::Cancelled
                | ActionError::NeedsEvidence(_)),
            ) => Poll::Ready(Err(error)),
            Err(error) => {
                self.abort_escape.record_failure(error);
                self.begin_abort_escape_walk(cx)
            }
        }
    }

    /// The abort walk's episode failed. Manual input and a missing evidence gate end the step as
    /// they are; a live attacker is held off with the guarded hold.
    pub(super) fn abort_walk_failed(
        &mut self,
        error: ActionError,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if matches!(&error, ActionError::UserInput | ActionError::Cancelled) {
            return Poll::Ready(Err(error));
        }
        self.action = None;
        if has_live_attacker(&cx.tick.cx.snapshot(), &self.tables) == Some(true) {
            self.begin_abort_hold(cx)
        } else if matches!(&error, ActionError::NeedsEvidence(_)) {
            Poll::Ready(Err(error))
        } else {
            Poll::Ready(Err(ActionError::Blocked(Arc::clone(&ABORT_WALK_FAILED))))
        }
    }

    /// The guarded hold ended: a threat-free hold completes or ends the step, and exhausted
    /// supplies start one escape pass from the observed position.
    pub(super) fn settle_abort_hold(
        &mut self,
        outcome: AbortHoldOutcome,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.action = None;
        match outcome {
            AbortHoldOutcome::ThreatFree if self.abort_hands_back_to_caller() => self.finish(cx),
            AbortHoldOutcome::ThreatFree => {
                Poll::Ready(Err(ActionError::Blocked(Arc::clone(&ABORT_HOLD_SAFE))))
            }
            AbortHoldOutcome::SuppliesExhausted => {
                self.abort_escape.begin_pass();
                self.begin_abort_escape_walk(cx)
            }
        }
    }
}
