//! [`OperatorSession`]: the production operator lifecycle shared by the panel
//! and the TUI. Host-play stays authoritative for worker existence, connection,
//! readiness, the login queue, scripts and cancellation; this module decides only
//! when to ask it and reports what it did. Nothing here blocks: removal is a
//! polled clean logout bounded by [`SLOT_REMOVE_TIMEOUT`]; workers are joined once finished.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use api::host_log;
use api::identity::SessionKey;
use host_play::{InstancePermit, Play, SlotStatus};
use vault::{Profile, Vault};

use crate::capacity::{CapacityNotice, RenderPolicyLabel};
use crate::fleet::Fleet;
use crate::operations::{OpChange, OperationBook, OperationId};
use crate::profile_saves::{SaveBook, WriteFailure};
use crate::profiles::ProfileWriter;
use crate::resources::Resources;
use crate::scripts::{ScriptSettingsLog, SettingsWrite};
use crate::surface::SlotSurface;
use crate::views::{QueuePlace, Views};

pub(crate) const SAVING: &str = "profile is still saving";

/// Clean-logout window a connected member gets on removal before its worker
/// is stopped regardless.
pub const SLOT_REMOVE_TIMEOUT: Duration = Duration::from_secs(10);

/// Prefer `last` when it is still in `names`; otherwise the first name.
/// Load all uses this when nothing is selected, matching MultiBox-on.
pub fn pick_focus(names: &[String], last: Option<&str>) -> Option<String> {
    if let Some(last) = last {
        if names.iter().any(|n| n == last) {
            return Some(last.to_string());
        }
    }
    names.first().cloned()
}

mod arm_mirror;
mod commands;
mod fixtures;
mod fleet;
mod fleet_plan;
mod form;
mod frames;
mod lifecycle;
mod loadouts;
mod local_state;
pub(crate) mod map;
mod memory;
mod native_settings;
mod operation_book;
mod order;
mod paint;
mod poll;
pub(crate) mod prefs;
mod profile_writes;
mod projection;
mod run_control;
mod scripts;
mod settle;
mod slots;
mod status;
mod tutorial;
mod types;
mod vault_rows;
mod world_switch;
pub use arm_mirror::ArmMirror;
use arm_mirror::ArmMirrorKind;
pub(crate) use commands::StagedProfileWrite;
pub use commands::{GuardianEdit, SubmitError, Submitted, SurvivalEdit, Targets};
pub use map::{GameInputEvent, MapDesk};
pub(crate) use native_settings::NativeCopyCancellation;
use native_settings::{PendingDelivery, PendingPreparation};
pub use prefs::{
    DrawPolicy, DrawSettings, Notice, SettingEvent, SettingEventState, RENDER_ALL_WARNING_ACK_KEY,
};
use settle::deliver_settings;
pub use tutorial::{TutorialSkipRefusal, TUTORIAL_SKIP_CHEAT, TUTORIAL_SKIP_LABEL};
use types::{DeferredSpawn, PendingRemoval, PendingWrite, ScriptStartKind};
pub use types::{
    GuardianRandom, MemoryNotice, Removal, ScriptStart, Selection, SlotTransition, StartSettled,
    Transition,
};
pub(crate) use types::{ScriptAssignmentWrite, TransitionKind};

pub struct OperatorSession<Io> {
    vault: Option<Vault>,
    /// The state service the open vault was joined over: its profile rows
    /// live in that root, so every write of the vault commits there even if
    /// the session binds another service later.
    vault_state: Option<Arc<host_play::local_state::LocalStateService>>,
    play: Option<Play>,
    fleet: Fleet,
    selected: Option<String>,
    slots: HashMap<String, Io>,
    removals: HashMap<String, PendingRemoval<Io>>,
    /// Spawns queued behind a still-stopping worker, by slot.
    deferred: HashMap<String, DeferredSpawn>,
    statuses: Vec<SlotStatus>,
    /// The next poll's rows; swapped with `statuses` so both keep their
    /// buffers and a steady-state poll allocates nothing.
    polled: Vec<SlotStatus>,
    transitions: Vec<SlotTransition>,
    /// Slot → the stream epoch ([`SlotStatus::stream_epoch`]) it has already
    /// been in game on, so later region rebuilds log their ingame/scene
    /// flips at Debug.
    ingame_streams: HashMap<String, u32>,
    script_lines: Vec<(String, String)>,
    operations: OperationBook,
    /// Durable vault writes, created with the first write.
    writer: Option<ProfileWriter>,
    writes: HashMap<OperationId, PendingWrite>,
    /// Last committed value of each profile with a queued write (`None`: no durable
    /// row yet). Spawns and arms read this, never the staged vault.
    durable: HashMap<String, Option<Profile>>,
    #[cfg(any(test, feature = "test-support"))]
    write_gate: Arc<std::sync::Mutex<()>>,
    /// The newest write per profile: only its failure restores the durable
    /// value, so an older failure cannot undo a newer staged edit.
    latest_write: HashMap<String, OperationId>,
    /// Tombstones retained across removal/recreation fence preparation replies.
    profile_edits: HashMap<String, OperationId>,
    /// Only edits of the same card supersede its pending preparation/delivery.
    native_edits: HashMap<(String, String), OperationId>,
    preparations: HashMap<OperationId, PendingPreparation>,
    deliveries: Vec<PendingDelivery>,
    write_failures: Vec<WriteFailure>,
    /// Profile-form saves in flight and settled ones not yet taken.
    saves: SaveBook,
    /// Settled script-parameter writes, drained by the script coordinator.
    settings_writes: Vec<SettingsWrite>,
    /// Audit metadata for queued script-setting writes.
    script_settings_logs: HashMap<OperationId, ScriptSettingsLog>,

