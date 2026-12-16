//! Pick outcomes and their byte accounting: the retained `PickResult`, its
//! owner-result ledger bound and the cooperative bank-route assessment that
//! feeds a `Reachable` grant.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::admission::{self, Admission};
use crate::walk_permissions::DangerDecision;
use api::identity::WorkIdentity;
use api::snapshot::WorldTile;
use api::work::InputRevision;
use nav_planner::world::NavWorld;
use script::combat::risk::{RouteAssessment, UnknownWhy};
use script::native::WalkRefusal;
use script::native_bank::ServicePickOutcome;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PickKind {
    NearShortcut = 1,
    Reachable = 2,
    AirFallback = 3,
    NoCandidate = 4,
}

pub(crate) struct CompactPlan {
    pub(crate) lease: nav_planner::contract::RoutePlanLease,
}
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub(crate) struct LegacyPickResult {
    pub(crate) index: Option<usize>,
    pub(crate) access_tile: Option<WorldTile>,
    pub(crate) kind: PickKind,
    pub(crate) route: Option<nav_planner::router::Route>,
}
pub(crate) struct PickResult {
    pub(crate) index: Option<usize>,
    pub(crate) access_tile: Option<WorldTile>,
    pub(crate) kind: PickKind,
    pub(crate) route: Option<nav_planner::router::CompactRoute>,
    pub(crate) nav_lease: Option<nav_planner::contract::NavLease>,
    pub(crate) plan: Option<CompactPlan>,
    pub(crate) service_outcome: Option<ServicePickOutcome>,
    pub(crate) prereq_gates: Option<Arc<[api::prereq_steps::ActionableGate]>>,
    pub(crate) failure_detail: Option<Arc<str>>,
    pub(crate) assessment: Option<Arc<RouteAssessment>>,
    pub(crate) refusal: Option<WalkRefusal>,
    pub(crate) grant: Option<BankWalkGrant>,
}
#[derive(Clone, Copy)]
pub(crate) struct BankWalkGrant {
    pub(crate) decision: DangerDecision,
    pub(crate) run: api::selected::RunKey,
    pub(crate) nav: nav_planner::contract::NavIdentity,
}
impl PickResult {
    pub(crate) fn plain(
        index: Option<usize>,
        access_tile: Option<WorldTile>,
        kind: PickKind,
    ) -> Self {
        Self {
            index,
            access_tile,
            kind,
            route: None,
            nav_lease: None,
            plan: None,
            service_outcome: None,
            prereq_gates: None,
            failure_detail: None,
            assessment: None,
            refusal: None,
            grant: None,
        }
    }

    pub(crate) fn service(outcome: ServicePickOutcome) -> Self {
        Self {
            index: None,
            access_tile: None,
            kind: PickKind::NoCandidate,
            route: None,
            nav_lease: None,
            plan: None,
            service_outcome: Some(outcome),
            prereq_gates: None,
            failure_detail: None,
            assessment: None,
            refusal: None,
            grant: None,
        }
    }

    pub(crate) fn incomplete(detail: impl Into<Arc<str>>, nodes_settled: Option<usize>) -> Self {
        let mut result = Self::plain(None, None, PickKind::NoCandidate);
        result.failure_detail = Some(detail.into());
        result.refusal = Some(WalkRefusal::SearchIncomplete { nodes_settled });
        result
    }

    pub(crate) fn retained_bytes(&self) -> Option<usize> {
        let route = self
            .route
            .as_ref()
            .map_or(Some(0), nav_planner::producer::compact_route_storage_bytes)?;
        let service = match &self.service_outcome {
            Some(ServicePickOutcome::NoPath {
                unresolved: Some(gates),
                ..
            }) => arc_slice_heap_bytes::<api::selected::QuestGate>(gates.len())?,
            _ => 0,
        };
        let gates = self.prereq_gates.as_ref().map_or(Some(0), |gates| {
            std::mem::size_of_val(gates.as_ref()).checked_add(2 * std::mem::size_of::<usize>())
        })?;
        let detail = self.failure_detail.as_ref().map_or(Some(0), |detail| {
            detail.len().checked_add(2 * std::mem::size_of::<usize>())
        })?;
        let assessment = self
            .assessment
            .as_deref()
            .map_or(Some(0), bank_assessment_bytes)?;
        route
            .checked_add(service)?
            .checked_add(gates)?
            .checked_add(detail)?
            .checked_add(assessment)
    }

