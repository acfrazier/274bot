//! Shared scenario layer: one scenario, two runners.
//!
//! A scenario is a seed (which profiles to log in, mainland hop), a
//! sequence of run steps (each an action send plus the evidence it must
//! produce within an observed game-tick budget), and a proof predicate over the
//! `GameSnapshot` — the same observable state scripts and the host read.
//! The headed runners (`panel-play` and `tui-play --live script_<name>`) and
//! the headless runner (`crates/scenario/tests` under `LIVE=1`) drive the same
//! [`ScenarioRunner`] and share pass/fail behavior: a scenario proves real
//! game state, not that a poll loop ran.
//!
//! Waiting names evidence, not sleeps (the 377 harness pattern): a step
//! sends once, then waits `budget_ticks` observed game ticks (one per
//! `PLAYER_INFO`) for a named predicate on the evolving snapshot. Each runner
//! pumps the machine from its own client-cycle hook (the panel slot thread
//! headed, the `run_with_io` hook headless), so no thread sleeps inside the
//! shared layer.

pub mod actor;
mod catalog;
pub mod evidence;
pub mod file_journal;
pub mod file_scenario;
pub mod fixture;
pub mod interference;
pub mod keys;
pub mod named_predicates;
mod native_seed;
pub mod proof;
mod quest_fast;
pub mod quest_watch;
pub mod random_episode;
mod render_betty_views;
mod runner;
mod scenarios;
pub mod shot;
mod step_kind;
pub mod teardown;
pub mod tutorial;
mod ui_actions;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, Instant};

use api::interact::{
    cheat, logout, op_loc, tele_args, ActionSpec, Driver, Interactions, OpTarget, SendReason,
    SendResult, MAXME_SETSTATS,
};
use api::snapshot::{GameSnapshot, ReadContext, WorldTile};
use client::client::Client;
use serde_json::{Map, Value};

pub use catalog::{
    file_entry, get, is_registered, is_table_registered, names, resolve, try_get, FileEntry,
    Registered,
};
pub use evidence::{Evidence, InvRow, StatRow};
pub use fixture::{
    apply_fixture_mode, as_run_prepared, default_fixture_path, default_fixture_sav_dir,
    fixture_prereqs_of, fixture_preset_for, harness_writer_script, prepare_offline_fixture,
    run_prepared_has_setup_cheats, FixtureAccount, FixtureIdentity, FixtureMode,
    OfflinePrepareOpts,
};
pub use interference::CombatExpectation;
pub use named_predicates::{
    NamedArmingStep, NamedPredicateDescriptor, NamedPredicateError, NamedPredicateGate,
    NamedPredicateKind, NamedPredicateParams, PredicateAuthority, PredicateContext,
    PredicateVerdict,
};
pub(crate) use native_seed::{
    bank_deposit_all_op, native_bank_deposit, native_bank_seed, native_seed_deposit_attempt,
    NativeSeed, SeedDepositFailure, SeedDepositProgress,
};
pub use proof::Proof;
pub use runner::{PassGate, RunnerStatus, ScenarioRunner};
pub use scenarios::combat::ROCK_CRAB_BANK_CONTENT_FOOD;
pub(crate) use scenarios::script_basics::command_step;
pub(crate) use scenarios::script_basics::watch_send_noop;
pub(crate) use scenarios::script_basics::watch_step;
pub(crate) use scenarios::script_live_seed_steps;
pub use scenarios::{duel_arena_completed_duel_step, thiever_sustained_scenario};
pub use scenarios::{quester_stage, quester_stage_with_watch, QuesterStageSpec};
pub use step_kind::StepKind;

/// Verbose scenario/closer dumps (`BOT_DEBUG=1`). Cached once per process.
fn bot_debug_enabled_value(value: String) -> bool {
    value == "1"
}

pub fn debug_enabled() -> bool {
    use std::sync::LazyLock;
    static ON: LazyLock<bool> =
        LazyLock::new(|| std::env::var("BOT_DEBUG").is_ok_and(bot_debug_enabled_value));
    *ON
}

/// The default wall-clock deadline for a whole scenario run (seed + steps
/// + proof). The headless twin uses its own outer timeout.
pub const DEFAULT_DEADLINE: Duration = Duration::from_secs(180);

