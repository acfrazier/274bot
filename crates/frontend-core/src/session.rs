//! [`OperatorSession`]: the production operator lifecycle shared by the panel
//! and the TUI. Host-play stays authoritative for worker existence, connection,
//! readiness, the login queue, scripts and cancellation; this module decides only
//! when to ask it and reports what it did. Nothing here blocks: removal is a
//! polled clean logout bounded by [`SLOT_REMOVE_TIMEOUT`]; workers are joined once finished.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use api::host_log;
use api::hostlog::{Category, Level, Source};
use api::identity::SessionKey;
use api::lifecycle::Intent;
use host::{CapacityEval, FrameBuf, SlotInput};
use host_play::{InstancePermit, Play, SlotArm, SlotStatus, WalkArms};
use vault::{Profile, ProfileSettings, RandomEventPolicy, Vault, VaultChange};

use crate::capacity::{CapacityNotice, CapacityWarning, RenderPolicyLabel};
use crate::fleet::Fleet;
use crate::operations::{
    write_op, ActionKind, OpChange, OperationBook, OperationId, OperationReport, Outcome,
};
use crate::profile_saves::{SaveBook, SaveRecord, SaveResult, SaveSettled, WriteFailure};
use crate::profiles::{ProfileAuditBefore, ProfileAuditKind, ProfileWriter, Written};
use crate::resources::{ResourceView, Resources};
use crate::scripts::{
    LiveDelivery, LiveSettings, ScriptSettingsLog, SettingsResult, SettingsWrite,
};
use crate::surface::SlotSurface;
use crate::views::{FleetView, Inputs, QueuePlace, Views};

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

mod commands;
mod fleet;
mod fleet_plan;
mod form;
mod loadouts;
pub(crate) mod map;
mod memory;
mod native_settings;
mod order;
mod poll;
pub(crate) mod prefs;
mod profile_writes;
mod run_control;
mod scripts;
mod settle;
mod slots;
mod tutorial;
mod types;
mod vault_rows;
mod world_switch;
pub(crate) use commands::StagedProfileWrite;
pub use commands::{GuardianEdit, SubmitError, Submitted, SurvivalEdit, Targets};
pub use map::{GameInputEvent, MapDesk};
pub(crate) use native_settings::NativeCopyCancellation;
use native_settings::{PendingDelivery, PendingPreparation};
pub use prefs::{DrawPolicy, Notice, SettingEvent, SettingEventState, RENDER_ALL_WARNING_ACK_KEY};
use settle::deliver_settings;
pub use tutorial::{TutorialSkipRefusal, TUTORIAL_SKIP_CHEAT, TUTORIAL_SKIP_LABEL};
pub use types::{
    ArmMirror, MemoryNotice, Removal, ScriptStart, Selection, SlotTransition, StartSettled,
    Transition,
};
use types::{ArmMirrorKind, DeferredSpawn, PendingRemoval, PendingWrite, ScriptStartKind};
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
    capacity_render: RenderPolicyLabel,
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

impl<Io> OperatorSession<Io> {
    /// A session that retains the product startup's exclusive root permit.
    pub fn open(permit: crate::launch::InstancePermit) -> Self {
        Self::new(permit.into_host())
    }

