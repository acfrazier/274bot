//! Shared live-harness ownership and adapter boundary for the panel and TUI.
//!
//! This module is available only with `live-harness`. It owns scenario and
//! fixture adapter values so the UI crates can keep only surface state.

#[cfg(feature = "js")]
use std::path::PathBuf;
use std::time::Duration;

pub use host_play::evidence_writer::{
    EvidenceJob, EvidenceOutcome, EvidenceWriter, RgbaEvidenceRequest, RgbaFrame, WriterConfig,
};
#[cfg(feature = "js")]
mod external_loader;
mod frame;
mod profiles;
mod runner;
mod scenario;
mod scenario_view;
mod session_bridge;
mod shots;
mod status;
mod witnesses;

#[cfg(feature = "js")]
pub use profiles::live_file_fixture;
pub use profiles::null_raster_entries;
pub use profiles::panel_live_vault;
pub use profiles::panel_live_vault_with_fight;
pub use profiles::profile_password;
pub use profiles::screen_name;
pub use profiles::stress_entries;
pub use profiles::LiveVault;
pub use runner::CreateCardBundle;
pub use scenario::default_fixture_path;
pub use shots::budget_s_from_env;
pub use shots::count_tcp_to;
pub use shots::create_shot_run_dir;
#[cfg(feature = "js")]
pub use shots::external_loader_bones_count;
#[cfg(feature = "js")]
pub use shots::external_loader_bones_id;
#[cfg(feature = "js")]
pub use shots::external_loader_frozen_sha256;
pub use shots::process_rss_kib;
pub use shots::record_output_path;
pub use shots::shot_output_paths;
pub use shots::shot_run_dir_path;
pub use shots::shot_stamp_utc;
pub use shots::write_shot;

#[cfg(feature = "js")]
pub use shots::external_loader_live_name;
#[cfg(feature = "js")]
pub use shots::external_loader_nothing_changed;
#[cfg(feature = "js")]
pub use shots::external_loader_prayer_stat_id;
#[cfg(feature = "js")]
pub use shots::external_loader_prereq_shot;
#[cfg(feature = "js")]
pub use shots::external_loader_scenario_name;
#[cfg(feature = "js")]
pub use shots::external_loader_script_name;
#[cfg(feature = "js")]
pub use shots::external_loader_terminal_shot;
#[cfg(feature = "js")]
pub use shots::materialize_external_loader_source;
#[cfg(feature = "js")]
pub use shots::resolve_external_loader_source;
pub use witnesses::CoreWitnesses;

use witnesses::project_runner_status;
/// An owned scenario. The scenario adapter value stays private to this crate.
pub struct Scenario(Box<::scenario::Scenario>);

/// Fixture-only combat logout escape shared with the headless Quester cells.
/// The scenario adapter stays private, as with the runner and fixture identity.
pub struct CombatLogout(::scenario::teardown::CombatLogout);

/// A borrowed, scalar view of the scenario settings used by the front ends.
#[derive(Debug, Clone, Copy)]
pub struct ScenarioView<'a> {
    name: &'a str,
    profile_count: usize,
    seed_profiles: &'a [(&'static str, &'static str)],
    mainland: bool,
    renderer: bool,
    only_render_selected: bool,
    capture: bool,
    full_rate: bool,
    deadline: Duration,
    terminal_shot: Option<&'a str>,
    start_script: Option<&'a str>,
    start_file: Option<&'a str>,
    fleet_start: Option<FleetStart>,
    wait_script_stop: Option<&'a str>,
    inject_companion_as: Option<&'a str>,
    companion_count: usize,
    has_start_script_step: bool,
    nav: ScenarioNav,
    guardian_fight: &'static [&'static str],
}

/// Surface-independent view settings selected by a scenario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScenarioNav {
    allow_teleports: bool,
    allow_wilderness: bool,
    show_nav_path: bool,
    hop_labels: bool,
    hop_label_px: i32,
    collision_fill: bool,
    nsew_labels: bool,
    client_trail: bool,
    component_flood: bool,
    camera_follow: bool,
    engine_speed_ms: Option<u32>,
}

/// Scenario-owned fleet start mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FleetStart {
    ClueDuel,
    JiveKq,
}