/// rs2b0t-style `BUDGET_S` (seconds). Unset/empty/0 → `None` (use the
/// scenario's own deadline). When `Some`, live harnesses also keep the
/// window open after PASS until that budget elapses.
pub fn budget_s_from_env() -> Option<Duration> {
    budget_s_from(std::env::var("BUDGET_S").ok().as_deref())
}

pub fn budget_s_from(raw: Option<&str>) -> Option<Duration> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    let n: u64 = s.parse().ok()?;
    (n > 0).then_some(Duration::from_secs(n))
}

/// Boot defaults for a scenario. View knobs are headed-only; deadline /
/// terminal shot / mainland-base gate are consumed by `ScenarioRunner`.
/// `nav` is the session-only nav overlay (paints, camera, tickrate, find
/// flags) — applied for `--live` without writing panel prefs.
#[derive(Debug, Clone, PartialEq)]
pub struct ScenarioSettings {
    pub renderer: bool,
    pub only_render_selected: bool,
    pub capture: bool,
    pub full_rate: bool,
    pub nav: ScenarioNav,
    pub deadline: Duration,
    pub terminal_shot: Option<&'static str>,
    /// A world-wide engine speed restored after this scenario reaches a
    /// terminal state. Live quest-fast cells set this only on Engine Q.
    pub teardown_world_speed_ms: Option<u32>,
    pub require_mainland_base: bool,
    /// Background cheats the runner fires while the scenario is running
    /// (377 sustain: energy, HP, stats). Empty for most scenarios.
    pub sustains: Vec<Sustain>,
    /// A picker card the host **selects** when the live runner is installed,
    /// then Starts on [`StepKind::StartScript`] after the last seed wait —
    /// the scenario's later steps observe the running script's evidence.
    /// Catalog / TradeBot fixture names load JS; a compiled registry id
    /// (currently `Sherlock`) starts that port. `None` for host-driven
    /// scenarios.
    pub start_script: Option<&'static str>,
    /// A heterogeneous or multi-slot catalog launch owned by the live
    /// harness. Unlike `inject_companion_as`, this can select a different
    /// card per slot and can start all four members of a party.
    pub fleet_start: Option<FleetStart>,
    /// Exact in-tree example file name (`boat_fare_v1.ts` / `.luau`). When
    /// set, live prepare Loads that path as a File card and selects it by
    /// canonical-path `identity_id()` — never a shared stem. Distinct from
    /// [`Self::start_script`] catalog / TradeBot fixture names.
    pub start_file: Option<&'static str>,
    /// After game-state proofs pass, headed/TUI live waits for this
    /// existing isolate self-stop receipt reason plus Idle before treating
    /// the run as complete. Not a game-chat predicate.
    pub wait_script_stop: Option<&'static str>,
    /// Scenario-only parameter overrides merged last at script Start (never
    /// written as operator defaults).
    pub script_settings_inject: Option<&'static [ScriptSettingInject]>,
    /// Owned script values for scenarios selected from runtime input. These
    /// merge after the static catalog defaults above.
    pub script_settings_overrides: Option<Map<String, Value>>,
    /// When set (e.g. `"partner"`), live_prepare inserts the minted
    /// companion username (`names[1]`) into the script settings bag under
    /// this key after [`script_settings_inject`].
    pub inject_companion_as: Option<&'static str>,
    /// Explicit world proofs prepare must acknowledge and run-prepared must
    /// observe before Start. When `None`, [`fixture_prereqs_of`] derives them
    /// from pre-StartScript wait arms (position/stat/item-like only).
    /// Client-observation proofs are refused at construction, at any depth.
    pub fixture_prereqs: Option<&'static [Proof]>,
    /// Harness-owned loadouts posted at catalog Start instead of reading
    /// operator `loadouts.json`. Scenario-scoped; not a global name reservation
    /// on profile Start/reload.
    pub fixture_loadouts: Option<&'static [FixtureLoadout]>,
    /// Fail the run when the driven player dies after StartScript: the
    /// content sends `Oh dear you are dead!` on every ordinary death
    /// (`player/scripts/death.rs2:27`). A cell whose later watches a
    /// respawn, restock and return could also satisfy sets this, so a death
    /// and a recovery cannot stand in for the intended trip.
    pub fail_on_death: bool,
    /// Guardian event keys (`river troll`, `swarm`, ...) the live profile
    /// saves as Fight before the run starts, as the operator's settings
    /// would. Every other event keeps the default Flee. The frontend's live
    /// harness writes them into the minted profile's saved policies.
    pub guardian_fight: &'static [&'static str],
}
/// Harness-owned multi-slot catalog launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FleetStart {
    /// Slot 0 runs ClueSolver; slot 1 runs the clue-mode Duel helper.
    ClueDuel,
    /// Every profile runs JiveKQ with one shared minted roster.
    JiveKq,
}

