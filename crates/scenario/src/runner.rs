//! The shared scenario runner: a state machine both frontends pump once
//! per client cycle. It does not sleep. Each client-cycle observation
//! reads the same client state, whether the panel thread or the headless
//! `run_with_io` hook calls it. Both runners share seed, step and proof logic.

mod dispatch;
mod episode;
mod host_script;
mod nav;
mod proofs;
mod protects;
mod receipt;
mod script_host;
mod setup;
mod slots;
mod status;
mod step_lifecycle;
mod table;
mod terminal;
mod tick;
mod types;
mod watch;

pub use host_script::PassGate;
pub use types::RunnerStatus;

use std::sync::Arc;
use std::time::{Duration, Instant};

use api::obj_names::ObjNames;
use api::random::FightOutcome;
use api::snapshot::GameSnapshot;
use nav_executor::Traveller;
use nav_planner::router::Route;
use nav_planner::world::NavWorld;

use crate::evidence::{Evidence, GroundGuardEvidence, SeedDepositEvidence};
use crate::interference::CombatObserver;
use crate::proof::DeltaBaseline;
use crate::random_episode::RandomEventEpisode;
use crate::Scenario;

use self::episode::{
    CombatBankReturnObservation, LampEpisodeObservation, LootTripObservation,
    MazeEpisodeObservation, StallCombatObservation,
};
use self::host_script::{HostScriptState, ShotSink};
use self::protects::ProtectWindowObservation;
use self::types::{Phase, TerminalCleanup};