    pub fn new(instance: InstancePermit) -> Self {
        crate::log::global();
        Self {
            vault: None,
            vault_state: None,
            play: None,
            fleet: Fleet::default(),
            selected: None,
            slots: HashMap::new(),
            removals: HashMap::new(),
            deferred: HashMap::new(),
            statuses: Vec::new(),
            polled: Vec::new(),
            transitions: Vec::new(),
            ingame_streams: HashMap::new(),
            script_lines: Vec::new(),
            operations: OperationBook::default(),
            writer: None,
            writes: HashMap::new(),
            durable: HashMap::new(),
            #[cfg(any(test, feature = "test-support"))]
            write_gate: Arc::default(),
            latest_write: HashMap::new(),
            profile_edits: HashMap::new(),
            native_edits: HashMap::new(),
            preparations: HashMap::new(),
            deliveries: Vec::new(),
            write_failures: Vec::new(),
            saves: SaveBook::default(),
            script_settings_logs: HashMap::new(),

            settings_writes: Vec::new(),
            script_assignment_writes: VecDeque::new(),
            starts: HashMap::new(),
            settled_starts: Vec::new(),
            spawn_workers: true,
            #[cfg(any(test, feature = "test-support"))]
            bypass_asset_startup: false,
            views: Views::default(),
            start_places: HashMap::new(),
            mem_relog: HashMap::new(),
            public_worlds: None,
            op_changes: Vec::new(),
            op_line: String::new(),
            resources: Resources::default(),
            frames: Arc::new(crate::frames::FrameShared::new()),
            #[cfg(feature = "live-harness")]
            live_runner: crate::live::RunnerHandle::default(),
            #[cfg(feature = "scenario-luau")]
            file_scenario: None,
            pause_script_on_manual_walk_abort: true,
            tutorial: tutorial::TutorialProbe::default(),
            walk_globals: crate::walk_permissions::WalkGlobals::default(),
            walk_globals_store: None,
            local_state: None,
            preference_reader: None,
            preferences_adopted: false,
            preference_error: None,
            library_error: None,
            startup_error: None,
            shown_startup_error: None,
            initial_preference_failure: None,
            _instance: instance,
            capacity: None,
            capacity_kind: CapacityKind::Clear,
            capacity_render: RenderPolicyLabel::OnlySelected,
            capacity_due: None,
            capacity_generation: 0,
            profiles_generation: 0,
            profile_order: crate::profile_order::ProfileOrder::default(),
            created_since_reconcile: Vec::new(),
            order_saved: false,
            durable_order: crate::profile_order::ProfileOrder::default(),
            durable_order_doc: None,
            settings: crate::setting::SettingBook::default(),
            core_version: None,
            models_version: None,
            session_log_wanted: None,
            session_sink_reported: false,
            quester_intent: None,
            order_reconciled_at: None,
            order_writes: Vec::new(),
            commands: commands::CommandDesk::default(),
            focus_hint: None,
        }
    }

    #[cfg(feature = "live-harness")]
    pub fn live_runner(&self) -> &crate::live::RunnerHandle {
        &self.live_runner
    }

    /// Stage a generic file scenario for the next Play created by this
    /// session.
    #[cfg(feature = "scenario-luau")]
    pub fn stage_file_scenario(
        &mut self,
        run: crate::scenario_luau::FileRun,
    ) -> Result<(), String> {
        if self.play.is_some() || self.file_scenario.is_some() {
            return Err("a file scenario can only be staged once before Play starts".into());
        }
        self.file_scenario = Some(run);
        Ok(())
    }

    /// [`Self::start`] for front-end and integration test fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn start_for_test(&mut self, vault: Vault, play: Play) {
        self.start(vault, play);
        self.adopt_fixture_state();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn adopt_fixture_state(&mut self) {
        self.vault_state = self
            .vault
            .as_ref()
            .map(|vault| host_play::profile_vault::fixture_service(vault.path()));
    }

    /// Adopt an unlocked vault and its freshly built [`Play`]. No slot is
    /// spawned here.
    pub(crate) fn start(&mut self, vault: Vault, mut play: Play) {
        for profile in vault.profiles() {
            api::hostlog::register_secret(&profile.password);
        }
        if let Some(service) = self.local_state.as_ref() {
            play.adopt_local_state(Arc::clone(service));
        }
        play.set_pause_script_on_manual_walk_abort(self.pause_script_on_manual_walk_abort);
        play.set_walk_globals(self.walk_globals.to_host());
        if let Some(preferences) = self.walk_globals_store.as_ref() {
            play.set_walk_globals_store(preferences.clone());
        }
        play.statuses_into(&mut self.statuses);
        self.public_worlds = play
            .server_profile()
            .and_then(|profile| profile.public_worlds())
            .cloned();
        self.play = Some(play);
        self.tutorial = tutorial::TutorialProbe::default();
        self.vault = Some(vault);
        self.vault_state = self.local_state.clone();
        self.profiles_generation = self.profiles_generation.wrapping_add(1);
        self.writer = None;
        // Publish the UID/name projection before any startup or explicit Load.
        self.reconcile_profile_order();
    }