    pub(crate) fn owner_result_bytes(&self) -> Option<usize> {
        nav_planner::producer::OwnerResultLedger::owner_result_bytes::<Self>(self.retained_bytes()?)
    }

    pub(crate) fn into_owner_result(
        mut self,
        identity: WorkIdentity,
        revision: InputRevision,
        reservation: nav_planner::producer::OwnerResultReservation,
    ) -> Arc<nav_planner::producer::OwnerResult<Self>> {
        if let Some(route) = self.route.take() {
            let lease = self
                .nav_lease
                .take()
                .expect("a routed bank pick retains its navigation lease");
            self.plan = Some(CompactPlan {
                lease: nav_planner::producer::publish_compact_route(
                    &lease,
                    identity,
                    revision,
                    route,
                    reservation.clone(),
                ),
            });
        }
        reservation.hold(self)
    }
}
pub(crate) fn bank_assessment_bytes(assessment: &RouteAssessment) -> Option<usize> {
    arc_slice_heap_bytes::<RouteAssessment>(1)?
        .checked_add(arc_slice_heap_bytes::<u8>(assessment.reason.len())?)?
        .checked_add(std::mem::size_of_val(assessment.plan.intervals.as_ref()))?
        .checked_add(std::mem::size_of_val(assessment.plan.crossings.as_ref()))?
        .checked_add(std::mem::size_of_val(assessment.crossings.as_ref()))?
        .checked_add(std::mem::size_of_val(assessment.supplies.as_ref()))
}

type BankAssessment = (Option<Arc<RouteAssessment>>, Option<WalkRefusal>);
type BankAssessmentFuture = Pin<Box<dyn Future<Output = BankAssessment> + Send>>;

/// Own the compact route while sampling it. Neither a copy nor a route lease
/// is returned to the seat: its walk must be judged from fresh observations.
pub(crate) async fn assess_bank_route(
    world: Arc<NavWorld>,
    lease: nav_planner::contract::NavLease,
    admission: Admission,
    route: Option<nav_planner::router::CompactRoute>,
) -> BankAssessment {
    let route = route.as_ref().expect("assessment owns the winning route");
    let Ok(view) = nav_planner::producer::compact_route_view(&lease, route) else {
        let assessment = admission::unknown_assessment(
            UnknownWhy::NavIdentity,
            "Bank route assessment unknown: navigation lease identity unavailable",
            &admission,
        );
        return (
            Some(assessment),
            Some(WalkRefusal::Unknown(UnknownWhy::NavIdentity)),
        );
    };
    let assessment = admission::assess_view_cooperative(
        view,
        &world,
        &admission,
        &mut admission::route_yield_unit,
    )
    .await;
    let refusal = (!admission::permits_view(view, &world, &admission, &assessment))
        .then(|| admission::verdict_refusal(assessment.verdict));
    (Some(assessment), refusal)
}

pub(crate) struct BankAssessmentWork {
    pub(crate) future: BankAssessmentFuture,
    pub(crate) retained_bytes: usize,
    pub(crate) index: usize,
    pub(crate) access_tile: WorldTile,
    pub(crate) ticks: f64,
}

pub(crate) fn arc_slice_heap_bytes<T>(length: usize) -> Option<usize> {
    let payload = std::alloc::Layout::array::<T>(length).ok()?;
    let (layout, _) = std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
        .extend(payload)
        .ok()?;
    Some(layout.pad_to_align().size())
}