/// The machine both runners drive. One instance per scenario run.
pub struct ScenarioRunner {
    scenario: Scenario,
    snapshot: GameSnapshot,
    obj_names: Option<Arc<ObjNames>>,
    quest_catalog: Option<Arc<api::quest_facts::QuestCatalog>>,
    /// The whole-world router surface (collision + transport graph),
    /// loaded from the baked nav pack; both `Walk` and `Follow` steps
    /// route on it.
    nav_world: Option<Arc<NavWorld>>,
    traveller: Traveller,
    /// WORLD membership for routing. Default false (unknown).
    map_members: bool,
    /// The armed nav route (re-passed each client cycle; the traveller
    /// consumes it when a run starts).
    route: Option<Route>,
    /// The same owned quest facts used to admit the armed route.
    route_quest_evidence: Option<nav_planner::quest_gates::QuestEvidence>,
    /// Whole-window shot label fired at the terminal state (PASS and
    /// FAIL); `None` for scenarios that only fire `Shot` steps.
    terminal_shot: Option<&'static str>,
    phase: Phase,
    step: usize,
    step_sent: bool,
    /// True after the runner's first dispatch for the current step. Repeated
    /// steps keep `step_sent` false, so this latch starts their wait budget
    /// exactly once.
    step_wait_started: bool,
    /// Observed game tick (`snapshot.tick()`, one per `PLAYER_INFO`) at
    /// which the current `Repeat` step last sent. `None` until the step
    /// sends; reset at every step boundary so a new `Repeat` step can
    /// send at once. Client cycles and dirty snapshots never update it.
    repeat_sent_game_tick: Option<u32>,
    /// Last `snapshot.tick()` this runner observed. The difference on the
    /// next poll is the number of observed game ticks (one per
    /// `PLAYER_INFO`) to credit to the run total. The step budget excludes
    /// the delta on the poll that first dispatches the step.
    /// Client cycles and dirty snapshots do not advance it.
    last_observed_game_tick: u32,
    /// Observed game ticks waited on the current step's arm (one per
    /// `PLAYER_INFO`). Client cycles and dirty snapshots do not count.
    game_ticks_waited: u32,
    /// Observed game ticks across the whole run (the evidence `ticks`
    /// field). Client cycles and dirty snapshots do not count.
    total_game_ticks: u32,
    started: Instant,
    deadline: Duration,
    /// True when the whole-run deadline ended the run (see
    /// [`ScenarioRunner::deadline_exceeded`]).
    deadline_exceeded: bool,
    /// Wall-clock settle before a step can start: the scene must have
    /// held `scene_state == 2` for this long. A cheat tele's rebuild
    /// drops the scene to 1, and sending the next step before it
    /// re-settles gets `Refused SceneUnavailable` (the 377 `waitSceneReady`
    /// + settle idea).
    scene_settle: Duration,
    /// The wall-clock instant the scene first read `scene_state == 2`,
    /// None while it is not 2. Any drop below 2 resets it.
    scene2_since: Option<Instant>,
    /// The seed waits for a mainland hop to return to its requested landing.
    seed_ready_observed: bool,
    seed_arrival_observed: bool,
    /// Mainland seeds require a completed hop; tests on fixture grids can
    /// explicitly relax this.
    require_mainland_base: bool,
    /// Per-run minted usernames replacing `seed.profiles` (live boots mint
    /// unique names so the engine auto-registers a fresh account instead
    /// of logging the shared `test`). Empty = the registry's seed names.
    live_names: Vec<String>,
    /// Relog: logout IF_BUTTON has gone out once this step. Do not re-press
    /// (that re-arms the 250-frame logout timer and never leaves the game).
    relog_logout_sent: bool,
    /// Relog may finish only after logout was observed or session identity
    /// changed; the old session can already satisfy the step's tab proof.
    relog_session: Option<u64>,
    relog_left_session: bool,
    /// The Relog step sent its logout and the host has not yet posted the
    /// slot's explicit Login, a real one-shot command that covers the step's
    /// own relog (an unlatched slot with auto-login would also reconnect by
    /// itself). The driver that ticks this runner consumes the request with
    /// [`ScenarioRunner::take_relog_login`] and posts the operator Login
    /// intent (host-play's `SlotArm::arm_explicit_login`).
    relog_login_wanted: bool,
    engine_speed_ms: Option<u32>,
    /// Whether terminal cleanup restores the scenario's requested world speed.
    restore_world_speed: bool,
    /// Endpoint reported when the initial world-speed command is sent.
    tick_speed_endpoint: Option<(String, u16)>,
    engine_speed_sent: bool,
    speed_chat_baseline: Option<i32>,
    evidence: Option<Evidence>,
    ground_guard: Option<GroundGuardEvidence>,
    seed_deposits: Vec<SeedDepositEvidence>,
    /// Cumulative skill XP baselines: captured at StartScript for its later
    /// watches, otherwise when the first XP watch for that skill begins.
    xp_baselines: Vec<(i32, i32)>,
    /// Baseline for the current [`Proof::FreshStatXpGain`] step only. Cleared
    /// at every step and session boundary so prior work cannot satisfy it.
    fresh_xp_baseline: Option<(i32, i32)>,
    /// Exact inventory/stat baselines for armed quantity-delta proofs.
    /// Empty until a named quantity action or delta predicate is armed.
    delta_baselines: Vec<DeltaBaseline>,
    /// Chat-sequence baseline for the current FreshTutorial, FreshChat,
    /// FreshChatSincePreviousStep, or FreshQuestCompletion wait. Latched
    /// when the step begins (the previous step for
    /// FreshChatSincePreviousStep) and cleared at every step and session
    /// boundary, so a stale line cannot satisfy it.
    fresh_chat_baseline: Option<i32>,
    /// Chat-sequence baseline for the *next* step when its arm is
    /// [`Proof::FreshChatSincePreviousStep`]. Latched when the current
    /// step begins and handed to [`Self::fresh_chat_baseline`] unchanged
    /// when the run advances into that step, so a line sent while the
    /// previous watch ran stays in scope but older history does not.
    next_fresh_chat_baseline: Option<i32>,
    /// Latched per step for [`Proof::VisitedWithin`]: the first snapshot
    /// that shows the player inside the proof rectangle sets it. Cleared
    /// at every step and session boundary, like the chat baseline above.
    visited_within: bool,
    /// Native host-hold + snapshot facts for the current lamp witness step.
    /// This is deliberately not part of [`GameSnapshot`].
    lamp_episode: Option<LampEpisodeObservation>,
    /// Native host-hold + snapshot ordering for the current Maze witness.
    maze_episode: Option<MazeEpisodeObservation>,
    /// At most one catch-less stall session may be followed by a bank retry.
    stall_combat: Option<StallCombatObservation>,
    /// Pre-style Loot-count trips for the current style watch.
    loot_trips: Option<LootTripObservation>,
    /// Fresh combat windows anchored on completed bank returns.
    combat_bank_returns: Option<CombatBankReturnObservation>,
    /// Random-event Guardian episode, armed by an
    /// [`StepKind::ObserveRandomEvent`] step and kept for the terminal receipt.
    random_event: Option<RandomEventEpisode>,
    /// Host-fed Guardian Fight facts for the current random-event receipt.
    guardian_fight_outcome: Option<FightOutcome>,
    guardian_no_progress_ticks: Option<u16>,
    /// Host-fed Sherlock protect-window oracle, armed when the scenario names it.
    protect_window: Option<ProtectWindowObservation>,
    /// Newest chat sequence at StartScript when the scenario sets
    /// `fail_on_death`: a later death message fails the run at once.
    death_chat_baseline: Option<i32>,
    /// Host-fed script lifecycle, receipt, and table-execution observations.
    host_script: Box<HostScriptState>,
    /// Whole-window shot sink: fired once when a `StepKind::Shot` step's
    /// arm holds, with the label and the terminal snapshot. The headed
    /// panel fills this with its window capture; the headless twin keeps
    /// the default no-op.
    shot_sink: Option<Box<ShotSink>>,
    terminal_cleanup: Option<TerminalCleanup>,
    /// Allocated only for scenarios that explicitly request measured windows.
    combat_observer: Option<Box<CombatObserver>>,
    key_run: Option<Box<crate::keys::KeyRun>>,
    /// No actor sampling or retained records without a named ObserveActor step.
    actor_observer: Option<Box<crate::actor::ActorObserver>>,
}

// Size tripwire: measured 6384 B, plus 64 B headroom. A larger value means a
// field was added or widened; justify it or box the new state.
const _: () = assert!(std::mem::size_of::<ScenarioRunner>() <= 6448);
