//! Re-queueing a refused slot restarts its startup-phase clock.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use api::lifecycle::LoginRefusal;
use parking_lot::Mutex as QueueMutex;

use super::enqueue_queue_place;
use crate::login_queue::LoginQueue;
use crate::{SlotArm, SlotStatus, StartupPhase};

#[test]
fn requeue_after_a_refusal_starts_the_queueing_phase_clock() {
    let queue = Arc::new(QueueMutex::new(LoginQueue::default()));
    let refused_at = Instant::now()
        .checked_sub(Duration::from_secs(5))
        .expect("monotonic clock is past five seconds");
    let statuses = Arc::new(Mutex::new(vec![SlotStatus {
        username: "alice".to_string(),
        startup_phase: StartupPhase::Error,
        startup_phase_started: refused_at,
        error: Some("login refused".to_string()),
        login_refusal: Some(LoginRefusal::PlayerSaveRejected),
        ..SlotStatus::default()
    }]));
    let arm = SlotArm::new(1, true);

    enqueue_queue_place(&queue, &statuses, "alice", 1, &arm);

    let rows = statuses.lock().expect("statuses mutex poisoned");
    assert_eq!(rows[0].startup_phase, StartupPhase::Queueing);
    assert!(
        rows[0].startup_phase_started > refused_at,
        "Queueing kept the refused Error phase's start"
    );
    assert_eq!(rows[0].login_refusal, None);
}