    /// Command-backed script assignment writes, drained by the script coordinator.
    script_assignment_writes: VecDeque<ScriptAssignmentWrite>,
    /// Load Starts whose setup has not settled, by slot.
    starts: HashMap<String, OperationId>,
    settled_starts: Vec<StartSettled>,
    spawn_workers: bool,
    #[cfg(any(test, feature = "test-support"))]
    bypass_asset_startup: bool,
    /// Fleet rows and the selected slot's detail, refreshed by each poll.
    views: Views,
    /// Start-all / marked-Start places fed into the single row derivation.
    start_places: HashMap<String, QueuePlace>,
    /// Operator Relog-nows pending a different owner-authorized session.
    mem_relog: HashMap<String, Option<SessionKey>>,
    /// The bound server's public worlds, read once when the play starts
    /// (`None` on a one-world server): the Switch world choices.
    public_worlds: Option<Arc<host_play::public_worlds::PublicWorlds>>,
    /// Operation outcomes taken by the last poll (reused buffer).
    op_changes: Vec<OpChange>,
    /// Reused buffer for operation log lines.
    op_line: String,
    /// The one process resource meter; its OS probe runs on its own thread.
    resources: Resources,
    /// Per-slot frame state the slot threads share: walk arms, published
    /// snapshots, step latch.
    frames: Arc<crate::frames::FrameShared>,
    #[cfg(feature = "live-harness")]
    live_runner: crate::live::RunnerHandle,
    #[cfg(feature = "scenario-luau")]
    file_scenario: Option<crate::scenario_luau::FileRun>,
    /// Shared preference applied whenever a Play is installed and whenever
    /// either front end updates its projection.
    pause_script_on_manual_walk_abort: bool,
    /// The tutorial probe and skip bookkeeping of the current play
    /// (`session/tutorial.rs`); every play replacement starts it empty.
    tutorial: tutorial::TutorialProbe,
    walk_globals: crate::walk_permissions::WalkGlobals,
    walk_globals_store: Option<host_play::local_state::Preferences>,
    /// The process local-state service the front end's composition root
    /// opened; every `Play` this session adopts uses it, so the process has
    /// one writer for its state files.
    local_state: Option<Arc<host_play::local_state::LocalStateService>>,
    /// The preferences handle the per-frame snapshot read uses, made when
    /// the service is bound.
    preference_reader: Option<crate::prefs::UiPreferences>,
    preferences_adopted: bool,
    preference_error: Option<String>,
    /// The script library refusal startup reported
    /// ([`Self::report_library_error`]).
    library_error: Option<String>,
    /// The combined startup refusals ([`Self::startup_error`]).
    startup_error: Option<String>,
    /// What [`Self::project_startup_error`] last put on a front end's message.
    shown_startup_error: Option<String>,
    initial_preference_failure: Option<crate::prefs::PreferenceError>,
    /// Process-lifetime exclusive root lock (unbound only in library tests).
    _instance: InstancePermit,
    /// Shared host-capacity warning; both front ends read [`Self::capacity_notice`].
    capacity: Option<CapacityNotice>,
    capacity_kind: CapacityKind,
    surface_capacity_render: RenderPolicyLabel,
    capacity_render: RenderPolicyLabel,
    viewport_residency: crate::prefs::ViewportResidency,
    surface_viewport_residency: Option<crate::prefs::ViewportResidency>,
    ephemeral_viewport_residency: bool,
    /// Next evaluate ([`CAPACITY_EVAL_EVERY`] apart).
    capacity_due: Option<Instant>,
    /// Moves whenever [`Self::capacity_notice`] changes.
    capacity_generation: u64,
    /// Moves when the vault's profile rows may have changed; the fleet model
    /// rebuilds its profile universe only then.
    profiles_generation: u64,
    /// The saved Load order, reconciled with the vault.
    profile_order: crate::profile_order::ProfileOrder,
    /// Uids created since the order last reconciled, in creation sequence; the next
    /// reconcile appends them. Empty in steady state.
    created_since_reconcile: Vec<i32>,
    /// The preferences hold a saved order (the operator reordered, or a
    /// rename kept a place): reconcile changes are written back.
    order_saved: bool,
    /// The saved Load order the latest durable snapshot holds: a reorder
    /// whose write fails goes back to it.
    durable_order: crate::profile_order::ProfileOrder,
    /// The stored order member the last snapshot held (`None`: absent), to
    /// tell when the stored order moved.
    durable_order_doc: Option<serde_json::Value>,
    /// Pending and failed state of every saved setting
    /// ([`Self::setting_status`]).
    settings: crate::setting::SettingBook,
    /// The durable preference version the session-owned state (walk
    /// grants, the manual-walk pause, the Load order, the session file)
    /// last followed.
    core_version: Option<api::local_state::StoreVersion>,
    /// The durable preference version the lent models (draw policy, bake
    /// gate, Quester source, walk view) last followed.
    models_version: Option<api::local_state::StoreVersion>,
    /// The session file state the durable preference last asked for.
    session_log_wanted: Option<bool>,
    /// Whether a failure of the session file sink was already reported
    /// for the current durable choice.
    session_sink_reported: bool,
    /// The Quester source the last accepted (still pending) write asked
    /// for, the baseline the next change is made against.
    quester_intent: Option<crate::quester_paths::QuesterPathsView>,
    /// The profiles generation the order was last reconciled at.
    order_reconciled_at: Option<u64>,
    /// Order writes that are not commands (a rename or a reconcile), still
    /// queued on the writer thread; a failure is logged.
    order_writes: Vec<host_play::local_state::QueuedUpdate>,
    /// Operator commands: the book and their settlement state.
    commands: commands::CommandDesk,
    /// Load all's preferred selection when nothing is selected.
    focus_hint: Option<String>,
}

