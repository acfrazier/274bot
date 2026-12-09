//! Walk requests, refusals, denials, stalls and ends.

use super::*;

#[derive(Clone)]
pub struct WalkRequest {
    pub target: WorldTile,
    /// Exact alternatives for an Area walk with radius zero and no loc; `None` keeps single-target behavior.
    pub candidate_goals: Option<WalkGoals>,
    /// Explicit identity for a loc-origin destination; `None` keeps the destination tile-based.
    pub loc_id: Option<i32>,
    /// Chebyshev arrival margin from `target`, or from the full rotated footprint with a loc;
    /// perimeter stands must be within it and pass the live wall/force-approach rule.
    pub radius: u16,
    /// Destination settlement mode; `Reach` remains the default behavior.
    pub arrival: nav_planner::contract::ArrivalKind,
    pub options: WalkOptions,
    pub required_after: EvidenceStamp,
    pub evidence: Option<Arc<dyn EvidenceProvider>>,
    pub cross: Box<[Arc<str>]>,
    pub avoid: Box<[Arc<str>]>,
    /// Create a [`crate::combat::WalkGuard`] for this followed route.
    pub protect: bool,
    /// Create a food-only `WalkGuard` when `protect` is false; a declared danger crossing arms it
    /// for ordinary walks.
    pub food_guard: bool,
    /// Retain held-cure upkeep without requesting protection or food upkeep; only the exhausted
    /// combat escape sets this.
    pub cure_guard: bool,
    /// Represented so a protect walk is still refused when the owner disallows prayer.
    pub allow: WalkAllow,
    /// Preferred crossing-dialogue answer fragments for this walk.
    pub dialogue_prefer: Option<api::crossing_dialogue::AnswerPreference>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkRefusal {
    SearchIncomplete {
        nodes_settled: Option<usize>,
    },
    NoRouteWithinBounds {
        tried: u8,
        last: Option<crate::combat::risk::Verdict>,
    },
    /// The danger-routing level walled the zones every route crosses: no
    /// survivability search ran, and the blocking zones are the refusal's
    /// own detail. Raising the level (or the walk naming the zones) is the
    /// way through.
    DangerZonesBlocked,
    RouteTooLarge {
        required_bytes: usize,
        maximum_bytes: usize,
    },
    Unsurvivable,
    Unknown(crate::combat::risk::UnknownWhy),
    Prerequisite(Arc<PrereqRefusal>),
}

impl std::fmt::Display for WalkRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SearchIncomplete {
                nodes_settled: Some(settled),
            } => write!(f, "route search incomplete after {settled} settled nodes"),
            Self::SearchIncomplete {
                nodes_settled: None,
            } => f.write_str("route search incomplete"),
            Self::NoRouteWithinBounds { tried, last } => {
                write!(f, "no route within bounds after {tried} search attempts")?;
                if let Some(last) = last {
                    write!(f, " (last risk verdict: {last:?})")?;
                }
                Ok(())
            }
            Self::DangerZonesBlocked => f.write_str("no route without crossing a danger zone"),
            Self::RouteTooLarge {
                required_bytes,
                maximum_bytes,
            } => write!(
                f,
                "route result needs {required_bytes} bytes, above the {maximum_bytes}-byte limit",
            ),
            Self::Unsurvivable => f.write_str("route is unsurvivable"),
            Self::Unknown(why) => write!(f, "route risk is unknown: {why}"),
            Self::Prerequisite(refusal) => std::fmt::Display::fmt(refusal, f),
        }
    }
}

/// A typed host walk refusal and any more specific diagnostic it supplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkDenial {
    pub reason: WalkRefusal,
    pub detail: Option<Arc<str>>,
}

impl std::fmt::Display for WalkDenial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.detail {
            Some(detail) => f.write_str(detail),
            None => std::fmt::Display::fmt(&self.reason, f),
        }
    }
}

/// Correlated advisory result from a compute-only walk assessment.
#[derive(Debug, Clone)]
pub struct AssessReceipt {
    pub request_id: u64,
    pub evidence: EvidenceStamp,
    pub assessment: Option<Arc<crate::combat::risk::RouteAssessment>>,
    pub refusal: Option<WalkRefusal>,
    pub detail: Option<Arc<str>>,
    pub route_ticks: u32,
    /// None explicitly means the walking hunt-range fallback, never zero exposure.
    pub food_route: Option<Arc<crate::quester::FoodRoute>>,
}

/// Native walk failure classification, independent of Traveller internals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkStallReason {
    /// The hop exhausted its budget after making partial progress.
    Expired,
    /// The hop exhausted its budget without leaving the send tile.
    Dropped,
    /// The live scene refused the route's final tile.
    EndBlocked,
}

/// Cold terminal data stays shared instead of enlarging every native ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkStall {
    pub at: WorldTile,
    pub aiming: WorldTile,
    pub why: WalkStallReason,
    pub tries: u32,
}

/// The server moved the player mid-walk: previous and current observed tiles (`api::query::is_teleport`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkRelocation {
    pub from: WorldTile,
    pub at: WorldTile,
}

impl std::fmt::Display for WalkRelocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the server moved the player from ({}, {}, {}) to ({}, {}, {}) during the walk",
            self.from.x, self.from.z, self.from.level, self.at.x, self.at.z, self.at.level
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkEnd {
    Arrived,
    /// The host route planner found no route satisfying the request.
    NoPath,
    UserInput,
    RouteEnded,
    /// A Traveller hop exhausted its budget before reaching its aim; keeps position, aim, reason
    /// and send count for the owner.
    Stalled(Arc<WalkStall>),
    /// The server moved the player while the walk followed its route with no hop in flight
    /// (Monkey Madness knock-outs, `mm_archer.rs2:66-91`); the old route is stale, so the walk ends
    /// at once and its owner reselects or replans from the new position.
    Relocated(Arc<WalkRelocation>),
    Refused,
    Blocked,
    Failed,
    Aborted,
    Cancelled,
    NeedsEvidence(Arc<[QuestGate]>),
    NeedsStep(Arc<[api::prereq_steps::ActionableGate]>),
    GateRefused(Arc<api::prereq_knowledge::RefusalObservation>),
}

#[cfg(test)]
#[path = "walk_request_tests.rs"]
mod tests;