    /// Start the play session `launch` describes, with `hook` as the front
    /// end's per-frame client work on every slot, and adopt it with `vault`.
    pub(crate) fn start_play(
        &mut self,
        vault: Vault,
        launch: crate::launch::PlayLaunch,
        hook: Arc<dyn crate::frames::FrameHook>,
    ) -> Result<(), String> {
        use crate::launch::LaunchParts;
        let (parts, auto_world, keep_world_state) = launch.into_parts();
        let map_members = parts.map_members();
        self.frames.set_keep_world_state(keep_world_state);
        let ops = crate::frames::ClientOps::new(
            host_play::player_here_tile,
            host_play::Host::publish_frontend_snapshot,
            host_play::step_walk_arm_follow,
            |client| client.gens.player,
        );
        #[cfg(feature = "live-harness")]
        let ops = ops.with_live_frame(crate::live::ScenarioFrame::new(
            self.live_runner.share(),
            scenario::ScenarioRunner::tick_with_hold,
            scenario::ScenarioRunner::companion_tick,
        ));
        let per_frame = crate::frames::slot_frame(Arc::clone(&self.frames), hook, ops);
        let mut play = match parts {
            LaunchParts::Validated(validated, mainland) => {
                host_play::run_prepared_template_and_state(
                    validated,
                    mainland,
                    self.local_state.clone(),
                    Vec::new(),
                    |_| (None, None),
                    per_frame,
                )?
            }
            LaunchParts::Template(template, mainland) => host_play::run_with_template_and_state(
                template,
                mainland,
                self.local_state.clone(),
                Vec::new(),
                |_| (None, None),
                per_frame,
            )?,
            LaunchParts::Direct(options) => {
                host_play::run_with_io(&options, Vec::new(), |_| (None, None), per_frame)
            }
        };
        #[cfg(feature = "scenario-luau")]
        if let Some(run) = self.file_scenario.take() {
            // The File vault holds exactly the run's minted role accounts;
            // Play must own them before the run attaches.
            for profile in vault.profiles() {
                play.remember_profile(profile.clone());
            }
            play.attach_file_scenario(run)?;
        }
        if let Some(number) = auto_world {
            play.set_auto_world(number)?;
        }
        self.frames.bind_world(play.world(), map_members);
        self.frames.bind_script_nav_paint(play.script_nav_paint());
        self.start(vault, play);
        #[cfg(feature = "live-harness")]
        {
            // `start` adopts the session state before the runner snapshots its StartHandle.
            self.live_runner
                .install_play(self.play.as_ref().expect("started play is installed"));
        }
        Ok(())
    }

    /// Open (or create) the vault at `path` with `typed`, join it with its saved
    /// rows, then start the play session `launch` describes. Nothing is listed or
    /// launched before the join succeeds.
    pub(crate) fn unlock_vault(
        &mut self,
        path: &std::path::Path,
        typed: &str,
        launch: crate::launch::PlayLaunch,
        hook: Arc<dyn crate::frames::FrameHook>,
        create: bool,
    ) -> Result<(), crate::launch::UnlockError> {
        use crate::launch::{UnlockError, UnlockStage};
        let service = self.local_state.clone().ok_or_else(|| {
            UnlockError::new(
                UnlockStage::Vault,
                "vault: the saved state is not open; the vault stays locked".into(),
            )
        })?;
        let target = host_play::profile_vault::VaultTarget::new(&launch.vault_server(), path)
            .map_err(UnlockError::from_vault)?;
        let vault = crate::launch::open_vault_typed(&service, &target, typed, create)?;
        self.start_play(vault, launch, hook)
            .map_err(|error| UnlockError::new(UnlockStage::Launch, error))
    }

    /// Whether a walk ended, was refused or was cancelled since the last
    /// call (clears the flag).
    pub fn take_walk_clear(&self) -> bool {
        self.frames.take_walk_clear()
    }

    /// Read `name`'s walk arm (tests and the live probe proofs).
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_walk_arm<R>(
        &self,
        name: &str,
        f: impl FnOnce(&host_play::WalkArm) -> R,
    ) -> Option<R> {
        let arm = self
            .frames
            .walk_arms()
            .lock()
            .expect("lock poisoned")
            .get(name)
            .cloned()?;
        let arm = arm.lock().expect("lock poisoned");
        Some(f(&arm))
    }

    /// Whether `name` has an armed walk route.
    pub fn walk_route_armed(&self, name: &str) -> bool {
        self.frames
            .walk_arms()
            .lock()
            .expect("lock poisoned")
            .get(name)
            .is_some_and(|arm| arm.lock().expect("lock poisoned").route.is_some())
    }

    /// Read `name`'s latest published snapshot.
    pub fn with_slot_snapshot<R>(
        &self,
        name: &str,
        f: impl FnOnce(&api::snapshot::GameSnapshot) -> R,
    ) -> Option<R> {
        self.frames.with_snapshot(name, f)
    }

    /// Read `name`'s latest published snapshot with its navigation world
    /// state (kept when the launch asked for it).
    pub fn with_slot_world_state<R>(
        &self,
        name: &str,
        f: impl FnOnce(&api::snapshot::GameSnapshot, &nav_planner::WorldState) -> R,
    ) -> Option<R> {
        self.frames.with_world_state(name, f)
    }

    pub(crate) fn walk_arms(&self) -> &WalkArms {
        self.frames.walk_arms()
    }

    pub(crate) fn frames(&self) -> &crate::frames::FrameShared {
        &self.frames
    }

