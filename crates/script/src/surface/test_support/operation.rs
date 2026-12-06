//! The operations a stub run records, for tests to read back in call order.

use super::*;
use api::identity::ExecutionId;

/// One call made on a [`StubSurfaceRun`]. The fixture retains operation
/// arguments where tests may need to verify what the slot sent.
#[derive(Clone, Debug, PartialEq)]
pub enum StubSurfaceOperation {
    /// The slot queried setup readiness.
    PollReady,
    /// The slot queried the generation.
    Generation,
    /// The slot queried execution activity.
    ExecutionActive,
    /// The slot queried the execution sequence.
    ExecutionSequence,
    /// The slot aligned the execution identity.
    AlignExecution(ExecutionId),
    /// The slot reset session work.
    ResetSessionWork(Option<ExecutionId>),
    /// The slot reconnected session work.
    ReconnectSessionWork(Option<ExecutionId>),
    /// The slot paused the surface.
    Pause,
    /// The slot resumed the surface.
    Resume,
    /// The slot transferred the run to retirement.
    Stop,
    /// The slot queried the terminal state.
    Stopped,
    /// The slot queried the script stop receipt.
    ScriptStopReceipt,
    /// The slot consumed a script-cut request.
    TakeScriptCut,
    /// The slot posted a snapshot delta.
    PostSnapshotDelta { tick: u64, force_banks: bool },
    /// The slot posted a snapshot wake.
    PostSnapshotWake {
        tick: u64,
        force_banks: bool,
        preserve_inv: bool,
    },
    /// The slot posted channel events.
    PostChannelEvents(Vec<InteractReq>),
    /// The slot posted a settings bag.
    PostSettingsBag(SettingsBag),
    /// The slot posted loadouts.
    PostLoadouts(Vec<api::loadout::Loadout>),
    /// The slot reported a game tick.
    OnGameTickAt { tick: u64, input_identity: u64 },
    /// The slot reported a snapshot change.
    OnSnapshotChangeAt { tick: u64, input_identity: u64 },
    /// The slot dispatched a posted seat page.
    OnSeatPageAt {
        tick: u64,
        input_identity: u64,
        release_floor: u64,
    },
    /// The slot lent one bounded entry to a synchronous surface.
    DispatchLent {
        wake: super::super::SurfaceWake,
        held: bool,
        tick: u64,
        input_identity: u64,
        authority_identity: u64,
        has_progress: bool,
    },
    /// The slot drained stamped interactions.
    DrainInteractsStamped,
    /// The slot restored stamped interactions.
    RestoreInteractsStamped { count: usize },
    /// The slot drained seat batches.
    DrainSeatBatches,
    /// The slot restored seat batches.
    RestoreSeatBatches { count: usize },
    /// The slot drained lifecycle interactions.
    DrainLifecycle,
    /// The slot drained tick outcomes.
    DrainTickOutcomes,
    /// The slot discarded queued mouse interactions.
    DiscardMouseInteracts { count: usize },
    /// The slot rearmed a host-discarded walk.
    RearmHostDiscardedWalk { token: u64 },
    /// The slot requested a recovery anchor.
    RequestRecoveryAnchor,
    /// The slot queried the live walking-operation state.
    LiveWalkingOperation,
    /// The slot recorded a manual walk takeover.
    NoteManualWalkTakeover { user_move_intent_seq: u64 },
    /// The slot queried the paint frame.
    Paint,
    /// The slot sent a paint click.
    PaintClick { id: String },
    /// The slot selected a paint entry.
    PaintSelect { key: String, name: String },
    /// The slot queried journal-paint visibility.
    JournalPaintHidden { now: Instant },
    /// The slot evaluated a probe expression.
    Probe { expr: String },
    /// The slot drained log lines.
    DrainLogs,
    /// The slot queried ignored random names.
    IgnoredRandoms,
    /// The slot queried one ignored random name.
    IgnoresRandom { name: String },
    /// The slot queried memory metrics.
    MemoryMetrics,
    /// The slot queried memory progress.
    MemoryProgress,
    /// The slot queried the seat-batch backlog through test hooks.
    SeatBatchBacklog,
    /// The slot queried the retained fold-batch count through test hooks.
    HeldFoldLen,
}
