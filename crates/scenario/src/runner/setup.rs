//! Runner construction and host-injected configuration: nav world, quest catalog, deadline, live names, shot sink, and terminal-shot arming.

use std::sync::Arc;
use std::time::{Duration, Instant};

use api::random::FightOutcome;
use nav_planner::world::NavWorld;

use crate::{Scenario, StepKind};

use super::host_script::{next_table_plan_id, HostScriptState, ShotSink};
use super::receipt::{client_observation_refusal, measured_window_refusal, receipt_prefixes};
use super::types::Phase;
use super::ScenarioRunner;
use api::obj_names::ObjNames;
use api::snapshot::GameSnapshot;
use nav_executor::Traveller;

impl ScenarioRunner {
    /// A runner for `scenario`; the whole-world router surface (collision
    /// and transport graph) loads from the standard pack path (`None` when
    /// no pack, so `Walk`/`Follow` steps fail with a clear message).
    pub fn new(scenario: Scenario) -> Self {
        let pack = crate::default_pack_path();
        let nav_world = NavWorld::load_pack(&pack).ok().map(Arc::new);
        Self::with_data(scenario, nav_world)
    }

    /// Share the immutable navigation world without cloning its contents.
    pub fn shared_world(&self) -> Option<Arc<NavWorld>> {
        self.nav_world.clone()
    }

    /// Runner with injected nav data: the whole-world [`NavWorld`]
    /// (collision + transport graph) both `Walk` and `Follow` steps route
    /// on. `None` keeps no world loaded, so a nav step fails with a clear
    /// "no nav world" message (the live [`ScenarioRunner::new`] loads the
    /// default pack path).
    pub fn with_world(scenario: Scenario, nav_world: Option<Arc<NavWorld>>) -> Self {
        Self::with_data(scenario, nav_world)
    }

    fn with_data(scenario: Scenario, nav_world: Option<Arc<NavWorld>>) -> Self {
        // Settings fields are Copy, so read them out before `scenario`
        // moves into the runner below.
        let deadline = scenario.settings.deadline;
        let terminal_shot = scenario.settings.terminal_shot;
        let require_mainland_base =
            scenario.seed.mainland || scenario.settings.require_mainland_base;
        let engine_speed_ms = scenario.settings.nav.engine_speed_ms;
        let receipt_prefixes = receipt_prefixes(&scenario);
        let key_run = scenario
            .steps
            .iter()
            .any(|step| matches!(step.kind, StepKind::KeyGesture { .. }))
            .then(Box::default);
        let combat_observer = scenario
            .steps
            .iter()
            .any(|step| {
                matches!(
                    step.kind,
                    StepKind::BeginMeasuredWindow { .. } | StepKind::EndMeasuredWindow { .. }
                )
            })
            .then(Box::default);
        let invalid_observation =
            client_observation_refusal(&scenario).or_else(|| measured_window_refusal(&scenario));
        let mut runner = Self {
            scenario,
            snapshot: GameSnapshot::new(),
            obj_names: None,
            quest_catalog: None,
            nav_world,
            traveller: Traveller::new(),
            map_members: false,
            route: None,
            route_quest_evidence: None,
            terminal_shot,
            phase: Phase::Seeding,
            step: 0,
            step_sent: false,
            step_wait_started: false,
            repeat_sent_game_tick: None,
            last_observed_game_tick: 0,
            game_ticks_waited: 0,
            total_game_ticks: 0,
            started: Instant::now(),
            deadline,
            deadline_exceeded: false,
            scene_settle: Duration::from_secs(2),
            scene2_since: None,
            seed_ready_observed: false,
            seed_arrival_observed: false,
            require_mainland_base,
            live_names: Vec::new(),
            relog_logout_sent: false,
            relog_session: None,
            relog_left_session: false,
            relog_login_wanted: false,
            engine_speed_ms,
            restore_world_speed: true,
            tick_speed_endpoint: None,
            speed_chat_baseline: None,
            engine_speed_sent: false,
            evidence: None,
            ground_guard: None,
            seed_deposits: Vec::new(),
            xp_baselines: Vec::new(),
            delta_baselines: Vec::new(),
            fresh_xp_baseline: None,
            fresh_chat_baseline: None,
            next_fresh_chat_baseline: None,
            visited_within: false,
            lamp_episode: None,
            maze_episode: None,
            stall_combat: None,
            loot_trips: None,
            combat_bank_returns: None,
            random_event: None,
            guardian_fight_outcome: None,
            guardian_no_progress_ticks: None,
            protect_window: None,
            death_chat_baseline: None,
            host_script: Box::new(HostScriptState {
                script_started: false,
                script_idle: false,
                receipt_prefixes,
                script_receipts: Vec::new(),
                script_running: false,
                pass_gate: None,
                table_plan_id: next_table_plan_id(),
                table_executions: Vec::new(),
                table_proof_witness: None,
                pass_authorized: false,
            }),
            shot_sink: None,
            terminal_cleanup: None,
            combat_observer,
            key_run,
            actor_observer: None,
        };
        if let Some(message) = invalid_observation {
            runner.record_fail(&message);
        }
        runner
    }