/// How long the JiveKQ leader's Start waits after its three peers started,
/// so they first prove their missing-peer bank hold.
pub const JIVE_KQ_LEADER_DELAY: Duration = Duration::from_secs(30);

/// One Start of a [`FleetStart`]: the catalog card a front end loads on the
/// minted slot `names[slot]`, the harness settings merged last into its
/// bag, and its hold after the members stashed before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetMember {
    pub slot: usize,
    pub card: &'static str,
    pub settings: Vec<(&'static str, String)>,
    pub delay_after_peers: Option<Duration>,
}

impl FleetStart {
    /// The launch plan for the run's minted `names` (driven slot first), in
    /// Start order. Partner and roster settings name players as the game
    /// shows them (`JString::to_screen_name`), as the frozen cards compare.
    pub fn members(self, names: &[String]) -> Result<Vec<FleetMember>, String> {
        let shown = |name: &String| client::util::JString::to_screen_name(name);
        match self {
            Self::ClueDuel => {
                let [solver, helper] = names else {
                    return Err("ClueDuel fleet requires exactly two profiles".into());
                };
                Ok(vec![
                    FleetMember {
                        slot: 0,
                        card: "ClueSolver",
                        settings: vec![("clueDuelPartner", shown(helper))],
                        delay_after_peers: None,
                    },
                    FleetMember {
                        slot: 1,
                        card: "Duel Arena Combat Trainer",
                        settings: vec![
                            ("mode", "Clue helper".to_string()),
                            ("partner", shown(solver)),
                        ],
                        delay_after_peers: None,
                    },
                ])
            }
            Self::JiveKq => {
                if names.len() != 4 {
                    return Err("JiveKq fleet requires exactly four profiles".into());
                }
                let roster = names.iter().map(shown).collect::<Vec<_>>().join(",");
                Ok([1, 2, 3, 0]
                    .into_iter()
                    .map(|slot| FleetMember {
                        slot,
                        card: "JiveKQ",
                        settings: vec![("team", roster.clone())],
                        delay_after_peers: (slot == 0).then_some(JIVE_KQ_LEADER_DELAY),
                    })
                    .collect())
            }
        }
    }
}

/// One explicit loadout a live harness posts at catalog Start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixtureLoadout {
    pub name: &'static str,
    pub carry: &'static [(&'static str, u32)],
}

/// One injected script setting for live gold scenarios.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScriptSettingInject {
    pub id: &'static str,
    pub value: ScriptInjectValue,
}

/// Typed values for [`ScenarioSettings::script_settings_inject`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ScriptInjectValue {
    Str(&'static str),
    Num(f64),
    Bool(bool),
    StrList(&'static [&'static str]),
}

/// Build the JSON bag panel/TUI merge last when starting a live script card.
pub fn settings_inject_map(
    inject: Option<&'static [ScriptSettingInject]>,
) -> Option<Map<String, Value>> {
    let rows = inject?;
    let mut map = Map::new();
    for row in rows {
        let value = match row.value {
            ScriptInjectValue::Str(v) => Value::String(v.to_string()),
            ScriptInjectValue::Num(v) => {
                Value::Number(serde_json::Number::from_f64(v).unwrap_or_else(|| 0.into()))
            }
            ScriptInjectValue::Bool(v) => Value::Bool(v),
            ScriptInjectValue::StrList(v) => {
                Value::Array(v.iter().map(|s| Value::String((*s).to_string())).collect())
            }
        };
        map.insert(row.id.to_string(), value);
    }
    Some(map)
}

