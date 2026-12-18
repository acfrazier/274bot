use super::*;
use crate::walk_plan::RouteSearchResultKind;
use api::identity::WorkIdentity;
use api::work::InputRevision;
use nav_planner::bank_fetch::BankStep;
use nav_planner::contract::NavLease;
use nav_planner::producer::OwnerResultReservation;
use nav_planner::router::AvoidRect;
use nav_planner::router::CompactRoute;
use std::collections::VecDeque;

pub(crate) struct RouteJobOutput {
    pub(super) candidate_goals: bool,
    pub(super) kind: RouteDemandKind,
    pub(super) completion: RouteCompletion,
    pub(super) identity: WorkIdentity,
    pub(super) revision: InputRevision,
    pub(super) generation: u64,
    pub(super) request_id: u64,
    pub(super) lease: Option<NavLease>,
    pub(super) basis_avoid: Arc<[AvoidRect]>,
    pub(super) opts: FindOptions,
    pub(super) compat_v1: bool,
    pub(super) quest_evidence: Option<nav_planner::quest_gates::QuestEvidence>,
    pub(super) bypass_quest: Option<api::selected::QuestBypass>,
    pub(super) prereq_content: Option<Arc<RoutePrereqContent>>,
    pub(super) final_prereq_content: Option<Arc<RoutePrereqContent>>,
    pub(super) outcome: RouteJobOutcome,
    pub(super) search_result: Option<RouteSearchResultKind>,
    pub(super) assessment: Option<Arc<script::combat::risk::RouteAssessment>>,
    pub(super) food_route: Option<Arc<script::food_route::FoodRoute>>,
    pub(super) refusal: Option<script::native::WalkRefusal>,
    pub(super) blocked: Box<[ZoneKey]>,
    pub(super) native_failure: Option<script::native::WalkEnd>,
    pub(super) detail: Option<String>,
    pub(super) missing: Vec<MissingCarry>,
    pub(super) bank_avoid_copy: Vec<AvoidRect>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "The bank outcome retains both charged routes without a separate result allocation."
)]
pub(super) enum RouteJobOutcome {
    Route(CompactRoute),
    Bank {
        steps: VecDeque<BankStep>,
        route: Option<CompactRoute>,
        final_route: CompactRoute,
    },
    NoPath,
}

#[path = "route_output/output_prereq.rs"]
mod output_prereq;
pub(crate) use output_prereq::*;
#[path = "route_output/output_retained.rs"]
mod output_retained;
use output_retained::*;
#[path = "route_output/output_pump.rs"]
mod output_pump;
pub(crate) use output_pump::*;
#[path = "route_output/output_apply.rs"]
mod output_apply;
use output_apply::*;

#[derive(Debug)]
struct RouteGateGroup {
    leg: u16,
    crossing: api::prereq_steps::CrossingId,
    gates: Arc<[api::prereq_steps::ActionableGate]>,
}

#[derive(Debug, PartialEq, Eq)]
struct RouteRefusalCandidate {
    leg: u16,
    gate: api::selected::QuestGate,
    row: u16,
    crossing_entry: u8,
    page_entry: u8,
    quest: api::selected::FactKey,
    signal: api::selected::FactKey,
    possible: api::selected::InclusiveRange,
    after: api::selected::InclusiveRange,
    refused: api::selected::InclusiveRange,
}

pub(crate) struct RoutePrereqContent {
    pub(crate) run: api::selected::RunKey,
    pub(crate) gates: Arc<[api::prereq_steps::ActionableGate]>,
    gate_groups: Arc<[RouteGateGroup]>,
    pub(crate) crossing_passes: Arc<[nav_executor::CrossingPass]>,
    pub(crate) refusal_texts: Arc<[(api::prereq_steps::CrossingId, Arc<str>)]>,
    refusal_candidates: Arc<[RouteRefusalCandidate]>,
}

enum RouteReservation {
    NotNeeded,
    Full,
    Failed(String),
    Refused(nav_planner::producer::OwnerResultRefusal),
    Reserved(Option<OwnerResultReservation>),
}
