//! Tick-driven recovery for one logical walk. The owner still owns the goal,
//! the request's grants, and the ranked list of alternative goals.

use super::{ActionContext, ActionError, WalkDenial, WalkEnd, WalkReceipt, WalkRefusal};
use crate::combat::risk::RiskInput;
use api::condition::SessionMark;
use api::quest_progress::EvidenceStamp;
use api::selected::RunKey;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;

/// One observation edge used to correlate a receipt or retry.
#[derive(Clone, Copy)]
pub struct WalkRecoveryFrame<'a> {
    evidence: EvidenceStamp,
    here: Option<WorldTile>,
    eligible: bool,
    context: Option<&'a ActionContext<'a>>,
}

impl<'a> WalkRecoveryFrame<'a> {
    pub fn new(cx: &'a ActionContext<'a>) -> Self {
        Self {
            evidence: cx.evidence(),
            here: cx.snapshot().here().map(|here| here.value),
            eligible: cx.eligible(),
            context: Some(cx),
        }
    }

    fn risk(self) -> Option<RiskInput> {
        let cx = self.context?;
        let frame = crate::combat::frame::Frame::borrow(cx.snapshot())?;
        let tables = crate::combat::guard::shared_tables_ref_for(cx.revision())?;
        let mut threats = crate::combat::threats::ThreatSet::default();
        threats.observe(&frame, tables, frame.tick);
        let condition = cx.condition().filter(|fact| {
            fact.session == SessionMark::Live && u64::from(fact.tick) == self.evidence.tick
        })?;
        Some(RiskInput::capture_excluding(
            &frame,
            tables,
            &threats,
            condition.poison,
            false,
            cx.protected_items(),
        ))
    }
}

/// The next request the owner may issue. Alternative indexes are zero-based
/// and consumed in order. A fresh plan always keeps the current goal's grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkAttempt {
    Initial,
    Fresh,
    Alternative(usize),
    /// Re-admit the original goal and grants after suspension.
    Reissue,
}

#[derive(Debug)]
pub enum WalkRecoveryFailure {
    Receipt(Box<WalkReceipt>),
    Interrupted(ActionError),
}

impl WalkRecoveryFailure {
    pub fn is_death(&self) -> bool {
        matches!(self, Self::Receipt(receipt) if receipt_reports_death(receipt))
    }

    pub fn into_action_error(self) -> ActionError {
        match self {
            Self::Receipt(receipt) => match receipt.refusal {
                Some(WalkRefusal::Prerequisite(reason)) => ActionError::Prerequisite(reason),
                Some(reason) if matches!(receipt.end, WalkEnd::Refused) => {
                    let WalkReceipt {
                        detail, assessment, ..
                    } = *receipt;
                    ActionError::WalkRefused(Arc::new(WalkDenial {
                        reason,
                        detail: detail.or_else(|| assessment.map(assessment_reason)),
                    }))
                }
                _ => match receipt.into_arrival() {
                    Err(error) => error,
                    Ok(_) => unreachable!("an arrival is not a recovery failure"),
                },
            },
            Self::Interrupted(error) => error,
        }
    }
}

fn receipt_reports_death(receipt: &WalkReceipt) -> bool {
    receipt.end == WalkEnd::Failed
        && receipt
            .detail
            .as_deref()
            .is_some_and(|detail| detail.starts_with("died at "))
}

#[derive(Clone, Copy)]
enum Retry {
    FreshFirst,
    DifferentTile(Option<WorldTile>),
    ChangedRisk(Option<WorldTile>),
}

struct Recovery {
    after: EvidenceStamp,
    retry: Retry,
    receipt: WalkReceipt,
    risk: Option<RiskInput>,
}

enum Phase {
    Initial,
    Following {
        floor: EvidenceStamp,
        from: Option<WorldTile>,
        request: Option<u64>,
    },
    Suspended(EvidenceStamp),
    Recover,
    Ended,
}