/// Session-only nav overlay a scenario applies (never persisted prefs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioNav {
    pub allow_teleports: bool,
    pub allow_wilderness: bool,
    /// Let the runner's own Walk/Follow routes cross danger zones, as **Danger
    /// routing: Always** does for product walks (`ZoneExempt::all()`). This
    /// scenario overlay intentionally defaults to Never; it does not inherit
    /// the product preference.
    pub allow_danger_zones: bool,
    pub show_nav_path: bool,
    pub hop_labels: bool,
    pub hop_label_px: i32,
    pub collision_fill: bool,
    pub nsew_labels: bool,
    pub client_trail: bool,
    pub component_flood: bool,
    pub camera_follow: bool,
    /// Explicit world-speed request (`::speed N`) once the seed releases.
    /// `None` — the default — sends nothing and keeps the engine at its
    /// default game-tick duration. A request is always sent; the runner
    /// confirms it with a system-chat line newer than that send.
    pub engine_speed_ms: Option<u32>,
}

impl Default for ScenarioNav {
    fn default() -> Self {
        Self {
            allow_teleports: false,
            allow_wilderness: false,
            allow_danger_zones: false,
            show_nav_path: false,
            hop_labels: true,
            hop_label_px: 11,
            collision_fill: false,
            nsew_labels: false,
            client_trail: false,
            component_flood: false,
            camera_follow: false,
            engine_speed_ms: None,
        }
    }
}

/// Visual + camera preset for headed nav tests. Routing flags stay off;
/// a non-default game-tick duration is opt-in via [`ScenarioNav::with_tick_ms`].
pub fn nav_test_paints() -> ScenarioNav {
    ScenarioNav {
        show_nav_path: true,
        hop_labels: true,
        hop_label_px: 11,
        collision_fill: true,
        client_trail: true,
        camera_follow: true,
        nsew_labels: false,
        component_flood: false,
        allow_teleports: false,
        allow_wilderness: false,
        allow_danger_zones: false,
        engine_speed_ms: None,
    }
}

impl ScenarioNav {
    /// Request the world-wide game-tick duration, in milliseconds. The runner
    /// sends this request when the seed releases.
    pub fn with_tick_ms(mut self, ms: u32) -> Self {
        self.engine_speed_ms = Some(ms);
        self
    }
}

/// A poll or per-leg cheat. `when` is a [`Proof`] that must hold for
/// [`SustainWhen::Poll`]; [`SustainWhen::EachNavStep`] fires at the start
/// of every Walk/Follow/FollowWhen/FollowTele (rs2b0t `restoreRunEnergy` each OD).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sustain {
    pub when: SustainWhen,
    pub cheat: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SustainWhen {
    /// Fire once when a nav step begins.
    EachNavStep,
    /// Fire every running client cycle while `proof` holds (e.g. energy ≤ 25).
    /// Client-observation proofs are refused at construction, at any depth.
    Poll(Proof),
}

impl Sustain {
    pub fn each_nav_step(cheat: &'static str) -> Self {
        Self {
            when: SustainWhen::EachNavStep,
            cheat,
        }
    }

    pub fn poll(when: Proof, cheat: &'static str) -> Self {
        Self {
            when: SustainWhen::Poll(when),
            cheat,
        }
    }
}

/// rs2b0t nav energy: `~energy` each WalkTo leg, and whenever run energy
/// is at or below 25 (content debugproc, not engine `energy`).
pub fn nav_energy_sustains() -> Vec<Sustain> {
    vec![
        Sustain::each_nav_step("~energy"),
        Sustain::poll(Proof::StatAtMost { id: 16, max: 25 }, "~energy"),
    ]
}

impl Default for ScenarioSettings {
    fn default() -> Self {
        Self {
            renderer: true,
            only_render_selected: true,
            capture: false,
            full_rate: false,
            nav: ScenarioNav::default(),
            deadline: DEFAULT_DEADLINE,
            terminal_shot: None,
            teardown_world_speed_ms: None,
            require_mainland_base: false,
            sustains: Vec::new(),
            start_script: None,
            fleet_start: None,
            start_file: None,
            wait_script_stop: None,
            script_settings_inject: None,
            script_settings_overrides: None,
            inject_companion_as: None,
            fixture_prereqs: None,
            fixture_loadouts: None,
            fail_on_death: false,
            guardian_fight: &[],
        }
    }
}

