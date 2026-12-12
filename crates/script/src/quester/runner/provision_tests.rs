//! Survival food fetch refusals: which refused fetches fall back to waiting
//! on regeneration and which stay terminal.

use super::*;
use crate::survival::math::{NeedWhy, SurvivalNeed};

const FOOD: SurvivalNeed = SurvivalNeed::Food {
    count: 3,
    ref_heal: 12,
};
const CURE: SurvivalNeed = SurvivalNeed::Cure {
    or_food: 2,
    ref_heal: 12,
    why: NeedWhy::Lethal,
};

fn blocked() -> Poll<Result<ProvisionEvent, ActionError>> {
    Poll::Ready(Ok(ProvisionEvent::Blocked {
        item: Arc::from("inventory capacity needs 1 additional safe slots"),
    }))
}

fn failed(error: ActionError) -> Poll<Result<ProvisionEvent, ActionError>> {
    Poll::Ready(Err(error))
}

#[test]
fn unreachable_food_fetches_fall_back_to_regeneration() {
    let unreachable = [
        blocked(),
        failed(ActionError::Unavailable(Arc::from("no eligible bank"))),
        failed(ActionError::Failed(Arc::from("no route to the shop"))),
        failed(ActionError::Blocked(Arc::from("no vendor sells it"))),
    ];
    for result in &unreachable {
        assert!(food_fetch_refused(FOOD, result), "{result:?}");
    }
}

#[test]
fn a_refused_cure_fetch_stays_terminal() {
    for result in [
        blocked(),
        failed(ActionError::Unavailable(Arc::from("no eligible bank"))),
    ] {
        assert!(!food_fetch_refused(CURE, &result), "{result:?}");
    }
}

#[test]
fn transient_and_interrupted_fetches_are_not_refusals() {
    for result in [
        Poll::Pending,
        Poll::Ready(Ok(ProvisionEvent::Ready)),
        failed(ActionError::Busy),
        failed(ActionError::CombatInterrupted),
        failed(ActionError::UserInput),
    ] {
        assert!(!food_fetch_refused(FOOD, &result), "{result:?}");
    }
}