/// One initial request, one fresh plan, and at most one request per ranked
/// alternative. Only the owner that issues a request calls `submitted`.
/// Waiting or seeing a duplicate receipt cannot change the allowance.
pub struct WalkRecovery {
    phase: Phase,
    recovery: Option<Box<Recovery>>,
    alternatives: usize,
    next_alternative: usize,
    alternatives_exhausted: bool,
    fresh_spent: bool,
}

impl Default for WalkRecovery {
    fn default() -> Self {
        Self::new(0)
    }
}

impl WalkRecovery {
    pub const fn new(alternatives: usize) -> Self {
        Self {
            phase: Phase::Initial,
            recovery: None,
            alternatives,
            next_alternative: 0,
            alternatives_exhausted: false,
            fresh_spent: false,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.alternatives);
    }

    pub fn recovering(&self) -> bool {
        matches!(self.phase, Phase::Recover | Phase::Suspended(_))
    }

    /// The most recent real failure in this episode, even across re-issues.
    pub fn last_receipt(&self) -> Option<&WalkReceipt> {
        self.recovery.as_ref().map(|recovery| &recovery.receipt)
    }

    /// Register a successful submission, not a decision to submit. For a raw
    /// request supply its id. With a logical child, its owned handle correlates
    /// the receipt even when a prerequisite changes the raw request id.
    pub fn submitted(
        &mut self,
        attempt: WalkAttempt,
        frame: WalkRecoveryFrame<'_>,
        request: Option<u64>,
    ) {
        match attempt {
            WalkAttempt::Initial => {}
            WalkAttempt::Fresh => self.fresh_spent = true,
            WalkAttempt::Alternative(index) => self.next_alternative = index + 1,
            WalkAttempt::Reissue => {}
        }
        self.phase = Phase::Following {
            floor: frame.evidence,
            from: frame.here,
            request,
        };
    }

    /// An owner-initiated pause, hold or reconnection revokes the current
    /// handle, not the plan allowance or its last actual failure.
    pub fn suspend_follow(&mut self) {
        if let Phase::Following { floor, .. } = self.phase {
            self.phase = Phase::Suspended(floor);
        }
    }

    /// A pause re-issues under new host authority without starting a new episode.
    pub(crate) fn resumed(&mut self, frame: WalkRecoveryFrame<'_>, request: u64) {
        self.phase = Phase::Following {
            floor: frame.evidence,
            from: frame.here,
            request: Some(request),
        };
    }

    pub(crate) fn correlates(&self, receipt: &WalkReceipt, frame: WalkRecoveryFrame<'_>) -> bool {
        matches!(self.phase, Phase::Following { floor, request, .. }
        if frame.evidence.run == floor.run && receipt.evidence.meets(floor)
            && request.is_none_or(|id| id == receipt.request_id))
    }

    /// Store one terminal from the owned walk. `None` means a stale receipt or
    /// that recovery is pending. A terminal arrival or error ends the episode.
    pub fn observe(
        &mut self,
        receipt: WalkReceipt,
        frame: WalkRecoveryFrame<'_>,
        recover_untyped_refusal: bool,
    ) -> Option<Result<WalkReceipt, WalkRecoveryFailure>> {
        let Phase::Following { from, .. } = self.phase else {
            return None;
        };
        if !self.correlates(&receipt, frame) {
            return None;
        }
        if receipt.end == WalkEnd::Arrived {
            self.end();
            return Some(Ok(receipt));
        }
        let retry = classify(&receipt, from, frame.here, recover_untyped_refusal);
        let Some(retry) = retry else {
            self.end();
            return Some(Err(WalkRecoveryFailure::Receipt(Box::new(receipt))));
        };
        if self.fresh_spent && self.remaining_alternative().is_none() {
            self.end();
            return Some(Err(WalkRecoveryFailure::Receipt(Box::new(receipt))));
        }
        let risk = if !self.fresh_spent && matches!(retry, Retry::ChangedRisk(_)) {
            receipt
                .assessment
                .as_ref()
                .map(|assessment| assessment.input)
                .filter(|input| !input.missing_facts() && !input.overflow())
                .or_else(|| frame.risk())
        } else {
            None
        };
        let recovery = Recovery {
            after: frame.evidence,
            retry,
            receipt,
            risk,
        };
        match self.recovery.as_mut() {
            Some(previous) => **previous = recovery,
            None => self.recovery = Some(Box::new(recovery)),
        }
        self.phase = Phase::Recover;
        None
    }