/// Runner-independent seed: login credentials and whether the mainland hop
/// is queued after `scene_state == 2`.
pub struct Seed {
    /// `(username, password)` pairs the runner logs in.
    pub profiles: Vec<(&'static str, &'static str)>,
    /// Queue rs2b0t `mainlandAccount` (tele + setvar) after scene 2.
    pub mainland: bool,
}

/// One run step: an action send plus the evidence it must produce.
pub struct Step {
    pub name: &'static str,
    pub kind: StepKind,
    pub wait: Wait,
}

/// A typed refusal from a scenario's native interaction or fixture cheat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepSendRefusal {
    Interaction(api::interact::SendReason),
    Cheat(client::CheatRefusal),
}

impl std::fmt::Display for StepSendRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Interaction(reason) => write!(f, "interaction refused: {reason:?}"),
            Self::Cheat(reason) => write!(f, "fixture cheat refused: {reason:?}"),
        }
    }
}

/// A repeatable native send that retains its typed refusal.
pub type InteractionSender =
    dyn Fn(&mut Client, &GameSnapshot) -> Result<(), StepSendRefusal> + Send + Sync;

/// A repeatable native send; `true` once it has acted.
pub type StepSender = dyn Fn(&mut Client, &GameSnapshot) -> bool + Send + Sync;

/// Whether the evolving driven-slot snapshot satisfies a host-only wait.
pub type SnapshotReady = dyn Fn(&GameSnapshot) -> bool + Send + Sync;

/// Gate that runs before a fixture's armed follow. It can send fixture input.
pub type FixtureFollowGate = dyn Fn(&mut Client, &GameSnapshot) -> bool + Send + Sync;

/// Evidence wait for a step: a named predicate and a game-tick budget.
pub struct Wait {
    /// The named evidence arm the wait ends on.
    pub arm: Proof,
    /// Observed game ticks the wait may take: one per `PLAYER_INFO`
    /// (the server's world cycle, about 600 ms on 289). Client cycles
    /// (frontend polls) and dirty snapshots do not count.
    pub budget_ticks: u32,
}

/// A whole scenario: seed + run steps + a proof predicate.
pub struct Scenario {
    pub name: &'static str,
    pub seed: Seed,
    pub steps: Vec<Step>,
    /// The terminal proof: asserted on the snapshot once the run steps
    /// complete.
    pub proof: Proof,
    /// Extra profile slots in the scenario fleet. Their `per_frame` hooks
    /// run once per client cycle. Profile 0 drives scenario steps. Each
    /// companion uses another `seed.profiles` index (`>= 1`). The runner
    /// invokes [`ScenarioRunner::companion_tick`] once per client cycle, like
    /// the driven slot's client-cycle hook. Empty for single-bot scenarios.
    pub companions: Vec<Companion>,
    /// Boot settings for the scenario: view knobs for the headed panel and
    /// runner-consumed deadline / terminal shot / mainland-base gate.
    pub settings: ScenarioSettings,
}

/// One extra profile slot in a scenario fleet. `profile` is an index into
/// `seed.profiles` (0 is the driven slot, so companions are `>= 1`). The
/// `per_frame` hook runs once per client cycle, like the driven slot's hook.
pub struct Companion {
    pub profile: usize,
    /// The client-cycle hook. `true` requests the host's explicit Login for
    /// this slot, a real one-shot command: a fixture that relogs (the shared
    /// tutorial seed) posts it for its own relog, though an unlatched slot
    /// with auto-login would also reconnect by itself. The request is
    /// one-shot; the driver reads it through [`ScenarioRunner::companion_tick`].
    pub per_frame: Box<dyn FnMut(&mut Client) -> bool + Send>,
}

/// Gold script cells run on the engine's documented 600 ms default game tick
/// (`World.TICKRATE`) and request no speed change. `::speed` is world-wide,
/// so the runner sends it only for a non-default game-tick duration a caller
/// explicitly asks for (`ScenarioNav::with_tick_ms`, `QUESTER_TICK_MS` on Engine Q).
fn gold_script_nav() -> ScenarioNav {
    ScenarioNav::default()
}

