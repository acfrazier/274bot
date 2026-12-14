use super::*;
use crate::gatherer::card::tests::desert_north_prepared_for_test;
use crate::gatherer::GatherRetained;
use crate::native::ActionError;
use api::selected::RunKey;
use std::sync::Arc;

fn test_gatherer() -> Gatherer {
    let (config, prepared) = desert_north_prepared_for_test();
    Gatherer::new(
        RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        config,
        prepared,
        GatherRetained::default(),
    )
}

#[test]
fn oneop_unsettled_retries_up_to_bound_and_resets_on_settle() {
    let mut g = test_gatherer();
    for attempt in 1..=MAX_ONEOP_RETRIES {
        g.needs_validate = false;
        g.operation_settled(false);
        assert!(
            g.failure.is_none(),
            "attempt {attempt}/{MAX_ONEOP_RETRIES} must retry, not fail"
        );
        assert!(
            g.needs_validate,
            "unsettled retry must request revalidation"
        );
        assert_eq!(g.scratch.oneop_misses, attempt);
    }

    g.operation_settled(true);
    assert!(g.failure.is_none());
    assert_eq!(g.scratch.oneop_misses, 0);

    for _ in 0..MAX_ONEOP_RETRIES {
        g.operation_settled(false);
        assert!(g.failure.is_none());
    }
    g.operation_settled(false);
    let failure = g
        .failure
        .as_ref()
        .expect("exhausting MAX_ONEOP_RETRIES must fail");
    assert_eq!(failure.code.as_ref(), "oneop-failed");
}

#[test]
fn transient_action_errors_retry_bounded_while_terminal_errors_fail_immediately() {
    let mut g = test_gatherer();
    let transients = [
        ActionError::Busy,
        ActionError::Stale,
        ActionError::Cancelled,
        ActionError::Unavailable(Arc::from("table loading")),
        ActionError::Stale,
    ];
    for (idx, err) in transients.into_iter().enumerate() {
        g.needs_validate = false;
        g.action_failure(err);
        assert!(
            g.failure.is_none(),
            "transient error {} must retry",
            idx + 1
        );
        assert!(g.needs_validate);
    }
    assert_eq!(
        g.scratch.transient_action_retries,
        MAX_TRANSIENT_ACTION_RETRIES
    );

    g.action_failure(ActionError::Stale);
    assert_eq!(
        g.failure.as_ref().map(|f| f.code.as_ref()),
        Some("action-error")
    );

    let mut g2 = test_gatherer();
    g2.action_failure(ActionError::Failed(Arc::from("hard refusal")));
    assert_eq!(
        g2.failure.as_ref().map(|f| f.code.as_ref()),
        Some("action-error")
    );
    assert_eq!(g2.scratch.transient_action_retries, 0);
}