    /// Poll only observed frames. Pending is not permission to issue again.
    pub fn next(
        &mut self,
        frame: WalkRecoveryFrame<'_>,
    ) -> Poll<Result<WalkAttempt, WalkRecoveryFailure>> {
        let after = match &self.phase {
            Phase::Initial if frame.eligible => return Poll::Ready(Ok(WalkAttempt::Initial)),
            Phase::Initial | Phase::Ended => return Poll::Pending,
            Phase::Following { floor, .. } | Phase::Suspended(floor) => *floor,
            Phase::Recover => self.pending_recovery().after,
        };
        if !same_run(after.run, frame.evidence.run) {
            self.end();
            return Poll::Ready(Err(WalkRecoveryFailure::Interrupted(ActionError::Stale)));
        }
        let new_session = after.run.session != frame.evidence.run.session;
        if !frame.eligible
            || frame.here.is_none()
            || (!new_session && frame.evidence.tick <= after.tick)
        {
            return Poll::Pending;
        }
        let fresh = (!self.fresh_spent).then_some(WalkAttempt::Fresh);
        let alternative = self.remaining_alternative();
        match self.recovery_candidate(frame, new_session, fresh, alternative) {
            Ok(Some(attempt)) => Poll::Ready(Ok(attempt)),
            Ok(None) => self.finish(),
            Err(done) => done,
        }
    }

    /// The attempt this frame may issue, or the early outcome the recovery phase reaches.
    fn recovery_candidate(
        &mut self,
        frame: WalkRecoveryFrame<'_>,
        new_session: bool,
        fresh: Option<WalkAttempt>,
        alternative: Option<WalkAttempt>,
    ) -> Result<Option<WalkAttempt>, Poll<Result<WalkAttempt, WalkRecoveryFailure>>> {
        match &self.phase {
            Phase::Following { .. } if new_session => {
                if let Some(attempt) = fresh {
                    return Err(Poll::Ready(Ok(attempt)));
                }
                self.end();
                Err(Poll::Ready(Err(WalkRecoveryFailure::Interrupted(
                    ActionError::Failed(Arc::from("walk dropped on reconnect")),
                ))))
            }
            Phase::Suspended(_) => Ok(Some(WalkAttempt::Reissue)),
            Phase::Recover => {
                let recovery = self.pending_recovery();
                Ok(match recovery.retry {
                    Retry::FreshFirst => fresh.or(alternative),
                    Retry::DifferentTile(from) => {
                        alternative.or_else(|| fresh_if_moved(fresh, from, frame.here))
                    }
                    Retry::ChangedRisk(from) => alternative.or_else(|| {
                        fresh_if_risk_changed(fresh, from, recovery.risk.as_ref(), frame)
                    }),
                })
            }
            _ => Err(Poll::Pending),
        }
    }

    /// The owner found no remaining distinct target. Keep the last failure;
    /// searching for an alternative does not itself spend a request.
    pub fn alternatives_exhausted(&mut self) {
        self.alternatives_exhausted = true;
    }

    fn remaining_alternative(&self) -> Option<WalkAttempt> {
        (!self.alternatives_exhausted && self.next_alternative < self.alternatives)
            .then_some(WalkAttempt::Alternative(self.next_alternative))
    }

    fn pending_recovery(&self) -> &Recovery {
        self.recovery.as_deref().expect("pending walk recovery")
    }

    fn end(&mut self) {
        self.phase = Phase::Ended;
        self.recovery = None;
    }

    pub fn finish(&mut self) -> Poll<Result<WalkAttempt, WalkRecoveryFailure>> {
        let Phase::Recover = std::mem::replace(&mut self.phase, Phase::Ended) else {
            self.recovery = None;
            return Poll::Pending;
        };
        let recovery = self.recovery.take().expect("pending walk recovery");
        Poll::Ready(Err(WalkRecoveryFailure::Receipt(Box::new(
            recovery.receipt,
        ))))
    }
}