    /// Bind the process local-state service the front end's composition
    /// root opened, before any `Play` starts: [`Self::start`] hands it to
    /// each `Play`, so slots and forms write through one service.
    pub fn bind_local_state(&mut self, service: Arc<host_play::local_state::LocalStateService>) {
        self.preference_reader = Some(crate::prefs::UiPreferences::new(service.preferences()));
        self.local_state = Some(service);
        self.preferences_adopted = false;
        self.preference_error = None;
        self.refresh_startup_error();
        self.initial_preference_failure = None;
        self.core_version = None;
        self.models_version = None;
        self.session_log_wanted = None;
        self.durable_order_doc = None;
        self.session_sink_reported = false;
    }

    /// Open the process local-state service at the composition root's
    /// resolved path and bind it. The service shares the instance permit's
    /// locked descriptor instead of opening a competing lease.
    pub fn open_process_state(
        &mut self,
        root: host_play::local_state::StateRoot,
        frontend: host_play::local_state::Frontend,
    ) -> Arc<host_play::local_state::LocalStateService> {
        let service = host_play::local_state::LocalStateService::open_process_with(
            root,
            frontend,
            self._instance.root_use(),
        );
        self.bind_local_state(Arc::clone(&service));
        service
    }

    /// The bound service's preferences document.
    pub fn preferences(&self) -> Option<crate::prefs::UiPreferences> {
        self.preference_reader
            .as_ref()
            .map(crate::prefs::UiPreferences::share)
    }

    /// The retained startup or quiet-save preference error, if one occurred.
    pub fn preference_error(&self) -> Option<&str> {
        self.preference_error.as_deref()
    }

