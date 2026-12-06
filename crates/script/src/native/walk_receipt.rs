//! Walk receipts and followed-walk events.

use super::*;

#[derive(Debug, Clone)]
pub struct WalkReceipt {
    pub request_id: u64,
    pub evidence: EvidenceStamp,
    /// Chosen destination of a successful exact Area walk; other arrivals report `None`.
    pub goal: Option<WorldTile>,
    pub end: WalkEnd,
    pub blocked: Option<Arc<[nav_planner::contract::ZoneKey]>>,
    pub detail: Option<Arc<str>>,
    pub refusal: Option<WalkRefusal>,
    pub assessment: Option<Arc<crate::combat::risk::RouteAssessment>>,
    /// Effective prerequisite grants captured by host admission. Missing means denied.
    pub prereq_allow: Option<PrereqAllow>,
}

static NO_ROUTE_REASON: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("walk has no route"));
static ROUTE_ENDED_REASON: LazyLock<Arc<str>> =
    LazyLock::new(|| Arc::from("walk route ended before arrival"));
static WALK_FAILED_REASON: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("walk failed"));

impl WalkReceipt {
    /// Prefer host detail and a typed stall over a model reason, then a typed refusal; a route
    /// assessment is not a reason for early end.
    pub fn failure_detail(&self) -> Option<Arc<str>> {
        self.detail
            .as_ref()
            .map(Arc::clone)
            .or_else(|| self.stall_or_relocation_detail())
            .or_else(|| self.assessment_detail())
            .or_else(|| self.refusal_detail())
    }
    fn stall_or_relocation_detail(&self) -> Option<Arc<str>> {
        match &self.end {
            WalkEnd::Stalled(stall) => Some(Arc::from(format!(
                "walk stalled ({:?}) at {:?}, aiming at {:?}, tries: {}",
                stall.why, stall.at, stall.aiming, stall.tries
            ))),
            WalkEnd::Relocated(relocation) => Some(Arc::from(relocation.to_string())),
            _ => None,
        }
    }
    fn assessment_detail(&self) -> Option<Arc<str>> {
        if matches!(&self.end, WalkEnd::RouteEnded) {
            None
        } else {
            self.assessment
                .as_ref()
                .map(|assessment| Arc::clone(&assessment.reason))
        }
    }
    fn refusal_detail(&self) -> Option<Arc<str>> {
        self.refusal
            .as_ref()
            .map(|refusal| Arc::from(refusal.to_string()))
    }
    /// Return the host or typed detail, with the same fallback used by `into_arrival`.
    pub(crate) fn failure_detail_or_fallback(&self) -> Arc<str> {
        self.failure_detail().unwrap_or_else(|| {
            Arc::from(match &self.end {
                WalkEnd::NoPath => "walk has no route",
                WalkEnd::RouteEnded => "walk route ended before arrival",
                _ => "walk failed",
            })
        })
    }

    /// Accept a walk only when the adapter proved its requested arrival.
    /// Route completion alone does not satisfy an area or reach goal.
    pub fn into_arrival(self) -> Result<EvidenceStamp, ActionError> {
        let failure_detail = self.failure_detail();
        match self.end {
            WalkEnd::Arrived => Ok(self.evidence),
            WalkEnd::UserInput => Err(ActionError::UserInput),
            WalkEnd::NeedsEvidence(gates) => Err(ActionError::NeedsEvidence(gates)),
            WalkEnd::NeedsStep(gates) => Err(ActionError::NeedsStep(gates)),
            WalkEnd::GateRefused(observation) => Err(ActionError::GateRefused(observation)),
            WalkEnd::Cancelled => Err(ActionError::Cancelled),
            WalkEnd::Relocated(relocation) => Err(ActionError::Relocated(relocation)),
            WalkEnd::NoPath => Err(ActionError::Blocked(
                failure_detail.unwrap_or_else(|| Arc::clone(&NO_ROUTE_REASON)),
            )),
            WalkEnd::RouteEnded => Err(ActionError::Blocked(
                failure_detail.unwrap_or_else(|| Arc::clone(&ROUTE_ENDED_REASON)),
            )),
            WalkEnd::Stalled(_)
            | WalkEnd::Aborted
            | WalkEnd::Refused
            | WalkEnd::Blocked
            | WalkEnd::Failed => Err(ActionError::Blocked(
                failure_detail.unwrap_or_else(|| Arc::clone(&WALK_FAILED_REASON)),
            )),
        }
    }
}

/// Non-terminal evidence from a followed walk; observing it never revokes the route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkEventKind {
    Unprotectable {
        protect: crate::combat::GuardProtect,
    },
}

#[derive(Debug, Clone)]
pub struct WalkEvent {
    pub request_id: u64,
    pub evidence: EvidenceStamp,
    pub kind: WalkEventKind,
    pub detail: Arc<str>,
}