fn same_run(a: RunKey, b: RunKey) -> bool {
    a.slot == b.slot && a.run == b.run
}

fn moved(before: Option<WorldTile>, after: Option<WorldTile>) -> bool {
    before
        .zip(after)
        .is_some_and(|(before, after)| before != after)
}

fn fresh_if_moved(
    fresh: Option<WalkAttempt>,
    from: Option<WorldTile>,
    here: Option<WorldTile>,
) -> Option<WalkAttempt> {
    fresh.filter(|_| moved(from, here))
}

fn fresh_if_risk_changed(
    fresh: Option<WalkAttempt>,
    from: Option<WorldTile>,
    before: Option<&RiskInput>,
    frame: WalkRecoveryFrame<'_>,
) -> Option<WalkAttempt> {
    fresh.filter(|_| moved(from, frame.here) || risk_changed_since(before, frame))
}

/// Whether both the recorded and the current risk facts exist and differ.
fn risk_changed_since(before: Option<&RiskInput>, frame: WalkRecoveryFrame<'_>) -> bool {
    match (before, frame.risk()) {
        (Some(before), Some(after)) => risk_changed(before, &after),
        _ => false,
    }
}

fn assessment_reason(assessment: Arc<crate::combat::RouteAssessment>) -> Arc<str> {
    Arc::clone(&assessment.reason)
}

fn risk_changed(before: &RiskInput, after: &RiskInput) -> bool {
    let before_live = &before.live[..usize::from(before.live_len)];
    let after_live = &after.live[..usize::from(after.live_len)];
    let same_live = before_live.len() == after_live.len()
        && before_live
            .iter()
            .all(|row| live_row_present(row, after_live));
    !before.missing_facts()
        && !after.missing_facts()
        && !before.overflow()
        && !after.overflow()
        && (before.hp != after.hp
            || before.food_ids != after.food_ids
            || before.food_counts != after.food_counts
            || before.poison != after.poison
            || !same_live)
}

fn live_row_present(
    row: &crate::combat::risk::LiveRow,
    live: &[crate::combat::risk::LiveRow],
) -> bool {
    live.iter()
        .any(|other| row.actor == other.actor && row.ident == other.ident)
}

fn classify(
    receipt: &WalkReceipt,
    from: Option<WorldTile>,
    here: Option<WorldTile>,
    recover_untyped_refusal: bool,
) -> Option<Retry> {
    if matches!(receipt.refusal, Some(WalkRefusal::Prerequisite(_)))
        || receipt_reports_death(receipt)
    {
        return None;
    }
    let blocked = receipt
        .blocked
        .as_ref()
        .is_some_and(|zones| !zones.is_empty());
    match &receipt.end {
        WalkEnd::Refused => match &receipt.refusal {
            Some(
                WalkRefusal::Unsurvivable
                | WalkRefusal::Unknown(_)
                | WalkRefusal::NoRouteWithinBounds { .. },
            ) => Some(Retry::ChangedRisk(
                receipt
                    .assessment
                    .as_ref()
                    .filter(|assessment| !assessment.input.missing_facts())
                    .map_or(here, |assessment| Some(assessment.input.pos)),
            )),
            None if recover_untyped_refusal && !blocked => Some(Retry::FreshFirst),
            _ => None,
        },
        WalkEnd::NoPath if !blocked => Some(Retry::DifferentTile(from)),
        WalkEnd::Blocked
        | WalkEnd::Failed
        | WalkEnd::RouteEnded
        | WalkEnd::Stalled(_)
        | WalkEnd::Relocated(_)
        | WalkEnd::Aborted => Some(Retry::FreshFirst),
        WalkEnd::Arrived
        | WalkEnd::NoPath
        | WalkEnd::Cancelled
        | WalkEnd::UserInput
        | WalkEnd::NeedsEvidence(_)
        | WalkEnd::NeedsStep(_)
        | WalkEnd::GateRefused(_) => None,
    }
}
