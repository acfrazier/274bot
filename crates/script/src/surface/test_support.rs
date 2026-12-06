use super::{
    PostedSnapshotFacts, ScriptStopReceipt, SnapshotWakeFlags, StopCompletion, SurfaceError,
    SurfaceExchange, SurfaceFactory, SurfaceKind, SurfaceLifecycle, SurfaceObservation,
    SurfaceReady, SurfaceRun, SurfaceStart, TickOutcome,
};
use crate::interact::{InteractReq, QueuedInteract};
use crate::native::recovery_hints::RecoveryHintsCell;
use crate::native::seat_rows::QueuedSeatBatch;
use crate::native::snapshot_source::{NativeFactsInput, SnapshotInput};
use crate::native::SettingsBag;
use crate::paint::ScriptPaint;
use api::identity::ExecutionId;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// A runtime-neutral card accepted by the core stub factory.
#[derive(Debug)]
pub struct StubSurfaceCard;

impl super::SurfaceCard for StubSurfaceCard {
    fn kind(&self) -> SurfaceKind {
        SurfaceKind::Js
    }

    fn family(&self) -> Option<super::SurfaceFamily> {
        None
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
mod factory;
mod handle;
mod operation;
mod run;

pub use factory::StubSurfaceFactory;
pub use handle::StubSurfaceHandle;
pub use operation::StubSurfaceOperation;
pub use run::StubSurfaceRun;

/// Acceptance results for the two snapshot post kinds, set together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotAcceptance {
    /// Whether delta posts are accepted.
    pub delta: bool,
    /// Whether wake posts are accepted.
    pub wake: bool,
}

#[derive(Default)]
struct StubRetirement {
    deferred: bool,
    pending: Option<(Sender<StopCompletion>, StopCompletion)>,
}

/// Queued inputs, logs and recorded operations that the slot drains or tests read.
#[derive(Default)]
struct StubSurfaceQueues {
    interacts: Mutex<Vec<QueuedInteract>>,
    seat_batches: Mutex<Vec<QueuedSeatBatch>>,
    lifecycle: Mutex<Vec<InteractReq>>,
    tick_outcomes: Mutex<Vec<TickOutcome>>,
    logs: Mutex<Vec<String>>,
    retirement_logs: Mutex<Vec<String>>,
    ignored_randoms: Mutex<Vec<String>>,
    operations: Mutex<Vec<StubSurfaceOperation>>,
}

/// Reports and observations that start empty and are set by tests.
#[derive(Default)]
struct StubSurfaceReports {
    execution_sequence: Mutex<(u64, bool)>,
    stop_receipt: Mutex<Option<ScriptStopReceipt>>,
    posted_facts: Mutex<Option<PostedSnapshotFacts>>,
    journal_wait: Mutex<Option<super::JournalWait>>,
    expired_hold_owners: Mutex<[Option<api::identity::RequestId>; 2]>,
    retirement_hook_failure: Mutex<Option<crate::native::ScriptFailure>>,
    retirement: Mutex<StubRetirement>,
    memory_metrics: Mutex<Option<serde_json::Value>>,
    paint: Mutex<Option<Arc<ScriptPaint>>>,
}

struct StubSurfaceState {
    start: SurfaceStart,
    execution: Mutex<ExecutionId>,
    recovery_hints: Arc<RecoveryHintsCell>,
    readiness: Mutex<SurfaceReady>,
    generation: AtomicU64,
    execution_active: AtomicBool,
    reset_session_work_result: AtomicU64,
    reconnect_session_work_result: AtomicU64,
    paused: AtomicBool,
    stopped: AtomicBool,
    stop_called: AtomicBool,
    lent_delivery: AtomicBool,
    script_cut: AtomicBool,
    snapshot_delta_accepts: AtomicBool,
    snapshot_wake_accepts: AtomicBool,
    posted_facts_reads: AtomicUsize,
    channel_events_accept: AtomicBool,
    seat_page_accept: AtomicBool,
    queues: StubSurfaceQueues,
    reports: StubSurfaceReports,
    live_walking_operation: AtomicBool,
    manual_walk_intent_sequence: AtomicU64,
    journal_paint_hidden: AtomicBool,
    probe_response: Mutex<Result<serde_json::Value, String>>,
    memory_progress: Mutex<serde_json::Value>,
}

impl StubSurfaceState {
    fn new(
        start: SurfaceStart,
        execution: ExecutionId,
        recovery_hints: Arc<RecoveryHintsCell>,
    ) -> Self {
        Self {
            start,
            execution: Mutex::new(execution),
            recovery_hints,
            readiness: Mutex::new(SurfaceReady::Pending),
            generation: AtomicU64::new(0),
            execution_active: AtomicBool::new(false),
            reset_session_work_result: AtomicU64::new(0),
            reconnect_session_work_result: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            stop_called: AtomicBool::new(false),
            lent_delivery: AtomicBool::new(false),
            script_cut: AtomicBool::new(false),
            snapshot_delta_accepts: AtomicBool::new(true),
            snapshot_wake_accepts: AtomicBool::new(true),
            posted_facts_reads: AtomicUsize::new(0),
            channel_events_accept: AtomicBool::new(true),
            seat_page_accept: AtomicBool::new(true),
            queues: StubSurfaceQueues::default(),
            reports: StubSurfaceReports::default(),
            live_walking_operation: AtomicBool::new(false),
            manual_walk_intent_sequence: AtomicU64::new(0),
            journal_paint_hidden: AtomicBool::new(false),
            probe_response: Mutex::new(Ok(serde_json::Value::Null)),
            memory_progress: Mutex::new(serde_json::json!({})),
        }
    }
}

fn record(state: &StubSurfaceState, operation: StubSurfaceOperation) {
    state
        .queues
        .operations
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(operation);
}