/// Ordinary post-Start watch budget in **observed game ticks** (one per
/// `PLAYER_INFO`; see [`Wait`]).
const SCRIPT_GOLD_WATCH_TICKS: u32 = 150;
/// Brimhaven agility-arena watch for the first ticket after the first
/// Tag, in observed game ticks (one per `PLAYER_INFO`; see [`Wait`]).
///
/// Content bound: the clerk re-picks the flashing pillar every 98
/// `map_clock` ticks (`agilityarena_clerk.rs2:78-86`) and only a tag in a
/// later period grants the ticket (`agilityarena.rs2:40-48`, `67-84`), so
/// the first and second tags can be up to 2 × 98 = 196 game ticks apart.
/// 220 adds a stated margin over that bound for timer re-arm and
/// observed-tick alignment. Only the `brimhaven_agility` ticket step uses
/// this budget.
const BRIMHAVEN_TICKET_WATCH_TICKS: u32 = 220;
/// Seed + tele + drain + the short watch. Not a 6-minute soak. Wall-clock
/// whole-scenario cap (independent of game-tick budgets).
const SCRIPT_GOLD_DEADLINE: Duration = Duration::from_secs(180);
/// FlaxRunner pair cell whole-run cap: about 1.4× the worst measured
/// passing run (170.6 s: 155.5 s script + 15.1 s setup), only 9.4 s under
/// the shared 180 s [`SCRIPT_GOLD_DEADLINE`]. Only `flax_runner` uses this
/// cap; the other pair cells keep [`SCRIPT_GOLD_DEADLINE`].
const FLAX_RUNNER_DEADLINE: Duration = Duration::from_secs(240);
/// BrimhavenAgility whole-run cap. A valid run can need about 318 counted
/// game ticks: up to 122 outside the ticket watch plus the 196-tick content
/// bound on a late second tag ([`BRIMHAVEN_TICKET_WATCH_TICKS`]) — about
/// 207 s at 600 ms with measured overhead, so the shared 180 s
/// [`SCRIPT_GOLD_DEADLINE`] would end such a run. 240 s allows about 372
/// ticks. Only `brimhaven_agility` uses this cap.
const BRIMHAVEN_AGILITY_DEADLINE: Duration = Duration::from_secs(240);
/// SmithingBot product→fresh-bank watch after the first pack item appears,
/// in observed game ticks (one per `PLAYER_INFO`; see [`Wait`]), not wall
/// time.
///
/// Content lower bound (selected289 `smithing_anvil`): `p_delay(1)` + work +
/// `p_delay(2)` is 5 game ticks/bar; `makeFromPanelMax` makes ≤27
/// bars/trip and deposit arms on the first product, so ≤26 forge bars ≈ 130
/// game ticks, plus ~4 level-up interrupt sequences (~15 game ticks each)
/// and the anvil→bank walk (~30) ≈ 220 game ticks. 240 observed game ticks
/// (144 s at 600 ms) bound the watch; the 180 s [`SCRIPT_GOLD_DEADLINE`]
/// can still end the run first.
const SMITHING_PRODUCT_DEPOSIT_WATCH_TICKS: u32 = 240;
/// HerbloreSecondaries eggs: first-Take → fresh bank 223, then dungeon
/// return. `budget_ticks` are observed game ticks (one per `PLAYER_INFO`;
/// see [`Wait`]), not wall seconds.
///
/// Content: `red_spiders_eggs.obj` has no `respawnrate`, so the
/// `ObjType.respawnrate` 100 ("1-minute") default applies and
/// `OBJ_TAKEITEM` on `EntityLifeCycle.RESPAWN` schedules the respawn 99
/// game ticks after a take at 1 player — the bound the first-respawn wait
/// must cover. The fresh-account seed was replaced by a level-40 account
/// whose full measured cycle took 627 game ticks (longest wall 403 s), one
/// run stalled short of the terminal egg at 656 ticks, and the per-watch
/// budgets can still sum past 600 s (deposit 360 s, empty and close 90 s
/// each, return 144 s), so a stalled run ends on the whole-run deadline.
const HERBLORE_EGG_DEPOSIT_WATCH_TICKS: u32 = 600;
const HERBLORE_EGG_RETURN_WATCH_TICKS: u32 = 240;
const HERBLORE_EGG_DEADLINE: Duration = Duration::from_secs(600);
/// HerbloreSecondaries newt branch: the completed cycle measured 412
/// observed game ticks; 412 ticks × 600 ms plus 50% headroom for
/// preparation and scene settling. Per-step newt watches remain 150 game
/// ticks.
const HERBLORE_NEWT_DEADLINE: Duration = Duration::from_millis(412 * 600 * 3 / 2);
/// ArdyCakes first cake → Ardougne bank arrival: the Baker stall fill of
/// the 6 free slots (22 Knife ballast) plus the bank walk.
///
/// The Baker (npc 571) spawns on the stall's alternate stand, has the
/// default `wanderrange` 5 (NpcType.ts), and `stealing_check_for_owner`
/// (stealing.rs2) refuses a steal when he is within 5 tiles with line of
/// sight — both frozen stands lie inside his wander box. A 20k-run
/// simulation of that wander and the stall loop (`respawn_ticks` 8 per
/// stealing.dbrow, refusal ~4 game ticks, guard catch ~32, bank walk ~25)
/// puts the 95th-percentile first-cake fill and bank arrival at 305 game
/// ticks (p99 395); the watch allows 320. Other ArdyCakes waits remain 150
/// game ticks; the 300 s whole-run deadline can pre-empt this watch.
const ARDY_CAKES_DEADLINE: Duration = Duration::from_secs(300);
/// ArdyThiever Fight whole-run cap. After Start the cell runs an opening
/// Baker stall session until a Guard catches, the FightBack kill, another
/// stall visit if the catch came before any food, then pickpockets until
/// coins, the bank deposit and return, and further pickpockets. A Monte
/// Carlo of that chain gives a 95th percentile of 240-256 game ticks and a
/// 99th of 278-330; with ~25 s of seed and Start at 0.6 s per game tick
/// that is a 95th percentile at the 180 s gold cap and a 99th of 192-223 s,
/// so the cap is 240 s.
const ARDY_THIEVER_FIGHT_DEADLINE: Duration = Duration::from_secs(240);