    /// Bind WORLD membership for routing. Unknown/false is the default.
    pub fn set_map_members(&mut self, map_members: bool) {
        self.map_members = map_members;
    }

    /// Bind the selected quest catalog prepared by the live host off-pump.
    pub fn set_quest_catalog(&mut self, catalog: Option<Arc<api::quest_facts::QuestCatalog>>) {
        self.quest_catalog = catalog;
    }

    /// Control terminal restoration to the teardown world speed.
    ///
    /// Defaults to `true`; setting `false` leaves the initial requested
    /// world-speed command unchanged but skips restoration during cleanup.
    pub fn set_restore_world_speed(&mut self, restore: bool) {
        self.restore_world_speed = restore;
    }

    /// Record the endpoint for diagnostics when the world-wide speed command fires.
    /// This is logging metadata only; it does not restrict command dispatch.
    pub fn set_tick_speed_endpoint(&mut self, host: &str, port: u16) {
        self.tick_speed_endpoint = Some((host.to_owned(), port));
    }

    /// Feed fixture-only Guardian Fight facts into the next live scenario frame.
    pub fn set_random_event_diagnostics(
        &mut self,
        fight_outcome: Option<FightOutcome>,
        no_progress_ticks: Option<u16>,
    ) {
        self.guardian_fight_outcome = fight_outcome;
        self.guardian_no_progress_ticks = no_progress_ticks;
    }

    /// Install the whole-window shot sink (headed: the panel's window
    /// capture bridge; headless: a no-op). Fired when a `Shot` step's
    /// arm holds.
    pub fn set_shot_sink(&mut self, sink: Box<ShotSink>) {
        self.shot_sink = Some(sink);
    }

    /// The shared obj-id → name table for `Item` predicates and the
    /// evidence's inventory names.
    pub fn set_obj_names(&mut self, names: Arc<ObjNames>) {
        self.obj_names = Some(names);
    }

    /// Override the whole-run wall-clock deadline (tests use short ones).
    pub fn set_deadline(&mut self, deadline: Duration) {
        self.deadline = deadline;
    }

    /// Override the scene-settle wall-clock hold. Tests use
    /// `Duration::ZERO` so the gate reduces to `scene_state == 2`.
    pub fn set_scene_settle(&mut self, settle: Duration) {
        self.scene_settle = settle;
    }

    /// Relax the mainland build-base seed gate (>= 3000). Tests on
    /// fixture grids call this; live runners keep the gate so a walk is
    /// never armed from the tutorial island.
    pub fn no_mainland_gate(&mut self) {
        self.require_mainland_base = false;
    }

    /// Per-run minted usernames replacing `seed.profiles` (live boots mint
    /// unique names so the engine auto-registers a fresh account instead
    /// of logging the shared `test`). Empty = the registry's seed names.
    pub fn set_live_names(&mut self, names: &[String]) {
        debug_assert_eq!(
            names.len(),
            self.scenario.seed.profiles.len(),
            "live names must cover every seed profile"
        );
        self.live_names = names.to_vec();
    }

    /// Fire the shot sink at the terminal state (PASS **and** FAIL) with
    /// `label`, in addition to any `Shot` steps. The headed panel arms
    /// this for scenarios that need a terminal capture; the headless twin
    /// keeps the default (no-op) sink.
    pub fn set_terminal_shot(&mut self, label: &'static str) {
        self.terminal_shot = Some(label);
    }

    /// The armed terminal-shot label, `None` when only `Shot` steps fire.
    /// The panel reads it to hold a FAIL exit until the capture drains.
    pub fn terminal_shot(&self) -> Option<&'static str> {
        self.terminal_shot
    }
}