/// How often the session evaluates host capacity.
const CAPACITY_EVAL_EVERY: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CapacityKind {
    #[default]
    Clear,
    Silence,
    Warn,
}

/// The default books, meter and probes a fresh session holds.
type SessionBooks = (
    Fleet,
    OperationBook,
    SaveBook,
    Views,
    Resources,
    tutorial::TutorialProbe,
    crate::walk_permissions::WalkGlobals,
    crate::profile_order::ProfileOrder,
    crate::profile_order::ProfileOrder,
    crate::setting::SettingBook,
    commands::CommandDesk,
);

/// The default fleet, operation and save books, resource meter, tutorial
/// probe, walk globals, saved order pair, settings book and command desk.
fn session_books() -> SessionBooks {
    (
        Fleet::default(),
        OperationBook::default(),
        SaveBook::default(),
        Views::default(),
        Resources::default(),
        tutorial::TutorialProbe::default(),
        crate::walk_permissions::WalkGlobals::default(),
        crate::profile_order::ProfileOrder::default(),
        crate::profile_order::ProfileOrder::default(),
        crate::setting::SettingBook::default(),
        commands::CommandDesk::default(),
    )
}

/// The empty per-slot maps and row queues a fresh session holds.
type SessionMaps<Io> = (
    HashMap<String, Io>,
    HashMap<String, PendingRemoval<Io>>,
    HashMap<String, DeferredSpawn>,
    HashMap<String, u32>,
    HashMap<OperationId, PendingWrite>,
    HashMap<String, Option<Profile>>,
    HashMap<String, OperationId>,
    HashMap<String, OperationId>,
    HashMap<String, OperationId>,
    HashMap<(String, String), OperationId>,
    HashMap<OperationId, PendingPreparation>,
    HashMap<OperationId, ScriptSettingsLog>,
    HashMap<String, QueuePlace>,
    HashMap<String, Option<SessionKey>>,
    Vec<SlotStatus>,
    Vec<SlotStatus>,
    Vec<SlotTransition>,
    Vec<(String, String)>,
    Vec<PendingDelivery>,
    Vec<WriteFailure>,
    Vec<SettingsWrite>,
    VecDeque<ScriptAssignmentWrite>,
    Vec<StartSettled>,
    Vec<OpChange>,
    Vec<i32>,
    Vec<host_play::local_state::QueuedUpdate>,
);

/// The empty per-slot maps and row queues a fresh session holds.
fn session_maps<Io>() -> SessionMaps<Io> {
    (
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        VecDeque::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    )
}