/// GnomeMagicChopper fletch cells: the first Magic-tree Woodcutting XP arm
/// and the further Magic logs arm after the deposit return. `budget_ticks`
/// are observed game ticks (one per `PLAYER_INFO`; see [`Wait`]).
///
/// Content odds (selected289 `skill_woodcutting`): a Magic tree with a Rune
/// axe at Woodcutting 75 succeeds with p = 17/256 (about 6.6%), the first
/// roll 3 game ticks after the op and then one every 4 game ticks, so the
/// mean first-log wait is about 59 game ticks and the 99th percentile about
/// 271. The 450-game-tick watch also covers the card's own gear bank trip
/// (~50 game ticks), leaving enough rolls that P(no log) stays about 0.5%.
/// The further-log arm covers the stair walk (or a walk to another Magic
/// tree after the 1/8 depletion) plus the same roll tail; other arms keep
/// 150. The 420 s deadline leaves about 140 rolls for two logs, so
/// P(fewer than 2) < 0.1%; the per-arm budgets are the binding limit.
const MAGIC_TREE_CHOP_WATCH_GAME_TICKS: u32 = 450;
const MAGIC_TREE_CHOP_DEADLINE: Duration = Duration::from_secs(420);

/// Janitor after `advancestat`: click the level-up continue until the chat IF is gone.
fn drain_advancestat() -> Step {
    Step {
        name: "drain advancestat level-up dialogs",
        kind: StepKind::DrainDialogs { choice: 1 },
        wait: Wait {
            arm: Proof::ChatClosed,
            budget_ticks: 60,
        },
    }
}

/// Janitor after combat `setstat` 1→40: click level-up continues until the
/// published continue/chat tree is gone. Uses [`Proof::NoActiveContinue`]
/// rather than [`Proof::ChatClosed`] alone — FireGiant baselines can keep
/// open-root continue widgets while `main_modal` is already -1.
fn drain_setstat_levelups_before_hostile_tele() -> Step {
    Step {
        name: "drain setstat level-up dialogs before the hostile-field teleport",
        kind: StepKind::DrainDialogs { choice: 1 },
        wait: Wait {
            arm: Proof::NoActiveContinue,
            budget_ticks: 60,
        },
    }
}