    /// Why the next preference save waits, while it does (another process holds the
    /// guard or write lock, or a reader keeps the WAL from resetting). `None` otherwise.
    pub fn preference_wait_cause(&self) -> Option<&'static str> {
        self.preference_reader
            .as_ref()
            .and_then(crate::prefs::UiPreferences::wait_cause)
    }

    /// Read the latest durable preference snapshot and let session state follow it
    /// once per durable version. A cold store returns `None`; nothing is saved over it.
    pub(crate) fn sync_snapshot(&mut self) -> Option<crate::prefs::PreferenceSnapshot> {
        // The handle is made once at the bind: a per-poll handle would
        // allocate on every frame of a steady session.
        let preferences = self.preference_reader.as_ref()?.share();
        match preferences.snapshot() {
            Ok(snapshot) => {
                if self.initial_preference_failure.take().is_some() {
                    self.preference_error = None;
                    self.refresh_startup_error();
                }
                if self.core_version != Some(snapshot.version()) {
                    let first = self.core_version.is_none();
                    self.core_version = Some(snapshot.version());
                    self.follow_snapshot(&preferences, &snapshot, first);
                }
                Some(snapshot)
            }
            Err(error) if error.is_not_ready() => None,
            Err(error) => {
                if self.initial_preference_failure.as_ref() != Some(&error) {
                    host_log!(
                        Category::Lifecycle,
                        Level::Error,
                        "preferences not loaded: {error}"
                    );
                    self.preference_error = Some(error.to_string());
                    self.initial_preference_failure = Some(error);
                    self.refresh_startup_error();
                }
                None
            }
        }
    }

    /// Record a refused or corrupt catalogue source or store found at startup: one
    /// host-log error, and the text kept for [`Self::startup_error`]. Nothing is saved
    /// over a refused source or store.
    pub fn report_library_error(&mut self, error: String) {
        host_log!(
            Category::Lifecycle,
            Level::Error,
            "script library not loaded: {error}"
        );
        self.library_error = Some(error);
        self.refresh_startup_error();
    }

    /// The script library refusal startup reported, if any.
    pub fn library_error(&self) -> Option<&str> {
        self.library_error.as_deref()
    }

    /// Every startup refusal and retired-source notice standing now, each
    /// with its path and remedy, joined by `"; "`. A preference refusal
    /// clears when a later snapshot reads successfully.
    pub fn startup_error(&self) -> Option<&str> {
        self.startup_error.as_deref()
    }

    /// Put [`Self::startup_error`] on the front end's message (`message`) when it
    /// changes, and take it off again when the refusal clears and it still shows.
    /// A newer message of the front end's own is left alone.
    pub fn project_startup_error(&mut self, message: &mut Option<String>) {
        if self.shown_startup_error == self.startup_error {
            return;
        }
        if self.shown_startup_error.is_some() && *message == self.shown_startup_error {
            *message = None;
        }
        self.shown_startup_error.clone_from(&self.startup_error);
        if let Some(error) = &self.shown_startup_error {
            *message = Some(error.clone());
        }
    }

    fn refresh_startup_error(&mut self) {
        let mut combined: Option<String> = None;
        for text in [
            self.library_error.as_deref(),
            self.preference_error.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            match &mut combined {
                Some(combined) => {
                    combined.push_str("; ");
                    combined.push_str(text);
                }
                None => combined = Some(text.to_owned()),
            }
        }
        self.startup_error = combined;
    }

    /// Prepare automatic startup without loading or selecting a profile.
    /// Both front ends use this gate before consuming a deferred request.
    /// A cold or failed preference store is not an empty saved order.
    pub fn prepare_startup(&mut self) -> bool {
        self.sync_snapshot();
        if self.vault.is_none() || (self.local_state.is_some() && !self.preferences_adopted) {
            return false;
        }
        self.reconcile_profile_order();
        true
    }

    /// The process local-state service bound at startup, if any.
    pub(crate) fn local_state(&self) -> Option<&Arc<host_play::local_state::LocalStateService>> {
        self.local_state.as_ref()
    }

    /// [`Self::local_state`] for front-end tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn local_state_for_test(&self) -> Option<&Arc<host_play::local_state::LocalStateService>> {
        self.local_state.as_ref()
    }

    /// Project the persisted manual-movement pause setting onto the current
    /// Play and retain it for the next Play/session slot.
    pub(crate) fn set_pause_script_on_manual_walk_abort(&mut self, enabled: bool) {
        if self.pause_script_on_manual_walk_abort == enabled {
            return;
        }
        self.pause_script_on_manual_walk_abort = enabled;
        if let Some(play) = self.play.as_ref() {
            play.set_pause_script_on_manual_walk_abort(enabled);
        }
    }

    /// Publish grants before or after Play installation.
    pub(crate) fn set_walk_globals(&mut self, globals: crate::walk_permissions::WalkGlobals) {
        self.walk_globals = globals;
        if let Some(play) = self.play.as_ref() {
            play.set_walk_globals(globals.to_host());
        }
    }

    /// Interactive frontends share the durable preferences even after
    /// Continue anyway: every admission reads the globals from them.
    pub(crate) fn set_walk_globals_store(&mut self, preferences: crate::prefs::UiPreferences) {
        let preferences = preferences.inner().clone();
        if let Some(play) = self.play.as_mut() {
            play.set_walk_globals_store(preferences.clone());
        }
        self.walk_globals_store = Some(preferences);
    }

    pub(crate) fn vault(&self) -> Option<&Vault> {
        self.vault.as_ref()
    }

    pub(crate) fn play(&self) -> Option<&Play> {
        self.play.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn play_mut(&mut self) -> Option<&mut Play> {
        self.play.as_mut()
    }

    /// The play session, for front-end test fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn play_for_test(&self) -> Option<&Play> {
        self.play.as_ref()
    }

    /// The play session, for front-end test fixtures (writes).
    #[cfg(any(test, feature = "test-support"))]
    pub fn play_mut_for_test(&mut self) -> Option<&mut Play> {
        self.play.as_mut()
    }

    /// Drop the play (joins its workers). Final teardown only.
    pub(crate) fn close_play(&mut self) {
        self.deferred.clear();
        self.mem_relog.clear();
        self.public_worlds = None;
        self.play = None;
        self.tutorial = tutorial::TutorialProbe::default();
    }

    /// Offer `numbers` as this server's public worlds (a direct test play
    /// has none).
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_public_worlds_for_test(&mut self, numbers: &[u16]) {
        self.public_worlds = Some(Arc::new(host_play::public_worlds::PublicWorlds {
            schema_version: 1,
            worlds: numbers
                .iter()
                .map(|&number| host_play::public_worlds::PublicWorld {
                    number,
                    host: format!("w{number}.test"),
                    port: 443,
                    node_id: i32::from(number) + 9,
                })
                .collect(),
        }));
    }

    pub fn fleet(&self) -> &Fleet {
        &self.fleet
    }

    pub fn members(&self) -> &[String] {
        self.fleet.members()
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Surface IO of every slot this session spawned (or retains for a
    /// terminal lifetime).
    pub fn slots(&self) -> &HashMap<String, Io> {
        &self.slots
    }

    pub fn slot_io(&self, name: &str) -> Option<&Io> {
        self.slots.get(name)
    }

    pub fn removal_pending(&self, name: &str) -> bool {
        self.removals.contains_key(name)
    }

    /// Rows from the last [`Self::poll`] (or [`Self::start`]).
    #[cfg(any(test, feature = "test-support"))]
    pub fn statuses_for_test(&self) -> &[SlotStatus] {
        &self.statuses
    }

    /// Find a terminal startup failure among slots owned by the live runner.
    #[cfg(feature = "live-harness")]
    pub fn live_terminal_startup_failure(&self) -> Option<String> {
        self.play
            .as_ref()
            .and_then(|_| self.live_runner.terminal_startup_failure(&self.statuses))
    }

    /// Copy the rows into a front end's retained vector, reusing its row
    /// buffers: no allocation when nothing grew.
    pub fn copy_statuses_into(&self, out: &mut Vec<SlotStatus>) {
        out.truncate(self.statuses.len());
        let kept = out.len();
        out.clone_from_slice(&self.statuses[..kept]);
        out.extend_from_slice(&self.statuses[kept..]);
    }

    pub(crate) fn status(&self, name: &str) -> Option<&SlotStatus> {
        self.statuses.iter().find(|s| s.username == name)
    }

    /// The raw status row of `name`, for front-end test fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn status_for_test(&self, name: &str) -> Option<&SlotStatus> {
        self.status(name)
    }

    /// Status changes observed by the last poll.
    pub fn transitions(&self) -> &[SlotTransition] {
        &self.transitions
    }

    pub fn operation(&self, id: OperationId) -> Option<&OperationReport> {
        self.operations.get(id)
    }

    pub fn last_operation(&self) -> Option<&OperationReport> {
        self.operations.last()
    }

    /// Fleet rows, counts and the selected slot's detail as of the last
    /// poll. Both front ends render these instead of deriving their own.
    pub fn fleet_view(&self) -> FleetView<'_> {
        self.views.view(self.operations.last())
    }

    /// The process resource meter as of its last 1 Hz sample.
    pub fn resources(&self) -> &ResourceView {
        self.resources.view()
    }

    /// Shared host-capacity warning, when the host is behind.
    pub fn capacity_notice(&self) -> Option<&CapacityNotice> {
        self.capacity.as_ref()
    }

    /// Moves whenever [`Self::capacity_notice`] changed, so a front end
    /// copies the line only then.
    pub fn capacity_generation(&self) -> u64 {
        self.capacity_generation
    }

    /// What the front end is rendering, included in the capacity warning.
    pub(crate) fn set_capacity_render(&mut self, render: RenderPolicyLabel) {
        self.capacity_render = render;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn inject_capacity_warning(&mut self, warning: CapacityWarning) {
        self.apply_capacity(CapacityEval::Warn(warning.to_host()));
    }

    /// Moves whenever a sample changed [`Self::resources`].
    pub fn resource_generation(&self) -> u64 {
        self.resources.generation()
    }

    /// Hand over the front end's walk arms (the map its WalkTo arms and
    /// its slot hook follows) so the rows show those walks too.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_walk_arms(&mut self, arms: WalkArms) {
        let shared =
            Arc::get_mut(&mut self.frames).expect("walk arms are replaced before any play starts");
        shared.replace_walk_arms(arms);
    }

    /// Publish a retained snapshot and navigation state for frontend tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn publish_test_snapshot(
        &mut self,
        name: &str,
        snapshot: api::snapshot::GameSnapshot,
        world_state: nav_planner::WorldState,
    ) {
        self.frames
            .publish_test_snapshot(name, snapshot, world_state);
    }

    /// Complete a retained walk arm and raise the next-frame clear signal.
    #[cfg(any(test, feature = "test-support"))]
    pub fn finish_walk_for_test(&mut self, name: &str) {
        let arm = self
            .frames
            .walk_arms()
            .lock()
            .expect("walk_arms lock poisoned")
            .get(name)
            .cloned();
        if let Some(arm) = arm {
            arm.lock().expect("arm lock poisoned").route = None;
        }
        self.frames.mark_walk_clear();
    }

    /// Open an operation for a coordinator in this crate (scripts).
    pub(crate) fn open_operation(&mut self, action: ActionKind) -> OperationId {
        self.operations.open(action)
    }

    pub(crate) fn set_outcome(&mut self, op: OperationId, slot: &str, outcome: Outcome) {
        self.operations.set(op, slot, outcome);
    }
    pub(crate) fn track_script_settings_log(&mut self, op: OperationId, audit: ScriptSettingsLog) {
        self.script_settings_logs.insert(op, audit);
    }

    /// Failure text of `id`, for a front end's error line.
    pub fn failure(&self, id: OperationId) -> Option<String> {
        self.operations
            .get(id)
            .and_then(OperationReport::first_failure)
    }

    /// Load Starts settled since the last take.
    pub fn take_settled_starts(&mut self) -> Vec<StartSettled> {
        std::mem::take(&mut self.settled_starts)
    }

    /// `name`'s current script paint frame. A frame that advertises host controls carries
    /// the run it was read with, which decides their labels and binds their activations.
    pub fn script_paint(&self, name: &str) -> Option<crate::scripts::PaintFrame> {
        let paint = self.status(name)?.script_paint.clone()?;
        let run = crate::scripts::advertises_any_control(&paint).then(|| self.paint_run(name));
        Some(crate::scripts::PaintFrame::new(paint, run))
    }

    /// The run a host control on `name`'s paint is shown for.
    fn paint_run(&self, name: &str) -> crate::scripts::PaintRun {
        let held = self
            .play
            .as_ref()
            .and_then(|play| play.script_run_key(name));
        crate::scripts::PaintRun {
            profile: self.profile_identity_or_synthetic(name),
            run: held.map(|(slot, generation, _)| crate::scripts::RunToken::new(slot, generation)),
            state: held.map_or(crate::scripts::ScriptRunState::Idle, |(_, _, state)| {
                crate::scripts::ScriptRunState::from_script(state)
            }),
        }
    }

    /// Why a host paint control may not issue its row for `name` now, or `None` while
    /// its binding holds: same profile, slot run, frame generation, advertised control,
    /// and run state.
    pub(crate) fn paint_control_refusal(
        &self,
        name: &str,
        activation: &crate::scripts::ControlActivation,
    ) -> Option<&'static str> {
        if self.profile_identity_or_synthetic(name) != activation.profile {
            return Some("the paint control belongs to another profile");
        }
        let run = self.paint_run(name);
        if run.run != Some(activation.run) {
            return Some("the paint control's run has ended");
        }
        let current = self
            .status(name)
            .and_then(|status| status.script_paint.as_deref());
        if !current.is_some_and(|paint| {
            paint.generation == activation.generation
                && crate::scripts::advertises_control(paint, activation.control)
        }) {
            return Some("the paint control's frame is stale");
        }
        if !activation.control.applies(run.state) {
            return Some("the run no longer takes this paint control");
        }
        None
    }

    /// `name`'s script lifecycle state; `Idle` without a play or a script.
    pub fn script_state(&self, name: &str) -> crate::scripts::ScriptRunState {
        self.play
            .as_ref()
            .map_or(crate::scripts::ScriptRunState::Idle, |play| {
                crate::scripts::ScriptRunState::from_script(play.script_state(name))
            })
    }

    /// Whether a play session is running.
    pub fn has_play(&self) -> bool {
        self.play.is_some()
    }

    /// `name`'s status row.
    pub fn slot_view(&self, name: &str) -> Option<crate::SlotView<'_>> {
        self.status(name).map(crate::SlotView::new)
    }

    /// Whether `name` has a status row.
    pub fn has_status(&self, name: &str) -> bool {
        self.status(name).is_some()
    }

    /// Run an operator-typed debug command on `name`'s slot.
    pub(crate) fn debug_command(&self, name: &str, cmd: &str) -> Result<(), String> {
        let play = self.play.as_ref().ok_or("no active play session")?;
        play.cheat(name, cmd).map_err(|refusal| refusal.to_string())
    }

    /// Queue a front-end-owned cheat (the tutorial probe and skip, the
    /// panel's rail cheat buttons) on `name`'s slot without making it a
    /// Debug-tab reply probe.
    pub(crate) fn debug_command_internal(&self, name: &str, cmd: &str) -> Result<(), String> {
        let play = self.play.as_ref().ok_or("no active play session")?;
        play.cheat_internal(name, cmd)
            .map_err(|refusal| refusal.to_string())
    }

    /// Kick `name`'s slot thread so a parked slot applies a draw, capture or
    /// focus change within a frame.
    pub fn wake_slot(&self, name: &str) {
        if let Some(play) = &self.play {
            play.wake(name);
        }
    }

    /// Kick every slot thread.
    pub fn wake_all_slots(&self) {
        if let Some(play) = &self.play {
            play.wake_all();
        }
    }

    /// `name`'s last script error, if any.
    pub fn script_last_error(&self, name: &str) -> Option<String> {
        self.play.as_ref()?.script_last_error(name)
    }

    /// `name`'s run progress, while a script run is armed.
    pub fn script_progress(&self, name: &str) -> Option<crate::progress::RunProgress> {
        self.play
            .as_ref()?
            .script_progress(name)
            .map(crate::progress::RunProgress::new)
    }

    /// Why queued script Starts are waiting, if they are.
    pub fn script_start_wait_reason(&self) -> Option<Arc<String>> {
        self.play.as_ref()?.script_start_wait_reason()
    }

    /// Deliver a paint-button click to `name`'s script (the
    /// `ScriptPaintInput` dispatch target).
    pub(crate) fn script_paint_click(&self, name: &str, id: &str, generation: u64) {
        if let Some(play) = &self.play {
            play.script_paint_click(name, id, generation);
        }
    }

    /// Deliver a paint chrome selection to `name`'s script (the
    /// `ScriptPaintInput` dispatch target).
    pub(crate) fn script_paint_select(
        &self,
        name: &str,
        key: &str,
        select_name: &str,
        generation: u64,
    ) {
        if let Some(play) = &self.play {
            play.script_paint_select(name, key, select_name, generation);
        }
    }

    /// Whether the bound map treats the world as members.
    pub fn map_members(&self) -> bool {
        self.play.as_ref().is_some_and(|play| play.map_members())
    }

    /// `name`'s known bank rows (empty without a play).
    pub fn bank_rows(&self, name: &str) -> nav_planner::bank_fetch::BankRows {
        self.play
            .as_ref()
            .map(|play| play.bank_rows(name))
            .unwrap_or_default()
    }

    /// The bound navigation world, once loaded.
    pub fn nav_world(&self) -> Option<Arc<nav_planner::world::NavWorld>> {
        self.play.as_ref()?.world()
    }

    /// The selected game data, once loaded.
    pub fn game_data(&self) -> Option<Arc<api::game_data::SelectedGameData>> {
        self.play.as_ref()?.game_data()
    }

    /// The object-name table (empty without a play).
    pub fn obj_names(&self) -> Option<Arc<api::obj_names::ObjNames>> {
        self.play.as_ref().map(|play| play.obj_names())
    }

    /// Whether `name`'s script is paused (its Pause button reads Resume).
    pub fn script_paused(&self, name: &str) -> bool {
        self.play
            .as_ref()
            .is_some_and(|play| play.script_state(name) == script::RunState::Paused)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl<Io> OperatorSession<Io> {
    /// Fixture seam: spawn attaches the arm to the play without a worker
    /// thread, so lifecycle tests never contact a server.
    pub fn set_spawn_workers(&mut self, on: bool) {
        self.spawn_workers = on;
    }

    /// Fixture seam: spawned workers skip client asset startup and go
    /// straight to the login queue (a fake login server needs no cache).
    pub fn set_bypass_asset_startup(&mut self, on: bool) {
        self.bypass_asset_startup = on;
    }

    /// Fixture seam: the meter reads its process counters from `probe`
    /// (a failing, unsupported or counting probe) instead of the OS.
    pub fn set_resource_probe(&mut self, probe: fn() -> crate::resources::ProcessProbe) {
        self.resources = Resources::with_probe(probe);
    }
    /// Number of process probes published by the resource-meter worker.
    pub fn resource_probe_generation(&self) -> u64 {
        self.resources.probe_generation()
    }

    /// Whether the resource meter is still waiting for its worker's result.
    pub fn resource_probe_in_flight(&self) -> bool {
        self.resources.probe_in_flight()
    }

    /// Direct vault access for fixture setup. Settles queued writes first
    /// and lets the next write snapshot whatever the fixture persisted. A
    /// joined vault's fixture writes go through both stores.
    #[cfg(any(test, feature = "test-support"))]
    pub fn vault_mut(&mut self) -> Option<&mut Vault> {
        self.flush_writes();
        self.writer = None;
        let service = self.vault_state.clone();
        let vault = self.vault_for_write()?;
        vault.set_fixture_writer(Arc::new(move |store, changes| {
            host_play::profile_vault::ProfileStore::for_vault(store, service.clone())?
                .commit(changes)
        }));
        Some(vault)
    }

    /// Held by the writer while it gathers and commits a batch; holding it
    /// queues several writes into one batch.
    #[cfg(any(test, feature = "test-support"))]
    pub fn write_gate(&self) -> Arc<std::sync::Mutex<()>> {
        Arc::clone(&self.write_gate)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_vault(&mut self, vault: Option<Vault>) {
        self.flush_writes();
        self.vault = vault;
        self.adopt_fixture_state();
        self.profiles_generation = self.profiles_generation.wrapping_add(1);
        self.writer = None;
    }

    pub fn set_play(&mut self, play: Option<Play>) {
        if let Some(play) = play.as_ref() {
            self.frames.bind_world(play.world(), play.map_members());
        }
        self.play = play;
        self.tutorial = tutorial::TutorialProbe::default();
    }

    pub fn insert_slot_io(&mut self, name: &str, io: Io) {
        self.slots.insert(name.to_string(), io);
    }

    pub fn fleet_mut(&mut self) -> &mut Fleet {
        &mut self.fleet
    }
}
