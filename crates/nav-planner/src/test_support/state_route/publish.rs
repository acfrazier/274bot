use std::num::{NonZeroU32, NonZeroU64};
use std::sync::Arc;
use std::time::Duration;

use api_read::identity::{Deadline, ProcessIncarnation, RequestIdMinter, Scope, WorkIdentity};
use api_read::snapshot::WorldTile;
use api_read::work::{
    InputRevision, InspectionPhase, MonotonicClock, SharedCancellation, SliceBudget, StepContext,
    SystemClock,
};

use crate::contract::{NavLease, RoutePlanLease};
use crate::producer::{self, OwnerResultLedger};
use crate::router::{CursorStep, FindOptions, SearchCursor, SearchOutcome, SearchRequest};
use crate::WorldState;

/// Publishes the settled route for one fixture direction and returns its
/// route-plan lease.
pub(super) fn publish(
    lease: &NavLease,
    state: Arc<WorldState>,
    from: WorldTile,
    to: WorldTile,
) -> RoutePlanLease {
    let mut cursor = SearchCursor::new(
        SearchRequest::Single {
            from,
            to,
            options: FindOptions::default(),
            avoid: Box::new([]),
            max_settles: 32,
        },
        lease.clone(),
        state,
    )
    .expect("fixture search has valid endpoints and a matching pack");
    let units = NonZeroU32::new(64).expect("positive fixture slice budget");
    let clock = SystemClock;
    let cancel = SharedCancellation::new();
    let route = (0..32)
        .find_map(|_| {
            let budget =
                SliceBudget::new(units, Deadline::after(clock.now(), Duration::from_secs(5)));
            match cursor.advance(&mut StepContext::<InspectionPhase>::new(
                &clock, budget, &cancel,
            )) {
                CursorStep::Complete(completion) => {
                    let SearchOutcome::Single { route } = completion.into_parts().0 else {
                        panic!("single-target search returned another result shape");
                    };
                    Some(route.expect("fixture route must exist"))
                }
                CursorStep::Yielded => None,
                CursorStep::Cancelled(reason) => panic!("fixture search was cancelled: {reason:?}"),
                CursorStep::Failed(error) => panic!("fixture search failed: {error:?}"),
            }
        })
        .expect("small fixture route search completes");
    let bound = producer::compact_route_result_bytes(&route).expect("fixture has a bounded route");
    let ledger = OwnerResultLedger::with_limits(bound, bound);
    let charge = ledger
        .reserve_compact_route(&route)
        .expect("ledger budget covers the fixture route");
    let identity = fixture_identity();
    producer::publish_compact_route(lease, identity, InputRevision::FIRST, route, charge)
}

/// The process-scoped work identity the fixture publisher stamps routes with.
fn fixture_identity() -> WorkIdentity {
    WorkIdentity::new(
        RequestIdMinter::new()
            .mint()
            .expect("the first request ID is available"),
        ProcessIncarnation::from_start_nonce(NonZeroU64::MIN),
        Scope::Process,
        None,
    )
    .expect("fixture uses a process-scoped identity")
}