/// Insert the setstat level-up drain immediately before the hostile-field
/// teleport step (and therefore before Start/baseline).
fn insert_setstat_drain_before_hostile_tele(scenario: &mut Scenario) {
    let tele = scenario
        .steps
        .iter()
        .position(|step| {
            step.name == "teleport into the hostile field only after preparation is acknowledged"
        })
        .expect("combat core has a hostile-field teleport step");
    scenario
        .steps
        .insert(tele, drain_setstat_levelups_before_hostile_tele());
}

/// Where `api::interact::mainland_hop` lands (`tele 0,50,50,20,20`). A
/// mainland seed releases only on this exact tile, so it is also the Start
/// tile of a mainland-seeded File card whose seed does not move it.
pub(crate) const MAINLAND_LANDING: WorldTile = WorldTile {
    x: 3220,
    z: 3220,
    level: 0,
};

/// Catalog Start after the last seed wait: live pumps call `script_start_load`
/// once, then this one-game-tick arm (run energy, not XP) succeeds.
fn start_catalog_step() -> Step {
    Step {
        name: "start the catalog card",
        kind: StepKind::StartScript,
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 1,
        },
    }
}

/// Game-tick budget for a compiled Start to reach Running. Preparation is
/// off-pump and usually settles in milliseconds. This is a miss detector,
/// not a soak.
const COMPILED_START_GAME_TICKS: u32 = 50;

/// Compiled registry Start after the last seed wait: live pumps call
/// `start_compiled` once, then this arm waits until Running. A Rejected
/// or Failed Start fails the step with that reason instead of waiting.
fn start_compiled_step() -> Step {
    Step {
        name: "start the compiled card",
        kind: StepKind::StartScript,
        wait: Wait {
            arm: Proof::ScriptRunning,
            budget_ticks: COMPILED_START_GAME_TICKS,
        },
    }
}

/// Whether a named NPC is unengaged and in line of sight within `radius`.
pub(crate) fn npc_unengaged_in_sight(snapshot: &GameSnapshot, name: &str, radius: i32) -> bool {
    use api::line_of_sight::{has_line_of_sight_local, Footprint};

    let Some((x, z, level)) = snapshot.tile() else {
        return false;
    };
    let scene = snapshot.scene();
    if !snapshot.ingame() || snapshot.scene_state() != 2 || !scene.available || scene.level != level
    {
        return false;
    }
    let flags = |lx: i32, lz: i32| {
        if lx < 0 || lz < 0 || lx >= scene.width || lz >= scene.height {
            return None;
        }
        scene
            .collision_flags
            .get((lx * scene.height + lz) as usize)
            .copied()
    };
    let player_tile = WorldTile { x, z, level };
    let player = Footprint {
        lx: x - scene.base_x,
        lz: z - scene.base_z,
        size: 1,
    };
    if flags(player.lx, player.lz).is_none() {
        return false;
    }
    snapshot.npcs().iter().any(|npc| {
        let tile = npc.network;
        let source = Footprint {
            lx: tile.x - scene.base_x,
            lz: tile.z - scene.base_z,
            size: npc.size,
        };
        npc.name.as_deref() == Some(name)
            && tile.level == level
            && api::query::chebyshev_to(tile, player_tile) <= radius
            && !npc.in_combat
            && npc.target.is_none()
            && (npc.total_health == 0 || npc.health > 0)
            && flags(source.lx, source.lz).is_some()
            && has_line_of_sight_local(&flags, source, player)
    })
}

/// 377 `fail()`: print and exit 1. The headed runner calls this on a
/// `Failed` status; the headless twin maps the same status through its own
/// `common::fail` (same exit-1 contract).
pub fn fail(msg: &str) -> ! {
    eprintln!("FAIL: {msg}");
    api::hostlog::exit_process(1);
}

/// Nav pack path: `$NAV_PACK`, else `~/.274bot/274bot.navpack` (same rule
/// as host-play and the panel picker; the scenario crate must not depend
/// on host-play).
pub fn default_pack_path() -> PathBuf {
    match std::env::var("NAV_PACK") {
        Ok(p) => PathBuf::from(p),
        Err(_) => match client::operator_home() {
            Ok(home) => PathBuf::from(format!("{home}/.274bot/274bot.navpack")),
            Err(_) => PathBuf::from(".274bot/274bot.navpack"),
        },
    }
}