/// The fixture mode accepted by the live prepare path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixtureMode {
    Default,
    Prepare,
    RunPrepared,
}

/// An owned fixture identity. Its adapter representation remains private.
pub struct FixtureIdentity(Box<::scenario::FixtureIdentity>);

/// The isolated account names, credentials, and vault secret for one live boot.
pub struct LiveProfiles {
    names: Vec<String>,
    entries: Vec<(String, String)>,
    passphrase: String,
}

/// A scenario runner owned by frontend-core.
pub struct Runner(Box<::scenario::ScenarioRunner>);

/// Shared runner and Start state used by both UI front ends and slot frames.
pub struct RunnerHandle(std::sync::Arc<std::sync::Mutex<RunnerState>>);

pub(crate) struct ScenarioFrame<Tick, Companion> {
    runner: RunnerHandle,
    tick_with_hold: Tick,
    companion_tick: Companion,
}

/// The generation each started script's accepted Start runs under, by slot
/// name. The runner's pass gate reads the same list as the pump.
type StartedRuns = std::sync::Arc<std::sync::Mutex<Vec<(String, u64)>>>;

#[derive(Default)]
struct RunnerState {
    runner: Option<::scenario::ScenarioRunner>,
    pending: Vec<host_play::live_start::PendingCatalogStart>,
    /// Per started script, the generation its accepted Start runs under (slot
    /// name, generation). Lifecycle receipts of older generations belong to
    /// earlier runs. An entry ends with its Start, at the scenario's Stop.
    started_runs: StartedRuns,
    start_handle: Option<host_play::ScriptStartHandle>,
    catalog: Option<host_play::catalog_core::CoreWatch>,
    pair: Option<host_play::paired_core::PairWatch>,
    #[cfg(feature = "js")]
    external: Option<host_play::external_loader::ExternalWatch>,
    #[cfg(feature = "js")]
    external_reload_pending: Option<ExternalReloadPending>,
    live_timing: Option<host_play::live_gate::LiveTiming>,
    core_mode: Option<host_play::live_gate::LiveCore>,
    /// Slots whose fixture pressed its logout and asked for the host's
    /// explicit Login (a real one-shot command). The front end drains
    /// them each poll and posts `SlotArm::arm_explicit_login` for that slot.
    login_requests: Vec<String>,
}

#[cfg(feature = "js")]
enum ExternalReloadPending {
    Unchanged,
    Changed {
        path: PathBuf,
        source_before: String,
        source_after: String,
        compiled_before: String,
    },
}

/// Provider-neutral view of the live runner's terminal or progress state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerStatus {
    Seeding,
    Running {
        step: usize,
        total: usize,
    },
    /// Terminal outcome decided; owned retirement is still running. Never a pass.
    Retiring,
    Passed,
    Failed,
}

/// Value-only timing receipt for the TUI's live proof output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveTimingView {
    setup_elapsed: Duration,
    script_elapsed: Option<Duration>,
}

impl LiveTimingView {
    pub fn setup_elapsed(&self) -> Duration {
        self.setup_elapsed
    }

    pub fn script_elapsed(&self) -> Option<Duration> {
        self.script_elapsed
    }
}

/// Enabled native witness family for a live scenario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveCoreMode {
    Off,
    Catalog,
    Pair,
}

/// One surface-neutral result of a shared native proof gate.
pub struct ProofGate {
    kind: ProofGateKind,
    failure: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProofGateKind {
    Disabled,
    Pending,
    Qualified,
    Failed,
}

/// Owned gate results and compact proof records for one headed poll.
pub struct WatchDecision {
    catalog: ProofGate,
    pair: ProofGate,
    #[cfg(feature = "js")]
    external: ProofGate,
    catalog_record: Option<String>,
    pair_record: Option<String>,
    #[cfg(feature = "js")]
    external_record: Option<String>,
}

/// Surface-neutral kind of PASS hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassHoldKind {
    Core,
    CleanStop,
    TimedOut,
    Release,
}

/// Opaque PASS-hold result with an optional timeout reason.
pub struct PassHold {
    kind: PassHoldKind,
    failure: Option<String>,
    clean_stop: bool,
}

/// An opaque collection of Starts staged for a live scenario.
pub struct StartPlan(Vec<host_play::live_start::PendingCatalogStart>);
