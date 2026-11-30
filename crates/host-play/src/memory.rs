//! Opt-in frontend memory benchmark harness.
//!
//! No effect unless `BOT_MEMORY_N` is set. Counting allocator is installed
//! only by frontend binaries — no logging or allocation inside allocator
//! callbacks. Sample fields are separate domains; never sum them and never
//! equate allocation counts with RSS.
//!
//! Idle windows require a script-free fleet. Thiever windows require the
//! fixture's complete initial Lobster pack and no first bank trip. Qualification
//! arms each bot's PLAYER_INFO counter. Both the configured warmup and a tick
//! floor (the warmup in 600 ms game ticks, rounded down) must finish before
//! observation starts, so a stalled bot still blocks the window. A missed
//! phase is terminal, even if a bot later returns to its initial state.
//! Qualification rows save the rule and every bot's tick, food, bank and tile
//! facts. Other catalog scenarios explicitly report `phase not gated`.

use crate::Play;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use api::interact::{cheat, tele_args};
use api::snapshot::WorldTile;

type RenderHeadSample<'a> = dyn FnMut(&str) -> Option<serde_json::Value> + 'a;

pub use crate::memory_startup::{
    mark_process_start, mark_startup, record_adapter, AdapterRecord, StartupMark,
};

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE_BYTES: AtomicU64 = AtomicU64::new(0);

const PANEL_FRAME_BUCKETS: usize = 251;
static PANEL_CALLBACKS: PanelCallbackCounters = PanelCallbackCounters::new();
static PANEL_FRAME_INTERVAL_MAX_NS: AtomicU64 = AtomicU64::new(0);
const Q4_FRAME_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const Q4_REMOVAL_DELAY: Duration = Duration::from_secs(20);
const Q4_PAUSE_AFTER: Duration = Duration::from_secs(10);
const Q4_PAUSE_FOR: Duration = Duration::from_secs(5);
const Q4_PAUSE_RESUME_TIMEOUT: Duration = Duration::from_secs(5);
const Q4_STOP_AFTER: Duration = Duration::from_secs(20);
/// How long ten Load isolates may take to reap after Stop.
const Q4_STOP_IDLE_TIMEOUT: Duration = Duration::from_secs(10);
const Q4_WORKLOAD_NAME: &str = "AccountLeveler-listener probe";

struct PanelCallbackCounters {
    all_ms: [AtomicU64; PANEL_FRAME_BUCKETS],
    presenting_ms: [AtomicU64; PANEL_FRAME_BUCKETS],
    nonpresenting: AtomicU64,
}

impl PanelCallbackCounters {
    const fn new() -> Self {
        Self {
            all_ms: [const { AtomicU64::new(0) }; PANEL_FRAME_BUCKETS],
            presenting_ms: [const { AtomicU64::new(0) }; PANEL_FRAME_BUCKETS],
            nonpresenting: AtomicU64::new(0),
        }
    }

    fn record(&self, elapsed: Duration, presented: bool) {
        let elapsed_us = elapsed.as_micros() as usize;
        let bucket = elapsed_us.div_ceil(1000).min(PANEL_FRAME_BUCKETS - 1);
        self.all_ms[bucket].fetch_add(1, Relaxed);
        if presented {
            let presenting_bucket = elapsed
                .as_nanos()
                .div_ceil(1_000_000)
                .min((PANEL_FRAME_BUCKETS - 1) as u128)
                as usize;
            self.presenting_ms[presenting_bucket].fetch_add(1, Relaxed);
        } else {
            self.nonpresenting.fetch_add(1, Relaxed);
        }
    }

    fn write_snapshot(&self, value: &mut serde_json::Value) {
        let histogram = |buckets: &[AtomicU64]| {
            buckets
                .iter()
                .map(|bucket| bucket.load(Relaxed))
                .collect::<Vec<_>>()
        };
        value["panel_frame_histogram_ms"] = serde_json::json!(histogram(&self.all_ms));
        value["presenting_callback_ms"] = serde_json::json!(histogram(&self.presenting_ms));
        value["nonpresenting_callback_count"] = self.nonpresenting.load(Relaxed).into();
    }
}

fn q4_run_record_metadata(value: &mut serde_json::Value) {
    value["q4_workload"] = Q4_WORKLOAD_NAME.into();
}
#[cfg(feature = "memory-profile")]
fn account_eat_threshold_capture_rows(accounts: &[String]) -> serde_json::Value {
    let rows = accounts
        .iter()
        .map(|account| {
            (
                account.clone(),
                script_js::runtime::memory_profile::eat_threshold_capture(account)
                    .unwrap_or(serde_json::Value::Null),
            )
        })
        .collect();
    serde_json::Value::Object(rows)
}

#[cfg(feature = "memory-profile")]
fn close_work_observation(accounts: &[String]) -> serde_json::Value {
    for account in accounts {
        crate::work_oracle_profile::end_window(account);
    }
    account_eat_threshold_capture_rows(accounts)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Q4FrameArm {
    Listener,
    NoListener,
}

impl Q4FrameArm {
    fn from_env(scenario: &str, workload: Workload) -> Result<Option<Self>, String> {
        if scenario != "accountleveler_listener_probe" {
            return Ok(None);
        }
        if workload != Workload::Active {
            return Err("accountleveler_listener_probe requires the active memory workload".into());
        }
        match std::env::var("BOT_MEMORY_Q4_LISTENER").as_deref() {
            Ok("1") => Ok(Some(Self::Listener)),
            Ok("0") => Ok(Some(Self::NoListener)),
            Ok(other) => Err(format!(
                "BOT_MEMORY_Q4_LISTENER must be 0 or 1, got {other}"
            )),
            Err(std::env::VarError::NotPresent) => Err(
                "BOT_MEMORY_Q4_LISTENER must be 0 or 1 for accountleveler_listener_probe".into(),
            ),
            Err(error) => Err(format!("BOT_MEMORY_Q4_LISTENER: {error}")),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Listener => "one_listener",
            Self::NoListener => "zero_listeners",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Q4FrameCell {
    ZeroListeners,
    OneListener,
    Removal,
    Pause,
    Stop,
    BusyFullBankSampling,
}

impl Q4FrameCell {
    fn from_env(arm: Q4FrameArm) -> Result<Self, String> {
        let default = match arm {
            Q4FrameArm::Listener => Self::BusyFullBankSampling,
            Q4FrameArm::NoListener => Self::ZeroListeners,
        };
        let cell = match std::env::var("BOT_MEMORY_Q4_CELL") {
            Ok(value) => match value.as_str() {
                "zero_listeners" => Self::ZeroListeners,
                "one_listener" => Self::OneListener,
                "removal" => Self::Removal,
                "pause" => Self::Pause,
                "stop" => Self::Stop,
                "busy_bank_65_row_sampling" => Self::BusyFullBankSampling,
                _ => return Err(format!("unknown BOT_MEMORY_Q4_CELL {value}")),
            },
            Err(std::env::VarError::NotPresent) => default,
            Err(error) => return Err(format!("BOT_MEMORY_Q4_CELL: {error}")),
        };
        if cell.has_listener() != (arm == Q4FrameArm::Listener) {
            return Err(format!(
                "BOT_MEMORY_Q4_CELL={} does not match BOT_MEMORY_Q4_LISTENER={}",
                cell.as_str(),
                arm.as_str()
            ));
        }
        Ok(cell)
    }

    fn has_listener(self) -> bool {
        self != Self::ZeroListeners
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::ZeroListeners => "zero_listeners",
            Self::OneListener => "one_listener",
            Self::Removal => "removal",
            Self::Pause => "pause",
            Self::Stop => "stop",
            Self::BusyFullBankSampling => "busy_bank_65_row_sampling",
        }
    }
}

#[derive(Default)]
struct FrameDeliveryCounters {
    attempted: u64,
    delivered: u64,
    pending: u64,
    peak_pending: u64,
    interval_attempted: u64,
    interval_delivered: u64,
    interval_peak_pending: u64,
    interval_started: Option<Instant>,
    last_bank_sample: Option<Instant>,
    visible_bank_rows: Option<usize>,
    bank_ready: bool,
    bank_rows_from_script: Option<usize>,
    script_bank_ready: bool,
    observation_started: Option<Instant>,
    observation_attempted: u64,
    observation_delivered: u64,
    observation_pending_start: u64,
    observation_peak_pending: u64,
    /// Lifetime delivered frames when the probe reported its listener
    /// removal. Lifetime, not observation-window: with a staggered fleet a
    /// bot can remove its listener before the observation starts.
    listener_removed_delivered: Option<u64>,
}

static FRAME_DELIVERY_ACTIVE: AtomicBool = AtomicBool::new(false);
static FRAME_DELIVERY: Mutex<Option<HashMap<String, FrameDeliveryCounters>>> = Mutex::new(None);

fn configure_frame_delivery(names: &[String]) {
    FRAME_DELIVERY_ACTIVE.store(false, Relaxed);
    let now = Instant::now();
    let mut slots = names
        .iter()
        .cloned()
        .map(|name| {
            let counters = FrameDeliveryCounters {
                interval_started: Some(now),
                ..FrameDeliveryCounters::default()
            };
            (name, counters)
        })
        .collect::<HashMap<_, _>>();
    slots.shrink_to_fit();
    *FRAME_DELIVERY.lock().unwrap() = Some(slots);
    FRAME_DELIVERY_ACTIVE.store(true, Relaxed);
}

fn clear_frame_delivery() {
    FRAME_DELIVERY_ACTIVE.store(false, Relaxed);
    *FRAME_DELIVERY.lock().unwrap() = None;
}

/// Mark entry to the synchronous client-frame delivery path.
///
/// The caller invokes this only in memory-profile builds. The atomic guard
/// returns before locking or allocating when no Q4 run owns the counters.
pub(crate) fn frame_dispatch_begin(name: &str) {
    if !FRAME_DELIVERY_ACTIVE.load(Relaxed) {
        return;
    }
    let mut delivery = FRAME_DELIVERY.lock().unwrap();
    let Some(counters) = delivery.as_mut().and_then(|slots| slots.get_mut(name)) else {
        return;
    };
    counters.attempted += 1;
    counters.interval_attempted += 1;
    counters.pending += 1;
    counters.peak_pending = counters.peak_pending.max(counters.pending);
    counters.interval_peak_pending = counters.interval_peak_pending.max(counters.pending);
    if counters.observation_started.is_some() {
        counters.observation_attempted += 1;
        counters.observation_peak_pending = counters.observation_peak_pending.max(counters.pending);
    }
}

/// Mark completion of the synchronous client-frame delivery path.
pub(crate) fn frame_dispatch_end(name: &str, delivered: bool) {
    if !FRAME_DELIVERY_ACTIVE.load(Relaxed) {
        return;
    }
    let mut delivery = FRAME_DELIVERY.lock().unwrap();
    let Some(counters) = delivery.as_mut().and_then(|slots| slots.get_mut(name)) else {
        return;
    };
    counters.pending = counters.pending.saturating_sub(1);
    if delivered {
        counters.delivered += 1;
        counters.interval_delivered += 1;
        if counters.observation_started.is_some() {
            counters.observation_delivered += 1;
        }
    }
}

fn observe_frame_bank(c: &client::client::Client, name: &str) {
    if !FRAME_DELIVERY_ACTIVE.load(Relaxed) {
        return;
    }
    let now = Instant::now();
    let due = {
        let mut delivery = FRAME_DELIVERY.lock().unwrap();
        let Some(counters) = delivery.as_mut().and_then(|slots| slots.get_mut(name)) else {
            return;
        };
        if counters
            .last_bank_sample
            .is_some_and(|last| now.duration_since(last) < Q4_FRAME_SAMPLE_INTERVAL)
        {
            false
        } else {
            counters.last_bank_sample = Some(now);
            true
        }
    };
    if due {
        let (rows, ready) = accountleveler_bank_state(c);
        let mut delivery = FRAME_DELIVERY.lock().unwrap();
        if let Some(counters) = delivery.as_mut().and_then(|slots| slots.get_mut(name)) {
            counters.visible_bank_rows = Some(rows);
            counters.bank_ready = ready;
        }
    }
}

fn accountleveler_bank_state(c: &client::client::Client) -> (usize, bool) {
    fn find_withdraw_grid(c: &client::client::Client, id: i32) -> Option<i32> {
        if id < 0 {
            return None;
        }
        let component = c.if_(id as usize)?;
        if component.r#type == client::config::if_type::ComponentType::TYPE_INV
            && component
                .iop
                .first()
                .and_then(Option::as_deref)
                .is_some_and(|ops| {
                    ops.as_bytes().windows(8).any(|window| {
                        window
                            .iter()
                            .zip(b"withdraw")
                            .all(|(left, right)| left.eq_ignore_ascii_case(right))
                    })
                })
        {
            return Some(id);
        }
        for child in component.children.as_deref().unwrap_or_default() {
            if let Some(found) = find_withdraw_grid(c, *child) {
                return Some(found);
            }
        }
        None
    }

    if c.main_modal_id < 0 {
        return (0, false);
    }
    let Some(bank_id) = find_withdraw_grid(c, c.main_modal_id) else {
        return (0, false);
    };
    let Some(component) = c.if_(bank_id as usize) else {
        return (0, false);
    };
    let (Some(ids), Some(_counts)) = (&component.link_obj_type, &component.link_obj_number) else {
        return (0, false);
    };
    let rows = ids.iter().filter(|id| **id > 0).count();
    (rows, rows > 0)
}

/// Record one Q4 probe marker line from slot `name`'s script log.
fn collect_script_bank_row(name: &str, line: &str) {
    let listener_removed = line.contains("MEMAB_LISTENER_REMOVED");
    let bank_rows = line.find("MEMAB_BANK_ROWS:").and_then(|marker| {
        let value = line[marker + "MEMAB_BANK_ROWS:".len()..]
            .split_whitespace()
            .next()
            .unwrap_or_default();
        let (ready, rows) = value.split_once(':')?;
        let ready = ready.parse::<u8>().ok()?;
        let rows = rows.parse::<usize>().ok()?;
        Some((ready == 1, rows))
    });
    if !listener_removed && bank_rows.is_none() {
        return;
    }
    let mut delivery = FRAME_DELIVERY.lock().unwrap();
    if let Some(counters) = delivery.as_mut().and_then(|slots| slots.get_mut(name)) {
        if listener_removed && counters.listener_removed_delivered.is_none() {
            counters.listener_removed_delivered = Some(counters.delivered);
        }
        if let Some((ready, rows)) = bank_rows {
            counters.script_bank_ready = ready;
            counters.bank_rows_from_script = Some(rows);
        }
    }
}

fn frame_delivery_pending_zero() -> bool {
    if !FRAME_DELIVERY_ACTIVE.load(Relaxed) {
        return true;
    }
    FRAME_DELIVERY
        .lock()
        .unwrap()
        .as_ref()
        .is_none_or(|slots| slots.values().all(|counters| counters.pending == 0))
}

fn frame_delivery_bank_rows(names: &[String]) -> Option<usize> {
    if !FRAME_DELIVERY_ACTIVE.load(Relaxed) {
        return None;
    }
    let delivery = FRAME_DELIVERY.lock().unwrap();
    let slots = delivery.as_ref()?;
    let mut expected = None;
    for name in names {
        let counters = slots.get(name)?;
        let visible_rows = counters.visible_bank_rows?;
        let rows = counters.bank_rows_from_script?;
        if !counters.bank_ready
            || visible_rows == 0
            || !counters.script_bank_ready
            || rows == 0
            || expected.is_some_and(|expected| expected != rows)
        {
            return None;
        }
        expected = Some(rows);
    }
    expected
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FrameDeliveryObservation {
    attempted: u64,
    delivered: u64,
    pending: u64,
    peak_pending: u64,
}

fn frame_delivery_observations(
    names: &[String],
) -> Option<HashMap<String, FrameDeliveryObservation>> {
    let delivery = FRAME_DELIVERY.lock().unwrap();
    let slots = delivery.as_ref()?;
    let mut observations = HashMap::with_capacity(names.len());
    for name in names {
        let counters = slots.get(name)?;
        observations.insert(
            name.clone(),
            FrameDeliveryObservation {
                attempted: counters.observation_attempted,
                delivered: counters.observation_delivered,
                pending: counters.pending,
                peak_pending: counters.observation_peak_pending,
            },
        );
    }
    Some(observations)
}

/// `Some(true)` once every slot reported its listener removal after at
/// least one delivered frame and no frame was delivered after it.
fn frame_delivery_removal_stable(names: &[String]) -> Option<bool> {
    let delivery = FRAME_DELIVERY.lock().unwrap();
    let slots = delivery.as_ref()?;
    let mut all_removed = true;
    for name in names {
        let counters = slots.get(name)?;
        let Some(delivered_at_removal) = counters.listener_removed_delivered else {
            all_removed = false;
            continue;
        };
        if delivered_at_removal == 0 || counters.delivered != delivered_at_removal {
            return Some(false);
        }
    }
    all_removed.then_some(true)
}

fn frame_delivery_samples(now: Instant) -> serde_json::Value {
    let mut delivery = FRAME_DELIVERY.lock().unwrap();
    let Some(slots) = delivery.as_mut() else {
        return serde_json::Value::Null;
    };
    let mut samples = Vec::with_capacity(slots.len());
    for (name, counters) in slots {
        let interval_s = counters
            .interval_started
            .replace(now)
            .map(|started| now.duration_since(started).as_secs_f64())
            .unwrap_or(0.0)
            .max(0.001);
        let attempted = std::mem::take(&mut counters.interval_attempted);
        let delivered = std::mem::take(&mut counters.interval_delivered);
        let peak_pending = std::mem::replace(&mut counters.interval_peak_pending, counters.pending);
        samples.push(serde_json::json!({
            "account": name,
            "attempted_frames": attempted,
            "delivered_frames": delivered,
            "attempted_frames_per_s": attempted as f64 / interval_s,
            "delivered_frames_per_s": delivered as f64 / interval_s,
            "pending_frame_work": counters.pending,
            "pending_frame_work_high_water": peak_pending,
            "visible_bank_rows": counters.visible_bank_rows,
            "bank_ready": counters.bank_ready,
            "bank_rows_from_script": counters.bank_rows_from_script,
            "script_bank_ready": counters.script_bank_ready,
            "listener_removed": counters.listener_removed_delivered.is_some(),
            "listener_removed_delivered_frames": counters.listener_removed_delivered,
        }));
    }
    serde_json::Value::Array(samples)
}

fn frame_delivery_qualification(now: Instant, start: bool) -> serde_json::Value {
    let mut delivery = FRAME_DELIVERY.lock().unwrap();
    let Some(slots) = delivery.as_mut() else {
        return serde_json::Value::Null;
    };
    let mut rows = Vec::with_capacity(slots.len());
    for (name, counters) in slots {
        if start {
            counters.observation_started = Some(now);
            counters.observation_attempted = 0;
            counters.observation_delivered = 0;
            counters.observation_pending_start = counters.pending;
            counters.observation_peak_pending = counters.pending;
            counters.interval_started = Some(now);
            counters.interval_attempted = 0;
            counters.interval_delivered = 0;
            counters.interval_peak_pending = counters.pending;
        }
        let seconds = counters
            .observation_started
            .map(|started| now.duration_since(started).as_secs_f64())
            .unwrap_or(0.0)
            .max(0.001);
        rows.push(serde_json::json!({
            "account": name,
            "observation_attempted_frames": counters.observation_attempted,
            "observation_delivered_frames": counters.observation_delivered,
            "observation_frames_per_s": counters.observation_delivered as f64 / seconds,
            "pending_frame_work_start": counters.observation_pending_start,
            "pending_frame_work": counters.pending,
            "pending_frame_work_high_water": counters.observation_peak_pending,
            "visible_bank_rows": counters.visible_bank_rows,
            "bank_ready": counters.bank_ready,
            "script_bank_ready": counters.script_bank_ready,
            "listener_removed": counters.listener_removed_delivered.is_some(),
            "listener_removed_delivered_frames": counters.listener_removed_delivered,
            "attempted_frames_total": counters.attempted,
            "delivered_frames_total": counters.delivered,
            "pending_frame_work_total_high_water": counters.peak_pending,
        }));
    }
    serde_json::Value::Array(rows)
}

fn q4_accountleveler_probe_scenario() -> scenario::Scenario {
    let mut scenario = scenario::thiever_sustained_scenario();
    let seed_step = scenario
        .steps
        .iter()
        .position(|step| step.name == "seed stats, food, and tele to the guard stand")
        .expect("Thiever seed step");
    scenario.steps.truncate(seed_step);
    let bank_open = || scenario::Wait {
        arm: scenario::Proof::BankOpen,
        budget_ticks: 200,
    };
    scenario.name = "accountleveler_listener_probe";
    scenario.steps.extend([
        scenario::Step {
            name: "seed and open this account's full bank",
            kind: scenario::StepKind::Perform {
                send: Box::new(|client, _| {
                    cheat(client, "~bank_f2p");
                    cheat(client, "~bank");
                    true
                }),
            },
            wait: bank_open(),
        },
        scenario::Step {
            name: "start the AccountLeveler-listener probe on the full bank",
            kind: scenario::StepKind::StartScript,
            wait: bank_open(),
        },
        scenario::Step {
            name: "hold the full bank while the listener probe runs",
            kind: scenario::StepKind::Perform {
                send: Box::new(|_, _| true),
            },
            wait: bank_open(),
        },
    ]);
    scenario.proof = scenario::Proof::BankOpen;
    scenario.settings.start_script = Some("AccountLevelerListenerProbe");
    scenario.settings.script_settings_inject = None;
    scenario.settings.fixture_loadouts = None;
    scenario.settings.require_mainland_base = false;
    scenario.settings.terminal_shot = None;
    scenario
}

// The probe imports what AccountLeveler.ts imports for its listener block;
// a compat-class card has no `Bank`, `BotHost`, `ScriptRunner` or `Game`
// globals (the first guest pilot failed with "Bank is not defined").
const Q4_ACCOUNTLEVELER_PROBE_SOURCE: &str = r##"import { Bank } from '../../api/bank/Bank.js';
import { Game } from '../../api/game/Game.js';
import { BotHost } from '../../runtime/BotHost.js';
import { ScriptRunner } from '../../runtime/ScriptRunner.js';

export default class AccountLevelerListenerProbe extends LoopingBot {
    override loopDelay = 100;

    private phase = 'train';
    private status = 'sampling';
    private detail = '';
    private lastLoggedAt = 0;
    private loopIterations = 0;
    private stopObserving: (() => void) | null = null;
    private readonly stock = {
        rows: 0,
        ready: false,
        observations: 0,
        observe(items: unknown[], ready: boolean): void {
            this.rows = items.length;
            this.ready = ready;
            this.observations = Math.min(this.observations + 1, 0xffff_ffff);
        },
    };
    private readonly session = {
        workSamples: 0,
        sampleWork(_at: number, _isWork: boolean): void {
            this.workSamples = Math.min(this.workSamples + 1, 0xffff_ffff);
        },
    };

    override async onStart(): Promise<void> {
        this.lastLoggedAt = Date.now();
        const items = Bank.items();
        const ready = Bank.ready();
        this.stock.observe(items, ready);
        super.log(`MEMAB_BANK_ROWS:${ready ? 1 : 0}:${items.length}`);
        this.stopObserving = BotHost.addFrameListener(() => {
            this.stock.observe(Bank.items(), Bank.ready());
            this.session.sampleWork(Date.now(), this.phase === 'train' && ScriptRunner.state === 'running' && !Bank.isOpen() && (Game.animating() || Game.inCombat()));
            if (ScriptRunner.state === 'running' && Date.now() - this.lastLoggedAt >= 30000) {
                const tile = Game.tile();
                this.log(`Still ${this.status}${this.detail ? `; ${this.detail}` : ''}; position ${tile ? `(${tile.x},${tile.z},${tile.level})` : 'unknown'}`);
            }
        });
    }

    override log(message: string): void {
        this.lastLoggedAt = Date.now();
        super.log(message);
    }

    override async loop(): Promise<void> {
        if (!Game.sceneReady()) return;
        this.loopIterations = (this.loopIterations + 1) % 1_000_000;
    }

    override onStop(): void {
        this.stopObserving?.();
        this.stopObserving = null;
    }
}"##;

fn q4_accountleveler_probe_source(arm: Q4FrameArm, cell: Q4FrameCell) -> Result<String, String> {
    let listener_start = "        this.stopObserving = BotHost.addFrameListener(() => {\n";
    if cell.has_listener() != (arm == Q4FrameArm::Listener) {
        return Err("Q4 cell and listener arm do not match".into());
    }
    let listener_matches = Q4_ACCOUNTLEVELER_PROBE_SOURCE
        .matches(listener_start)
        .count();
    if listener_matches != 1 {
        return Err(format!(
            "AccountLeveler-listener probe expected one registration, found {listener_matches}"
        ));
    }
    let registration_matches = Q4_ACCOUNTLEVELER_PROBE_SOURCE
        .matches("BotHost.addFrameListener(")
        .count();
    if registration_matches != 1 {
        return Err(format!(
            "AccountLeveler-listener probe expected one listener, found {registration_matches}"
        ));
    }
    let end_marker = "\n        });";
    let listener_start_at = Q4_ACCOUNTLEVELER_PROBE_SOURCE
        .find(listener_start)
        .expect("listener anchor count checked");
    let listener_end_at = Q4_ACCOUNTLEVELER_PROBE_SOURCE[listener_start_at..]
        .find(end_marker)
        .map(|offset| listener_start_at + offset + end_marker.len())
        .ok_or("AccountLeveler-listener probe block was incomplete")?;
    let listener_source = &Q4_ACCOUNTLEVELER_PROBE_SOURCE[listener_start_at..listener_end_at];
    if listener_source.matches("Bank.items()").count() != 1
        || listener_source.matches("Bank.ready()").count() != 1
        || listener_source
            .find("this.stock.observe")
            .unwrap_or(usize::MAX)
            >= listener_source
                .find("this.session.sampleWork")
                .unwrap_or(usize::MAX)
        || listener_source
            .find("this.session.sampleWork")
            .unwrap_or(usize::MAX)
            >= listener_source.find("Game.tile()").unwrap_or(usize::MAX)
    {
        return Err(
            "AccountLeveler-listener probe body does not match the pinned call order".into(),
        );
    }
    let mut transformed = Q4_ACCOUNTLEVELER_PROBE_SOURCE.to_owned();
    match cell {
        Q4FrameCell::ZeroListeners => {
            transformed.replace_range(listener_start_at..listener_end_at, "");
        }
        Q4FrameCell::Removal => {
            let removal_after_ms = Q4_REMOVAL_DELAY.as_millis();
            let removal_at =
                format!("        const memabRemovalAt = Date.now() + {removal_after_ms};\n");
            transformed.insert_str(listener_start_at, &removal_at);
            let guard_anchor = "            this.stock.observe";
            let guard_at = transformed
                .find(guard_anchor)
                .ok_or("AccountLeveler-listener probe removal anchor was missing")?;
            transformed.insert_str(
                guard_at,
                concat!(
                    "            if (Date.now() >= memabRemovalAt) {\n",
                    "                this.stopObserving?.();\n",
                    "                this.log(\"MEMAB_LISTENER_REMOVED\");\n",
                    "                return;\n",
                    "            }\n",
                ),
            );
        }
        Q4FrameCell::OneListener
        | Q4FrameCell::Pause
        | Q4FrameCell::Stop
        | Q4FrameCell::BusyFullBankSampling => {}
    }
    Ok(transformed)
}

const READY_SETTLE: Duration = Duration::from_secs(2);
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// Whole-panel frame timer installed only by a memory-profile panel build.
///
/// Buckets are millisecond ceilings from 0 through 249; bucket 250 includes
/// every slower frame. The cumulative histogram lets the receipt runner
/// difference exactly the observation window it selected. The timer also
/// feeds the startup timeline: the space *between* render callbacks (where an
/// OS unresponsive interval lives) and the first presented frame.
pub struct PanelFrameTimer {
    start: Instant,
    presented: Cell<bool>,
}

impl PanelFrameTimer {
    pub fn start() -> Self {
        let start = Instant::now();
        crate::memory_startup::render_started(start);
        Self {
            start,
            presented: Cell::new(false),
        }
    }

    /// The frame's swapchain image was just presented: call this right after
    /// `present()`, before readback mapping or other post-present work, so the
    /// first-presented milestone is not inflated by it. Frames that return
    /// early on a lost, outdated, timed-out or occluded surface never call
    /// this.
    pub fn presented(&self) {
        self.presented.set(true);
        crate::memory_startup::mark_startup(StartupMark::FirstFramePresented);
    }
}

impl Drop for PanelFrameTimer {
    fn drop(&mut self) {
        let end = Instant::now();
        let elapsed = end.saturating_duration_since(self.start);
        PANEL_CALLBACKS.record(elapsed, self.presented.get());
        let elapsed_ns = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        PANEL_FRAME_INTERVAL_MAX_NS.fetch_max(elapsed_ns, Relaxed);
        crate::memory_startup::render_ended(end);
    }
}

fn take_panel_frame_interval_max_ns() -> u64 {
    PANEL_FRAME_INTERVAL_MAX_NS.swap(0, Relaxed)
}

/// Installed only by benchmark-enabled frontends and `t44_draw_memory`; no logging or
/// allocation inside allocator callbacks. Requested Rust bytes exclude
/// V8 / native / GPU allocators.
pub struct CountingAllocator;

#[cfg(not(feature = "memory-profile-no-alloc"))]
pub type BenchmarkAllocator = CountingAllocator;
#[cfg(not(feature = "memory-profile-no-alloc"))]
pub const BENCHMARK_ALLOCATOR: BenchmarkAllocator = CountingAllocator;
#[cfg(feature = "memory-profile-no-alloc")]
pub type BenchmarkAllocator = System;
#[cfg(feature = "memory-profile-no-alloc")]
pub const BENCHMARK_ALLOCATOR: BenchmarkAllocator = System;

/// Process CPU time, distinct from overlapping per-thread wall durations.
/// Returns `(user_seconds, kernel/system_seconds)` when the OS sampler works.
fn process_cpu_seconds() -> Option<(f64, f64)> {
    crate::rss::process_cpu_user_kernel()
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = System.alloc(layout);
        if !p.is_null() {
            ALLOCS.fetch_add(1, Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Relaxed);
            LIVE_BYTES.fetch_add(layout.size() as u64, Relaxed);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = System.alloc_zeroed(layout);
        if !p.is_null() {
            ALLOCS.fetch_add(1, Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Relaxed);
            LIVE_BYTES.fetch_add(layout.size() as u64, Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        System.dealloc(p, layout);
        LIVE_BYTES.fetch_sub(layout.size() as u64, Relaxed);
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let new = System.realloc(p, layout, size);
        if !new.is_null() {
            ALLOCS.fetch_add(1, Relaxed);
            ALLOC_BYTES.fetch_add(size as u64, Relaxed);
            LIVE_BYTES.fetch_add(size as u64, Relaxed);
            LIVE_BYTES.fetch_sub(layout.size() as u64, Relaxed);
        }
        new
    }
}

/// Snapshot of the counting allocator atomics.
///
/// Meaningful only after a frontend installs [`CountingAllocator`] as the
/// global allocator. Until then, prefer JSON null over these zeros.
pub fn rust_allocator_counts() -> (u64, u64, u64) {
    (
        ALLOCS.load(Relaxed),
        ALLOC_BYTES.load(Relaxed),
        LIVE_BYTES.load(Relaxed),
    )
}

/// Process allocator attribution from the native allocator's own counters.
///
/// This is sampled only by memory-profile receipts, never by render callbacks.
/// Its domains overlap Rust `System` allocations and parts of V8; it is not
/// additive with RSS and does not cover direct VM, GPU, or driver allocations.
pub fn native_allocator_sample() -> Option<serde_json::Value> {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        glibc_native_allocator_sample()
    }
    #[cfg(target_os = "macos")]
    {
        macos_native_allocator_sample()
    }
    #[cfg(not(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos")))]
    {
        None
    }
}

#[cfg(any(test, all(target_os = "linux", target_env = "gnu")))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct GlibcAllocatorStats {
    arena_count: u64,
    arena_in_use_bytes: u64,
    arena_free_bytes: u64,
    fastbin_free_bytes: Option<u64>,
    arena_system_bytes: u64,
    arena_aspace_total_bytes: u64,
    arena_aspace_mprotect_bytes: u64,
    mmap_bytes: u64,
    mmap_regions: u64,
}

#[cfg(any(test, all(target_os = "linux", target_env = "gnu")))]
const GLIBC_ALLOCATOR_SOURCE: &str = "glibc malloc_info(3)";

#[cfg(any(test, all(target_os = "linux", target_env = "gnu")))]
const GLIBC_ALLOCATOR_COVERAGE: &str = "All glibc arenas plus direct glibc mmap allocations. Arena in-use is system-current minus the reported free totals (rest and fast, when present) and can include thread-cache-held chunks and allocator bookkeeping; it is not application-requested live bytes. Rust System and some V8 allocations overlap. Direct VM mappings outside glibc malloc and GPU/driver allocations are excluded. Do not add these values to RSS or other allocator counters.";

#[cfg(any(test, all(target_os = "linux", target_env = "gnu")))]
impl GlibcAllocatorStats {
    fn to_json(self) -> serde_json::Value {
        serde_json::json!({
            "source": GLIBC_ALLOCATOR_SOURCE,
            "coverage": GLIBC_ALLOCATOR_COVERAGE,
            "glibc_arena_count": self.arena_count,
            "glibc_arena_in_use_bytes": self.arena_in_use_bytes,
            "glibc_arena_free_bytes": self.arena_free_bytes,
            "glibc_fastbin_free_bytes": self.fastbin_free_bytes,
            "glibc_arena_system_bytes": self.arena_system_bytes,
            "glibc_arena_aspace_total_bytes": self.arena_aspace_total_bytes,
            "glibc_arena_aspace_mprotect_bytes": self.arena_aspace_mprotect_bytes,
            "glibc_mmap_bytes": self.mmap_bytes,
            "glibc_mmap_regions": self.mmap_regions,
        })
    }
}

#[cfg(any(test, all(target_os = "linux", target_env = "gnu")))]
#[derive(Default)]
struct GlibcHeapFields {
    fast: bool,
    rest: bool,
    system_current: bool,
    aspace_total: bool,
    aspace_mprotect: bool,
}

#[cfg(any(test, all(target_os = "linux", target_env = "gnu")))]
impl GlibcHeapFields {
    fn complete(&self) -> bool {
        self.rest && self.system_current && self.aspace_total && self.aspace_mprotect
    }
}

#[cfg(any(test, all(target_os = "linux", target_env = "gnu")))]
fn xml_attribute<'a>(element: &'a str, name: &str) -> Option<&'a str> {
    for attribute in element.strip_prefix('<')?.split_ascii_whitespace().skip(1) {
        let attribute = attribute.trim_end_matches('>').trim_end_matches('/');
        let (key, value) = attribute.split_once('=')?;
        if key == name {
            return value.strip_prefix('"')?.strip_suffix('"');
        }
    }
    None
}

#[cfg(any(test, all(target_os = "linux", target_env = "gnu")))]
fn set_once(slot: &mut Option<u64>, value: u64) -> Option<()> {
    if slot.replace(value).is_some() {
        None
    } else {
        Some(())
    }
}

/// Parse the version-1 XML emitted by glibc `malloc_info`. Root totals cover
/// every emitted heap; accepting only complete, consistent summaries keeps a
/// changed/unsupported XML schema from becoming a plausible-looking zero.
/// Glibc without fastbins omits `fast` totals in every heap and at the root.
/// Reject mixed forms instead of treating a missing legacy total as zero.
#[cfg(any(test, all(target_os = "linux", target_env = "gnu")))]
fn parse_glibc_malloc_info(xml: &str) -> Option<GlibcAllocatorStats> {
    let mut root_started = false;
    let mut root_closed = false;
    let mut in_heap = false;
    let mut heap_fields = GlibcHeapFields::default();
    let mut arena_count = 0_u64;
    let mut fast_arena_count = 0_u64;
    let mut fast_free = None;
    let mut rest_free = None;
    let mut arena_system_bytes = None;
    let mut arena_aspace_total_bytes = None;
    let mut arena_aspace_mprotect_bytes = None;
    let mut mmap_bytes = None;
    let mut mmap_regions = None;

    for raw_line in xml.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if !root_started {
            if !line.starts_with("<malloc ") || xml_attribute(line, "version") != Some("1") {
                return None;
            }
            root_started = true;
            continue;
        }
        if root_closed {
            return None;
        }
        if line == "</malloc>" {
            if in_heap {
                return None;
            }
            root_closed = true;
            continue;
        }
        if line.starts_with("<heap ") {
            if in_heap || xml_attribute(line, "nr")?.parse::<u64>().is_err() {
                return None;
            }
            in_heap = true;
            heap_fields = GlibcHeapFields::default();
            continue;
        }
        if line == "</heap>" {
            if !in_heap || !heap_fields.complete() {
                return None;
            }
            in_heap = false;
            arena_count = arena_count.checked_add(1)?;
            fast_arena_count = fast_arena_count.checked_add(u64::from(heap_fields.fast))?;
            continue;
        }

        if in_heap {
            if line.starts_with("<total ") {
                let kind = xml_attribute(line, "type")?;
                let _count = xml_attribute(line, "count")?.parse::<u64>().ok()?;
                let _size = xml_attribute(line, "size")?.parse::<u64>().ok()?;
                let seen = match kind {
                    "fast" => &mut heap_fields.fast,
                    "rest" => &mut heap_fields.rest,
                    _ => continue,
                };
                if std::mem::replace(seen, true) {
                    return None;
                }
            } else if line.starts_with("<system ") {
                if xml_attribute(line, "type")? == "current" {
                    let _size = xml_attribute(line, "size")?.parse::<u64>().ok()?;
                    if std::mem::replace(&mut heap_fields.system_current, true) {
                        return None;
                    }
                }
            } else if line.starts_with("<aspace ") {
                let kind = xml_attribute(line, "type")?;
                let _size = xml_attribute(line, "size")?.parse::<u64>().ok()?;
                let seen = match kind {
                    "total" => &mut heap_fields.aspace_total,
                    "mprotect" => &mut heap_fields.aspace_mprotect,
                    _ => continue,
                };
                if std::mem::replace(seen, true) {
                    return None;
                }
            }
            continue;
        }

        if line.starts_with("<total ") {
            let kind = xml_attribute(line, "type")?;
            let count = xml_attribute(line, "count")?.parse::<u64>().ok()?;
            let size = xml_attribute(line, "size")?.parse::<u64>().ok()?;
            match kind {
                "fast" => set_once(&mut fast_free, size)?,
                "rest" => set_once(&mut rest_free, size)?,
                "mmap" => {
                    set_once(&mut mmap_regions, count)?;
                    set_once(&mut mmap_bytes, size)?;
                }
                _ => return None,
            }
        } else if line.starts_with("<system ") {
            if xml_attribute(line, "type")? == "current" {
                let size = xml_attribute(line, "size")?.parse::<u64>().ok()?;
                set_once(&mut arena_system_bytes, size)?;
            }
        } else if line.starts_with("<aspace ") {
            let kind = xml_attribute(line, "type")?;
            let size = xml_attribute(line, "size")?.parse::<u64>().ok()?;
            match kind {
                "total" => set_once(&mut arena_aspace_total_bytes, size)?,
                "mprotect" => set_once(&mut arena_aspace_mprotect_bytes, size)?,
                "subheaps" => {}
                _ => return None,
            }
        }
    }

    if !root_started || !root_closed || in_heap || arena_count == 0 {
        return None;
    }
    let fastbin_free_bytes = match (fast_free, fast_arena_count) {
        (Some(free), count) if count == arena_count => Some(free),
        (None, 0) => None,
        _ => return None,
    };
    let rest_free = rest_free?;
    let arena_free_bytes = match fastbin_free_bytes {
        Some(free) => free.checked_add(rest_free)?,
        None => rest_free,
    };
    let arena_system_bytes = arena_system_bytes?;
    let arena_in_use_bytes = arena_system_bytes.checked_sub(arena_free_bytes)?;

    Some(GlibcAllocatorStats {
        arena_count,
        arena_in_use_bytes,
        arena_free_bytes,
        fastbin_free_bytes,
        arena_system_bytes,
        arena_aspace_total_bytes: arena_aspace_total_bytes?,
        arena_aspace_mprotect_bytes: arena_aspace_mprotect_bytes?,
        mmap_bytes: mmap_bytes?,
        mmap_regions: mmap_regions?,
    })
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn glibc_native_allocator_sample() -> Option<serde_json::Value> {
    // malloc_info is available since glibc 2.10; the project's Linux release
    // runtime floor is glibc 2.39. Unlike mallinfo2, it reports every arena.
    let mut buffer = std::ptr::null_mut();
    let mut length = 0;
    // SAFETY: open_memstream initializes the output pointer/length and returns
    // an owned FILE stream whose buffer is finalized by fclose.
    let stream = unsafe { libc::open_memstream(&mut buffer, &mut length) };
    if stream.is_null() {
        return None;
    }
    // SAFETY: stream is an open writable stream owned by this function.
    let info_result = unsafe { libc::malloc_info(0, stream) };
    // SAFETY: closes the stream returned above and finalizes its buffer.
    let close_result = unsafe { libc::fclose(stream) };
    if info_result != 0 || close_result != 0 || buffer.is_null() || length > isize::MAX as usize {
        if !buffer.is_null() {
            // SAFETY: open_memstream returned this buffer for libc to free.
            unsafe { libc::free(buffer.cast()) };
        }
        return None;
    }
    // SAFETY: fclose finalized a readable buffer of `length` bytes.
    let xml = unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), length) };
    let parsed = std::str::from_utf8(xml)
        .ok()
        .and_then(parse_glibc_malloc_info)
        .map(GlibcAllocatorStats::to_json);
    // SAFETY: open_memstream allocated the returned buffer with libc malloc.
    unsafe { libc::free(buffer.cast()) };
    parsed
}

#[cfg(any(test, target_os = "macos"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MacosAllocatorStats {
    in_use_bytes: u64,
    allocated_bytes: u64,
}

#[cfg(any(test, target_os = "macos"))]
const MACOS_ALLOCATOR_SOURCE: &str = "macOS malloc_zone_statistics";

#[cfg(any(test, target_os = "macos"))]
const MACOS_ALLOCATOR_COVERAGE: &str = "malloc_zone_statistics with a null zone reports all registered malloc zones. Rust System and some V8 allocations can overlap. Allocations outside malloc zones, including direct VM and GPU/driver allocations, are excluded. Do not add these values to RSS or other allocator counters.";

#[cfg(any(test, target_os = "macos"))]
impl MacosAllocatorStats {
    fn to_json(self) -> serde_json::Value {
        serde_json::json!({
            "source": MACOS_ALLOCATOR_SOURCE,
            "coverage": MACOS_ALLOCATOR_COVERAGE,
            "malloc_zone_in_use_bytes": self.in_use_bytes,
            "malloc_zone_allocated_bytes": self.allocated_bytes,
        })
    }
}

#[cfg(target_os = "macos")]
fn macos_native_allocator_sample() -> Option<serde_json::Value> {
    // SAFETY: `malloc_statistics_t` is a plain C output struct, and zeroing it
    // initializes every field before the system function writes its values.
    let mut stats: libc::malloc_statistics_t = unsafe { std::mem::zeroed() };
    // SAFETY: a null zone requests the supported aggregate across all registered
    // malloc zones, and `stats` is a valid writable output structure.
    unsafe { libc::malloc_zone_statistics(std::ptr::null_mut(), &mut stats) };
    Some(
        MacosAllocatorStats {
            in_use_bytes: stats.size_in_use as u64,
            allocated_bytes: stats.size_allocated as u64,
        }
        .to_json(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Workload {
    Idle,
    SeededIdle,
    Active,
    Lifecycle,
}

impl Workload {
    pub fn as_str(self) -> &'static str {
        match self {
            Workload::Idle => "idle",
            Workload::SeededIdle => "seeded-idle",
            Workload::Active => "active",
            Workload::Lifecycle => "lifecycle",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub n: usize,
    pub workload: Workload,
    pub warmup: Duration,
    pub observe: Duration,
    pub teardown: Duration,
}

impl Config {
    /// Parse opt-in env. `Ok(None)` when `BOT_MEMORY_N` is unset (normal play).
    pub fn from_env() -> Result<Option<Self>, String> {
        let Ok(n) = std::env::var("BOT_MEMORY_N") else {
            return Ok(None);
        };
        // The Luau release lane pilots the smallest Gatherer fleet, two bots.
        let luau_pilot = n == "2"
            && std::env::var("BOT_MEMORY_SCENARIO")
                .is_ok_and(|scenario| LuauGathererArm::parse(&scenario).is_some());
        let n = if luau_pilot { 2 } else { parse_n(&n)? };
        let workload = match std::env::var("BOT_MEMORY_WORKLOAD").as_deref() {
            Err(_) | Ok("idle") => Workload::Idle,
            Ok("seeded-idle") => Workload::SeededIdle,
            Ok("active") => Workload::Active,
            Ok("lifecycle") => Workload::Lifecycle,
            _ => {
                return Err(
                    "BOT_MEMORY_WORKLOAD must be idle, seeded-idle, active, or lifecycle".into(),
                )
            }
        };
        let duration = |key: &str, default: u64| -> Result<Duration, String> {
            let secs = match std::env::var(key) {
                Ok(s) => s.parse::<u64>().map_err(|_| format!("invalid {key}"))?,
                Err(_) => default,
            };
            if secs == 0 {
                return Err(format!("{key} must be positive"));
            }
            Ok(Duration::from_secs(secs))
        };
        Ok(Some(Self {
            n,
            workload,
            warmup: duration("BOT_MEMORY_WARMUP_S", 120)?,
            observe: duration("BOT_MEMORY_OBSERVE_S", 600)?,
            teardown: duration("BOT_MEMORY_TEARDOWN_S", 60)?,
        }))
    }
}

pub fn parse_n(n: &str) -> Result<usize, String> {
    match n {
        "1" => Ok(1),
        "10" => Ok(10),
        "11" => Ok(11),
        "12" => Ok(12),
        "13" => Ok(13),
        "14" => Ok(14),
        "15" => Ok(15),
        "16" => Ok(16),
        "32" => Ok(32),
        "50" => Ok(50),
        "128" => Ok(128),
        _ => Err("BOT_MEMORY_N must be 1, 10 through 16, 32, 50, or 128".into()),
    }
}

fn parse_raster_plan(value: &str, n: usize) -> Result<Vec<vault::RasterMode>, String> {
    let mut plan = Vec::with_capacity(n);
    for entry in value.split(',') {
        if plan.len() == n {
            return Err(format!(
                "BOT_MEMORY_RASTER_PLAN must contain exactly {n} entries"
            ));
        }
        plan.push(match entry {
            "cpu" => vault::RasterMode::Cpu,
            "gpu" => vault::RasterMode::Gpu,
            _ => return Err("BOT_MEMORY_RASTER_PLAN entries must be cpu or gpu".into()),
        });
    }
    if plan.len() != n {
        return Err(format!(
            "BOT_MEMORY_RASTER_PLAN must contain exactly {n} entries"
        ));
    }
    Ok(plan)
}

/// Requested panel render cell. Logged as requested metadata, not observed GPU proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderPolicy {
    /// Default panel benchmark: members may draw; focus rotates every 30s.
    RotatingAll,
    /// Historical `BOT_MEMORY_SINGLE_RENDERER`: fixed focus 0, only selected draws.
    FixedOne,
    /// Explicit low-end: fixed focus 0 full-rate GPU; others simulation-only.
    FocusedOne,
    /// Explicit low-end: fixed focus 0 full-rate; others 1 fps skip-paint.
    FocusedPlusBackground,
    /// Existing panel `stress50`: one drawing head, 49 simulation-only slots.
    Stress50,
    /// Existing panel `stress50_full`: every wall member draws at full rate.
    Stress50Full,
}

impl RenderPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RotatingAll => "rotating-all",
            Self::FixedOne => "fixed-one",
            Self::FocusedOne => "focused-one",
            Self::FocusedPlusBackground => "focused-plus-background",
            Self::Stress50 => "stress50",
            Self::Stress50Full => "stress50-full",
        }
    }

    /// Fixed slot-zero focus for single-seat and background-renderer cells.
    pub fn pins_focus(self) -> bool {
        !matches!(self, Self::RotatingAll)
    }
}

/// Parse requested panel policy from env. Panel-only flags on TUI error before run.
pub fn parse_render_policy(frontend: &str) -> Result<RenderPolicy, String> {
    let single = std::env::var("BOT_MEMORY_SINGLE_RENDERER").as_deref() == Ok("1");
    let policy = std::env::var("BOT_MEMORY_RENDER_POLICY").ok();
    let policy = policy.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if frontend == "tui" && (single || policy.is_some()) {
        return Err(
            "BOT_MEMORY_SINGLE_RENDERER / BOT_MEMORY_RENDER_POLICY require panel frontend".into(),
        );
    }
    match (single, policy) {
        (false, None) => Ok(RenderPolicy::RotatingAll),
        (true, None) => Ok(RenderPolicy::FixedOne),
        (false, Some("fixed-one")) => Ok(RenderPolicy::FixedOne),
        (false, Some("focused-one")) => Ok(RenderPolicy::FocusedOne),
        (false, Some("focused-plus-background")) => Ok(RenderPolicy::FocusedPlusBackground),
        (false, Some("stress50")) => Ok(RenderPolicy::Stress50),
        (false, Some("stress50-full")) => Ok(RenderPolicy::Stress50Full),
        (false, Some("rotating-all")) => Ok(RenderPolicy::RotatingAll),
        (true, Some(_)) => Err(
            "BOT_MEMORY_SINGLE_RENDERER conflicts with BOT_MEMORY_RENDER_POLICY".into(),
        ),
        (false, Some(other)) => Err(format!(
            "BOT_MEMORY_RENDER_POLICY must be rotating-all, fixed-one, focused-one, focused-plus-background, stress50, or stress50-full; got {other}"
        )),
    }
}

/// One jsonl sample line. Metric fields are siblings — never summed.
///
/// Missing components are JSON `null` (not zero pretending to be a measurement).
#[derive(Clone, Debug)]
pub struct Sample {
    pub frontend: String,
    pub n: usize,
    pub workload: Workload,
    pub elapsed_s: f64,
    pub phase: String,
    pub ready: usize,
    pub active: usize,
    pub resident_bytes: Option<u64>,
    pub peak_resident_bytes: Option<u64>,
    pub rust_allocations: Option<u64>,
    pub rust_allocated_bytes: Option<u64>,
    pub rust_live_bytes: Option<u64>,
    pub snapshot_inflight_bytes: Option<u64>,
    pub snapshot_inflight_capacity: Option<u64>,
    pub v8_used_bytes: Option<u64>,
    pub v8_total_bytes: Option<u64>,
    pub gpu_tracked_bytes: Option<u64>,
    /// Native allocator counters; null when the platform has no supported sampler.
    pub native_allocator: Option<serde_json::Value>,
}

impl Sample {
    /// Serialize as a JSON object with sibling metric fields (null when missing).
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "frontend": self.frontend,
            "n": self.n,
            "workload": self.workload.as_str(),
            "elapsed_s": self.elapsed_s,
            "phase": self.phase,
            "ready": self.ready,
            "active": self.active,
            "resident_bytes": self.resident_bytes,
            "peak_resident_bytes": self.peak_resident_bytes,
            "rust_allocations": self.rust_allocations,
            "rust_allocated_bytes": self.rust_allocated_bytes,
            "rust_live_bytes": self.rust_live_bytes,
            "snapshot_inflight_bytes": self.snapshot_inflight_bytes,
            "snapshot_inflight_capacity": self.snapshot_inflight_capacity,
            "v8_used_bytes": self.v8_used_bytes,
            "v8_total_bytes": self.v8_total_bytes,
            "gpu_tracked_bytes": self.gpu_tracked_bytes,
            "native_allocator": self.native_allocator,
        })
    }
}

/// Live bench gate: `LIVE=1` and a Local launch profile.
pub fn require_live_benchmark(class: crate::ProfileClass) -> Result<(), String> {
    if std::env::var("LIVE").as_deref() != Ok("1") || class != crate::ProfileClass::Local {
        return Err("memory benchmark requires LIVE=1 and a local profile".into());
    }
    Ok(())
}

struct Seed {
    runner: scenario::ScenarioRunner,
    started: bool,
    /// Scenario step names in order, so a stuck slot's record names the step
    /// it never left (the runner reports only an index).
    step_names: Vec<&'static str>,
    /// The step the runner was last polled executing: a runner that fails
    /// reports only its message, so this keeps where it stopped.
    last_step: Option<usize>,
    /// This slot's place in a `duel_arena` fleet's shared pair gate.
    duel: Option<DuelSlot>,
}

#[derive(Clone)]
struct DuelSlot {
    gate: Arc<DuelPairGate>,
    slot: usize,
}

/// Per-slot benchmark seed runners installed by [`Run::prepare`] for
/// seeded-idle, active, and lifecycle runs. Unseeded idle leaves this empty.
static SEEDS: Mutex<Option<HashMap<String, Arc<Mutex<Seed>>>>> = Mutex::new(None);

/// The routine FLOOR cells use idle accounts or Thiever's initial food pack.
/// Other selectable scenarios retain their own proof, but do not claim a
/// comparable gameplay phase. Every qualification row states this limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PhaseRule {
    Idle,
    Thiever { initial_food: i32 },
    Ungated,
}

const LOBSTER_OBJ_ID: i32 = 379;

fn phase_food_item_id(rule: PhaseRule, scenario: Option<&str>) -> Option<i32> {
    match rule {
        PhaseRule::Thiever { .. } => Some(LOBSTER_OBJ_ID),
        PhaseRule::Ungated if scenario == Some("moss_giant_bank_start") => Some(LOBSTER_OBJ_ID),
        PhaseRule::Idle | PhaseRule::Ungated => None,
    }
}

impl PhaseRule {
    fn select(workload: Workload, scenario: Option<&str>, sustain: bool) -> Self {
        match (workload, scenario) {
            (Workload::Idle, _) => Self::Idle,
            (Workload::SeededIdle, _) => Self::Thiever { initial_food: 4 },
            (_, Some("thiever")) => Self::Thiever {
                initial_food: if sustain { 4 } else { 10 },
            },
            _ => Self::Ungated,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle-before-script",
            Self::Thiever { .. } => "thiever-initial-food-before-first-bank",
            Self::Ungated => "phase not gated",
        }
    }
}

/// One tick is one observed PLAYER_INFO, not one client frame or script poll.
/// Revision 289's normal engine tick is 600 ms. Round down so the configured
/// wall-clock warmup controls the window when bots meet the tick floor. A bot
/// that observes too few ticks still blocks the window.
/// Engine authority: engine/src/engine/World.ts, `tickRate` defaults to 600.
fn warmup_game_ticks(warmup: Duration) -> u64 {
    u64::try_from(warmup.as_nanos() / 600_000_000).unwrap_or(u64::MAX)
}

#[derive(Default)]
struct PhaseObservation {
    tick: Option<u64>,
    ready: bool,
    script_started: bool,
    inventory_component: Option<i32>,
    food: Option<i32>,
    bank_open: bool,
    tile: Option<(i32, i32, i32)>,
    warmup_start_tick: Option<u64>,
    /// Sticky: returning from the bank cannot restore an earlier phase.
    missed: Option<(&'static str, u64)>,
}

impl PhaseObservation {
    fn observe(
        &mut self,
        rule: PhaseRule,
        tick: u64,
        ready: bool,
        running: bool,
        food: Option<i32>,
        bank_open: bool,
    ) {
        self.tick = Some(tick);
        self.ready = ready;
        self.script_started |= running;
        self.food = food;
        self.bank_open = bank_open;
        if !ready || !(self.script_started || self.warmup_start_tick.is_some()) {
            return;
        }
        if rule == PhaseRule::Idle && self.script_started {
            self.missed
                .get_or_insert(("phase_missed:idle_script_started", tick));
        }
        if let PhaseRule::Thiever { initial_food } = rule {
            // The fixture supplies 4 (sustained) or 10 Lobsters. Banking at
            // 3 and restocking to 22 are configured in start_script. Refuse
            // even the first consumed food, before the bank trip can begin.
            let reason = if bank_open || food.is_some_and(|n| n <= 3 || n > initial_food) {
                Some("phase_missed:thiever_first_bank")
            } else if food.is_some_and(|n| n != initial_food) {
                Some("phase_missed:thiever_initial_food_changed")
            } else {
                None
            };
            if let Some(reason) = reason {
                self.missed.get_or_insert((reason, tick));
            }
        }
    }

    fn check(&self, rule: PhaseRule, name: &str, ticks: u64) -> Result<bool, String> {
        if let Some((reason, tick)) = self.missed {
            return Err(format!("{reason}:{name}:tick={tick}"));
        }
        if !self.ready {
            return Ok(false);
        }
        if let PhaseRule::Thiever { initial_food } = rule {
            if self.food != Some(initial_food) || self.bank_open {
                return Ok(false);
            }
        }
        Ok(self
            .tick
            .zip(self.warmup_start_tick)
            .is_some_and(|(now, start)| now.saturating_sub(start) >= ticks))
    }

    fn to_json(&self, rule: PhaseRule) -> serde_json::Value {
        serde_json::json!({
            "gated": rule != PhaseRule::Ungated,
            "rule": rule.name(),
            "phase": if self.missed.is_some() {
                "later-phase"
            } else if self.ready {
                rule.name()
            } else {
                "not-ready"
            },
            "observed_game_tick": self.tick,
            "warmup_start_game_tick": self.warmup_start_tick,
            "warmup_game_ticks": self.tick.zip(self.warmup_start_tick)
                .map(|(now, start)| now.saturating_sub(start)),
            "food": self.food,
            "bank_open": self.bank_open,
            "tile": self.tile,
            "first_phase_miss": self.missed.map(|(reason, tick)|
                serde_json::json!({"reason": reason, "game_tick": tick})),
        })
    }
}

struct GameplayPhases {
    rule: PhaseRule,
    food_item_id: Option<i32>,
    slots: HashMap<String, PhaseObservation>,
}

impl GameplayPhases {
    fn arm(&mut self) {
        for slot in self.slots.values_mut() {
            slot.warmup_start_tick = slot.tick;
        }
    }

    fn ready(&self, ticks: u64) -> Result<bool, String> {
        let mut ready = true;
        for (name, slot) in &self.slots {
            // Check every slot, even when an earlier slot is still warming.
            ready &= slot.check(self.rule, name, ticks)?;
        }
        Ok(ready)
    }

    fn record(&self, value: &mut serde_json::Value, ticks: u64) {
        value["gameplay_phase_rule"] = self.rule.name().into();
        value["phase_gated"] = (self.rule != PhaseRule::Ungated).into();
        value["required_warmup_game_ticks"] = ticks.into();
        if let Some(slots) = value["slots"].as_array_mut() {
            for slot in slots {
                if let Some(observation) =
                    slot["name"].as_str().and_then(|name| self.slots.get(name))
                {
                    slot["gameplay_phase"] = observation.to_json(self.rule);
                }
            }
        }
    }
}

static GAMEPLAY_PHASES: Mutex<Option<Arc<Mutex<GameplayPhases>>>> = Mutex::new(None);

fn observe_gameplay_phase(c: &client::client::Client, name: &str, running: bool) {
    let phases = GAMEPLAY_PHASES.lock().unwrap().clone();
    let Some(phases) = phases else { return };
    let mut phases = phases.lock().unwrap();
    let rule = phases.rule;
    let food_item_id = phases.food_item_id;
    let Some(slot) = phases.slots.get_mut(name) else {
        return;
    };
    let ready = c.ingame && c.scene_state == 2;
    let food = if ready {
        food_item_id.and_then(|food_item_id| {
            // Resolve once, then borrow the posted inventory. Do not allocate a
            // second GameSnapshot (or materialize script JSON) on each frame.
            let component = slot.inventory_component.or_else(|| {
                let id = api::snapshot::tab_inv_component(c, 3)?;
                slot.inventory_component = Some(id);
                Some(id)
            });
            component.and_then(|id| {
                let inv = c.if_(id as usize)?;
                let ids = inv.link_obj_type.as_ref()?;
                let counts = inv.link_obj_number.as_ref()?;
                (ids.len() == counts.len()).then(|| {
                    ids.iter()
                        .zip(counts)
                        .filter(|(id, _)| **id == food_item_id + 1)
                        .map(|(_, count)| *count)
                        .sum()
                })
            })
        })
    } else {
        None
    };
    // r289 content/pack/obj.pack:380: Lobster id 379 (stored as id + 1).
    // content/pack/interface.pack:5293: bank_main root 5292.
    slot.tile = duel_scene_tile(c);
    slot.observe(
        rule,
        c.gens.player_info,
        ready,
        running,
        food,
        c.main_modal_id == 5292,
    );
}

/// Called from the existing frontend slot observe hook. Drives the selected
/// benchmark's seed/proof; unseeded idle installs no seeds.
pub(crate) fn client_frame(
    c: &mut client::client::Client,
    name: &str,
    hold: bool,
    run_state: Option<script::RunState>,
) {
    mark_startup(StartupMark::FirstClientFrame);
    observe_frame_bank(c, name);
    crate::memory_diagnostics::gatherer_frame(c, name, run_state);
    crate::memory_diagnostics::frame(c, name, hold);
    observe_gameplay_phase(c, name, run_state == Some(script::RunState::Running));
    let seed = {
        let seeds = SEEDS.lock().unwrap();
        seeds.as_ref().and_then(|m| m.get(name).cloned())
    };
    let Some(seed) = seed else {
        return;
    };
    let mut seed = seed.lock().unwrap();
    if seed.runner.on_start_script() {
        crate::memory_diagnostics::gatherer_anchor(name, c);
    }
    seed_frame(&mut seed, c, hold);
}

/// One client frame of a slot's seed. A duel slot reports its tile to the
/// pair gate first, on every in-scene frame, including frames on which the
/// runner's scene-settle gate or a pending Start sends nothing.
fn seed_frame(seed: &mut Seed, c: &mut client::client::Client, hold: bool) {
    if let Some(duel) = &seed.duel {
        if let Some(tile) = duel_scene_tile(c) {
            duel.gate.observe(duel.slot, tile);
        }
    }
    if seed.runner.on_start_script() && !seed.started {
        return;
    }
    seed.runner.tick_with_hold(c, hold);
}

/// The local player's world tile, only while the scene is built (`scene_state
/// == 2`), the same base + route head a snapshot reports.
fn duel_scene_tile(c: &client::client::Client) -> Option<(i32, i32, i32)> {
    if !c.ingame || c.scene_state != 2 {
        return None;
    }
    c.local_player.as_ref().map(|lp| {
        (
            c.map_build_base_x + lp.route_x[0],
            c.map_build_base_z + lp.route_z[0],
            c.minusedlevel,
        )
    })
}

/// The installed duel fleet's zone-clearance record, for qualification rows.
fn duel_gate_summary() -> Option<serde_json::Value> {
    let seeds = SEEDS.lock().unwrap();
    let seed = seeds.as_ref()?.values().next()?;
    let duel = seed.lock().unwrap().duel.clone()?;
    Some(duel.gate.summary())
}

/// The same sustained Thiever setup, ending before any script is loaded.
/// Keep the original idle workload available as the unseeded login control.
fn seeded_idle_scenario() -> scenario::Scenario {
    let mut scenario = scenario::thiever_sustained_scenario();
    let start = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, scenario::StepKind::StartScript))
        .expect("Thiever StartScript");
    let arrival = scenario
        .steps
        .iter()
        .find(|step| step.name == "seed stats, food, and tele to the guard stand")
        .expect("Thiever seed")
        .wait
        .arm;
    scenario.steps.truncate(start);
    scenario.proof = arrival;
    scenario.settings.start_script = None;
    scenario.settings.terminal_shot = None;
    scenario
}

/// Preserve every scenario predicate while allowing a fleet to share the
/// local engine's actors and script work. Scenario budgets count dirty
/// snapshots, not wall time; the ordinary single-bot budgets are too short
/// when many benchmark slots contend for the same combat area.
fn widen_fleet_post_start_waits(scenario: &mut scenario::Scenario, n: usize) {
    if n <= 1 {
        return;
    }
    let minimum = (n as u32).saturating_mul(20).clamp(300, 1_800);
    let Some(start) = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, scenario::StepKind::StartScript))
    else {
        return;
    };
    for step in &mut scenario.steps[start + 1..] {
        step.wait.budget_ticks = step.wait.budget_ticks.max(minimum);
    }
}
/// Shared single-combat actors cannot award XP to every fleet member: the
/// frozen card counts another player's target disappearing as a kill. Keep the
/// ordinary N=1 XP proof, but require a fail-closed local engagement for W2
/// fleets so denied contenders do not block an otherwise representative load.
fn qualify_contentious_moss_fleet(
    scenario: &mut scenario::Scenario,
    n: usize,
) -> Result<(), String> {
    if n <= 1 || scenario.name != "moss_giant_bank_start" {
        return Ok(());
    }
    let start = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, scenario::StepKind::StartScript))
        .ok_or("moss fleet qualification is missing StartScript")?;
    let step = scenario.steps[start + 1..]
        .iter_mut()
        .find(|step| {
            step.name == "watch fresh Strength XP after the startup bank return"
                && step.wait.arm == scenario::Proof::FreshStatXpGain { id: 2, min: 1 }
        })
        .ok_or("moss fleet qualification is missing its post-return Strength XP watch")?;
    step.name = "watch the local player target a Moss giant after the startup bank return";
    step.wait.arm = scenario::Proof::LocalTargetingNpcName { name: "Moss giant" };
    Ok(())
}

const GATHERER_FLEET_BUDGET_TICKS: u32 = 300;

/// Replace the per-account XP gate only for the contested Draynor fleet. The
/// collector in `memory_diagnostics` supplies the stricter host oracle.
fn qualify_gatherer_fleet(scenario: &mut scenario::Scenario, n: usize) -> Result<(), String> {
    if n <= 1 || scenario.name != "gatherer" {
        return Ok(());
    }
    let step = scenario.steps.iter_mut().find(|step| {
        step.name == "watch the compiled Gatherer produce fresh Woodcutting XP"
            && step.wait.arm == scenario::Proof::FreshStatXpGain { id: 8, min: 1 }
    });
    let step = step.ok_or("Gatherer fleet qualification is missing its post-Start XP watch")?;
    let first_tick = Arc::new(Mutex::new(None));
    let ready_tick = Arc::clone(&first_tick);
    step.name = "watch Gatherer fleet safety and contention evidence";
    // The runner counts the step-transition tick against its 300-tick wait,
    // while this closure first sees the following snapshot. The collector
    // still requires its exact start+300 endpoint before qualification.
    step.kind = scenario::StepKind::Await {
        evidence: "gatherer_fleet_safety_and_contention",
        ready: Box::new(move |snapshot| {
            let tick = snapshot.tick();
            let mut first = ready_tick.lock().unwrap();
            let start = *first.get_or_insert(tick);
            tick >= start && tick - start >= GATHERER_FLEET_BUDGET_TICKS.saturating_sub(1)
        }),
        summary: None,
    };
    step.wait = scenario::Wait {
        arm: scenario::Proof::ScriptRunning,
        budget_ticks: GATHERER_FLEET_BUDGET_TICKS,
    };
    scenario.proof = scenario::Proof::ScriptRunning;
    Ok(())
}

/// Step budget for a fleet's completed-duel watch, admit wait, and park
/// Repeat. Staging admits one pair at a time, so the first pair's park-Repeat
/// waits until every later pair has fought and parked. A 3000-tick budget ended
/// that wait at ~21 min with 12 of 25 pairs parked; dirty snapshots run faster
/// than one per engine tick. The runner deadline is the real bound.
const DUEL_COMPLETED_DUEL_BUDGET_TICKS: u32 = 30_000;

/// Wall deadline for a serialized Duel Arena fleet. N=50 at ~90 s per staged
/// pair is longer than the ordinary 30-minute seed bound.
const DUEL_FLEET_DEADLINE: Duration = Duration::from_secs(3600);

/// Al Kharid bank: outside the frozen `DUEL_ZONE`, so an unstarted or
/// already-fought slot is not a `inDuelChallengeArea` candidate while another
/// pair Starts.
const DUEL_HOLD: WorldTile = WorldTile {
    x: 3269,
    z: 3167,
    level: 0,
};

/// Frozen `DUEL_CHALLENGE_ANCHOR` (3368, 3274): the lobby tile a pair Starts on.
const DUEL_LOBBY: WorldTile = WorldTile {
    x: 3368,
    z: 3274,
    level: 0,
};

/// Frozen `DuelArenaLogic.ts` `DUEL_ZONE` as `(min_x, max_x, min_z, max_z)`,
/// level 0: the arena and its challenge lobby.
const DUEL_ZONE: (i32, i32, i32, i32) = (3328, 3393, 3203, 3325);

/// Fewest steps from `(x, z)` onto any `DUEL_ZONE` tile (0 inside it). A step
/// moves at most one tile on each axis, so this is the Chebyshev distance.
/// Level is ignored: that only ever makes the fence stricter.
const fn duel_zone_steps(x: i32, z: i32) -> i32 {
    let dx = if x < DUEL_ZONE.0 {
        DUEL_ZONE.0 - x
    } else if x > DUEL_ZONE.1 {
        x - DUEL_ZONE.1
    } else {
        0
    };
    let dz = if z < DUEL_ZONE.2 {
        DUEL_ZONE.2 - z
    } else if z > DUEL_ZONE.3 {
        z - DUEL_ZONE.3
    } else {
        0
    };
    if dx > dz {
        dx
    } else {
        dz
    }
}

/// 59: the hold is this many steps from the nearest challenge-area tile.
const DUEL_HOLD_TO_ZONE_STEPS: i32 = duel_zone_steps(DUEL_HOLD.x, DUEL_HOLD.z);

/// The zone clearance: the fewest steps from `DUEL_ZONE` at which a waiting
/// or parked slot may be seen while the fence is up. The fence is up from a
/// slot's first hold until staging is over: the last pair has parked and
/// every slot has since reported a clear position (see [`DuelFence`]).
///
/// The frozen card walks a parked slot back toward the arena (`TravelToArena`).
/// The keep-parked Repeat re-teles it once it is 8 tiles from the hold, but
/// that send is unacknowledged and waits for the scenario's 2 s scene-settle
/// gate, so it cannot by itself keep an already-fought slot out of the lobby.
/// The fence does: [`DuelPairGate::observe`] runs on every in-scene client
/// frame of the slot (not settle-gated) and, under the admission lock,
/// records a named breach the first time a fenced slot is seen closer to the
/// zone than this. A breach refuses every further permit and fails the run.
///
/// Margin: a slot seen at the clearance is still 20 steps from the zone. A
/// running player takes at most two steps per 600 ms game tick, so it is at
/// least 10 game ticks (6 s) from being a `challengeTargets()` candidate —
/// against a slot frame that sees each `PLAYER_INFO` move and a benchmark poll
/// that fails the run on its next call. The fence bounds distance to the zone,
/// not to the hold: a slot that lands far away (live N=50 runs saw parked slots
/// land at the Lumbridge spawn, 106 steps out) is no candidate and is re-teled
/// by the Repeat. Nominal corrections leave room: the hold is 59 steps out and
/// the live N=50 correction excursion reached 22 tiles from the hold; the
/// qualification records carry the closest approach actually seen.
const DUEL_ZONE_CLEARANCE_STEPS: i32 = 20;

/// At least ten game ticks of running (two steps per tick) inside the fence.
const _: () = assert!(DUEL_ZONE_CLEARANCE_STEPS >= 2 * 10);
/// At least 30 steps of nominal correction excursion between hold and fence.
const _: () = assert!(DUEL_HOLD_TO_ZONE_STEPS - DUEL_ZONE_CLEARANCE_STEPS >= 30);

/// Why a duel fleet failed: the first fenced slot seen inside the zone
/// clearance, or a slot whose client thread stopped reporting while fenced.
#[derive(Clone, Debug, PartialEq, Eq)]
struct DuelFleetFailure {
    slot: usize,
    message: String,
}

/// Outcome of [`DuelPairGate::poll_start`] for a slot on its Start step.
#[derive(Clone, Debug, PartialEq, Eq)]
enum StartPermit {
    /// Start now: every slot outside this pair reported a clear position
    /// after this request, under the same lock.
    Granted,
    /// Not yet: a slot has not reported since the request, or an earlier
    /// request is ahead in the queue.
    Wait,
    /// Never: the fleet has failed.
    Refused(DuelFleetFailure),
}

/// The zone-clearance fence's lifecycle. It never lapses while a Start or a
/// challenge under exclusion can still happen: it comes down only after the
/// last pair has parked back at the hold and every slot has reported a clear
/// position since. A slot that entered the zone earlier is still there on
/// that report (only its own thread's keep-at-hold tele moves it out, and
/// that thread reports the in-zone tile first on the same frame), so a late
/// reporter breaches instead of being released.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DuelFence {
    Up,
    /// The last pair parked at this epoch.
    Lowering {
        since: u64,
    },
    /// Staging is over; parked slots are released to the lobby.
    Down,
}

/// One slot's standing with the admission owner.
#[derive(Default)]
struct DuelSlotState {
    holding: bool,
    parked: bool,
    /// Latest in-scene position report: `(epoch, steps to DUEL_ZONE)`.
    report: Option<(u64, i32)>,
}

/// One queued Start request: the slot and the epoch it was made at.
struct DuelStartRequest {
    slot: usize,
    epoch: u64,
}

/// Everything [`DuelPairGate`] decides on, behind its one lock. `epoch` is
/// the lock-order clock: every position report and every Start request takes
/// the next value, so "reported after the request" is a comparison of two
/// epochs taken under the same lock.
struct DuelAdmission {
    epoch: u64,
    slots: Vec<DuelSlotState>,
    admitted_pair: usize,
    /// Start requests in arrival order (owner token = slot); only the head
    /// may be granted.
    starts: VecDeque<DuelStartRequest>,
    fence: DuelFence,
    failure: Option<DuelFleetFailure>,
    granted: usize,
    /// Fewest zone steps at which a fenced slot was seen.
    closest_fenced_zone_steps: Option<i32>,
    /// Largest hold distance at which a fenced slot was seen.
    farthest_fenced_hold_distance: i32,
}

impl DuelAdmission {
    fn next_epoch(&mut self) -> u64 {
        self.epoch += 1;
        self.epoch
    }

    fn all_holding(&self) -> bool {
        self.slots.iter().all(|slot| slot.holding)
    }

    /// A slot must stay outside the zone clearance once it has reached the
    /// hold, unless it is the admitted pair on its way to or from its duel,
    /// until the fence is down. A parked member of the admitted pair is
    /// fenced too, and so is every slot once the last pair has parked.
    fn fenced(&self, slot: usize) -> bool {
        let state = &self.slots[slot];
        state.holding
            && self.fence != DuelFence::Down
            && (slot / 2 != self.admitted_pair || state.parked)
    }

    /// `slot`'s latest report is clear of the zone and newer than `epoch`.
    fn clear_since(&self, slot: usize, epoch: u64) -> bool {
        self.slots[slot]
            .report
            .is_some_and(|(at, steps)| at > epoch && steps >= DUEL_ZONE_CLEARANCE_STEPS)
    }

    /// Record the fleet's first failure; later ones keep the first.
    fn fail(&mut self, slot: usize, message: String) -> DuelFleetFailure {
        self.failure
            .get_or_insert(DuelFleetFailure { slot, message })
            .clone()
    }

    fn lower_once_reported(&mut self) {
        if let DuelFence::Lowering { since } = self.fence {
            if self.failure.is_none()
                && (0..self.slots.len()).all(|slot| self.clear_since(slot, since))
            {
                self.fence = DuelFence::Down;
            }
        }
    }

    /// Slots outside the head request's pair that have not reported clear
    /// since it was made. For the summary record only; the grant uses
    /// [`Self::has_unreported`], which allocates nothing under the lock.
    fn unreported_for(&self, request: &DuelStartRequest) -> Vec<usize> {
        (0..self.slots.len())
            .filter(|&other| self.unreported(other, request))
            .collect()
    }

    fn has_unreported(&self, request: &DuelStartRequest) -> bool {
        (0..self.slots.len()).any(|other| self.unreported(other, request))
    }

    fn unreported(&self, other: usize, request: &DuelStartRequest) -> bool {
        other / 2 != request.slot / 2 && !self.clear_since(other, request.epoch)
    }
}

/// Shared pair-admission owner for one duel fleet, the login FIFO's shape
/// (one mutex, owner tokens, a FIFO of requests, a grant, a retirement guard)
/// applied to Starts. Mint order is pairing: slots `(2i, 2i+1)` are pair `i`.
/// The frozen card challenges every named, out-of-combat player in the lobby
/// (`DuelArena.ts` `challengeTargets` / `sortChallengeTargets` / 1.5 s
/// `CHALLENGE_RESULT_WAIT_MS`); starting every slot at once is an all-to-all
/// race that can drop `opponent` to null inside a fight pen.
///
/// The owner keeps each Start's only free lobby candidate the partner. Every
/// slot thread's position report ([`Self::observe`]), every admission and
/// Start decision ([`Self::admitted`], [`Self::poll_start`]), every breach
/// and every fence transition happen under the one lock, so no decision reads
/// a half-updated fleet. A pair is admitted to leave the hold only after both
/// members of the previous pair have parked back at it (so a completed-duel
/// lobby snapshot cannot overlap a starting pair, including on the frame
/// `ScenarioRunner` only `advance_step()`s and the parking send has not yet
/// run). `Run::poll` Starts a slot only on a granted permit, and the grant
/// needs every slot outside the pair to have reported a clear position with
/// an epoch newer than the request: a latest reading from before the request
/// (a stalled or delayed slot thread) cannot admit it. A fenced slot seen
/// inside the clearance is a breach; after it no permit is granted and the
/// run fails with the breach.
///
/// Residual: a grant proves every other slot was clear at a moment after the
/// request, not at the instant the started card evaluates
/// `challengeTargets()`. A slot that walks in needs 10 game ticks from its
/// last clear report and is reported on the way. A fought slot moved
/// straight into `DUEL_ZONE` after a grant and before its next report would
/// be a candidate first and a breach (the run fails) second. The fixture has
/// no such mover: its corrective teles target the hold, observed respawns
/// land 106+ steps out, and the card walks at least 10 ticks through the
/// fence.
struct DuelPairGate {
    n: usize,
    state: parking_lot::Mutex<DuelAdmission>,
}

impl DuelPairGate {
    fn new(n: usize) -> Arc<Self> {
        Arc::new(Self {
            n,
            state: parking_lot::Mutex::new(DuelAdmission {
                epoch: 0,
                slots: (0..n).map(|_| DuelSlotState::default()).collect(),
                admitted_pair: 0,
                starts: VecDeque::new(),
                fence: DuelFence::Up,
                failure: None,
                granted: 0,
                closest_fenced_zone_steps: None,
                farthest_fenced_hold_distance: 0,
            }),
        })
    }

    fn mark_holding(&self, slot: usize) {
        self.state.lock().slots[slot].holding = true;
    }

    /// `slot`'s pair may leave the hold for the lobby: every slot has reached
    /// the hold, the pair is admitted, staging is not over, and the fleet has
    /// not failed. Its Start still needs a permit from [`Self::poll_start`].
    fn admitted(&self, slot: usize) -> bool {
        let state = self.state.lock();
        state.failure.is_none()
            && state.fence == DuelFence::Up
            && state.admitted_pair == slot / 2
            && state.all_holding()
    }

    /// Enter `slot`'s Start request once (its epoch is taken now) and grant
    /// it when it is the queue head and every slot outside its pair has
    /// reported clear of the zone since.
    fn poll_start(&self, slot: usize) -> StartPermit {
        let mut state = self.state.lock();
        if let Some(failure) = &state.failure {
            return StartPermit::Refused(failure.clone());
        }
        let pair = slot / 2;
        if state.fence != DuelFence::Up || state.admitted_pair != pair || !state.all_holding() {
            let message = format!(
                "duel fleet: refusing to Start slot {slot}: its pair {pair} is not the admitted \
                 pair (admitted pair {}, fence {:?}), so no further pair may Start",
                state.admitted_pair, state.fence
            );
            return StartPermit::Refused(state.fail(slot, message));
        }
        if !state.starts.iter().any(|request| request.slot == slot) {
            let epoch = state.next_epoch();
            state.starts.push_back(DuelStartRequest { slot, epoch });
        }
        let head = state.starts.front().expect("a request was just queued");
        if head.slot != slot || state.has_unreported(head) {
            return StartPermit::Wait;
        }
        state.starts.pop_front();
        state.granted += 1;
        StartPermit::Granted
    }

    /// `slot` is at the hold after its duel. Both members parked admits the
    /// next pair; the last pair parked starts lowering the fence.
    fn mark_parked(&self, slot: usize) {
        let mut state = self.state.lock();
        if std::mem::replace(&mut state.slots[slot].parked, true) {
            return;
        }
        let pair = slot / 2;
        if state.admitted_pair == pair
            && state.slots[2 * pair].parked
            && state.slots[2 * pair + 1].parked
        {
            state.admitted_pair += 1;
            if 2 * state.admitted_pair == self.n {
                let since = state.next_epoch();
                state.fence = DuelFence::Lowering { since };
            }
        }
    }

    /// Staging is over: parked slots may go to the lobby for observation.
    fn released(&self) -> bool {
        self.state.lock().fence == DuelFence::Down
    }

    /// One in-scene observation of `slot`'s own tile, from its own thread.
    fn observe(&self, slot: usize, (x, z, level): (i32, i32, i32)) {
        let mut state = self.state.lock();
        let epoch = state.next_epoch();
        let steps = duel_zone_steps(x, z);
        state.slots[slot].report = Some((epoch, steps));
        if state.fenced(slot) {
            state.closest_fenced_zone_steps = Some(
                state
                    .closest_fenced_zone_steps
                    .map_or(steps, |closest| closest.min(steps)),
            );
            let from_hold = (x - DUEL_HOLD.x).abs().max((z - DUEL_HOLD.z).abs());
            state.farthest_fenced_hold_distance =
                state.farthest_fenced_hold_distance.max(from_hold);
            if steps < DUEL_ZONE_CLEARANCE_STEPS {
                let stage = if 2 * state.admitted_pair < self.n {
                    format!("while pair {} was admitted", state.admitted_pair)
                } else {
                    "after the last pair parked, before the fence came down".to_string()
                };
                state.fail(
                    slot,
                    format!(
                        "duel fleet clearance breach: slot {slot} was seen at ({x}, {z}, level \
                         {level}), {steps} steps from the challenge area (clearance \
                         {DUEL_ZONE_CLEARANCE_STEPS}), {stage}; its keep-at-hold tele did not \
                         hold it, so no further pair may Start"
                    ),
                );
            }
        }
        state.lower_once_reported();
    }

    /// `slot`'s client thread has exited: it can no longer report, so while
    /// the fence is up the fleet fails instead of waiting on it.
    fn retire(&self, slot: usize) {
        let mut state = self.state.lock();
        state.starts.retain(|request| request.slot != slot);
        if state.fence != DuelFence::Down {
            state.fail(
                slot,
                format!(
                    "duel fleet: slot {slot}'s client thread exited while the zone-clearance \
                     fence was up, so its position can no longer be reported; no further pair \
                     may Start"
                ),
            );
        }
    }

    fn failure(&self) -> Option<DuelFleetFailure> {
        self.state.lock().failure.clone()
    }

    fn summary(&self) -> serde_json::Value {
        let state = self.state.lock();
        let pending_start = state.starts.front().map(|request| {
            serde_json::json!({
                "slot": request.slot,
                "awaiting_clear_reports_from": state.unreported_for(request),
            })
        });
        serde_json::json!({
            "zone_clearance_steps": DUEL_ZONE_CLEARANCE_STEPS,
            "hold_to_zone_steps": DUEL_HOLD_TO_ZONE_STEPS,
            "closest_fenced_zone_steps": state.closest_fenced_zone_steps,
            "farthest_fenced_hold_distance": state.farthest_fenced_hold_distance,
            "fence": match state.fence {
                DuelFence::Up => "up",
                DuelFence::Lowering { .. } => "lowering",
                DuelFence::Down => "down",
            },
            "start_permits_granted": state.granted,
            "pending_start": pending_start,
            "failure": state.failure.as_ref().map(|failure| failure.message.as_str()),
        })
    }
}

/// Slot-worker guard: every return and unwind of a slot's client thread
/// retires its place with the duel admission owner, so a slot that can no
/// longer report its position fails the fleet instead of stalling a permit.
pub(crate) struct DuelReportRetirement<'a> {
    pub(crate) name: &'a str,
}

impl Drop for DuelReportRetirement<'_> {
    fn drop(&mut self) {
        let seed = SEEDS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(|seeds| seeds.get(self.name).cloned());
        let Some(seed) = seed else {
            return;
        };
        let duel = seed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .duel
            .clone();
        if let Some(duel) = duel {
            duel.gate.retire(duel.slot);
        }
    }
}

fn duel_near(snap: &api::snapshot::GameSnapshot, dest: WorldTile, radius: i32) -> bool {
    snap.tile().is_some_and(|(x, z, level)| {
        level == dest.level && (x - dest.x).abs().max((z - dest.z).abs()) <= radius
    })
}

fn duel_tele_step(name: &'static str, dest: WorldTile, budget_ticks: u32) -> scenario::Step {
    scenario::Step {
        name,
        kind: scenario::StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, &tele_args(dest.level, dest.x, dest.z));
                true
            }),
        },
        wait: scenario::Wait {
            arm: scenario::Proof::ArrivedNear {
                x: dest.x,
                z: dest.z,
                level: dest.level,
                radius: 8,
            },
            budget_ticks,
        },
    }
}

/// The Duel Arena card duels other players, so a fleet of it pairs among
/// itself: `n` slots make `n / 2` fights, and an odd fleet would leave one
/// slot without an opponent to qualify against. Each slot must finish a duel
/// after Start, seen from its own snapshots as a fight-pen visit followed by a
/// return to the lobby. A duel changes only the two fighters, so unlike a
/// spawned target it leaves nothing in the world.
///
/// Staging (same path for every even N): hold every slot outside the lobby,
/// admit one mint-order pair at a time to the lobby, Start each member only on
/// a permit granted once every other slot has freshly reported clear of the
/// challenge area, park a finished pair at the hold (the completed-duel Await
/// advances without sending the parking tele on that tick), and admit the
/// next pair only once both members have arrived there. A Repeat then re-teles
/// a parked slot the card walks away; the gate's zone-clearance fence fails
/// the run if that correction does not hold it (see [`DuelPairGate`]).
fn qualify_duel_arena_fleet(
    scenario: &mut scenario::Scenario,
    n: usize,
    slot: usize,
    gate: Option<&Arc<DuelPairGate>>,
) -> Result<(), String> {
    if scenario.name != "duel_arena" {
        return Ok(());
    }
    if n < 2 || !n.is_multiple_of(2) {
        return Err(format!(
            "the duel_arena benchmark pairs its slots and needs an even fleet, got N={n}"
        ));
    }
    if slot >= n {
        return Err(format!(
            "duel fleet slot {slot} is outside the even fleet N={n}"
        ));
    }
    let Some(gate) = gate else {
        return Err("duel fleet staging needs a shared pair gate".into());
    };
    if gate.n != n {
        return Err(format!(
            "duel fleet gate N={} does not match fleet N={n}",
            gate.n
        ));
    }
    let start = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, scenario::StepKind::StartScript))
        .ok_or("duel fleet qualification is missing StartScript")?;

    let hold_gate = Arc::clone(gate);
    let park_gate = Arc::clone(gate);

    scenario.steps.insert(
        start,
        duel_tele_step(
            "hold this slot outside the challenge area until its pair is admitted",
            DUEL_HOLD,
            200,
        ),
    );
    scenario.steps.insert(
        start + 1,
        scenario::Step {
            name: "wait until this pair is admitted to the challenge area",
            kind: scenario::StepKind::Await {
                evidence: "duel_pair_admitted_to_empty_lobby",
                ready: Box::new(move |_| {
                    hold_gate.mark_holding(slot);
                    hold_gate.admitted(slot)
                }),
                summary: None,
            },
            wait: scenario::Wait {
                arm: scenario::Proof::Stat { id: 16, min: 0 },
                budget_ticks: DUEL_COMPLETED_DUEL_BUDGET_TICKS,
            },
        },
    );
    scenario.steps.insert(
        start + 2,
        duel_tele_step(
            "tele this pair into the challenge area for Start",
            DUEL_LOBBY,
            200,
        ),
    );
    let start = start + 3;
    debug_assert!(matches!(
        scenario.steps[start].kind,
        scenario::StepKind::StartScript
    ));
    scenario.steps.insert(
        start + 1,
        scenario::duel_arena_completed_duel_step(DUEL_COMPLETED_DUEL_BUDGET_TICKS),
    );
    // ArrivedNear lobby would hold on the completed-duel snapshot, so a
    // single Repeat cannot both leave the lobby and wait there for release.
    // Tele to the hold first (next pair still cannot enter), then Repeat to
    // re-tele the slot the frozen card walks away. The correction is not
    // acknowledged; the gate's zone-clearance fence is the guarantee.
    scenario.steps.insert(
        start + 2,
        duel_tele_step(
            "park this slot outside the challenge area after its duel",
            DUEL_HOLD,
            200,
        ),
    );
    scenario.steps.insert(
        start + 3,
        scenario::Step {
            name: "keep this slot out of the lobby until every pair has fought",
            kind: scenario::StepKind::Repeat {
                send: Box::new(move |c, snap| {
                    if park_gate.released() {
                        if !duel_near(snap, DUEL_LOBBY, 8) {
                            cheat(c, &tele_args(DUEL_LOBBY.level, DUEL_LOBBY.x, DUEL_LOBBY.z));
                        }
                    } else if duel_near(snap, DUEL_HOLD, 8) {
                        park_gate.mark_parked(slot);
                    } else {
                        cheat(c, &tele_args(DUEL_HOLD.level, DUEL_HOLD.x, DUEL_HOLD.z));
                    }
                    true
                }),
            },
            wait: scenario::Wait {
                arm: scenario::Proof::ArrivedNear {
                    x: DUEL_LOBBY.x,
                    z: DUEL_LOBBY.z,
                    level: DUEL_LOBBY.level,
                    radius: 8,
                },
                budget_ticks: DUEL_COMPLETED_DUEL_BUDGET_TICKS,
            },
        },
    );
    Ok(())
}

fn seed_runner(
    scenario: scenario::Scenario,
    name: &str,
    world: Option<Arc<nav_planner::world::NavWorld>>,
    map_members: bool,
) -> Seed {
    let step_names = scenario.steps.iter().map(|step| step.name).collect();
    let deadline = if scenario.name == "duel_arena" {
        DUEL_FLEET_DEADLINE
    } else {
        Duration::from_secs(1800)
    };
    let mut runner = scenario::ScenarioRunner::with_world(scenario, world);
    runner.set_map_members(map_members);
    runner.set_live_names(&[name.to_owned()]);
    runner.set_deadline(deadline);
    Seed {
        runner,
        started: false,
        step_names,
        last_step: None,
        duel: None,
    }
}

/// The Luau workload of the release memory A/B (ADR 0023 item 32, Promotion
/// Condition 2; slice L7). Both arms run the multi-bot Gatherer fleet of the
/// `gatherer` scenario: the same seeds, settings, proof and qualification.
/// Only the Start differs. The candidate starts each slot with a Luau script
/// that runs the same native Gatherer session through `api.gather.run` and
/// paints an overlay on each frame. The feature-off control starts the native
/// Gatherer card, so it makes no Luau VM. The difference is the cost of the
/// Luau surface for each bot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LuauGathererArm {
    Luau,
    FeatureOff,
}

impl LuauGathererArm {
    /// The scenario whose seeds and fleet both arms run.
    const BASE_SCENARIO: &'static str = "gatherer";

    fn parse(scenario: &str) -> Option<Self> {
        match scenario {
            "luau_gatherer" => Some(Self::Luau),
            "luau_gatherer_feature_off" => Some(Self::FeatureOff),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Luau => "luau_gatherer",
            Self::FeatureOff => "luau_gatherer_feature_off",
        }
    }

    /// Both arms need the fleet path, which starts the native card (or its
    /// Luau session) instead of a catalog card.
    fn check(self, workload: Workload, n: usize) -> Result<(), String> {
        if workload != Workload::Active || n < 2 {
            return Err(format!(
                "{} requires BOT_MEMORY_WORKLOAD=active and BOT_MEMORY_N >= 2",
                self.as_str()
            ));
        }
        if self == Self::Luau && !cfg!(feature = "luau") {
            return Err("luau_gatherer requires a build with the luau feature".into());
        }
        Ok(())
    }
}

#[cfg(feature = "luau")]
const LUAU_GATHERER_SOURCE: &str = include_str!("memory_luau_gatherer.luau");

struct ScriptCard {
    /// Native Gatherer does not need a foreign catalog card.
    catalog: Option<Arc<script_js::surface::JsStartCard>>,
    bag: Arc<script::native::SettingsBag>,
    loadouts: Arc<[api::loadout::Loadout]>,
}

fn scenario_loadouts(settings: &scenario::ScenarioSettings) -> Arc<[api::loadout::Loadout]> {
    settings
        .fixture_loadouts
        .unwrap_or(&[])
        .iter()
        .map(|row| {
            row.carry.iter().fold(
                api::loadout::Loadout::new(row.name),
                |loadout, &(item, qty)| loadout.with_carry(item, qty),
            )
        })
        .collect::<Vec<_>>()
        .into()
}

fn q4_accountleveler_probe_card(arm: Q4FrameArm, cell: Q4FrameCell) -> Result<ScriptCard, String> {
    let source = q4_accountleveler_probe_source(arm, cell)?;
    let (js, checked) =
        script_js::compile_origin(std::path::Path::new("Q4AccountlevelerProbe.ts"), &source)
            .map_err(|refusal| refusal.to_string())?;
    let bag = script::settings_store::merge_bag(&[], &serde_json::Map::new(), None);
    Ok(ScriptCard {
        catalog: Some(crate::script_runtime::js_start_card(
            "Q4 Accountleveler Probe",
            js,
            checked,
            Vec::new(),
        )),
        bag: Arc::new(bag),
        loadouts: Arc::from(Vec::<api::loadout::Loadout>::new()),
    })
}

/// Prepared memory-benchmark run shared by panel-play and tui-play.
pub struct Run {
    pub config: Config,
    pub names: Vec<String>,
    pub vault: PathBuf,
    pub pass: String,
    frontend: &'static str,
    started: Instant,
    all_ready_since: Option<Instant>,
    all_ingame: Option<Instant>,
    qualification_complete: Option<Instant>,
    observing: Option<Instant>,
    last_sample: Option<Instant>,
    lifecycle_cycle: u64,
    stopped: bool,
    teardown: Option<Instant>,
    card: Option<ScriptCard>,
    scenario_name: Option<String>,
    /// The arm of the Luau release workload; `scenario_name` is then its base.
    luau_arm: Option<LuauGathererArm>,
    q4_frame_arm: Option<Q4FrameArm>,
    q4_frame_cell: Option<Q4FrameCell>,
    q4_bank_rows: Option<usize>,
    q4_pause_started_at: Option<Instant>,
    q4_pause_request_at: Option<Instant>,
    q4_pause_resume_requested_at: Option<Instant>,
    q4_pause_counts: Option<HashMap<String, FrameDeliveryObservation>>,
    q4_resume_counts: Option<HashMap<String, FrameDeliveryObservation>>,
    q4_stop_counts: Option<HashMap<String, FrameDeliveryObservation>>,
    /// Set from the Stop request until every slot reports Idle.
    q4_stop_requested_at: Option<Instant>,
    q4_lifecycle_events: Vec<serde_json::Value>,
    output: BufWriter<std::fs::File>,
    diagnostics: bool,
    /// Historical `BOT_MEMORY_SINGLE_RENDERER=1` only (old metadata summaries).
    pub single_renderer: bool,
    /// Requested panel draw/focus cell; TUI leaves this at [`RenderPolicy::RotatingAll`].
    pub render_policy: RenderPolicy,
    /// Explicit measurement-only slot plans, fixed before any worker starts.
    raster_plan: Option<Vec<vault::RasterMode>>,
    diagnostic_output: Option<std::fs::File>,
    qualification_output: std::fs::File,
    /// Which slots have ever been ready; a fleet failure names the rest.
    ready_latch: crate::memory_slots::ReadyLatch,
    /// The profile's game-data trust decision, serialized once on first poll.
    game_data: Option<serde_json::Value>,
    #[cfg(feature = "memory-profile")]
    work_eat_threshold_capture: Option<serde_json::Value>,
    gameplay_phases: Arc<Mutex<GameplayPhases>>,
}

/// Where non-idle seed runners get their [`nav_planner::world::NavWorld`].
///
/// Frontends pass [`SeedNav::FromPlay`] with `Play::world()` so the pack is
/// decoded once. Unit tests without a Play use [`SeedNav::LoadDefault`].
#[derive(Clone)]
pub enum SeedNav {
    /// Decode the default pack once for this prepare (no Play yet).
    LoadDefault,
    /// Reuse the Play-owned world as-is — `None` preserves missing-pack
    /// behavior (no second decode attempt) — and the Play's item names, which
    /// every by-name inventory proof (`Proof::Item`, `ItemAtMost`) needs: a
    /// runner without them fails such a proof closed.
    FromPlay {
        world: Option<Arc<nav_planner::world::NavWorld>>,
        obj_names: Option<Arc<api::obj_names::ObjNames>>,
        map_members: bool,
    },
}

fn update_stable_all_ingame(
    all_ready_since: &mut Option<Instant>,
    all_ingame: &mut Option<Instant>,
    ready: usize,
    wanted: usize,
    now: Instant,
) {
    if ready == wanted {
        let since = *all_ready_since.get_or_insert(now);
        if all_ingame.is_none() && now.duration_since(since) >= READY_SETTLE {
            // Record when the stable interval began, not the end of the
            // settle hold.
            *all_ingame = Some(since);
        }
    } else {
        *all_ready_since = None;
    }
}

fn qualification_timestamp(workload: Workload, all_ingame: Instant, now: Instant) -> Instant {
    if workload == Workload::Idle {
        all_ingame
    } else {
        now
    }
}

impl Run {
    /// Mint ephemeral accounts, a throwaway vault, and an optional benchmark
    /// card, then install seed runners via [`SeedNav::LoadDefault`]. Prefer
    /// [`prepare_with_seed_nav`] from panel/TUI so seeds share `Play::world`.
    /// Idle modes need no card or RS2B0T. SeededIdle runs the Thiever setup
    /// only. Active catalog cards require RS2B0T; multi-bot Gatherer uses the
    /// embedded compiled card.
    pub fn prepare(config: Config, frontend: &'static str) -> Result<Self, String> {
        Self::prepare_with_seed_nav(config, frontend, SeedNav::LoadDefault)
    }

    /// Like [`prepare`], but seed runners take navigation from `seed_nav`
    /// instead of always decoding a second pack copy.
    pub fn prepare_with_seed_nav(
        config: Config,
        frontend: &'static str,
        seed_nav: SeedNav,
    ) -> Result<Self, String> {
        let run = Self::prepare_unseeded(config, frontend)?;
        run.bind_seed_nav(seed_nav)?;
        Ok(run)
    }

    /// Vault, names, card, and sample outputs — **no** seed runners yet.
    /// Frontends start `Play` next, then [`bind_seed_nav`] with
    /// [`SeedNav::FromPlay`](`play.world()`) before spawning slots.
    pub fn prepare_unseeded(config: Config, frontend: &'static str) -> Result<Self, String> {
        Self::prepare_unseeded_inner(config, frontend, None)
    }

    /// Prepare against the frontend's process-local state root and resolved
    /// server binding, so the opened benchmark vault joins these profile rows.
    pub fn prepare_unseeded_with_state(
        config: Config,
        frontend: &'static str,
        local_state: Arc<crate::local_state::LocalStateService>,
        server: &str,
    ) -> Result<Self, String> {
        Self::prepare_unseeded_inner(config, frontend, Some((local_state, server.to_string())))
    }

    fn prepare_unseeded_inner(
        config: Config,
        frontend: &'static str,
        state: Option<(Arc<crate::local_state::LocalStateService>, String)>,
    ) -> Result<Self, String> {
        // A frontend `main` marks the epoch first; this only guarantees the
        // epoch predates this run's own timer for any other caller.
        mark_process_start();
        clear_frame_delivery();
        // Fail closed on panel-only / conflicting flags before minting vaults.
        let render_policy = parse_render_policy(frontend)?;
        let raster_plan = match std::env::var("BOT_MEMORY_RASTER_PLAN") {
            Ok(value) => Some(parse_raster_plan(&value, config.n)?),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err("BOT_MEMORY_RASTER_PLAN must be valid UTF-8".into());
            }
        };
        let single_renderer = std::env::var("BOT_MEMORY_SINGLE_RENDERER").as_deref() == Ok("1");
        let sustain = std::env::var("BOT_MEMORY_SUSTAIN").as_deref() == Ok("1");
        let requested_scenario =
            std::env::var("BOT_MEMORY_SCENARIO").unwrap_or_else(|_| "thiever".to_string());
        let luau_arm = LuauGathererArm::parse(&requested_scenario);
        let requested_scenario = match luau_arm {
            Some(arm) => {
                arm.check(config.workload, config.n)?;
                LuauGathererArm::BASE_SCENARIO.to_string()
            }
            None => requested_scenario,
        };
        let q4_frame_arm = Q4FrameArm::from_env(&requested_scenario, config.workload)?;
        let q4_frame_cell = if let Some(arm) = q4_frame_arm {
            Some(Q4FrameCell::from_env(arm)?)
        } else if std::env::var_os("BOT_MEMORY_Q4_CELL").is_some() {
            return Err("BOT_MEMORY_Q4_CELL requires accountleveler_listener_probe".into());
        } else {
            None
        };
        if sustain
            && (!matches!(config.workload, Workload::Active | Workload::Lifecycle)
                || requested_scenario != "thiever")
        {
            return Err("BOT_MEMORY_SUSTAIN=1 requires the active thiever scenario".into());
        }
        if requested_scenario == "gatherer"
            && config.workload == Workload::Lifecycle
            && config.n != crate::memory_diagnostics::GATHERER_RESTART_MEASURED_N
        {
            return Err(format!(
                "restart_bound_unmeasured:n={}:measured_n={}",
                config.n,
                crate::memory_diagnostics::GATHERER_RESTART_MEASURED_N
            ));
        }
        client::profiling::enable();
        use vault::{Profile, ProfileSettings, VaultChange};

        let names = crate::mint_live_names(config.n);
        let diagnostics = std::env::var("BOT_MEMORY_DIAGNOSTICS").as_deref() == Ok("1");
        if diagnostics {
            crate::memory_diagnostics::enable(&names);
        }
        let pass = crate::live_vault_passphrase();
        let dir = std::env::temp_dir().join(format!("274bot-memory-{}", names[0]));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join("vault");
        let (local_state, server) = state.unwrap_or_else(|| {
            (
                crate::local_state::LocalStateService::open_process(
                    crate::local_state::StateRoot::new(dir.join("state")),
                ),
                "memory-profile".to_string(),
            )
        });
        let target = crate::profile_vault::VaultTarget::new(&server, &path)
            .map_err(|error| error.to_string())?;
        let vault = crate::profile_vault::create(&local_state, &target, &pass)
            .map_err(|error| error.to_string())?;
        let mut profile_store =
            crate::profile_vault::ProfileStore::joined(vault.store(), local_state);

        let mut changes = Vec::with_capacity(names.len());
        for (i, name) in names.iter().enumerate() {
            let mut settings = ProfileSettings {
                auto_login: true,
                ..ProfileSettings::default()
            };
            match render_policy {
                RenderPolicy::Stress50 => {
                    settings.lowmem = true;
                    settings.raster = if i == 0 {
                        vault::RasterMode::Gpu
                    } else {
                        vault::RasterMode::Off
                    };
                }
                RenderPolicy::Stress50Full => {
                    settings.lowmem = true;
                    settings.raster = vault::RasterMode::Gpu;
                }
                _ => {}
            }
            if let Some(plan) = &raster_plan {
                settings.raster = plan[i];
            }
            changes.push(VaultChange::Upsert(Profile {
                username: name.clone(),
                password: name.clone().into(),
                uid: 274_900_000 + i as i32,
                settings,
            }));
        }
        profile_store.commit(&changes)?;
        // Seeds install after Play exists (or via prepare's LoadDefault path).
        *SEEDS.lock().unwrap() = Some(HashMap::new());

        let scenario_name = if matches!(config.workload, Workload::Idle | Workload::SeededIdle) {
            None
        } else {
            Some(requested_scenario)
        };
        let card = if let Some(scenario_name) = scenario_name.as_deref() {
            if scenario_name == "accountleveler_listener_probe" {
                Some(q4_accountleveler_probe_card(
                    q4_frame_arm
                        .ok_or("accountleveler_listener_probe requires a Q4 listener arm")?,
                    q4_frame_cell.ok_or("accountleveler_listener_probe requires a Q4 cell")?,
                )?)
            } else {
                let benchmark = scenario::get(scenario_name)
                    .ok_or_else(|| format!("unknown BOT_MEMORY_SCENARIO {scenario_name}"))?;
                let card_name = benchmark.settings.start_script.ok_or_else(|| {
                    format!("BOT_MEMORY_SCENARIO {scenario_name} has no catalog script")
                })?;
                let inject =
                    scenario::settings_inject_map(benchmark.settings.script_settings_inject);
                if scenario_name == "gatherer" && config.n > 1 {
                    Some(ScriptCard {
                        catalog: None,
                        bag: Arc::new(script::settings_store::merge_bag(
                            (script::gatherer::CARD.schema)(),
                            &serde_json::Map::new(),
                            inject.as_ref(),
                        )),
                        loadouts: Arc::from(Vec::<api::loadout::Loadout>::new()),
                    })
                } else {
                    let root = script::rs2b0t_env()
                        .ok_or("RS2B0T is required for the active memory benchmark")?;
                    let local_state = crate::local_state::LocalStateService::open_process(
                        crate::local_state::StateRoot::new(dir.join("state")),
                    );
                    let mut library = script_js::JsLibrary::with_cache(
                        local_state.catalogue_references(),
                        dir.join("script-cache"),
                    );
                    library.register_rs2b0t(&root)?;
                    library.ensure_js(script::ScriptSource::Catalog, card_name)?;
                    let card = library
                        .get(script::ScriptSource::Catalog, card_name)
                        .cloned()
                        .ok_or_else(|| format!("missing catalog card {card_name}"))?;
                    let bag = script::settings_store::merge_bag(
                        &card.settings_schema,
                        &serde_json::Map::new(),
                        inject.as_ref(),
                    );
                    let siblings = script_js::resolve_sibling_modules(
                        &card.path,
                        &card.origin,
                        library.cache(),
                        script_js::CacheMeta {
                            kind: card.kind,
                            source: card.source,
                            shape: None,
                            api_family: Some(card.api_family().as_str().into()),
                        },
                    )?;
                    Some(ScriptCard {
                        catalog: Some(crate::script_runtime::js_start_card(
                            card.name.clone(),
                            card.js,
                            card.checked,
                            siblings,
                        )),
                        bag: Arc::new(bag),
                        loadouts: scenario_loadouts(&benchmark.settings),
                    })
                }
            }
        } else {
            None
        };

        let output_path = std::env::var_os("BOT_MEMORY_OUTPUT")
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.join("samples.jsonl"));
        let output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output_path)
            .map_err(|e| format!("{}: {e}", output_path.display()))?;
        // JSON's Display writes individual tokens. Coalesce those writes,
        // especially when the samples file lives on a VM's shared volume.
        let output = BufWriter::new(output);
        let qualification_output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output_path.with_extension("qualification.jsonl"))
            .map_err(|e| e.to_string())?;
        let diagnostic_output = if diagnostics {
            Some(
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(output_path.with_extension("diagnostics.jsonl"))
                    .map_err(|e| e.to_string())?,
            )
        } else {
            None
        };
        eprintln!(
            "memory benchmark {frontend}: {} slots {}; {}",
            config.n,
            config.workload.as_str(),
            output_path.display()
        );
        let ready_latch = crate::memory_slots::ReadyLatch::new(&names);
        let phase_rule = PhaseRule::select(config.workload, scenario_name.as_deref(), sustain);
        let gameplay_phases = Arc::new(Mutex::new(GameplayPhases {
            rule: phase_rule,
            food_item_id: phase_food_item_id(phase_rule, scenario_name.as_deref()),
            slots: names
                .iter()
                .map(|name| (name.clone(), PhaseObservation::default()))
                .collect(),
        }));
        *GAMEPLAY_PHASES.lock().unwrap() = Some(Arc::clone(&gameplay_phases));
        if q4_frame_arm.is_some() {
            configure_frame_delivery(&names);
        }
        Ok(Self {
            config,
            names,
            vault: path,
            pass,
            frontend,
            started: Instant::now(),
            all_ready_since: None,
            all_ingame: None,
            qualification_complete: None,
            observing: None,
            last_sample: None,
            lifecycle_cycle: 0,
            stopped: false,
            teardown: None,
            card,
            scenario_name,
            luau_arm,
            q4_frame_arm,
            q4_frame_cell,
            q4_bank_rows: None,
            q4_pause_started_at: None,
            q4_pause_request_at: None,
            q4_pause_resume_requested_at: None,
            q4_pause_counts: None,
            q4_resume_counts: None,
            q4_stop_counts: None,
            q4_stop_requested_at: None,
            q4_lifecycle_events: Vec::with_capacity(2),
            output,
            diagnostics,
            diagnostic_output,
            qualification_output,
            single_renderer,
            render_policy,
            raster_plan,
            ready_latch,
            game_data: None,
            #[cfg(feature = "memory-profile")]
            work_eat_threshold_capture: None,
            gameplay_phases,
        })
    }

    /// Install the selected scenario's seed runners for non-idle workloads.
    ///
    /// [`SeedNav::FromPlay`] clones the Play-owned Arc (or keeps `None` when
    /// the pack failed) — no second `load_pack`. [`SeedNav::LoadDefault`]
    /// decodes once for unit tests without a Play. Unseeded idle leaves an
    /// empty seed map. Call before spawning slots so `client_frame` sees them.
    pub fn bind_seed_nav(&self, seed_nav: SeedNav) -> Result<(), String> {
        if self.config.workload == Workload::Idle {
            *SEEDS.lock().unwrap() = Some(HashMap::new());
            return Ok(());
        }
        let (seed_world, obj_names, map_members) = match seed_nav {
            SeedNav::LoadDefault => (
                nav_planner::world::NavWorld::load_pack(&scenario::default_pack_path())
                    .ok()
                    .map(Arc::new),
                None,
                false,
            ),
            SeedNav::FromPlay {
                world,
                obj_names,
                map_members,
            } => (world, obj_names, map_members),
        };
        let mut seeds = HashMap::new();
        let duel_gate = (self.scenario_name.as_deref() == Some("duel_arena"))
            .then(|| DuelPairGate::new(self.config.n));
        let gatherer_fleet = self.config.n > 1 && self.scenario_name.as_deref() == Some("gatherer");
        crate::memory_diagnostics::clear_gatherer_fleet();
        if gatherer_fleet {
            crate::memory_diagnostics::configure_gatherer_fleet(
                &self.names,
                GATHERER_FLEET_BUDGET_TICKS,
                12,
                seed_world.clone(),
            );
        }
        for (slot, name) in self.names.iter().enumerate() {
            let mut scenario = if self.q4_frame_arm.is_some() {
                q4_accountleveler_probe_scenario()
            } else if self.config.workload == Workload::SeededIdle {
                seeded_idle_scenario()
            } else if self.scenario_name.as_deref() == Some("thiever")
                && std::env::var("BOT_MEMORY_SUSTAIN").as_deref() == Ok("1")
            {
                scenario::thiever_sustained_scenario()
            } else {
                let scenario_name = self
                    .scenario_name
                    .as_deref()
                    .ok_or("active benchmark is missing its scenario")?;
                scenario::get(scenario_name)
                    .ok_or_else(|| format!("missing benchmark scenario {scenario_name}"))?
            };
            widen_fleet_post_start_waits(&mut scenario, self.config.n);
            qualify_contentious_moss_fleet(&mut scenario, self.config.n)?;
            qualify_gatherer_fleet(&mut scenario, self.config.n)?;
            qualify_duel_arena_fleet(&mut scenario, self.config.n, slot, duel_gate.as_ref())?;
            scenario.settings.terminal_shot = None;
            let mut seed = seed_runner(scenario, name, seed_world.clone(), map_members);
            seed.duel = duel_gate.as_ref().map(|gate| DuelSlot {
                gate: Arc::clone(gate),
                slot,
            });
            if let Some(names) = &obj_names {
                seed.runner.set_obj_names(Arc::clone(names));
            }
            seeds.insert(name.clone(), Arc::new(Mutex::new(seed)));
        }
        *SEEDS.lock().unwrap() = Some(seeds);
        Ok(())
    }

    pub fn has_script_card(&self) -> bool {
        self.card.is_some()
    }

    fn is_gatherer_fleet(&self) -> bool {
        self.config.n > 1 && self.scenario_name.as_deref() == Some("gatherer")
    }

    /// `false` keeps the seed's Start pending while a settings copy owns admission.
    fn start_script(&self, play: &Play, name: &str) -> Result<bool, String> {
        let Some(card) = &self.card else {
            return Ok(true);
        };
        let ScriptCard {
            catalog,
            bag: card_bag,
            loadouts,
        } = card;
        let Some(card) = catalog else {
            // Avoid cloning the small settings bag while a settings copy
            // holds admission. The dispatcher rechecks the lock after this
            // hint, so a racing hold remains fail-closed.
            let start_hold = play
                .script_start_hold
                .lock()
                .map_err(|_| "script start hold unavailable".to_string())?;
            if start_hold.upgrade().is_some() {
                return Ok(false);
            }
            drop(start_hold);
            #[cfg(feature = "luau")]
            if self.luau_arm == Some(LuauGathererArm::Luau) {
                return match play.script_start_luau_typed(
                    name,
                    LUAU_GATHERER_SOURCE.to_owned(),
                    Some(card_bag.as_ref().clone()),
                ) {
                    Ok(()) => Ok(true),
                    Err(script::StartLoadError::Waiting(_)) => Ok(false),
                    Err(error) => Err(format!("luau_gatherer_start_failed:{name}:{error}")),
                };
            }
            return match play.script_start_typed(
                name,
                script::gatherer::CARD.id,
                card_bag.as_ref().clone(),
            ) {
                Ok(()) => Ok(true),
                Err(script::StartLoadError::Waiting(_)) => Ok(false),
                Err(error) => Err(format!("gatherer_native_start_failed:{name}:{error}")),
            };
        };
        // This fixture-owned loadout path starts the slot directly. Take the
        // same hold lock as dispatch_start and retain it through the slot call,
        // so publishing a copy cannot race admission.
        let start_hold = play
            .script_start_hold
            .lock()
            .map_err(|_| "script start hold unavailable".to_string())?;
        if start_hold.upgrade().is_some() {
            return Ok(false);
        }
        if self.scenario_name.as_deref() == Some("thiever")
            && std::env::var("BOT_MEMORY_SUSTAIN").as_deref() == Ok("1")
        {
            let mut bag = card_bag.as_ref().clone();
            bag.insert("banking".into(), serde_json::json!("Auto"));
            bag.insert("loadout".into(), serde_json::json!("Memory food"));
            bag.insert("foodWithdraw".into(), serde_json::json!(22));
            bag.insert("bankAtFood".into(), serde_json::json!(3));
            let slot = crate::script_slot_or_insert(&play.scripts, name);
            let mut slot = slot.lock().unwrap();
            let loadouts: Arc<[api::loadout::Loadout]> =
                vec![api::loadout::Loadout::new("Memory food").with_carry("Lobster", 1)].into();
            let start = crate::script_runtime::js_surface_start_for_account(
                Arc::clone(card),
                name,
                Some(Arc::new(bag)),
                play.game_data(),
                play.named_banks(),
                loadouts,
                Arc::clone(&play.wilderness_rules),
            );
            slot.start_surface(start)
                .map_err(|error| error.to_string())?;
            drop(slot);
            play.wake(name);
            return Ok(true);
        }
        // Fixtures must not read the operator's saved loadouts.
        let slot = crate::script_slot_or_insert(&play.scripts, name);
        let mut slot = slot.lock().unwrap();
        let start = crate::script_runtime::js_surface_start_for_account(
            Arc::clone(card),
            name,
            Some(Arc::clone(card_bag)),
            play.game_data(),
            play.named_banks(),
            Arc::clone(loadouts),
            Arc::clone(&play.wilderness_rules),
        );
        slot.start_surface(start)
            .map_err(|error| error.to_string())?;
        drop(slot);
        play.wake(name);
        Ok(true)
    }

    fn observe_readiness(&mut self, ready: usize, now: Instant) {
        if self.config.workload == Workload::Idle
            && self.qualification_complete.is_none()
            && self.all_ready_since.is_none()
            && ready == self.config.n
        {
            // Idle warmup already includes the readiness settle hold. Its game
            // clock must begin at that same boundary, not after the hold.
            self.gameplay_phases.lock().unwrap().arm();
        }
        update_stable_all_ingame(
            &mut self.all_ready_since,
            &mut self.all_ingame,
            ready,
            self.config.n,
            now,
        );
    }

    /// Next benchmark poll for a frontend without a continuous redraw loop.
    /// Reuse the sampling cadence, and never return an already-past deadline.
    pub fn next_poll_deadline(&self, now: Instant) -> Instant {
        (self.last_sample.unwrap_or(now) + SAMPLE_INTERVAL).max(now)
    }

    fn q4_scripts_are(&self, play: &Play, expected: script::RunState) -> bool {
        self.names
            .iter()
            .all(|name| play.script_state(name) == expected)
    }

    fn record_q4_lifecycle_event(&mut self, play: &Play, now: Instant, event: &str) {
        let scripts = self
            .names
            .iter()
            .map(|name| {
                serde_json::json!({
                    "account": name,
                    "state": format!("{:?}", play.script_state(name)),
                })
            })
            .collect::<Vec<_>>();
        let elapsed_s = self
            .observing
            .map(|started| now.duration_since(started).as_secs_f64());
        self.q4_lifecycle_events.push(serde_json::json!({
            "event": event,
            "elapsed_s": elapsed_s,
            "scripts": scripts,
            "frame_delivery": frame_delivery_qualification(now, false),
        }));
    }

    fn drive_q4_lifecycle(
        &mut self,
        play: &Play,
        now: Instant,
        observing: Instant,
    ) -> Result<(), String> {
        match self.q4_frame_cell {
            Some(Q4FrameCell::Pause) => {
                let elapsed = now.duration_since(observing);
                if self.q4_pause_request_at.is_none() && elapsed >= Q4_PAUSE_AFTER {
                    if !self.q4_scripts_are(play, script::RunState::Running) {
                        return Err("q4_pause_started_from_nonrunning_script".into());
                    }
                    self.record_q4_lifecycle_event(play, now, "pause_requested");
                    for name in &self.names {
                        play.script_pause(name);
                    }
                    self.q4_pause_request_at = Some(now);
                }
                if let Some(requested) = self.q4_pause_request_at {
                    if self.q4_pause_started_at.is_none() {
                        if self.q4_scripts_are(play, script::RunState::Paused) {
                            self.q4_pause_started_at = Some(now);
                            self.q4_pause_counts = Some(
                                frame_delivery_observations(&self.names)
                                    .ok_or("q4_pause_counters_unavailable")?,
                            );
                            self.record_q4_lifecycle_event(play, now, "paused");
                        } else if now.duration_since(requested) >= Q4_PAUSE_RESUME_TIMEOUT {
                            return Err("q4_pause_state_not_observed".into());
                        }
                    }
                }
                if let Some(paused_at) = self.q4_pause_started_at {
                    if self.q4_pause_resume_requested_at.is_none()
                        && now.duration_since(paused_at) >= Q4_PAUSE_FOR
                    {
                        if !self.q4_scripts_are(play, script::RunState::Paused) {
                            return Err("q4_script_left_paused_state_before_resume".into());
                        }
                        // Operator pause parks ScriptRunner work, not BotHost
                        // client frames: upstream `BotHost.onFrame` fires every
                        // client loop (`BotHost.ts:48-55`), AccountLeveler's
                        // listener checks `ScriptRunner.state` itself, and the
                        // runtime contract test says so (`compat_v1_runtime.rs`
                        // "operator pause parks ScriptRunner work, not BotHost
                        // client frames"). Every bot keeps receiving frames.
                        let before = self
                            .q4_pause_counts
                            .as_ref()
                            .ok_or("q4_pause_counters_unavailable")?;
                        let during = frame_delivery_observations(&self.names)
                            .ok_or("q4_pause_counters_unavailable")?;
                        if before.iter().any(|(name, observation)| {
                            during
                                .get(name)
                                .is_none_or(|current| current.delivered <= observation.delivered)
                        }) {
                            return Err("q4_listener_not_delivered_while_script_paused".into());
                        }
                        self.record_q4_lifecycle_event(play, now, "resume_requested");
                        for name in &self.names {
                            play.script_resume(name);
                        }
                        self.q4_pause_resume_requested_at = Some(now);
                    }
                }
                if let Some(requested) = self.q4_pause_resume_requested_at {
                    if self.q4_resume_counts.is_none() {
                        if self.q4_scripts_are(play, script::RunState::Running) {
                            self.q4_resume_counts = Some(
                                frame_delivery_observations(&self.names)
                                    .ok_or("q4_resume_counters_unavailable")?,
                            );
                            self.record_q4_lifecycle_event(play, now, "resumed");
                        } else if now.duration_since(requested) >= Q4_PAUSE_RESUME_TIMEOUT {
                            return Err("q4_resume_state_not_observed".into());
                        }
                    }
                }
            }
            Some(Q4FrameCell::Stop) => {
                if self.q4_stop_counts.is_none() && now.duration_since(observing) >= Q4_STOP_AFTER {
                    if !self.q4_scripts_are(play, script::RunState::Running) {
                        return Err("q4_stop_started_from_nonrunning_script".into());
                    }
                    self.record_q4_lifecycle_event(play, now, "stop_requested");
                    for name in &self.names {
                        play.script_stop(name);
                    }
                    // A Load slot reaps its isolate asynchronously (Stopping,
                    // then Idle); the host delivers no client frame to a
                    // Stopping slot, so the counts at the request are final.
                    self.q4_stop_counts = Some(
                        frame_delivery_observations(&self.names)
                            .ok_or("q4_stop_counters_unavailable")?,
                    );
                    self.q4_stop_requested_at = Some(now);
                }
                if let Some(requested) = self.q4_stop_requested_at {
                    if self.q4_scripts_are(play, script::RunState::Idle) {
                        self.q4_stop_requested_at = None;
                        self.record_q4_lifecycle_event(play, now, "stopped");
                    } else if now.duration_since(requested) >= Q4_STOP_IDLE_TIMEOUT {
                        return Err("q4_script_idle_state_not_observed_after_stop".into());
                    }
                }
            }
            Some(
                Q4FrameCell::ZeroListeners
                | Q4FrameCell::OneListener
                | Q4FrameCell::Removal
                | Q4FrameCell::BusyFullBankSampling,
            )
            | None => {}
        }
        Ok(())
    }

    fn q4_expected_active(&self) -> Option<usize> {
        Self::q4_expected_active_for(
            self.q4_frame_cell,
            self.config.n,
            self.q4_pause_request_at.is_some(),
            self.q4_pause_started_at.is_some(),
            self.q4_pause_resume_requested_at.is_some(),
            self.q4_resume_counts.is_some(),
            self.q4_stop_counts.is_some(),
        )
    }

    fn q4_expected_active_for(
        cell: Option<Q4FrameCell>,
        bot_count: usize,
        pause_requested: bool,
        pause_started: bool,
        resume_requested: bool,
        resume_counts: bool,
        stop_counts: bool,
    ) -> Option<usize> {
        match cell {
            Some(Q4FrameCell::Pause) if !pause_requested => Some(bot_count),
            Some(Q4FrameCell::Pause) if !pause_started || (resume_requested && !resume_counts) => {
                None
            }
            Some(Q4FrameCell::Pause) if resume_counts => Some(bot_count),
            Some(Q4FrameCell::Pause) => Some(0),
            Some(Q4FrameCell::Stop) if stop_counts => Some(0),
            Some(_) | None => Some(bot_count),
        }
    }

    fn validate_q4_cell_end(&self, play: &Play) -> Result<(), String> {
        let cell = self.q4_frame_cell.ok_or("q4_cell_missing")?;
        let observations =
            frame_delivery_observations(&self.names).ok_or("q4_frame_counters_unavailable")?;
        if observations
            .values()
            .any(|observation| observation.pending != 0)
        {
            return Err("q4_pending_frame_work_at_observe_end".into());
        }
        match cell {
            Q4FrameCell::ZeroListeners => {
                if observations
                    .values()
                    .any(|observation| observation.attempted == 0 || observation.delivered != 0)
                {
                    return Err("q4_zero_listener_delivery_mismatch".into());
                }
            }
            Q4FrameCell::OneListener | Q4FrameCell::BusyFullBankSampling => {
                if observations.values().any(|observation| {
                    observation.attempted == 0 || observation.delivered != observation.attempted
                }) {
                    return Err("q4_one_listener_delivery_mismatch".into());
                }
            }
            Q4FrameCell::Removal => {
                // The removal delay counts from each bot's script start, so
                // in a staggered fleet an early bot can remove its listener
                // before the observation starts (0 frames delivered in the
                // window). The proof uses lifetime counts: delivered before
                // removal, none after, frames still attempted, still Running.
                if frame_delivery_removal_stable(&self.names) != Some(true)
                    || observations
                        .values()
                        .any(|observation| observation.attempted <= observation.delivered)
                    || !self.q4_scripts_are(play, script::RunState::Running)
                {
                    return Err("q4_listener_removal_not_proven".into());
                }
            }
            Q4FrameCell::Pause => {
                let resumed = self
                    .q4_resume_counts
                    .as_ref()
                    .ok_or("q4_pause_resume_not_proven")?;
                if !self.q4_scripts_are(play, script::RunState::Running)
                    || observations.iter().any(|(name, observation)| {
                        resumed
                            .get(name)
                            .is_none_or(|after| observation.delivered <= after.delivered)
                    })
                {
                    return Err("q4_listener_not_delivered_after_resume".into());
                }
            }
            Q4FrameCell::Stop => {
                let stopped = self.q4_stop_counts.as_ref().ok_or("q4_stop_not_proven")?;
                if !self.q4_scripts_are(play, script::RunState::Idle)
                    || observations.iter().any(|(name, observation)| {
                        stopped
                            .get(name)
                            .is_none_or(|at_stop| observation.delivered != at_stop.delivered)
                    })
                {
                    return Err("q4_listener_delivered_after_stop".into());
                }
            }
        }
        Ok(())
    }

    /// Record the Q4 probe markers in the script lines the frontend session
    /// took on its last poll (`(slot, line)`). The session drains every
    /// slot's pending script logs on each poll, so the run reads that copy
    /// rather than draining the logs itself (it would see none of them).
    pub fn observe_script_lines(&self, lines: &[(String, String)]) {
        if self.q4_frame_arm.is_none() {
            return;
        }
        for (name, line) in lines {
            if self.names.contains(name) {
                collect_script_bank_row(name, line);
            }
        }
    }

    /// Return the script-reported bank row count observed by a test run.
    #[cfg(feature = "test-support")]
    pub fn observed_script_bank_rows_for_test(&self, name: &str) -> Option<usize> {
        FRAME_DELIVERY
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|slots| slots.get(name))
            .and_then(|counters| counters.bank_rows_from_script)
    }

    /// Drive warmup/observe/lifecycle. `Ok(true)` when teardown finished. A
    /// failure is recorded per slot before it is returned, because both
    /// frontends exit on it.
    pub fn poll(&mut self, play: &Play) -> Result<bool, String> {
        let result = self.poll_inner(play, None);
        if let Err(error) = &result {
            self.record_failure(play, error);
        }
        result
    }

    /// Sample the headed owner's real mailboxes only when a benchmark row is due.
    #[cfg(feature = "render-diagnostics")]
    pub fn poll_with_render_samples(
        &mut self,
        play: &Play,
        mut sample: impl FnMut(&str) -> Option<serde_json::Value>,
    ) -> Result<bool, String> {
        let result = self.poll_inner(play, Some(&mut sample));
        if let Err(error) = &result {
            self.record_failure(play, error);
        }
        result
    }

    /// Put a test run at the terminal observation boundary without a live server.
    #[cfg(feature = "test-support")]
    pub fn finish_for_test(&mut self) {
        self.teardown = Some(Instant::now());
        self.config.teardown = Duration::ZERO;
    }

    fn poll_inner(
        &mut self,
        play: &Play,
        mut render_sample: Option<&mut RenderHeadSample<'_>>,
    ) -> Result<bool, String> {
        let now = Instant::now();
        let sample_due = self
            .last_sample
            .is_none_or(|sample| now.duration_since(sample) >= Duration::from_secs(1));
        if self.q4_frame_arm.is_some() && sample_due {
            let observed_rows = frame_delivery_bank_rows(&self.names);
            if self.observing.is_some() {
                if observed_rows != self.q4_bank_rows {
                    return Err(format!(
                        "q4_full_bank_rows_changed: expected={:?} observed={observed_rows:?}",
                        self.q4_bank_rows
                    ));
                }
            } else {
                self.q4_bank_rows = observed_rows;
            }
        }
        let statuses = play.statuses();
        self.ready_latch.observe(&statuses, now);
        let ready = statuses
            .iter()
            .filter(|s| s.ingame && s.scene_state == 2)
            .count();

        self.observe_readiness(ready, now);

        let gatherer_fleet = self.is_gatherer_fleet();
        let gatherer_active = gatherer_fleet && self.teardown.is_none();
        if gatherer_active {
            if let Some(selected) = play.game_data() {
                if let Some(catalog) = api::gather_methods::cached(&selected) {
                    crate::memory_diagnostics::gatherer_catalog(catalog);
                }
            }
            for name in &self.names {
                let native_status = play.script_native_status(name);
                crate::memory_diagnostics::gatherer_native_status(
                    name,
                    play.script_state(name),
                    native_status.as_deref(),
                );
                if let Some(error) = play.script_last_error(name) {
                    crate::memory_diagnostics::gatherer_script_error(name, &error);
                }
            }
        }
        let mut seeded = 0usize;
        let mut proved = 0usize;
        if self.config.workload != Workload::Idle {
            let map = {
                let seeds = SEEDS.lock().unwrap();
                seeds
                    .as_ref()
                    .cloned()
                    .ok_or("memory seeds not installed")?
            };
            for name in &self.names {
                let seed_arc = map
                    .get(name)
                    .ok_or_else(|| format!("missing seed for {name}"))?
                    .clone();
                let (status, on_start, already_started, duel) = {
                    let mut seed = seed_arc.lock().unwrap();
                    if seed.runner.take_relog_login() {
                        if let Some(arm) = play.arm(name) {
                            arm.arm_explicit_login();
                        }
                    }
                    let status = seed.runner.status();
                    if let scenario::RunnerStatus::Running { step, .. } = &status {
                        seed.last_step = Some(*step);
                    }
                    (
                        status,
                        seed.runner.on_start_script(),
                        seed.started,
                        seed.duel.clone(),
                    )
                };
                if let Some(failure) = duel.as_ref().and_then(|duel| duel.gate.failure()) {
                    return Err(self.duel_fleet_failure(play, failure)?);
                }
                match status {
                    scenario::RunnerStatus::Failed(msg) => {
                        let failure = if gatherer_fleet {
                            format!("gatherer_missing_evidence:scenario_runner:{name}:{msg}")
                        } else {
                            format!("benchmark seed/proof failed for {name}: {msg}")
                        };
                        if self.diagnostics {
                            self.write_diagnostics(play, Some(&failure))?;
                        }
                        return Err(failure);
                    }
                    scenario::RunnerStatus::Passed => {
                        seeded += 1;
                        proved += 1;
                    }
                    _ if on_start => {
                        seeded += 1;
                        if !already_started {
                            // A duel slot Starts only on a permit the
                            // admission owner grants after every other slot
                            // has reported clear since this request.
                            let permitted =
                                match duel.as_ref().map(|duel| duel.gate.poll_start(duel.slot)) {
                                    None | Some(StartPermit::Granted) => true,
                                    Some(StartPermit::Wait) => false,
                                    Some(StartPermit::Refused(failure)) => {
                                        return Err(self.duel_fleet_failure(play, failure)?);
                                    }
                                };
                            if permitted && self.start_script(play, name)? {
                                let mut seed = seed_arc.lock().unwrap();
                                seed.started = true;
                                if gatherer_fleet {
                                    seed.runner.observe_script_running();
                                    crate::memory_diagnostics::gatherer_started(name);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                if let Some(error) = play.script_last_error(name) {
                    let failure = if gatherer_fleet {
                        format!("gatherer_native_failure:{name}:{error}")
                    } else {
                        format!("{name}: {error}")
                    };
                    if self.diagnostics {
                        self.write_diagnostics(play, Some(&failure))?;
                    }
                    return Err(failure);
                }
            }
        }
        if gatherer_active {
            match crate::memory_diagnostics::gatherer_verdict_current() {
                Some(crate::memory_diagnostics::GathererVerdict::Pending) => proved = 0,
                Some(crate::memory_diagnostics::GathererVerdict::Pass { .. }) => {
                    proved = self.config.n;
                }
                Some(crate::memory_diagnostics::GathererVerdict::Fail(error)) => {
                    if self.diagnostics {
                        self.write_diagnostics(play, Some(&error))?;
                    }
                    return Err(error);
                }
                None => {
                    return Err("gatherer_missing_evidence:collector_unavailable".into());
                }
            }
        }

        let active = self
            .names
            .iter()
            .filter(|name| play.script_state(name) == script::RunState::Running)
            .count();
        let q4_bank_rows = self.q4_bank_rows;
        let q4_ready = self.q4_frame_arm.is_none() || q4_bank_rows.is_some();

        // Unseeded idle: stable ingame readiness only. Seeded idle: seed
        // completed, no scripts. Active/lifecycle: all ready, seeded,
        // XP-proved, and scripts up.
        let established = if self.config.workload == Workload::SeededIdle {
            ready == self.config.n && seeded == self.config.n && active == 0
        } else if self.card.is_none() {
            ready == self.config.n
        } else {
            ready == self.config.n
                && seeded == self.config.n
                && proved == self.config.n
                && active == self.config.n
        };
        let established = established && q4_ready;

        if self.qualification_complete.is_none() && established {
            if let Some(all_ingame) = self.all_ingame {
                self.qualification_complete = Some(qualification_timestamp(
                    self.config.workload,
                    all_ingame,
                    now,
                ));
                if self.config.workload != Workload::Idle {
                    self.gameplay_phases.lock().unwrap().arm();
                }
            }
        }
        let phase_gated = self.gameplay_phases.lock().unwrap().rule != PhaseRule::Ungated;
        let phase_ready = if self.observing.is_none() && phase_gated {
            self.gameplay_phases
                .lock()
                .unwrap()
                .ready(warmup_game_ticks(self.config.warmup))?
        } else {
            true
        };
        let frame_boundary_ready = self.observing.is_some()
            || self.q4_frame_arm.is_none()
            || frame_delivery_pending_zero();
        let qualify_bound = if self.scenario_name.as_deref() == Some("duel_arena") {
            DUEL_FLEET_DEADLINE
        } else {
            Duration::from_secs(1800)
        };
        if phase_gated && self.observing.is_none() && self.started.elapsed() > qualify_bound {
            return Err("phase_not_reached:qualification_timeout".into());
        }
        if self.qualification_complete.is_none() && self.started.elapsed() > qualify_bound {
            if gatherer_fleet {
                return Err("gatherer_missing_evidence:qualification_timeout".into());
            }
            return Err(format!(
                "blocked: ready={ready} seeded={seeded} proved={proved} wanted={} ever_ready={}",
                self.config.n,
                self.ready_latch.ever()
            ));
        }
        if self.observing.is_none()
            && phase_ready
            && frame_boundary_ready
            && self
                .qualification_complete
                .is_some_and(|t| t.elapsed() >= self.config.warmup)
        {
            if !established {
                return Err("workload did not remain ready through warmup".into());
            }
            if self.q4_frame_arm.is_some() {
                self.q4_bank_rows = q4_bank_rows;
            }
            self.write_qualification(play, "observe-start")?;
            #[cfg(feature = "memory-profile")]
            for name in &self.names {
                crate::work_oracle_profile::begin_window(name);
            }
            self.observing = Some(now);
        }
        if let Some(observing) = self.observing {
            if self.q4_frame_arm.is_some() && self.teardown.is_none() {
                self.drive_q4_lifecycle(play, now, observing)?;
                let active_now = self
                    .names
                    .iter()
                    .filter(|name| play.script_state(name) == script::RunState::Running)
                    .count();
                if self
                    .q4_expected_active()
                    .is_some_and(|expected| active_now != expected)
                {
                    return Err(format!(
                        "q4_listener_probe_state_mismatch: cell={:?} active={active_now} expected={:?}",
                        self.q4_frame_cell,
                        self.q4_expected_active()
                    ));
                }
                if self.q4_frame_cell == Some(Q4FrameCell::Removal)
                    && sample_due
                    && frame_delivery_removal_stable(&self.names) == Some(false)
                {
                    return Err("q4_listener_delivered_after_removal".into());
                }
            }
            if self.config.workload == Workload::Lifecycle
                && self.teardown.is_none()
                && observing.elapsed() < self.config.observe
            {
                let cycle = observing.elapsed().as_secs() / 60;
                let should_stop = cycle % 2 == 1;
                if cycle != self.lifecycle_cycle {
                    for name in &self.names {
                        if should_stop {
                            if gatherer_fleet {
                                crate::memory_diagnostics::gatherer_planned_stop(name);
                            }
                            play.script_stop(name);
                        } else {
                            let admitted = self.start_script(play, name)?;
                            if gatherer_fleet {
                                if !admitted {
                                    return Err(format!(
                                        "gatherer_lifecycle_start_not_admitted:{name}"
                                    ));
                                }
                                crate::memory_diagnostics::gatherer_planned_start(name);
                            }
                        }
                    }
                    self.stopped = should_stop;
                    self.lifecycle_cycle = cycle;
                }
            }
            if observing.elapsed() >= self.config.observe && self.teardown.is_none() {
                if gatherer_fleet
                    && !self.stopped
                    && !matches!(
                        crate::memory_diagnostics::gatherer_verdict_current(),
                        Some(crate::memory_diagnostics::GathererVerdict::Pass { .. })
                    )
                {
                    return Err("gatherer_restart_incomplete_at_observe_end".into());
                }
                if self.q4_frame_arm.is_some() && !frame_delivery_pending_zero() {
                    return Ok(false);
                }
                if self.q4_frame_arm.is_some() {
                    self.validate_q4_cell_end(play)?;
                }
                self.write_qualification(play, "observe-end")?;
                #[cfg(feature = "memory-profile")]
                {
                    self.work_eat_threshold_capture = Some(close_work_observation(&self.names));
                }
                for name in &self.names {
                    play.script_stop(name);
                }
                self.stopped = true;
                self.teardown = Some(now);
            }
        }

        if sample_due {
            let (allocs, alloc_bytes, live_bytes) = rust_allocator_counts();
            let metrics = script_js::runtime::memory_profile::snapshots();
            let sum = |key: &str| metrics.iter().filter_map(|m| m[key].as_u64()).sum::<u64>();
            let live = sum("v8_live");
            let sampled = metrics
                .iter()
                .filter(|m| m["v8_live"] == 1 && m["v8_heap_samples"].as_u64().unwrap_or(0) > 0)
                .count() as u64;
            let gpu = client::profiling::gpu_bytes();
            let sample = Sample {
                frontend: self.frontend.into(),
                n: self.config.n,
                workload: self.config.workload,
                elapsed_s: self.started.elapsed().as_secs_f64(),
                phase: if self.teardown.is_some() {
                    "teardown".into()
                } else if self.observing.is_some() {
                    "observe".into()
                } else if self.qualification_complete.is_some() {
                    "warmup".into()
                } else {
                    "seed".into()
                },
                ready,
                active,
                resident_bytes: crate::current_resident_bytes(),
                // sample_process first field is peak. Windows: never Some(0)
                // (fail/zero → None). Unix: preserve prior Some(sample.0)
                // including Some(0) when getrusage/sentinel yields 0.
                peak_resident_bytes: {
                    let peak = crate::sample_process().0;
                    #[cfg(windows)]
                    {
                        if peak == 0 {
                            None
                        } else {
                            Some(peak)
                        }
                    }
                    #[cfg(not(windows))]
                    {
                        Some(peak)
                    }
                },
                rust_allocations: (!cfg!(feature = "memory-profile-no-alloc")).then_some(allocs),
                rust_allocated_bytes: (!cfg!(feature = "memory-profile-no-alloc"))
                    .then_some(alloc_bytes),
                rust_live_bytes: (!cfg!(feature = "memory-profile-no-alloc")).then_some(live_bytes),
                snapshot_inflight_bytes: Some(sum("snapshot_inflight_bytes")),
                snapshot_inflight_capacity: Some(sum("snapshot_inflight_capacity")),
                v8_used_bytes: (live == sampled).then(|| sum("v8_used_bytes")),
                v8_total_bytes: (live == sampled).then(|| sum("v8_total_bytes")),
                gpu_tracked_bytes: Some(gpu.buffers + gpu.textures),
                native_allocator: native_allocator_sample(),
            };
            let mut value = sample.to_json();
            if let Some(arm) = self.q4_frame_arm {
                q4_run_record_metadata(&mut value);
                value["frame_listener_arm"] = arm.as_str().into();
                value["q4_full_bank_rows_expected"] = self.q4_bank_rows.into();
                value["frame_delivery"] = frame_delivery_samples(now);
                if let Some(cell) = self.q4_frame_cell {
                    value["q4_frame_cell"] = cell.as_str().into();
                    // Running scripts this row must show: the pause and stop
                    // cells park them on purpose (0 while paused or after
                    // stop, null in a transition the run itself bounds).
                    value["q4_expected_active"] = self.q4_expected_active().into();
                }
            }
            let cpu = process_cpu_seconds();
            value["process_cpu_user_s"] = cpu.map(|v| v.0).into();
            value["process_cpu_system_s"] = cpu.map(|v| v.1).into();
            value["allocation_counting"] = (!cfg!(feature = "memory-profile-no-alloc")).into();
            value["diagnostic_sidecar"] = self.diagnostics.into();
            value["benchmark_scenario"] = match self.luau_arm {
                Some(arm) => arm.as_str().into(),
                None => self.scenario_name.clone().into(),
            };
            if let Some(arm) = self.luau_arm {
                // The feature-lane fields of the release memory A/B. Only a
                // Luau run reports VM used bytes: the native Gatherer card of
                // the control has no surface VM.
                let (luau_runs, luau_used) = self
                    .names
                    .iter()
                    .filter_map(|name| play.memory_script_metrics(name))
                    .filter_map(|metrics| metrics["used_bytes"].as_u64())
                    .fold((0usize, 0u64), |(runs, bytes), used| {
                        (runs + 1, bytes + used)
                    });
                value["feature_workload"] = arm.as_str().into();
                value["feature_ready"] = ready.into();
                value["feature_active"] = luau_runs.into();
                value["feature_proved"] = if proved == self.config.n {
                    luau_runs
                } else {
                    0
                }
                .into();
                value["feature_continuing"] = active.into();
                value["feature_not_used"] = (luau_runs == 0).into();
                value["luau_used_bytes"] = luau_used.into();
            }
            if let Some(plan) = &self.raster_plan {
                value["requested_raster_plan"] = serde_json::json!(plan);
            }
            value["contention_qualification"] = (self.config.n > 1
                && matches!(
                    self.scenario_name.as_deref(),
                    Some("moss_giant_bank_start" | "gatherer")
                ))
            .into();
            value["all_bots_ingame_scene2_s"] = self
                .all_ingame
                .map(|ready| ready.duration_since(self.started).as_secs_f64())
                .into();
            value["qualification_complete_s"] = self
                .qualification_complete
                .map(|ready| ready.duration_since(self.started).as_secs_f64())
                .into();
            let host_timings = host::performance_profile::snapshots();
            value["host_profile_slots"] = host_timings.len().into();
            value["host_loop_total_ns"] = host_timings
                .iter()
                .map(|timing| timing.loop_ns)
                .sum::<u64>()
                .into();
            value["host_observe_total_ns"] = host_timings
                .iter()
                .map(|timing| timing.observe_ns)
                .sum::<u64>()
                .into();
            value["host_raster_total_ns"] = host_timings
                .iter()
                .map(|timing| timing.raster_ns)
                .sum::<u64>()
                .into();
            #[cfg(feature = "memory-profile")]
            {
                value["work_oracle_profile"] = crate::work_oracle_profile::snapshots();
                value["eat_threshold_capture"] = self
                    .work_eat_threshold_capture
                    .clone()
                    .unwrap_or_else(|| account_eat_threshold_capture_rows(&self.names));
            }
            PANEL_CALLBACKS.write_snapshot(&mut value);
            // Requested mode metadata only — not observed GPU/cadence proof.
            value["single_renderer"] = self.single_renderer.into();
            value["render_policy"] = self.render_policy.as_str().into();
            value["render_policy_requested"] = true.into();
            value["gpu_buffer_bytes"] = gpu.buffers.into();
            value["gpu_texture_bytes"] = gpu.textures.into();
            value["gpu_peak_tracked_bytes"] = gpu.peak.into();
            #[cfg(feature = "render-diagnostics")]
            {
                let render = host::render_head::workspace_stats();
                value["render_service"] = serde_json::json!({
                    "pump_calls": render.pump_calls(),
                    "max_actual_pump_interval_ns": render.max_pump_interval().as_nanos(),
                    "pump_interval_scope": "process lifetime",
                    "scene_leases": render.leased(),
                    "busy": render.busy(),
                    "fault_totals": render.faults().totals(),
                    "client_test_controls_compiled": client::render::backend::render_test_hooks_compiled(),
                    "drawing_instrumentation_compiled": client::render::backend::draw_memory_profile_compiled(),
                    "calibration_inputs": crate::render_calibration::configured_inputs(),
                    "calibration_static_bytes": crate::render_calibration::static_storage_bytes(),
                });
                let readback = client::render::backend::readback::readback_stats();
                value["render_readback"] = serde_json::json!({
                    "submitted": readback.submitted(),
                    "completed": readback.completed(),
                    "max_submit_to_completion_ns": readback.max_submit_to_completion().as_nanos(),
                    "maxima_scope": "process lifetime; successful readbacks only",
                    "diagnostic_static_bytes": client::render::backend::readback::diagnostic_storage_bytes(),
                });
            }
            if let Some(sample) = render_sample.as_mut() {
                value["render_heads"] = self
                    .names
                    .iter()
                    .map(|name| serde_json::json!({"name": name, "head": sample(name)}))
                    .collect();
            }
            value["v8_live_isolates"] = live.into();
            value["v8_sampled_isolates"] = sampled.into();
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            value["v8_max_sample_age_ms"] = metrics
                .iter()
                .filter(|m| m["v8_live"] == 1)
                .filter_map(|m| m["v8_updated_ms"].as_u64())
                .map(|t| now_ms.saturating_sub(t))
                .max()
                .map(serde_json::Value::from)
                .unwrap_or(serde_json::Value::Null);
            for key in ["script_tick_count", "script_tick_total_ns"] {
                value[key] = sum(key).into();
            }
            value["script_tick_max_ns"] = metrics
                .iter()
                .filter_map(|m| m["script_tick_max_ns"].as_u64())
                .max()
                .unwrap_or(0)
                .into();
            value["snapshot_sum_isolate_peak_capacity"] = sum("snapshot_peak_capacity").into();
            for (key, counter) in [
                ("client_tick", &client::profiling::CLIENT_TICK),
                ("ui_draw", &client::profiling::UI_DRAW),
            ] {
                let (count, total, max) = counter.read();
                value[format!("{key}_count")] = count.into();
                value[format!("{key}_total_ns")] = total.into();
                value[format!("{key}_max_ns")] = max.into();
            }
            let (ui_frame_count, ui_frame_total_ns, _) = client::profiling::UI_FRAME.read();
            value["ui_frame_count"] = ui_frame_count.into();
            value["ui_frame_total_ns"] = ui_frame_total_ns.into();
            value["ui_frame_max_ns"] = take_panel_frame_interval_max_ns().into();
            value["ui_frame_max_scope"] = "sample-interval".into();
            crate::memory_startup::add_sample_fields(&mut value, self.started);
            value["ready_ever"] = self.ready_latch.ever().into();
            let seed_counts = (self.config.workload != Workload::Idle).then_some((seeded, proved));
            value["seeded"] = seed_counts.map(|(seeded, _)| seeded).into();
            value["proved"] = seed_counts.map(|(_, proved)| proved).into();
            value["game_data"] = self.game_data_json(play);
            writeln!(self.output, "{value}").map_err(|e| e.to_string())?;
            // Flush complete rows before returning a terminal result; a
            // frontend may exit without running destructors.
            self.output.flush().map_err(|e| e.to_string())?;
            if self.diagnostics {
                self.write_diagnostics(play, None)?;
            }
            self.last_sample = Some(now);
        }

        let finished = self
            .teardown
            .is_some_and(|t| t.elapsed() >= self.config.teardown);
        Ok(finished)
    }

    /// The profile's game-data trust decision, serialized once.
    fn game_data_json(&mut self, play: &Play) -> serde_json::Value {
        self.game_data
            .get_or_insert_with(|| {
                play.server_profile()
                    .map_or(serde_json::Value::Null, |profile| {
                        profile.game_data_status().to_json()
                    })
            })
            .clone()
    }

    /// One outcome per slot: whether it ever reached `ingame && scene_state
    /// == 2` and its last observed session, scenario and script state.
    fn slot_outcomes(&self, play: &Play) -> Vec<serde_json::Value> {
        use crate::memory_slots::{slot_outcome, slot_qualified, ScriptView, SeedView};
        let now = Instant::now();
        let statuses = play.statuses();
        let seeds = SEEDS.lock().unwrap();
        self.names
            .iter()
            .map(|name| {
                let seed = seeds
                    .as_ref()
                    .and_then(|map| map.get(name))
                    .map(|seed| seed.lock().unwrap());
                let status = statuses.iter().find(|s| &s.username == name);
                let script_state = play.script_state(name);
                let qualified_now = slot_qualified(
                    self.config.workload,
                    self.card.is_some(),
                    status.is_some_and(|s| s.ingame && s.scene_state == 2),
                    seed.as_ref()
                        .map(|seed| (seed.runner.status(), seed.runner.on_start_script()))
                        .as_ref()
                        .map(|(status, on_start)| (status, *on_start)),
                    script_state == script::RunState::Running,
                );
                slot_outcome(
                    name,
                    self.ready_latch
                        .first_ready(name)
                        .map(|at| at.saturating_duration_since(self.started).as_secs_f64()),
                    status,
                    now,
                    seed.as_ref().map(|seed| SeedView {
                        status: seed.runner.status(),
                        started: seed.started,
                        step_names: &seed.step_names,
                        last_step: seed.last_step,
                    }),
                    ScriptView {
                        state: format!("{script_state:?}"),
                        error: play.script_last_error(name),
                        runtime: play.memory_script_progress(name),
                    },
                    qualified_now,
                )
            })
            .collect()
    }

    // Two boundary reads preserve script progress evidence when verbose
    // diagnostic collection is disabled. Never drains logs or sends actions.
    fn write_qualification(&mut self, play: &Play, phase: &str) -> Result<(), String> {
        let slots = self.slot_outcomes(play);
        let phases = self.gameplay_phases.lock().unwrap();
        if phase == "observe-start"
            && phases.rule != PhaseRule::Ungated
            && !phases.ready(warmup_game_ticks(self.config.warmup))?
        {
            return Err("phase_not_reached:observe_start".into());
        }
        let mut value = serde_json::json!({
            "phase": phase,
            "elapsed_s": self.started.elapsed().as_secs_f64(),
            "ready_ever": self.ready_latch.ever(),
            "slots": slots,
        });
        phases.record(&mut value, warmup_game_ticks(self.config.warmup));
        drop(phases);
        if let Some(arm) = self.q4_frame_arm {
            q4_run_record_metadata(&mut value);
            value["frame_listener_arm"] = arm.as_str().into();
            value["q4_full_bank_rows_expected"] = self.q4_bank_rows.into();
            value["frame_delivery"] =
                frame_delivery_qualification(Instant::now(), phase == "observe-start");
            if let Some(cell) = self.q4_frame_cell {
                value["q4_frame_cell"] = cell.as_str().into();
            }
            value["q4_lifecycle_events"] =
                serde_json::Value::Array(self.q4_lifecycle_events.clone());
        }
        if let Some(gate) = duel_gate_summary() {
            value["duel_gate"] = gate;
        }
        if self.is_gatherer_fleet() {
            if let Some((_, summary)) =
                crate::memory_diagnostics::gatherer_verdict_json(phase == "observe-end")
            {
                value["gatherer_fleet_qualification"] = summary;
            }
        }
        if let Some(arm) = self.luau_arm {
            value["feature_workload"] = arm.as_str().into();
        }
        write_row(&mut self.qualification_output, &value).map_err(|e| e.to_string())
    }

    /// The duel fleet's recorded failure, named with its slot's account,
    /// after the diagnostics it owes when they are enabled.
    fn duel_fleet_failure(
        &mut self,
        play: &Play,
        failure: DuelFleetFailure,
    ) -> Result<String, String> {
        let failure = format!("{} ({})", failure.message, self.names[failure.slot]);
        if self.diagnostics {
            self.write_diagnostics(play, Some(&failure))?;
        }
        Ok(failure)
    }

    /// The fail-closed record: which slots ever qualified and where each of
    /// the others stopped. Best effort, and never replaces the failure it
    /// documents.
    fn record_failure(&mut self, play: &Play, error: &str) {
        let slots = self.slot_outcomes(play);
        let ready_now = slots
            .iter()
            .filter(|slot| slot["ingame_scene2_now"] == true)
            .count();
        let mut value = serde_json::json!({
            "phase": "failed",
            "error": error,
            "elapsed_s": self.started.elapsed().as_secs_f64(),
            "wanted": self.config.n,
            "ready_now": ready_now,
            "ready_ever": self.ready_latch.ever(),
            "slots": slots,
        });
        if let Some(arm) = self.q4_frame_arm {
            q4_run_record_metadata(&mut value);
            value["frame_listener_arm"] = arm.as_str().into();
            value["q4_full_bank_rows_expected"] = self.q4_bank_rows.into();
            value["frame_delivery"] = frame_delivery_qualification(Instant::now(), false);
            if let Some(cell) = self.q4_frame_cell {
                value["q4_frame_cell"] = cell.as_str().into();
            }
            value["q4_lifecycle_events"] =
                serde_json::Value::Array(self.q4_lifecycle_events.clone());
        }
        self.gameplay_phases
            .lock()
            .unwrap()
            .record(&mut value, warmup_game_ticks(self.config.warmup));
        if let Some(gate) = duel_gate_summary() {
            value["duel_gate"] = gate;
        }
        if self.is_gatherer_fleet() {
            if let Some((_, summary)) = crate::memory_diagnostics::gatherer_verdict_json(false) {
                value["gatherer_fleet_qualification"] = summary;
            }
        }
        if let Err(write_error) = write_row(&mut self.qualification_output, &value) {
            eprintln!("memory benchmark: could not record slot outcomes: {write_error}");
        }
    }

    fn write_diagnostics(&mut self, play: &Play, failure: Option<&str>) -> Result<(), String> {
        let mut slots = Vec::with_capacity(self.names.len());
        let seeds = SEEDS.lock().unwrap();
        for name in &self.names {
            let seed = seeds.as_ref().and_then(|s| s.get(name)).map(|s| {
                let s = s.lock().unwrap();
                serde_json::json!({"status":format!("{:?}",s.runner.status()),"started":s.started})
            });
            slots.push(serde_json::json!({"name":name,"seed":seed,"state":format!("{:?}",play.script_state(name)),"error":play.script_last_error(name),"runtime":play.memory_script_progress(name),"diagnostics":crate::memory_diagnostics::sample(name)}));
        }
        let row = serde_json::json!({"record":"diagnostics","elapsed_s":self.started.elapsed().as_secs_f64(),"failure":failure,"slots":slots});
        // A separate record type in the diagnostic-only sidecar keeps original
        // Sample consumers and baseline JSONL unchanged.
        write_row(
            self.diagnostic_output.as_mut().expect("diagnostic output"),
            &row,
        )
        .map_err(|e| e.to_string())
    }

    /// Rotate focus every 30s, or keep slot zero for fixed-focus panel cells.
    pub fn focus_index(&self) -> usize {
        if self.render_policy.pins_focus() {
            return 0;
        }
        let n = self.names.len().max(1);
        (self.started.elapsed().as_secs() / 30) as usize % n
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        #[cfg(feature = "memory-profile")]
        for name in &self.names {
            crate::work_oracle_profile::end_window(name);
        }
        if self.q4_frame_arm.is_some() {
            clear_frame_delivery();
        }
    }
}

/// One sidecar row in a single write. JSON's `Display` emits token-sized
/// writes, which cost a measured frame when a sidecar row lands inside the
/// observed window; one `write_all` per row also leaves nothing buffered
/// for `process::exit` to lose.
fn write_row(file: &mut std::fs::File, value: &serde_json::Value) -> std::io::Result<()> {
    let mut line = value.to_string();
    line.push('\n');
    file.write_all(line.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use client::client::{Client, ClientPlayer};
    use client::config::if_type::{ComponentType, IfType, IfTypeMut};
    use client::io::ServerProt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    /// Env mutation is process-global; serialize these tests.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn presenting_callbacks_are_not_diluted_by_skipped_callbacks() {
        let counters = PanelCallbackCounters::new();
        for _ in 0..1000 {
            counters.record(Duration::ZERO, false);
        }
        for _ in 0..20 {
            counters.record(Duration::from_millis(30), true);
        }
        let mut receipt = serde_json::json!({});
        counters.write_snapshot(&mut receipt);
        let all: Vec<u64> =
            serde_json::from_value(receipt["panel_frame_histogram_ms"].clone()).unwrap();
        let presenting: Vec<u64> =
            serde_json::from_value(receipt["presenting_callback_ms"].clone()).unwrap();
        let p95 = |histogram: &[u64]| {
            let target = (histogram.iter().sum::<u64>() * 95).div_ceil(100);
            let mut cumulative = 0;
            histogram
                .iter()
                .position(|count| {
                    cumulative += count;
                    cumulative >= target
                })
                .unwrap()
        };
        assert_eq!(all[0], 1000);
        assert_eq!(all[30], 20);
        assert_eq!(all.iter().sum::<u64>(), 1020);
        assert_eq!(p95(&all), 0);
        assert_eq!(p95(&presenting), 30);
        assert_eq!(presenting.iter().sum::<u64>(), 20);
        assert_eq!(receipt["nonpresenting_callback_count"], 1000);
    }

    #[test]
    fn presenting_callback_receipt_serializes_bounded_populations() {
        let counters = PanelCallbackCounters::new();
        counters.record(Duration::from_nanos(8_000_001), true);
        counters.record(Duration::from_millis(300), false);
        let mut receipt = serde_json::json!({});
        counters.write_snapshot(&mut receipt);
        let encoded = serde_json::to_string(&receipt).unwrap();
        let decoded: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded["presenting_callback_ms"][9], 1);
        assert_eq!(decoded["presenting_callback_ms"][250], 0);
        assert_eq!(decoded["panel_frame_histogram_ms"][250], 1);
        assert_eq!(decoded["panel_frame_histogram_ms"][8], 1);
        assert_eq!(decoded["nonpresenting_callback_count"], 1);
        assert_eq!(
            decoded["presenting_callback_ms"].as_array().unwrap().len(),
            PANEL_FRAME_BUCKETS
        );
    }
    #[cfg(feature = "memory-profile")]
    #[test]
    fn threshold_capture_receipt_keeps_each_account_identity() {
        use script_js::runtime::memory_profile::{
            capture_eat_threshold, eat_threshold_capture, registered, CurrentCountersScope,
        };
        let accounts = vec!["receipt-alice".to_owned(), "receipt-bob".to_owned()];
        let counters = accounts
            .iter()
            .map(|account| registered(Some(Arc::from(account.as_str()))))
            .collect::<Vec<_>>();
        for (counter, returned_hp) in counters.iter().zip([80.0, 70.0]) {
            let _current = CurrentCountersScope::enter(Arc::clone(counter));
            capture_eat_threshold(Some(100.0), Some(10.0), Some(20.0), Some(returned_hp));
        }
        let captures = close_work_observation(&accounts);
        drop(counters);
        assert!(eat_threshold_capture(&accounts[0]).is_none());
        assert!(eat_threshold_capture(&accounts[1]).is_none());
        assert_eq!(captures[&accounts[0]]["returned_hp"], 80.0);
        assert_eq!(captures[&accounts[1]]["returned_hp"], 70.0);
        assert_eq!(captures[&accounts[0]]["captured"], true);
        assert_eq!(captures[&accounts[1]]["captured"], true);
    }

    #[cfg(feature = "memory-profile")]
    #[test]
    fn threshold_capture_receipt_attributes_shared_card_isolates_by_account() {
        use script::native::recovery_hints::RecoveryHintsCell;
        use script::surface::{SurfaceFactory, SurfaceReady};
        use script_js::runtime::memory_profile::eat_threshold_capture;
        use script_js::surface::JsSurfaceFactory;

        let source = r#"
import { eatAtHpThreshold } from '../../api/combat/food.js';
export default class Thiever extends LoopingBot {
    loop() {
        globalThis.__probe = eatAtHpThreshold(globalThis.__maxHp, 12, 5);
    }
}
"#;
        let prepared = script_js::prepare_raw_origin_for_test("Thiever.js", source, &[])
            .expect("prepare compat card");
        let shared_card = crate::script_runtime::js_start_card(
            "Thiever",
            prepared.js,
            prepared.checked,
            Vec::new(),
        );
        let factory = JsSurfaceFactory;
        let accounts = vec!["thiever-alice".to_owned(), "thiever-bob".to_owned()];
        let mut runs = Vec::new();
        for (idx, (account, max_hp)) in accounts.iter().zip([99_i64, 50_i64]).enumerate() {
            let mut bag = script::native::SettingsBag::new();
            bag.insert("maxHp".to_owned(), serde_json::json!(max_hp));
            let start = crate::script_runtime::js_surface_start_for_account(
                Arc::clone(&shared_card),
                account,
                Some(Arc::new(bag)),
                None,
                Arc::default(),
                Arc::from([]),
                script::surface::no_wilderness(),
            );
            let run = factory
                .spawn(
                    &start,
                    api::identity::ExecutionId::first(api::selected::RunKey {
                        slot: (idx as u64) + 1,
                        run: 1,
                        session: 1,
                    }),
                    Arc::new(RecoveryHintsCell::new()),
                    api::selected::Truth::Unknown,
                )
                .expect("spawn shared-card isolate");
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                match run.poll_ready() {
                    SurfaceReady::Ready => break,
                    SurfaceReady::Failed(err) => panic!("isolate setup failed: {err}"),
                    SurfaceReady::Pending => {
                        assert!(Instant::now() < deadline, "isolate setup timed out");
                        std::thread::yield_now();
                    }
                }
            }
            run.probe(&format!("globalThis.__maxHp = {max_hp}; true"))
                .expect("seed per-isolate maxHp");
            run.on_game_tick_at(1, 1);
            let probed = run
                .probe("globalThis.__probe")
                .expect("probe shared-card eatAtHpThreshold result");
            assert_eq!(
                probed,
                serde_json::json!(max_hp - 12),
                "unexpected eatAtHpThreshold return for {account}"
            );
            runs.push(run);
        }
        assert!(
            eat_threshold_capture("Thiever").is_none(),
            "shared card name must not overwrite per-account profiling identity"
        );
        let captures = close_work_observation(&accounts);
        for run in runs {
            let (tx, rx) = std::sync::mpsc::channel();
            run.stop(tx);
            rx.recv_timeout(Duration::from_secs(10))
                .expect("isolate retirement");
        }
        assert!(eat_threshold_capture(&accounts[0]).is_none());
        assert!(eat_threshold_capture(&accounts[1]).is_none());
        assert_eq!(captures[&accounts[0]]["captured"], true);
        assert_eq!(captures[&accounts[0]]["max_hp"], 99.0);
        assert_eq!(captures[&accounts[0]]["returned_hp"], 87.0);
        assert_eq!(captures[&accounts[1]]["captured"], true);
        assert_eq!(captures[&accounts[1]]["max_hp"], 50.0);
        assert_eq!(captures[&accounts[1]]["returned_hp"], 38.0);
    }

    struct EnvGuard {
        keys: Vec<&'static str>,
    }

    impl EnvGuard {
        fn clear(keys: &[&'static str]) -> Self {
            for k in keys {
                std::env::remove_var(k);
            }
            Self {
                keys: keys.to_vec(),
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for k in &self.keys {
                std::env::remove_var(k);
            }
        }
    }
    struct FrameDeliveryGuard;

    impl Drop for FrameDeliveryGuard {
        fn drop(&mut self) {
            clear_frame_delivery();
        }
    }

    #[test]
    fn q4_arm_requires_an_explicit_active_listener_choice() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _env = EnvGuard::clear(&["BOT_MEMORY_Q4_LISTENER", "BOT_MEMORY_Q4_CELL"]);

        assert_eq!(
            Q4FrameArm::from_env("thiever", Workload::Active).unwrap(),
            None
        );
        assert!(
            Q4FrameArm::from_env("accountleveler_listener_probe", Workload::SeededIdle).is_err()
        );
        assert!(Q4FrameArm::from_env("accountleveler_listener_probe", Workload::Active).is_err());

        std::env::set_var("BOT_MEMORY_Q4_LISTENER", "1");
        let listener = Q4FrameArm::from_env("accountleveler_listener_probe", Workload::Active)
            .unwrap()
            .expect("listener arm");
        assert_eq!(
            Q4FrameCell::from_env(listener).unwrap(),
            Q4FrameCell::BusyFullBankSampling
        );
        assert_eq!(
            Q4FrameCell::BusyFullBankSampling.as_str(),
            "busy_bank_65_row_sampling"
        );
        std::env::set_var("BOT_MEMORY_Q4_CELL", "pause");
        assert_eq!(Q4FrameCell::from_env(listener).unwrap(), Q4FrameCell::Pause);
        std::env::set_var("BOT_MEMORY_Q4_CELL", "zero_listeners");
        assert!(Q4FrameCell::from_env(listener).is_err());
        std::env::set_var("BOT_MEMORY_Q4_LISTENER", "0");
        let zero = Q4FrameArm::from_env("accountleveler_listener_probe", Workload::Active)
            .unwrap()
            .expect("zero-listener arm");
        assert_eq!(
            Q4FrameCell::from_env(zero).unwrap(),
            Q4FrameCell::ZeroListeners
        );
        std::env::set_var("BOT_MEMORY_Q4_CELL", "busy_bank_65_row_sampling");
        assert!(Q4FrameCell::from_env(zero).is_err());
        std::env::set_var("BOT_MEMORY_Q4_CELL", "unknown");
        assert!(Q4FrameCell::from_env(zero).is_err());
        std::env::set_var("BOT_MEMORY_Q4_LISTENER", "invalid");
        assert!(Q4FrameArm::from_env("accountleveler_listener_probe", Workload::Active).is_err());
    }

    #[test]
    fn q4_expected_active_tracks_pause_resume_and_stop_confirmations() {
        let n = 3;
        let expected = Run::q4_expected_active_for;
        assert_eq!(
            expected(None, n, false, false, false, false, false),
            Some(n)
        );
        assert_eq!(
            expected(
                Some(Q4FrameCell::Pause),
                n,
                false,
                false,
                false,
                false,
                false
            ),
            Some(n)
        );
        assert_eq!(
            expected(Some(Q4FrameCell::Pause), n, true, true, false, false, false),
            Some(0)
        );
        assert_eq!(
            expected(Some(Q4FrameCell::Pause), n, true, true, true, false, false),
            None
        );
        assert_eq!(
            expected(Some(Q4FrameCell::Pause), n, true, true, true, true, false),
            Some(n)
        );
        assert_eq!(
            expected(Some(Q4FrameCell::Stop), n, false, false, false, false, true),
            Some(0)
        );
        assert_eq!(
            expected(
                Some(Q4FrameCell::Stop),
                n,
                false,
                false,
                false,
                false,
                false
            ),
            Some(n)
        );
    }

    #[cfg(feature = "js")]
    #[test]
    fn q4_probe_variants_start_through_the_normal_compat_load_path() {
        use crate::script_runtime::{script_slot_or_insert, ScriptWall, SettledStart};

        let cases = [
            (Q4FrameArm::NoListener, Q4FrameCell::ZeroListeners),
            (Q4FrameArm::Listener, Q4FrameCell::OneListener),
            (Q4FrameArm::Listener, Q4FrameCell::Removal),
            (Q4FrameArm::Listener, Q4FrameCell::Pause),
            (Q4FrameArm::Listener, Q4FrameCell::Stop),
            (Q4FrameArm::Listener, Q4FrameCell::BusyFullBankSampling),
        ];
        // A compat-class card has no catalog globals, and a missing one fails
        // only when the body runs (the first guest pilot: "Bank is not
        // defined" at tick 16), so check the imports the probe body needs.
        for name in ["Bank", "Game", "BotHost", "ScriptRunner"] {
            assert!(
                Q4_ACCOUNTLEVELER_PROBE_SOURCE.contains(&format!("import {{ {name} }} from ")),
                "Q4 probe must import {name}"
            );
        }
        for (index, (arm, cell)) in cases.into_iter().enumerate() {
            let card = q4_accountleveler_probe_card(arm, cell)
                .unwrap_or_else(|error| panic!("construct {cell:?} Q4 probe: {error}"));
            let start = card
                .catalog
                .expect("Q4 probe must use the normal compat-class Load card");
            let scripts: ScriptWall = Arc::new(Mutex::new(HashMap::new()));
            script_slot_or_insert(&scripts, &format!("memab-q4-{index}"))
                .lock()
                .unwrap()
                .start_load_settled(
                    start.source.to_string(),
                    start.checked.shape(),
                    start.siblings.as_ref().to_vec(),
                )
                .unwrap_or_else(|error| panic!("start {cell:?} Q4 probe: {error}"));
        }
    }

    #[test]
    fn q4_scenario_keeps_live_seed_steps_and_proves_an_open_bank() {
        let thiever = scenario::thiever_sustained_scenario();
        let seed_step = thiever
            .steps
            .iter()
            .position(|step| step.name == "seed stats, food, and tele to the guard stand")
            .expect("Thiever seed step");
        let q4 = q4_accountleveler_probe_scenario();
        assert_eq!(q4.name, "accountleveler_listener_probe");

        assert_eq!(q4.steps.len(), seed_step + 3);
        for (actual, expected) in q4.steps.iter().zip(&thiever.steps).take(seed_step) {
            assert_eq!(actual.name, expected.name);
        }
        assert_eq!(
            q4.steps[seed_step].name,
            "seed and open this account's full bank"
        );
        assert_eq!(
            q4.steps[seed_step + 1].name,
            "start the AccountLeveler-listener probe on the full bank"
        );
        assert_eq!(q4.proof, scenario::Proof::BankOpen);
        assert_eq!(
            q4.settings.start_script,
            Some("AccountLevelerListenerProbe")
        );
    }

    #[test]
    fn q4_bank_state_counts_nonempty_rows_in_the_withdraw_grid() {
        let mut client = Client::new(client::client::ClientConfig {
            host: "127.0.0.1".into(),
            port: 43594,
            cache_dir: "/tmp".into(),
            members: true,
            lowmem: false,
        });
        client.main_modal_id = 600;
        client.set_iface(
            600,
            IfType {
                id: 600,
                layer_id: 600,
                r#type: ComponentType::TYPE_LAYER,
                children: Some(vec![601]),
                ..Default::default()
            },
        );
        client.set_iface(
            601,
            IfType {
                id: 601,
                layer_id: 600,
                r#type: ComponentType::TYPE_INV,
                iop: [
                    Some("Withdraw 1".into()),
                    Some("Withdraw 5".into()),
                    Some("Withdraw 10".into()),
                    Some("Withdraw All".into()),
                    Some("Withdraw X".into()),
                ],
                ..Default::default()
            },
        );
        client.set_iface_mut(
            601,
            IfTypeMut {
                link_obj_type: Some(vec![2, 0, 3, 0]),
                link_obj_number: Some(vec![10, 0, 1, 0]),
                ..Default::default()
            },
        );
        assert_eq!(accountleveler_bank_state(&client), (2, true));

        client.set_iface_mut(
            601,
            IfTypeMut {
                link_obj_type: Some(vec![0, 0]),
                link_obj_number: Some(vec![0, 0]),
                ..Default::default()
            },
        );
        assert_eq!(accountleveler_bank_state(&client), (0, false));
        client.main_modal_id = -1;
        assert_eq!(accountleveler_bank_state(&client), (0, false));
    }

    #[test]
    fn q4_frame_counters_capture_listener_delivery_and_bank_qualification() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = FrameDeliveryGuard;
        let names = vec!["alice".to_string()];
        configure_frame_delivery(&names);

        frame_dispatch_begin("alice");
        frame_dispatch_end("alice", true);
        let start_at = Instant::now();
        let start = frame_delivery_qualification(start_at, true);
        assert_eq!(start[0]["pending_frame_work_start"], 0);

        frame_dispatch_begin("alice");
        assert!(!frame_delivery_pending_zero());
        frame_dispatch_end("alice", true);
        frame_dispatch_begin("alice");
        frame_dispatch_end("alice", false);
        assert!(frame_delivery_pending_zero());

        let end = frame_delivery_qualification(start_at + Duration::from_secs(1), false);
        assert_eq!(end[0]["observation_attempted_frames"], 2);
        assert_eq!(end[0]["observation_delivered_frames"], 1);
        assert_eq!(end[0]["pending_frame_work"], 0);
        assert_eq!(end[0]["pending_frame_work_high_water"], 1);
        assert_eq!(end[0]["pending_frame_work_total_high_water"], 1);

        {
            let mut delivery = FRAME_DELIVERY.lock().unwrap();
            let counters = delivery
                .as_mut()
                .and_then(|slots| slots.get_mut("alice"))
                .expect("configured account counters");
            counters.visible_bank_rows = Some(2);
            counters.bank_ready = true;
            counters.bank_rows_from_script = Some(27);
            counters.script_bank_ready = true;
        }
        assert_eq!(frame_delivery_bank_rows(&names), Some(27));
        {
            let mut delivery = FRAME_DELIVERY.lock().unwrap();
            delivery
                .as_mut()
                .and_then(|slots| slots.get_mut("alice"))
                .expect("configured account counters")
                .bank_rows_from_script = Some(26);
        }
        assert_eq!(frame_delivery_bank_rows(&names), Some(26));

        let sample = frame_delivery_samples(start_at + Duration::from_secs(2));
        assert_eq!(sample[0]["attempted_frames"], 2);
        assert_eq!(sample[0]["delivered_frames"], 1);
        assert_eq!(sample[0]["pending_frame_work"], 0);
        {
            let mut delivery = FRAME_DELIVERY.lock().unwrap();
            let counters = delivery
                .as_mut()
                .and_then(|slots| slots.get_mut("alice"))
                .expect("configured account counters");
            // Removed before the observation window: 0 frames delivered in
            // the window, 1 over the bot's lifetime, none after removal.
            counters.delivered = 1;
            counters.listener_removed_delivered = Some(1);
            counters.observation_delivered = 0;
        }
        assert_eq!(frame_delivery_removal_stable(&names), Some(true));
        {
            let mut delivery = FRAME_DELIVERY.lock().unwrap();
            delivery
                .as_mut()
                .and_then(|slots| slots.get_mut("alice"))
                .expect("configured account counters")
                .delivered = 2;
        }
        assert_eq!(frame_delivery_removal_stable(&names), Some(false));
        {
            let mut delivery = FRAME_DELIVERY.lock().unwrap();
            let counters = delivery
                .as_mut()
                .and_then(|slots| slots.get_mut("alice"))
                .expect("configured account counters");
            // Removed before any delivery: the listener was never proven live.
            counters.delivered = 0;
            counters.listener_removed_delivered = Some(0);
        }
        assert_eq!(frame_delivery_removal_stable(&names), Some(false));
    }

    #[test]
    fn q4_bank_rows_require_a_matching_full_array_from_every_account() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = FrameDeliveryGuard;
        let names = vec!["alice".to_string(), "bob".to_string()];
        configure_frame_delivery(&names);
        {
            let mut delivery = FRAME_DELIVERY.lock().unwrap();
            let slots = delivery.as_mut().expect("configured account counters");
            for counters in slots.values_mut() {
                counters.visible_bank_rows = Some(2);
                counters.bank_ready = true;
                counters.bank_rows_from_script = Some(27);
                counters.script_bank_ready = true;
            }
        }
        assert_eq!(frame_delivery_bank_rows(&names), Some(27));
        {
            let mut delivery = FRAME_DELIVERY.lock().unwrap();
            delivery
                .as_mut()
                .and_then(|slots| slots.get_mut("bob"))
                .expect("bob's account counters")
                .bank_rows_from_script = Some(26);
        }
        assert_eq!(frame_delivery_bank_rows(&names), None);
    }

    /// The run reads the probe's markers from the frontend's copy of each
    /// poll's script lines, with whatever prefix the log line carries.
    #[test]
    fn q4_script_markers_record_bank_rows_and_listener_removal() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = FrameDeliveryGuard;
        let names = vec!["alice".to_string()];
        configure_frame_delivery(&names);
        collect_script_bank_row("alice", "unrelated line");
        collect_script_bank_row("bob", "MEMAB_BANK_ROWS:1:27");
        collect_script_bank_row("alice", "[script] MEMAB_BANK_ROWS:1:27");
        collect_script_bank_row("alice", "MEMAB_LISTENER_REMOVED");
        let delivery = FRAME_DELIVERY.lock().unwrap();
        let counters = delivery
            .as_ref()
            .and_then(|slots| slots.get("alice"))
            .expect("configured account counters");
        assert_eq!(counters.bank_rows_from_script, Some(27));
        assert!(counters.script_bank_ready);
        assert_eq!(counters.listener_removed_delivered, Some(0));
    }

    #[test]
    fn benchmark_poll_deadline_advances_without_continuous_ui_frames() {
        let _lock = ENV_LOCK.lock().unwrap();
        let mut run = Run::prepare_unseeded(unit_config(1, Workload::Idle), "unit").unwrap();
        let now = Instant::now();
        assert_eq!(run.next_poll_deadline(now), now + SAMPLE_INTERVAL);
        run.last_sample = Some(now - Duration::from_millis(100));
        assert_eq!(
            run.next_poll_deadline(now),
            now + Duration::from_millis(900)
        );
        run.last_sample = Some(now - Duration::from_secs(2));
        assert_eq!(run.next_poll_deadline(now), now);
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn process_cpu_time_is_available_and_monotonic() {
        let before = process_cpu_seconds().expect("process cpu sample");
        let after = process_cpu_seconds().expect("process cpu sample");
        assert!(before.0 >= 0.0 && before.1 >= 0.0);
        assert!(after.0 >= before.0 && after.1 >= before.1);
    }

    #[test]
    fn stable_readiness_discards_the_pre_hop_ready_pulse() {
        let base = Instant::now();
        let mut since = None;
        let mut ready = None;
        update_stable_all_ingame(&mut since, &mut ready, 1, 1, base);
        update_stable_all_ingame(&mut since, &mut ready, 1, 1, base + Duration::from_secs(1));
        assert!(ready.is_none(), "one-second ready pulse must not latch");
        update_stable_all_ingame(
            &mut since,
            &mut ready,
            0,
            1,
            base + Duration::from_millis(1100),
        );
        let settled = base + Duration::from_secs(3);
        update_stable_all_ingame(&mut since, &mut ready, 1, 1, settled);
        update_stable_all_ingame(&mut since, &mut ready, 1, 1, settled + READY_SETTLE);
        assert_eq!(ready, Some(settled));
    }

    #[test]
    fn seeded_idle_qualification_records_seed_completion_not_ingame_readiness() {
        let all_ingame = Instant::now();
        let seeded = all_ingame + Duration::from_secs(7);
        assert_eq!(
            qualification_timestamp(Workload::SeededIdle, all_ingame, seeded),
            seeded
        );
        assert_eq!(
            qualification_timestamp(Workload::Idle, all_ingame, seeded),
            all_ingame
        );
    }

    #[test]
    fn panel_frame_interval_max_resets_at_each_sample() {
        PANEL_FRAME_INTERVAL_MAX_NS.store(0, Relaxed);
        PANEL_FRAME_INTERVAL_MAX_NS.fetch_max(12, Relaxed);
        PANEL_FRAME_INTERVAL_MAX_NS.fetch_max(7, Relaxed);
        assert_eq!(take_panel_frame_interval_max_ns(), 12);
        assert_eq!(take_panel_frame_interval_max_ns(), 0);
    }

    #[test]
    fn parse_n_accepts_campaign_and_legacy_sizes() {
        for n in [1usize, 10, 11, 12, 13, 14, 15, 16, 32, 50, 128] {
            assert_eq!(parse_n(&n.to_string()).unwrap(), n);
        }
    }

    #[test]
    fn parse_n_rejects_invalid() {
        for s in ["0", "2", "49", "51", "", "-1"] {
            assert!(parse_n(s).is_err(), "expected err for {s:?}");
        }
    }

    #[test]
    fn raster_plan_accepts_only_exact_cpu_gpu_compositions() {
        use vault::RasterMode::{Cpu, Gpu};
        assert_eq!(
            parse_raster_plan("gpu,cpu,cpu", 3).unwrap(),
            [Gpu, Cpu, Cpu]
        );
        assert_eq!(parse_raster_plan("cpu", 1).unwrap(), [Cpu]);
        for (value, n) in [
            ("", 1),
            ("cpu", 2),
            ("cpu,gpu", 1),
            ("cpu,", 2),
            ("Cpu,gpu", 2),
            ("cpu, gpu", 2),
            ("off", 1),
        ] {
            assert!(parse_raster_plan(value, n).is_err(), "{value:?}, n={n}");
        }
    }

    #[test]
    fn raster_composition_is_persisted_and_reported_before_warmup() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _env = clear_phase_env();
        let _plan_env = EnvGuard::clear(&["BOT_MEMORY_RASTER_PLAN"]);
        std::env::set_var("BOT_MEMORY_RASTER_PLAN", "gpu,cpu,cpu");
        let mut run = Run::prepare_unseeded(unit_config(3, Workload::Idle), "panel").unwrap();
        let dir = run.vault.parent().unwrap().to_owned();
        let state = crate::local_state::LocalStateService::open_process(
            crate::local_state::StateRoot::new(dir.join("state")),
        );
        let target = crate::profile_vault::VaultTarget::new("memory-profile", &run.vault).unwrap();
        let vault = crate::profile_vault::unlock(
            &state,
            &target,
            &run.pass,
            &crate::profile_vault::UnlockDecisions::default(),
            false,
        )
        .unwrap();
        for (name, expected) in run.names.iter().zip([
            vault::RasterMode::Gpu,
            vault::RasterMode::Cpu,
            vault::RasterMode::Cpu,
        ]) {
            assert_eq!(vault.get(name).unwrap().settings.raster, expected);
        }
        assert!(run.all_ingame.is_none());
        assert!(run.qualification_complete.is_none());
        assert!(run.observing.is_none());

        run.poll(&empty_play()).unwrap();
        let samples = std::fs::read_to_string(dir.join("samples.jsonl")).unwrap();
        let row: serde_json::Value = serde_json::from_str(samples.lines().next().unwrap()).unwrap();
        assert_eq!(row["phase"], "seed");
        assert_eq!(
            row["requested_raster_plan"],
            serde_json::json!(["gpu", "cpu", "cpu"])
        );
        assert!(
            row.get("render_heads").is_none(),
            "requested composition must not invent observed heads"
        );
        drop(run);
        drop(vault);
        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn clear_render_env() -> EnvGuard {
        EnvGuard::clear(&["BOT_MEMORY_SINGLE_RENDERER", "BOT_MEMORY_RENDER_POLICY"])
    }

    #[test]
    fn parse_render_policy_defaults_rotating_all() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = clear_render_env();
        assert_eq!(
            parse_render_policy("panel").unwrap(),
            RenderPolicy::RotatingAll
        );
        assert_eq!(
            parse_render_policy("tui").unwrap(),
            RenderPolicy::RotatingAll
        );
    }

    #[test]
    fn parse_render_policy_legacy_single_renderer() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = clear_render_env();
        std::env::set_var("BOT_MEMORY_SINGLE_RENDERER", "1");
        assert_eq!(
            parse_render_policy("panel").unwrap(),
            RenderPolicy::FixedOne
        );
        assert!(parse_render_policy("tui").is_err());
    }

    #[test]
    fn parse_render_policy_explicit_modes() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = clear_render_env();
        std::env::set_var("BOT_MEMORY_RENDER_POLICY", "focused-one");
        assert_eq!(
            parse_render_policy("panel").unwrap(),
            RenderPolicy::FocusedOne
        );
        std::env::set_var("BOT_MEMORY_RENDER_POLICY", "focused-plus-background");
        assert_eq!(
            parse_render_policy("panel").unwrap(),
            RenderPolicy::FocusedPlusBackground
        );
        std::env::set_var("BOT_MEMORY_RENDER_POLICY", "stress50");
        assert_eq!(
            parse_render_policy("panel").unwrap(),
            RenderPolicy::Stress50
        );
        std::env::set_var("BOT_MEMORY_RENDER_POLICY", "stress50-full");
        assert_eq!(
            parse_render_policy("panel").unwrap(),
            RenderPolicy::Stress50Full
        );
        assert!(parse_render_policy("tui").is_err());
    }

    #[test]
    fn parse_render_policy_rejects_conflict_and_unknown() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = clear_render_env();
        std::env::set_var("BOT_MEMORY_SINGLE_RENDERER", "1");
        std::env::set_var("BOT_MEMORY_RENDER_POLICY", "focused-one");
        assert!(parse_render_policy("panel").is_err());
        std::env::remove_var("BOT_MEMORY_SINGLE_RENDERER");
        std::env::set_var("BOT_MEMORY_RENDER_POLICY", "nope");
        assert!(parse_render_policy("panel").is_err());
    }

    #[test]
    fn prepare_reads_focused_one_policy_and_pins_focus() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_SINGLE_RENDERER",
            "BOT_MEMORY_RENDER_POLICY",
        ]);
        std::env::set_var("BOT_MEMORY_RENDER_POLICY", "focused-one");
        let run = Run::prepare(unit_config(1, Workload::Idle), "panel").expect("prepare");
        assert_eq!(run.render_policy, RenderPolicy::FocusedOne);
        assert!(!run.single_renderer);
        assert_eq!(run.focus_index(), 0);
    }

    #[test]
    fn config_from_env_accepts_n16() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "BOT_MEMORY_N",
            "BOT_MEMORY_WORKLOAD",
            "BOT_MEMORY_WARMUP_S",
            "BOT_MEMORY_OBSERVE_S",
        ]);
        std::env::set_var("BOT_MEMORY_N", "16");
        let cfg = Config::from_env().unwrap().expect("Some");
        assert_eq!(cfg.n, 16);
    }

    #[test]
    fn prepare_background_policy_pins_focus() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_SINGLE_RENDERER",
            "BOT_MEMORY_RENDER_POLICY",
        ]);
        std::env::set_var("BOT_MEMORY_RENDER_POLICY", "focused-plus-background");
        let run = Run::prepare(unit_config(1, Workload::Idle), "panel").expect("prepare");
        assert_eq!(run.render_policy, RenderPolicy::FocusedPlusBackground);
        assert!(!run.single_renderer);
        assert_eq!(run.focus_index(), 0);
    }

    #[test]
    fn prepare_legacy_single_renderer_keeps_flag() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_SINGLE_RENDERER",
            "BOT_MEMORY_RENDER_POLICY",
        ]);
        std::env::set_var("BOT_MEMORY_SINGLE_RENDERER", "1");
        let run = Run::prepare(unit_config(1, Workload::Idle), "panel").expect("prepare");
        assert!(run.single_renderer);
        assert_eq!(run.render_policy, RenderPolicy::FixedOne);
        assert_eq!(run.focus_index(), 0);
    }

    #[test]
    fn prepare_tui_rejects_panel_render_policy() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_SINGLE_RENDERER",
            "BOT_MEMORY_RENDER_POLICY",
        ]);
        std::env::set_var("BOT_MEMORY_RENDER_POLICY", "focused-plus-background");
        let err = match Run::prepare(unit_config(1, Workload::Idle), "tui") {
            Err(e) => e,
            Ok(_) => panic!("expected panel-only error"),
        };
        assert!(
            err.contains("panel frontend"),
            "expected panel-only error, got {err}"
        );
    }

    #[test]
    fn prepare_rejects_sustain_for_non_thiever_scenario() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_SCENARIO",
            "BOT_MEMORY_SUSTAIN",
        ]);
        std::env::set_var("BOT_MEMORY_SCENARIO", "moss_giant_bank_start");
        std::env::set_var("BOT_MEMORY_SUSTAIN", "1");
        let err = match Run::prepare_unseeded(unit_config(1, Workload::Active), "tui") {
            Err(error) => error,
            Ok(_) => panic!("expected non-thiever sustain error"),
        };
        assert_eq!(
            err,
            "BOT_MEMORY_SUSTAIN=1 requires the active thiever scenario"
        );
    }

    #[test]
    fn config_from_env_none_without_bot_memory_n() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "BOT_MEMORY_N",
            "BOT_MEMORY_WORKLOAD",
            "BOT_MEMORY_WARMUP_S",
            "BOT_MEMORY_OBSERVE_S",
        ]);
        assert_eq!(Config::from_env().unwrap(), None);
    }

    #[test]
    fn config_from_env_rejects_invalid_n() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "BOT_MEMORY_N",
            "BOT_MEMORY_WORKLOAD",
            "BOT_MEMORY_WARMUP_S",
            "BOT_MEMORY_OBSERVE_S",
        ]);
        std::env::set_var("BOT_MEMORY_N", "2");
        assert!(Config::from_env().is_err());
    }

    #[test]
    fn config_from_env_rejects_invalid_workload() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "BOT_MEMORY_N",
            "BOT_MEMORY_WORKLOAD",
            "BOT_MEMORY_WARMUP_S",
            "BOT_MEMORY_OBSERVE_S",
        ]);
        std::env::set_var("BOT_MEMORY_N", "1");
        std::env::set_var("BOT_MEMORY_WORKLOAD", "sprint");
        assert!(Config::from_env().is_err());
    }

    #[test]
    fn config_from_env_rejects_zero_durations() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "BOT_MEMORY_N",
            "BOT_MEMORY_WORKLOAD",
            "BOT_MEMORY_WARMUP_S",
            "BOT_MEMORY_OBSERVE_S",
            "BOT_MEMORY_TEARDOWN_S",
        ]);
        std::env::set_var("BOT_MEMORY_N", "1");
        std::env::set_var("BOT_MEMORY_WARMUP_S", "0");
        assert!(Config::from_env().is_err());
        std::env::remove_var("BOT_MEMORY_WARMUP_S");
        std::env::set_var("BOT_MEMORY_OBSERVE_S", "0");
        assert!(Config::from_env().is_err());
        std::env::remove_var("BOT_MEMORY_OBSERVE_S");
        std::env::set_var("BOT_MEMORY_TEARDOWN_S", "0");
        assert!(Config::from_env().is_err());
    }

    #[test]
    fn config_from_env_defaults_idle_and_durations() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "BOT_MEMORY_N",
            "BOT_MEMORY_WORKLOAD",
            "BOT_MEMORY_WARMUP_S",
            "BOT_MEMORY_OBSERVE_S",
            "BOT_MEMORY_TEARDOWN_S",
        ]);
        std::env::set_var("BOT_MEMORY_N", "32");
        let cfg = Config::from_env().unwrap().expect("Some");
        assert_eq!(cfg.n, 32);
        assert_eq!(cfg.workload, Workload::Idle);
        assert_eq!(cfg.warmup.as_secs(), 120);
        assert_eq!(cfg.observe.as_secs(), 600);
        assert_eq!(cfg.teardown.as_secs(), 60);
    }

    const GLIBC_MALLOC_INFO_TWO_ARENAS: &str = r#"
<malloc version="1">
<heap nr="0">
<sizes>
</sizes>
<total type="fast" count="2" size="32"/>
<total type="rest" count="1" size="68"/>
<system type="current" size="256"/>
<system type="max" size="256"/>
<aspace type="total" size="4096"/>
<aspace type="mprotect" size="256"/>
</heap>
<heap nr="1">
<sizes>
</sizes>
<total type="fast" count="3" size="48"/>
<total type="rest" count="1" size="80"/>
<system type="current" size="512"/>
<system type="max" size="512"/>
<aspace type="total" size="8192"/>
<aspace type="mprotect" size="512"/>
</heap>
<total type="fast" count="5" size="80"/>
<total type="rest" count="2" size="148"/>
<total type="mmap" count="7" size="700"/>
<system type="current" size="768"/>
<system type="max" size="768"/>
<aspace type="total" size="12288"/>
<aspace type="mprotect" size="768"/>
</malloc>
"#;

    #[test]
    fn glibc_malloc_info_sums_every_arena_and_keeps_mmap_separate() {
        let stats =
            parse_glibc_malloc_info(GLIBC_MALLOC_INFO_TWO_ARENAS).expect("valid malloc_info");
        assert_eq!(
            stats,
            GlibcAllocatorStats {
                arena_count: 2,
                arena_in_use_bytes: 540,
                arena_free_bytes: 228,
                fastbin_free_bytes: Some(80),
                arena_system_bytes: 768,
                arena_aspace_total_bytes: 12_288,
                arena_aspace_mprotect_bytes: 768,
                mmap_bytes: 700,
                mmap_regions: 7,
            }
        );

        let receipt = stats.to_json();
        assert_eq!(receipt["source"], GLIBC_ALLOCATOR_SOURCE);
        assert!(receipt["coverage"]
            .as_str()
            .expect("coverage text")
            .contains("All glibc arenas"));
        assert_eq!(receipt["glibc_arena_in_use_bytes"], 540);
        assert_eq!(receipt["glibc_arena_free_bytes"], 228);
        assert_eq!(receipt["glibc_fastbin_free_bytes"], 80);
        assert_eq!(receipt["glibc_arena_system_bytes"], 768);
        assert_eq!(receipt["glibc_arena_aspace_total_bytes"], 12_288);
        assert_eq!(receipt["glibc_mmap_bytes"], 700);
        assert_eq!(receipt["glibc_mmap_regions"], 7);
        assert!(receipt.get("rss_bytes").is_none());
        assert!(receipt.get("rust_allocated_bytes").is_none());
        assert!(receipt.get("total_bytes").is_none());
    }

    #[test]
    fn glibc_malloc_info_accepts_the_complete_no_fastbins_schema() {
        let mut xml = String::with_capacity(GLIBC_MALLOC_INFO_TWO_ARENAS.len());
        for line in GLIBC_MALLOC_INFO_TWO_ARENAS
            .lines()
            .filter(|line| !line.contains("<total type=\"fast\""))
        {
            xml.push_str(line);
            xml.push('\n');
        }
        let stats = parse_glibc_malloc_info(&xml).expect("complete no-fastbins malloc_info");
        assert_eq!(stats.arena_count, 2);
        assert_eq!(stats.arena_free_bytes, 148);
        assert_eq!(stats.fastbin_free_bytes, None);
        assert_eq!(stats.arena_in_use_bytes, 620);
        assert_eq!(stats.mmap_bytes, 700);
        assert_eq!(stats.mmap_regions, 7);
        assert!(stats.to_json()["glibc_fastbin_free_bytes"].is_null());
    }

    #[test]
    fn glibc_malloc_info_rejects_missing_or_inconsistent_totals() {
        let missing_mmap = GLIBC_MALLOC_INFO_TWO_ARENAS
            .replace("<total type=\"mmap\" count=\"7\" size=\"700\"/>", "");
        assert!(parse_glibc_malloc_info(&missing_mmap).is_none());

        let missing_root_fast = GLIBC_MALLOC_INFO_TWO_ARENAS
            .replace("<total type=\"fast\" count=\"5\" size=\"80\"/>", "");
        assert!(parse_glibc_malloc_info(&missing_root_fast).is_none());

        let missing_heap_fast = GLIBC_MALLOC_INFO_TWO_ARENAS.replacen(
            "<total type=\"fast\"",
            "<total type=\"unexpected-fast\"",
            1,
        );
        assert!(parse_glibc_malloc_info(&missing_heap_fast).is_none());

        let free_exceeds_system = GLIBC_MALLOC_INFO_TWO_ARENAS.replace(
            "<system type=\"current\" size=\"768\"/>",
            "<system type=\"current\" size=\"100\"/>",
        );
        assert!(parse_glibc_malloc_info(&free_exceeds_system).is_none());
    }

    #[test]
    fn macos_allocator_serialization_labels_zone_scope() {
        let receipt = MacosAllocatorStats {
            in_use_bytes: 123,
            allocated_bytes: 456,
        }
        .to_json();
        assert_eq!(receipt["source"], MACOS_ALLOCATOR_SOURCE);
        assert!(receipt["coverage"]
            .as_str()
            .expect("coverage text")
            .contains("all registered malloc zones"));
        assert_eq!(receipt["malloc_zone_in_use_bytes"], 123);
        assert_eq!(receipt["malloc_zone_allocated_bytes"], 456);
        assert!(receipt.get("glibc_mmap_bytes").is_none());
    }

    #[test]
    fn macos_allocator_sampler_calls_native_sampler() {
        #[cfg(target_os = "macos")]
        {
            let sample = macos_native_allocator_sample().expect("macOS allocator sample");
            assert_eq!(sample["source"], MACOS_ALLOCATOR_SOURCE);
            assert!(sample["malloc_zone_in_use_bytes"].as_u64().is_some());
            assert!(sample["malloc_zone_allocated_bytes"].as_u64().is_some());
        }
        #[cfg(not(target_os = "macos"))]
        eprintln!("SKIP: the macOS allocator sampler requires macOS");
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn glibc_sampler_observes_a_retained_native_allocation() {
        const REQUEST_BYTES: usize = 1024 * 1024;
        // SAFETY: malloc returns storage suitable for arbitrary byte writes;
        // it is freed exactly once after the sample.
        let allocation = unsafe { libc::malloc(REQUEST_BYTES) };
        assert!(!allocation.is_null(), "native allocation failed");
        // SAFETY: the retained block is REQUEST_BYTES long.
        unsafe { std::ptr::write_bytes(allocation.cast::<u8>(), 0xa5, REQUEST_BYTES) };

        let receipt = native_allocator_sample().expect("glibc allocator sample");
        assert_eq!(receipt["source"], GLIBC_ALLOCATOR_SOURCE);
        let arena_in_use = receipt["glibc_arena_in_use_bytes"]
            .as_u64()
            .expect("arena-in-use value");
        let mmap_bytes = receipt["glibc_mmap_bytes"].as_u64().expect("mmap value");
        assert!(
            arena_in_use + mmap_bytes >= REQUEST_BYTES as u64,
            "retained allocation should be represented in arena or mmap bytes"
        );
        assert!(receipt["glibc_arena_count"].as_u64().unwrap() > 0);
        assert!(
            receipt["glibc_arena_system_bytes"].as_u64().unwrap()
                >= receipt["glibc_arena_free_bytes"].as_u64().unwrap()
        );

        // SAFETY: allocation is the live pointer returned by malloc above.
        unsafe { libc::free(allocation) };
    }

    #[test]
    fn sample_json_has_sibling_metric_fields_not_one_sum() {
        let sample = Sample {
            frontend: "unit".into(),
            n: 1,
            workload: Workload::Idle,
            elapsed_s: 1.5,
            phase: "observe".into(),
            ready: 1,
            active: 0,
            resident_bytes: Some(100),
            peak_resident_bytes: Some(200),
            rust_allocations: Some(3),
            rust_allocated_bytes: Some(40),
            rust_live_bytes: Some(30),
            snapshot_inflight_bytes: Some(10),
            snapshot_inflight_capacity: Some(20),
            v8_used_bytes: Some(50),
            v8_total_bytes: Some(60),
            gpu_tracked_bytes: Some(70),
            native_allocator: Some(
                GlibcAllocatorStats {
                    arena_count: 2,
                    arena_in_use_bytes: 540,
                    arena_free_bytes: 228,
                    fastbin_free_bytes: Some(80),
                    arena_system_bytes: 768,
                    arena_aspace_total_bytes: 12_288,
                    arena_aspace_mprotect_bytes: 768,
                    mmap_bytes: 700,
                    mmap_regions: 7,
                }
                .to_json(),
            ),
        };
        let v = sample.to_json();
        let obj = v.as_object().expect("object");
        for key in [
            "frontend",
            "n",
            "workload",
            "elapsed_s",
            "phase",
            "ready",
            "active",
            "resident_bytes",
            "peak_resident_bytes",
            "rust_allocations",
            "rust_allocated_bytes",
            "rust_live_bytes",
            "snapshot_inflight_bytes",
            "snapshot_inflight_capacity",
            "v8_used_bytes",
            "v8_total_bytes",
            "gpu_tracked_bytes",
            "native_allocator",
        ] {
            assert!(obj.contains_key(key), "missing sibling field {key}");
        }
        assert_eq!(obj["native_allocator"]["glibc_arena_in_use_bytes"], 540);
        // Not one summed byte count: the distinct metric keys stay separate.
        assert!(obj.get("total_bytes").is_none());
        assert!(obj.get("bytes").is_none());
        assert_ne!(
            obj.get("resident_bytes").and_then(|x| x.as_u64()),
            obj.get("peak_resident_bytes").and_then(|x| x.as_u64())
        );
        assert_ne!(
            obj.get("rust_live_bytes").and_then(|x| x.as_u64()),
            obj.get("resident_bytes").and_then(|x| x.as_u64())
        );
    }

    #[test]
    fn sample_json_nulls_missing_components_not_zero() {
        let sample = Sample {
            frontend: "unit".into(),
            n: 1,
            workload: Workload::Active,
            elapsed_s: 0.0,
            phase: "seed".into(),
            ready: 0,
            active: 0,
            resident_bytes: None,
            peak_resident_bytes: None,
            rust_allocations: None,
            rust_allocated_bytes: None,
            rust_live_bytes: None,
            snapshot_inflight_bytes: None,
            snapshot_inflight_capacity: None,
            v8_used_bytes: None,
            v8_total_bytes: None,
            gpu_tracked_bytes: None,
            native_allocator: None,
        };
        let v = sample.to_json();
        let obj = v.as_object().expect("object");
        for key in [
            "resident_bytes",
            "peak_resident_bytes",
            "rust_allocations",
            "rust_allocated_bytes",
            "rust_live_bytes",
            "snapshot_inflight_bytes",
            "snapshot_inflight_capacity",
            "v8_used_bytes",
            "v8_total_bytes",
            "gpu_tracked_bytes",
            "native_allocator",
        ] {
            assert!(obj.get(key).unwrap().is_null(), "{key} should be null");
        }
    }

    fn unit_config(n: usize, workload: Workload) -> Config {
        Config {
            n,
            workload,
            warmup: Duration::from_secs(1),
            observe: Duration::from_secs(1),
            teardown: Duration::from_secs(1),
        }
    }

    fn phase_fleet(rule: PhaseRule, food: Option<i32>) -> GameplayPhases {
        let mut phases = GameplayPhases {
            rule,
            food_item_id: phase_food_item_id(rule, None),
            slots: ["alice", "bob"]
                .into_iter()
                .map(|name| (name.to_string(), PhaseObservation::default()))
                .collect(),
        };
        for slot in phases.slots.values_mut() {
            slot.observe(rule, 100, true, rule != PhaseRule::Idle, food, false);
        }
        phases.arm();
        phases
    }

    fn clear_phase_env() -> EnvGuard {
        EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_SCENARIO",
            "BOT_MEMORY_SUSTAIN",
            "BOT_MEMORY_DIAGNOSTICS",
            "BOT_MEMORY_SINGLE_RENDERER",
            "BOT_MEMORY_RENDER_POLICY",
        ])
    }

    fn empty_play() -> Play {
        crate::run_with_io(
            &crate::PlayOptions {
                host: "127.0.0.1".into(),
                transport: crate::Transport::Tcp,
                port: 43594,
                cache_dir: "/tmp".into(),
                lowmem: true,
                mainland: false,
            },
            vec![],
            |_| (None, None),
            |_, _, _| {},
        )
    }

    fn phase_poll_run(warmup: Duration) -> (Run, Play, String) {
        let mut run = Run::prepare_unseeded(unit_config(1, Workload::Idle), "unit").unwrap();
        let name = run.names[0].clone();
        let play = empty_play();
        run.names.clear();
        run.config.n = 0;
        run.config.workload = Workload::Active;
        run.config.warmup = warmup;
        run.all_ready_since = Some(Instant::now() - READY_SETTLE - Duration::from_secs(1));
        {
            let mut phases = run.gameplay_phases.lock().unwrap();
            let rule = PhaseRule::Thiever { initial_food: 10 };
            phases.rule = rule;
            phases.food_item_id = phase_food_item_id(rule, None);
            phases
                .slots
                .get_mut(&name)
                .unwrap()
                .observe(rule, 100, true, true, Some(10), false);
        }
        (run, play, name)
    }

    #[test]
    fn wall_clock_warmup_controls_window_after_every_bot_reaches_floor_ticks() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _env = clear_phase_env();
        for (warmup, ticks) in [(Duration::from_secs(10), 16), (Duration::from_secs(5), 8)] {
            assert_eq!(warmup_game_ticks(warmup), ticks);
            let (mut run, play, name) = phase_poll_run(warmup);
            {
                let mut phases = run.gameplay_phases.lock().unwrap();
                let rule = phases.rule;
                let alice = phases.slots.get_mut(&name).unwrap();
                alice.warmup_start_tick = Some(100);
                alice.observe(rule, 100 + ticks, true, true, Some(10), false);
                let bob = phases.slots.entry("bob".into()).or_default();
                bob.observe(rule, 100, true, true, Some(10), false);
                bob.warmup_start_tick = Some(100);
                bob.observe(rule, 100 + ticks - 1, true, true, Some(10), false);
            }
            run.qualification_complete = Some(Instant::now() - warmup - Duration::from_millis(1));
            run.poll(&play).unwrap();
            assert!(
                run.observing.is_none(),
                "one bot below the tick floor must block the window"
            );

            run.gameplay_phases
                .lock()
                .unwrap()
                .slots
                .get_mut("bob")
                .unwrap()
                .observe(
                    PhaseRule::Thiever { initial_food: 10 },
                    100 + ticks,
                    true,
                    true,
                    Some(10),
                    false,
                );
            run.qualification_complete = Some(Instant::now() - Duration::from_secs(1));
            run.poll(&play).unwrap();
            assert!(
                run.observing.is_none(),
                "the wall-clock warmup must still control the start"
            );

            run.qualification_complete = Some(Instant::now() - warmup - Duration::from_millis(1));
            run.poll(&play).unwrap();
            assert!(
                run.observing.is_some(),
                "all bots at the floor and the wall-clock warmup must start observation"
            );
        }
    }

    #[test]
    fn poll_arms_thiever_phase_at_qualification() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _env = clear_phase_env();
        let (mut run, play, name) = phase_poll_run(Duration::from_secs(1));
        run.poll(&play).unwrap();
        assert!(run.qualification_complete.is_some());
        assert_eq!(
            run.gameplay_phases.lock().unwrap().slots[&name].warmup_start_tick,
            Some(100)
        );
    }

    #[test]
    fn poll_waits_for_thiever_phase_before_observing() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _env = clear_phase_env();
        let (mut run, play, _) = phase_poll_run(Duration::from_secs(1));
        run.poll(&play).unwrap();
        assert!(run.qualification_complete.is_some());
        run.qualification_complete = Some(Instant::now() - Duration::from_secs(2));
        run.poll(&play).unwrap();
        assert!(run.observing.is_none());
    }

    #[test]
    fn qualified_fleet_that_never_reaches_phase_times_out_by_name() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _env = clear_phase_env();
        let (mut run, play, _) = phase_poll_run(Duration::from_secs(1));
        run.poll(&play).unwrap();
        assert!(run.qualification_complete.is_some());
        assert!(!run
            .gameplay_phases
            .lock()
            .unwrap()
            .ready(warmup_game_ticks(run.config.warmup))
            .unwrap());
        run.started = Instant::now() - Duration::from_secs(1801);
        assert_eq!(
            run.poll(&play).unwrap_err(),
            "phase_not_reached:qualification_timeout"
        );
    }

    #[test]
    fn ungated_moss_giant_records_food_and_other_scenarios_remain_null() {
        let _lock = ENV_LOCK.lock().unwrap();
        let mut client = Client::new(client::client::ClientConfig {
            host: "127.0.0.1".into(),
            port: 43594,
            cache_dir: "/tmp".into(),
            members: true,
            lowmem: false,
        });
        client.ingame = true;
        client.scene_state = 2;
        client.bump_gens(ServerProt::PLAYER_INFO);
        client.set_iface(
            500,
            IfType {
                id: 500,
                r#type: ComponentType::TYPE_INV,
                ..IfType::default()
            },
        );
        client.set_iface_mut(
            500,
            IfTypeMut {
                link_obj_type: Some(vec![LOBSTER_OBJ_ID + 1]),
                link_obj_number: Some(vec![10]),
                ..IfTypeMut::default()
            },
        );

        let previous = GAMEPLAY_PHASES.lock().unwrap().take();
        for (scenario, expected_food) in [("moss_giant_bank_start", Some(10)), ("duel_arena", None)]
        {
            let rule = PhaseRule::select(Workload::Active, Some(scenario), false);
            assert_eq!(rule, PhaseRule::Ungated);
            let phases = Arc::new(Mutex::new(GameplayPhases {
                rule,
                food_item_id: phase_food_item_id(rule, Some(scenario)),
                slots: HashMap::from([(
                    scenario.to_string(),
                    PhaseObservation {
                        inventory_component: Some(500),
                        ..PhaseObservation::default()
                    },
                )]),
            }));
            *GAMEPLAY_PHASES.lock().unwrap() = Some(Arc::clone(&phases));
            observe_gameplay_phase(&client, scenario, false);

            let mut row = serde_json::json!({"slots": [{"name": scenario}]});
            phases.lock().unwrap().record(&mut row, 0);
            assert_eq!(row["phase_gated"], false);
            assert_eq!(row["gameplay_phase_rule"], "phase not gated");
            assert_eq!(row["slots"][0]["gameplay_phase"]["gated"], false);
            let food = &row["slots"][0]["gameplay_phase"]["food"];
            if let Some(expected_food) = expected_food {
                assert_eq!(food.as_i64(), Some(i64::from(expected_food)));
            } else {
                assert!(food.is_null());
            }
        }
        *GAMEPLAY_PHASES.lock().unwrap() = previous;
    }

    #[test]
    fn idle_game_tick_warmup_includes_the_existing_readiness_settle_hold() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _env = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
        let mut run = Run::prepare_unseeded(unit_config(1, Workload::Idle), "unit").unwrap();
        let now = Instant::now();
        let name = run.names[0].clone();
        let observe = |run: &Run, tick| {
            let mut phases = run.gameplay_phases.lock().unwrap();
            phases.slots.get_mut(&name).unwrap().observe(
                PhaseRule::Idle,
                tick,
                true,
                false,
                None,
                false,
            );
        };
        observe(&run, 100);
        run.observe_readiness(1, now);
        observe(&run, 104);
        run.observe_readiness(1, now + READY_SETTLE);
        assert_eq!(run.all_ingame, Some(now));
        assert!(run
            .gameplay_phases
            .lock()
            .unwrap()
            .ready(warmup_game_ticks(run.config.warmup))
            .unwrap());
        assert_eq!(
            run.gameplay_phases.lock().unwrap().slots[&name].warmup_start_tick,
            Some(100)
        );

        run.observe_readiness(0, now + READY_SETTLE);
        observe(&run, 106);
        run.observe_readiness(1, now + READY_SETTLE);
        assert_eq!(
            run.gameplay_phases.lock().unwrap().slots[&name].warmup_start_tick,
            Some(106)
        );
    }

    #[test]
    fn initial_thiever_phase_requires_every_bots_observed_game_ticks() {
        let rule = PhaseRule::Thiever { initial_food: 4 };
        let mut phases = phase_fleet(rule, Some(4));
        let ticks = warmup_game_ticks(Duration::from_secs(10));
        assert_eq!(ticks, 16);
        assert!(!phases.ready(ticks).unwrap());
        for tick in 101..=116 {
            phases
                .slots
                .get_mut("alice")
                .unwrap()
                .observe(rule, tick, true, true, Some(4), false);
            // Arbitrarily many client frames do not advance bob's game clock.
            for _ in 0..20 {
                phases
                    .slots
                    .get_mut("bob")
                    .unwrap()
                    .observe(rule, 100, true, true, Some(4), false);
            }
            assert!(!phases.ready(ticks).unwrap());
        }
        phases
            .slots
            .get_mut("bob")
            .unwrap()
            .observe(rule, 116, true, true, Some(4), false);
        assert!(phases.ready(ticks).unwrap());
        let mut record = serde_json::json!({"slots": [{"name": "alice"}, {"name": "bob"}]});
        phases.record(&mut record, ticks);
        assert_eq!(record["phase_gated"], true);
        for slot in record["slots"].as_array().unwrap() {
            assert_eq!(slot["gameplay_phase"]["phase"], rule.name());
            assert_eq!(slot["gameplay_phase"]["food"], 4);
            assert_eq!(slot["gameplay_phase"]["bank_open"], false);
            assert_eq!(slot["gameplay_phase"]["observed_game_tick"], 116);
            assert_eq!(slot["gameplay_phase"]["warmup_game_ticks"], 16);
        }
    }

    #[test]
    fn thiever_first_bank_before_or_at_window_start_fails_by_name() {
        let rule = PhaseRule::Thiever { initial_food: 4 };
        for (food, bank_open) in [(Some(3), false), (Some(22), false), (Some(4), true)] {
            for tick in [105, 116] {
                let mut phases = phase_fleet(rule, Some(4));
                phases.slots.get_mut("alice").unwrap().observe(
                    rule,
                    116,
                    true,
                    true,
                    Some(4),
                    false,
                );
                let bob = phases.slots.get_mut("bob").unwrap();
                bob.observe(rule, tick, true, true, food, bank_open);
                // A completed bank or a later matching pack never clears history.
                bob.observe(rule, 118, true, true, Some(4), false);
                assert_eq!(
                    phases.ready(16).unwrap_err(),
                    format!("phase_missed:thiever_first_bank:bob:tick={tick}")
                );
            }
        }
    }

    #[test]
    fn ordinary_thiever_also_refuses_consumed_initial_food() {
        let rule = PhaseRule::select(Workload::Active, Some("thiever"), false);
        assert_eq!(rule, PhaseRule::Thiever { initial_food: 10 });
        let mut phases = phase_fleet(rule, Some(10));
        phases
            .slots
            .get_mut("bob")
            .unwrap()
            .observe(rule, 116, true, true, Some(9), false);
        assert_eq!(
            phases.ready(16).unwrap_err(),
            "phase_missed:thiever_initial_food_changed:bob:tick=116"
        );
    }

    #[test]
    fn idle_phase_needs_game_ticks_and_never_admits_a_script() {
        let mut phases = phase_fleet(PhaseRule::Idle, None);
        assert!(!phases.ready(2).unwrap());
        for slot in phases.slots.values_mut() {
            slot.observe(PhaseRule::Idle, 102, true, false, None, false);
        }
        assert!(phases.ready(2).unwrap());
        phases
            .slots
            .get_mut("bob")
            .unwrap()
            .observe(PhaseRule::Idle, 102, true, true, None, false);
        assert_eq!(
            phases.ready(2).unwrap_err(),
            "phase_missed:idle_script_started:bob:tick=102"
        );
    }

    #[test]
    fn missing_phase_facts_do_not_qualify_and_manual_scenarios_are_explicitly_ungated() {
        let rule = PhaseRule::Thiever { initial_food: 4 };
        let mut phases = phase_fleet(rule, None);
        for slot in phases.slots.values_mut() {
            slot.observe(rule, 116, true, true, None, false);
        }
        assert!(!phases.ready(16).unwrap());
        for scenario in ["moss_giant_bank_start", "duel_arena", "gatherer"] {
            assert_eq!(
                PhaseRule::select(Workload::Active, Some(scenario), false),
                PhaseRule::Ungated
            );
            let mut record = serde_json::json!({"slots": [{"name": "alice"}]});
            let phases = phase_fleet(PhaseRule::Ungated, None);
            phases.record(&mut record, 17);
            assert_eq!(record["phase_gated"], false);
            assert_eq!(
                record["slots"][0]["gameplay_phase"]["phase"],
                "phase not gated"
            );
        }
    }

    #[test]
    fn observe_start_record_and_phase_timeout_use_the_run_seam() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _env = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
        let mut run = Run::prepare_unseeded(unit_config(1, Workload::Idle), "unit").unwrap();
        let play = crate::run_with_io(
            &crate::PlayOptions {
                host: "127.0.0.1".into(),
                transport: crate::Transport::Tcp,
                port: 43594,
                cache_dir: "/tmp".into(),
                lowmem: true,
                mainland: false,
            },
            vec![],
            |_| (None, None),
            |_, _, _| {},
        );
        {
            let mut phases = run.gameplay_phases.lock().unwrap();
            let rule = PhaseRule::Thiever { initial_food: 4 };
            phases.rule = rule;
            let slot = phases.slots.get_mut(&run.names[0]).unwrap();
            slot.observe(rule, 100, true, true, Some(4), false);
            slot.warmup_start_tick = Some(100);
            slot.observe(rule, 102, true, true, Some(4), false);
        }
        run.write_qualification(&play, "observe-start").unwrap();
        let path = run
            .vault
            .parent()
            .unwrap()
            .join("samples.qualification.jsonl");
        let record: serde_json::Value =
            serde_json::from_str(std::fs::read_to_string(path).unwrap().trim()).unwrap();
        assert_eq!(record["phase_gated"], true);
        assert_eq!(record["slots"][0]["gameplay_phase"]["food"], 4);
        {
            let mut phases = run.gameplay_phases.lock().unwrap();
            let rule = phases.rule;
            phases.slots.get_mut(&run.names[0]).unwrap().observe(
                rule,
                102,
                true,
                true,
                Some(22),
                true,
            );
        }
        let error = run.write_qualification(&play, "observe-start").unwrap_err();
        assert!(
            error.starts_with("phase_missed:thiever_first_bank:"),
            "{error}"
        );
        run.gameplay_phases.lock().unwrap().rule = PhaseRule::Idle;
        run.gameplay_phases
            .lock()
            .unwrap()
            .slots
            .values_mut()
            .for_each(|slot| *slot = PhaseObservation::default());
        run.started = Instant::now() - Duration::from_secs(1801);
        assert_eq!(
            run.poll(&play).unwrap_err(),
            "phase_not_reached:qualification_timeout"
        );
    }

    #[test]
    fn fleet_copy_hold_blocks_memory_benchmark_in_both_loadout_modes() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _iso = script::IsolatedEnv::enter("memory-benchmark-copy-hold");
        let _env = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_SUSTAIN",
            "BOT_MEMORY_SINGLE_RENDERER",
            "BOT_MEMORY_RENDER_POLICY",
        ]);
        let mut run = Run::prepare_unseeded(unit_config(1, Workload::Idle), "unit").unwrap();
        let source = crate::external_loader::default_frozen_source();
        let local_state = crate::local_state::LocalStateService::open_process(
            crate::local_state::StateRoot::new(_iso.dir.join("state")),
        );
        let mut library = script_js::JsLibrary::with_cache(
            local_state.catalogue_references(),
            _iso.dir.join("js-cache"),
        );
        library.load(&source).unwrap();
        let lookup = source.display().to_string();
        library
            .ensure_js(script::ScriptSource::File, &lookup)
            .unwrap();
        let card = library
            .get(script::ScriptSource::File, &lookup)
            .unwrap()
            .clone();
        run.card = Some(ScriptCard {
            catalog: Some(crate::script_runtime::js_start_card(
                card.name,
                card.js,
                card.checked,
                vec![],
            )),
            bag: Arc::new(serde_json::Map::new()),
            loadouts: Arc::from(Vec::<api::loadout::Loadout>::new()),
        });
        run.scenario_name = Some("thiever".into());
        for sustain in ["0", "1"] {
            std::env::set_var("BOT_MEMORY_SUSTAIN", sustain);
            let mut play = crate::run_with_io(
                &crate::PlayOptions {
                    host: "127.0.0.1".into(),
                    transport: crate::Transport::Tcp,
                    port: 43594,
                    cache_dir: "/tmp".into(),
                    lowmem: true,
                    mainland: false,
                },
                vec![],
                |_| (None, None),
                |_, _, _| {},
            );
            let name = &run.names[0];
            play.attach_arm(name, crate::SlotArm::new(1, false));
            let hold = play.hold_script_starts("waiting for settings copy confirmation".into());
            for _ in 0..3 {
                run.start_script(&play, name).unwrap();
                assert_eq!(
                    play.script_state(name),
                    script::RunState::Idle,
                    "memory Start must remain held, sustain={sustain}"
                );
            }
            drop(hold);
            run.start_script(&play, name).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while play.script_state(name) != script::RunState::Running {
                assert!(Instant::now() < deadline, "memory Start did not resume");
                play.pump_script_lifecycle(name);
                std::thread::yield_now();
            }
            assert_eq!(play.script_last_error(name), None);
        }
    }

    #[test]
    fn prepare_idle_mints_n_names_vault_under_temp_no_card() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_SINGLE_RENDERER",
            "BOT_MEMORY_RENDER_POLICY",
        ]);
        std::env::set_var("BOT_MEMORY_RENDER_POLICY", "stress50");
        let state_root = std::env::temp_dir().join(format!(
            "274bot-memory-profile-state-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&state_root);
        let service = crate::local_state::LocalStateService::open_process(
            crate::local_state::StateRoot::new(state_root.clone()),
        );
        let server = "memory-profile-test";
        let run = Run::prepare_unseeded_with_state(
            unit_config(2, Workload::Idle),
            "panel",
            Arc::clone(&service),
            server,
        )
        .expect("idle prepare");
        assert_eq!(run.names.len(), 2);
        assert!(
            run.vault.starts_with(std::env::temp_dir()),
            "vault {:?} not under temp",
            run.vault
        );
        assert!(!run.has_script_card(), "idle must not load a script card");
        let idx = run.focus_index();
        assert!(
            idx < run.names.len(),
            "focus_index {idx} out of 0..{}",
            run.names.len()
        );

        let (bytes, _) = vault::read_file(&run.vault).expect("read prepared vault");
        let (key, opened) = vault::authenticate(&bytes, &run.pass).expect("authenticate vault");
        let credentials = match opened {
            vault::Opened::Sealed {
                binding,
                credentials,
            } => {
                assert_eq!(binding.server(), server);
                assert_eq!(binding.component(), "vault");
                credentials
            }
            vault::Opened::Legacy(_) => panic!("benchmark vault must be credential-only"),
        };
        assert_eq!(credentials.len(), run.names.len());
        drop((key, credentials));

        let target = crate::profile_vault::VaultTarget::new(server, &run.vault)
            .expect("benchmark vault target");
        let unlocked = crate::profile_vault::unlock(
            &service,
            &target,
            &run.pass,
            &crate::profile_vault::UnlockDecisions::default(),
            false,
        )
        .expect("unlock benchmark vault with its separate StateRoot");
        for (index, name) in run.names.iter().enumerate() {
            let profile = unlocked.get(name).expect("joined benchmark profile");
            assert!(profile.settings.auto_login);
            assert!(profile.settings.lowmem);
            assert_eq!(
                profile.settings.raster,
                if index == 0 {
                    vault::RasterMode::Gpu
                } else {
                    vault::RasterMode::Off
                }
            );
        }
        drop(unlocked);
        drop(service);
        let _ = std::fs::remove_dir_all(state_root);
    }

    #[test]
    fn seed_runners_share_world_but_keep_independent_state() {
        let world = Arc::new(nav_planner::world::NavWorld::from_parts(
            nav_planner::collision::WorldCollision {
                origin: api::snapshot::WorldTile {
                    x: 0,
                    z: 0,
                    level: 0,
                },
                width: 1,
                height: 1,
                walk: vec![0; 4],
                blocked: vec![0],
                flags: None,
            },
            Default::default(),
            vec![],
        ));
        let mut a = seed_runner(seeded_idle_scenario(), "seed_a", Some(world.clone()), false);
        let b = seed_runner(seeded_idle_scenario(), "seed_b", Some(world.clone()), false);
        assert_eq!(
            Arc::strong_count(&world),
            3,
            "both runners must retain the injected world"
        );
        assert_eq!(a.runner.profile_name(), "seed_a");
        assert_eq!(b.runner.profile_name(), "seed_b");
        a.started = true;
        assert!(!b.started);
        drop(a);
        assert_eq!(Arc::strong_count(&world), 2);
        drop(b);
        assert_eq!(Arc::strong_count(&world), 1);
    }

    #[test]
    fn bind_seed_nav_from_play_preserves_arc_identity() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_N",
            "BOT_MEMORY_WORKLOAD",
        ]);
        let world = Arc::new(nav_planner::world::NavWorld::from_parts(
            nav_planner::collision::WorldCollision {
                origin: api::snapshot::WorldTile {
                    x: 0,
                    z: 0,
                    level: 0,
                },
                width: 1,
                height: 1,
                walk: vec![0; 4],
                blocked: vec![0],
                flags: None,
            },
            Default::default(),
            vec![],
        ));
        let run = Run::prepare_unseeded(unit_config(2, Workload::SeededIdle), "unit")
            .expect("unseeded prepare");
        run.bind_seed_nav(SeedNav::FromPlay {
            world: Some(world.clone()),
            obj_names: None,
            map_members: false,
        })
        .expect("bind play world");
        let seeds = SEEDS.lock().unwrap();
        let map = seeds.as_ref().expect("seeds installed");
        assert_eq!(map.len(), 2);
        for name in &run.names {
            let seed = map.get(name).expect("named seed").lock().unwrap();
            let shared = seed
                .runner
                .shared_world()
                .expect("seed must hold play world");
            assert!(
                Arc::ptr_eq(&world, &shared),
                "seed {name} must share Play Arc identity"
            );
        }
        // Play owner + 2 seed runners.
        assert!(Arc::strong_count(&world) >= 3);
    }

    #[test]
    fn bind_seed_nav_from_play_none_keeps_missing_pack() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
        let run = Run::prepare_unseeded(unit_config(1, Workload::SeededIdle), "unit")
            .expect("unseeded prepare");
        // Play had no pack: FromPlay(None) must not attempt a second decode.
        run.bind_seed_nav(SeedNav::FromPlay {
            world: None,
            obj_names: None,
            map_members: false,
        })
        .expect("bind missing pack");
        let seeds = SEEDS.lock().unwrap();
        let seed = seeds
            .as_ref()
            .expect("seeds")
            .get(&run.names[0])
            .expect("seed")
            .lock()
            .unwrap();
        assert!(
            seed.runner.shared_world().is_none(),
            "missing Play pack must stay missing on seeds"
        );
    }

    #[test]
    fn prepare_with_seed_nav_from_play_matches_bind() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
        let world = Arc::new(nav_planner::world::NavWorld::from_parts(
            nav_planner::collision::WorldCollision {
                origin: api::snapshot::WorldTile {
                    x: 1,
                    z: 2,
                    level: 0,
                },
                width: 1,
                height: 1,
                walk: vec![0; 4],
                blocked: vec![0],
                flags: None,
            },
            Default::default(),
            vec![],
        ));
        let run = Run::prepare_with_seed_nav(
            unit_config(1, Workload::SeededIdle),
            "unit",
            SeedNav::FromPlay {
                world: Some(world.clone()),
                obj_names: None,
                map_members: false,
            },
        )
        .expect("prepare with play nav");
        let seeds = SEEDS.lock().unwrap();
        let shared = seeds
            .as_ref()
            .unwrap()
            .get(&run.names[0])
            .unwrap()
            .lock()
            .unwrap()
            .runner
            .shared_world()
            .expect("world");
        assert!(Arc::ptr_eq(&world, &shared));
    }

    #[test]
    fn gatherer_lifecycle_accepts_only_the_measured_n10_scope() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_SCENARIO",
            "BOT_MEMORY_DIAGNOSTICS",
        ]);
        std::env::set_var("BOT_MEMORY_SCENARIO", "gatherer");
        Run::prepare_unseeded(unit_config(10, Workload::Lifecycle), "unit")
            .expect("N10 lifecycle has a measured restart bound");
        for n in [1, 2, 9, 11, 16, 50, 128] {
            let result = Run::prepare_unseeded(unit_config(n, Workload::Lifecycle), "unit");
            assert_eq!(
                result.err().as_deref(),
                Some(format!("restart_bound_unmeasured:n={n}:measured_n=10").as_str())
            );
        }
        Run::prepare_unseeded(unit_config(2, Workload::Active), "unit")
            .expect("active Gatherer cells do not use a restart bound");
    }

    #[test]
    fn luau_gatherer_arms_prepare_the_native_gatherer_fleet_and_refuse_other_runs() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_SCENARIO",
            "BOT_MEMORY_DIAGNOSTICS",
            "BOT_MEMORY_N",
            "BOT_MEMORY_WORKLOAD",
        ]);
        std::env::set_var("BOT_MEMORY_N", "2");
        std::env::set_var("BOT_MEMORY_WORKLOAD", "active");
        std::env::set_var("BOT_MEMORY_SCENARIO", "gatherer");
        assert!(Config::from_env().is_err(), "N=2 is the Luau pilot only");
        let native = Run::prepare_unseeded(unit_config(2, Workload::Active), "unit")
            .expect("native Gatherer fleet");
        for (scenario, arm) in [
            ("luau_gatherer", LuauGathererArm::Luau),
            ("luau_gatherer_feature_off", LuauGathererArm::FeatureOff),
        ] {
            std::env::set_var("BOT_MEMORY_SCENARIO", scenario);
            let pilot = Config::from_env().expect("Luau pilot config");
            assert_eq!(pilot.map(|config| config.n), Some(2));
            let prepared = Run::prepare_unseeded(unit_config(2, Workload::Active), "unit");
            if arm == LuauGathererArm::Luau && !cfg!(feature = "luau") {
                // A build without Luau refuses the candidate; the native
                // control still runs.
                assert_eq!(
                    prepared.err().as_deref(),
                    Some("luau_gatherer requires a build with the luau feature")
                );
            } else {
                let run = prepared.unwrap_or_else(|error| panic!("{scenario}: {error}"));
                assert_eq!(run.luau_arm, Some(arm));
                assert_eq!(arm.as_str(), scenario);
                // Both arms run the same fleet with the same settings bag.
                assert_eq!(run.scenario_name.as_deref(), Some("gatherer"));
                assert!(run.is_gatherer_fleet());
                let card = run.card.as_ref().expect("fleet card");
                assert!(card.catalog.is_none());
                assert_eq!(card.bag, native.card.as_ref().unwrap().bag);
            }
            for (n, workload) in [(1, Workload::Active), (10, Workload::Lifecycle)] {
                assert_eq!(
                    Run::prepare_unseeded(unit_config(n, workload), "unit")
                        .err()
                        .as_deref(),
                    Some(
                        format!(
                            "{scenario} requires BOT_MEMORY_WORKLOAD=active and BOT_MEMORY_N >= 2"
                        )
                        .as_str()
                    )
                );
            }
        }
    }

    #[test]
    fn native_gatherer_fleet_start_and_qualification_use_the_existing_seam() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_SCENARIO",
            "BOT_MEMORY_DIAGNOSTICS",
        ]);
        std::env::set_var("BOT_MEMORY_SCENARIO", "gatherer");
        let run = Run::prepare_unseeded(unit_config(10, Workload::Active), "unit")
            .expect("native Gatherer preparation without RS2B0T");
        assert!(run.card.as_ref().is_some_and(|card| card.catalog.is_none()));
        let settings =
            script::gatherer::GathererSettings::from_bag(&run.card.as_ref().unwrap().bag)
                .expect("the prepared fleet bag uses native schema coercion");
        assert_eq!(settings.radius, 12);
        assert_eq!(settings.disposition, "Power");

        let mut scenario = scenario::get("gatherer").expect("Gatherer scenario");
        qualify_gatherer_fleet(&mut scenario, 10).expect("fleet qualification");
        let watch = scenario
            .steps
            .iter()
            .find(|step| step.name == "watch Gatherer fleet safety and contention evidence")
            .expect("fleet evidence watch");
        assert!(matches!(&watch.kind, scenario::StepKind::Await { .. }));
        assert_eq!(watch.wait.budget_ticks, GATHERER_FLEET_BUDGET_TICKS);
        assert_eq!(watch.wait.arm, scenario::Proof::ScriptRunning);
        assert_eq!(scenario.proof, scenario::Proof::ScriptRunning);

        run.bind_seed_nav(SeedNav::FromPlay {
            world: None,
            obj_names: None,
            map_members: false,
        })
        .expect("bind Gatherer fleet");

        assert!(!run.diagnostics);
        assert_eq!(
            crate::memory_diagnostics::gatherer_verdict_current(),
            Some(crate::memory_diagnostics::GathererVerdict::Pending)
        );

        let seeds = SEEDS.lock().unwrap();
        let seeds = seeds.as_ref().expect("seeds installed");
        assert_eq!(seeds.len(), 10);
        for name in &run.names {
            let seed = seeds.get(name).expect("named seed").lock().unwrap();
            assert!(
                seed.step_names
                    .contains(&"watch Gatherer fleet safety and contention evidence"),
                "N>1 Gatherer must use the fleet qualification instead of the per-bot XP gate"
            );
        }
        crate::memory_diagnostics::clear_gatherer_fleet();
    }

    #[test]
    fn gatherer_fleet_qualifier_replaces_xp_at_bind_seed_nav_seam() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_SCENARIO",
            "BOT_MEMORY_DIAGNOSTICS",
        ]);
        let mut run = Run::prepare_unseeded(unit_config(10, Workload::SeededIdle), "unit")
            .expect("unseeded prepare");
        run.config.workload = Workload::Active;
        run.scenario_name = Some("gatherer".to_owned());
        run.bind_seed_nav(SeedNav::FromPlay {
            world: None,
            obj_names: None,
            map_members: false,
        })
        .expect("bind Gatherer fleet");

        let seeds = SEEDS.lock().unwrap();
        let seeds = seeds.as_ref().expect("seeds installed");
        for name in &run.names {
            let seed = seeds.get(name).expect("named seed").lock().unwrap();
            assert!(
                seed.step_names
                    .contains(&"watch Gatherer fleet safety and contention evidence"),
                "the N>1 Gatherer seam still requires the old per-bot XP proof"
            );
        }
        crate::memory_diagnostics::clear_gatherer_fleet();
    }

    #[test]
    fn single_gatherer_bind_keeps_its_fresh_xp_gate() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_SCENARIO",
            "BOT_MEMORY_DIAGNOSTICS",
        ]);
        let mut run = Run::prepare_unseeded(unit_config(1, Workload::SeededIdle), "unit")
            .expect("unseeded prepare");
        run.config.workload = Workload::Active;
        run.scenario_name = Some("gatherer".to_owned());
        run.bind_seed_nav(SeedNav::FromPlay {
            world: None,
            obj_names: None,
            map_members: false,
        })
        .expect("bind single Gatherer");

        let seeds = SEEDS.lock().unwrap();
        let seed = seeds
            .as_ref()
            .expect("seeds installed")
            .get(&run.names[0])
            .expect("named seed")
            .lock()
            .unwrap();
        assert!(seed
            .step_names
            .contains(&"watch the compiled Gatherer produce fresh Woodcutting XP"));
        let mut single_scenario = scenario::get("gatherer").expect("single Gatherer scenario");
        qualify_gatherer_fleet(&mut single_scenario, 1).expect("single qualifier");
        assert!(single_scenario.steps.iter().any(|step| {
            step.name == "watch the compiled Gatherer produce fresh Woodcutting XP"
                && step.wait.arm == scenario::Proof::FreshStatXpGain { id: 8, min: 1 }
        }));
    }

    #[test]
    fn moss_fleet_uses_engagement_without_weakening_single_bot_xp_proof() {
        let mut single = scenario::get("moss_giant_bank_start").expect("moss scenario");
        qualify_contentious_moss_fleet(&mut single, 1).expect("single qualifier");
        assert!(single
            .steps
            .iter()
            .any(|step| { step.wait.arm == scenario::Proof::FreshStatXpGain { id: 2, min: 1 } }));

        let mut fleet = scenario::get("moss_giant_bank_start").expect("moss scenario");
        qualify_contentious_moss_fleet(&mut fleet, 10).expect("fleet qualifier");
        let engagement = fleet
            .steps
            .iter()
            .find(|step| {
                step.name
                    == "watch the local player target a Moss giant after the startup bank return"
            })
            .expect("post-return engagement");
        assert_eq!(
            engagement.wait.arm,
            scenario::Proof::LocalTargetingNpcName { name: "Moss giant" }
        );
        assert_eq!(
            fleet.proof,
            scenario::Proof::StatXpGain { id: 2, min: 1 },
            "fleet qualification must retain the final post-Start Strength XP proof"
        );
    }

    /// The Duel Arena card pairs its own slots: an even fleet stages one
    /// mint-order pair at a time (hold outside the lobby, admit, Start, completed
    /// duel, park at the hold, keep parked until every pair has fought)
    /// and keeps the scenario's proof. A fleet that cannot pair, or another
    /// scenario, is refused or untouched. N=2, N=10 and N=50 share that path.
    #[test]
    fn duel_fleets_pair_up_and_owe_a_completed_duel_after_start() {
        let baseline = scenario::get("duel_arena").expect("duel scenario");
        let start = baseline
            .steps
            .iter()
            .position(|step| matches!(step.kind, scenario::StepKind::StartScript))
            .expect("Start");
        assert_eq!(start + 1, baseline.steps.len(), "Start is the last step");

        for n in [2, 10, 50] {
            let gate = DuelPairGate::new(n);
            let mut fleet = scenario::get("duel_arena").expect("duel scenario");
            qualify_duel_arena_fleet(&mut fleet, n, 0, Some(&gate)).expect("even fleet");
            assert_eq!(fleet.steps.len(), baseline.steps.len() + 6, "N={n}");
            assert_eq!(
                fleet.steps[start].name,
                "hold this slot outside the challenge area until its pair is admitted"
            );
            assert_eq!(
                fleet.steps[start + 1].name,
                "wait until this pair is admitted to the challenge area"
            );
            assert_eq!(
                fleet.steps[start + 2].name,
                "tele this pair into the challenge area for Start"
            );
            assert!(
                matches!(fleet.steps[start + 3].kind, scenario::StepKind::StartScript),
                "N={n}"
            );
            let watch = &fleet.steps[start + 4];
            assert!(matches!(watch.kind, scenario::StepKind::Await { .. }));
            assert_eq!(watch.wait.budget_ticks, DUEL_COMPLETED_DUEL_BUDGET_TICKS);
            assert_eq!(
                fleet.steps[start + 5].name,
                "park this slot outside the challenge area after its duel"
            );
            assert!(matches!(
                fleet.steps[start + 6].kind,
                scenario::StepKind::Repeat { .. }
            ));
            assert_eq!(fleet.proof, baseline.proof, "N={n}");
        }

        for n in [1, 3, 49] {
            let mut fleet = scenario::get("duel_arena").expect("duel scenario");
            let error = qualify_duel_arena_fleet(&mut fleet, n, 0, None).expect_err("unpairable");
            assert!(error.contains("even fleet"), "N={n}: {error}");
            assert_eq!(fleet.steps.len(), baseline.steps.len(), "N={n}");
        }

        let mut moss = scenario::get("moss_giant_bank_start").expect("moss scenario");
        let steps = moss.steps.len();
        qualify_duel_arena_fleet(&mut moss, 1, 0, None).expect("other scenarios pass through");
        assert_eq!(moss.steps.len(), steps);
    }

    fn duel_tile(tile: WorldTile) -> (i32, i32, i32) {
        (tile.x, tile.z, tile.level)
    }

    fn report_at(gate: &DuelPairGate, slots: &[usize], tile: WorldTile) {
        for &slot in slots {
            gate.observe(slot, duel_tile(tile));
        }
    }

    /// One step inside the zone clearance, still outside the challenge area.
    const DUEL_NEAR_ZONE: WorldTile = WorldTile {
        x: DUEL_ZONE.0 - DUEL_ZONE_CLEARANCE_STEPS + 1,
        z: 3230,
        level: 0,
    };

    /// A four-slot fleet whose pair 0 has fought and parked, so pair 1 is
    /// admitted. Every slot's latest report is clear at the hold and was made
    /// before any pair-1 Start request.
    fn duel_gate_with_pair1_admitted() -> Arc<DuelPairGate> {
        let gate = DuelPairGate::new(4);
        for slot in 0..4 {
            gate.mark_holding(slot);
        }
        for slot in [0, 1] {
            assert_eq!(gate.poll_start(slot), StartPermit::Wait);
        }
        report_at(&gate, &[2, 3], DUEL_HOLD);
        for slot in [0, 1] {
            assert_eq!(gate.poll_start(slot), StartPermit::Granted);
        }
        report_at(&gate, &[0, 1], DUEL_PEN);
        report_at(&gate, &[0, 1], DUEL_HOLD);
        gate.mark_parked(0);
        gate.mark_parked(1);
        report_at(&gate, &[0, 1, 2, 3], DUEL_HOLD);
        assert!(gate.admitted(2) && gate.admitted(3));
        gate
    }

    /// Poll `slot`'s Start until it is decided, failing on a hang.
    fn decided_start(gate: &DuelPairGate, slot: usize) -> StartPermit {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match gate.poll_start(slot) {
                StartPermit::Wait => {
                    assert!(
                        Instant::now() < deadline,
                        "slot {slot}'s Start never decided"
                    );
                    std::thread::yield_now();
                }
                decided => return decided,
            }
        }
    }

    fn assert_slot0_breach(permit: StartPermit) {
        let StartPermit::Refused(failure) = permit else {
            panic!("expected slot 0's breach to refuse the Start, got {permit:?}");
        };
        assert_eq!(failure.slot, 0);
        assert!(
            failure.message.contains("clearance breach") && failure.message.contains("slot 0"),
            "{}",
            failure.message
        );
    }

    /// Pair 1 cannot leave the hold until both members of pair 0 have parked
    /// at it. A Start needs a permit, granted in request order and only once
    /// every slot outside the pair has reported clear since the request. The
    /// admitted pair's own trips to the lobby and the pens are not breaches,
    /// and the fence comes down only once the last pair has parked and every
    /// slot has reported clear since.
    #[test]
    fn duel_pair_gate_admits_one_pair_after_both_are_parked() {
        let gate = DuelPairGate::new(4);
        assert!(!gate.admitted(0), "hold is empty");
        for slot in 0..4 {
            gate.mark_holding(slot);
        }
        assert!(gate.admitted(0) && gate.admitted(1));
        assert!(!gate.admitted(2), "pair 1 waits on pair 0");

        assert_eq!(
            gate.poll_start(0),
            StartPermit::Wait,
            "nobody has reported since the request"
        );
        assert_eq!(gate.poll_start(1), StartPermit::Wait);
        report_at(&gate, &[2], DUEL_HOLD);
        assert_eq!(
            gate.poll_start(0),
            StartPermit::Wait,
            "slot 3 has not reported"
        );
        report_at(&gate, &[3], DUEL_HOLD);
        assert_eq!(
            gate.poll_start(1),
            StartPermit::Wait,
            "slot 0 heads the queue"
        );
        assert_eq!(gate.poll_start(0), StartPermit::Granted);
        assert_eq!(
            gate.poll_start(1),
            StartPermit::Granted,
            "the same reports postdate its request"
        );

        report_at(&gate, &[0, 1], DUEL_LOBBY);
        report_at(&gate, &[0, 1], DUEL_PEN);
        report_at(&gate, &[0, 1], DUEL_LOBBY);
        assert_eq!(gate.failure(), None, "the admitted pair may leave the hold");
        assert!(
            !gate.admitted(2),
            "a pair back from its duel is still in the lobby"
        );

        report_at(&gate, &[0], DUEL_HOLD);
        gate.mark_parked(0);
        assert!(!gate.admitted(2), "one parked fighter is not a pair");
        gate.mark_parked(0);
        report_at(&gate, &[1], DUEL_HOLD);
        gate.mark_parked(1);
        assert!(gate.admitted(2) && gate.admitted(3), "pair 0 is parked");
        assert!(!gate.admitted(0), "a fought pair is not admitted again");

        assert_eq!(gate.poll_start(2), StartPermit::Wait);
        report_at(&gate, &[0, 1], DUEL_HOLD);
        assert_eq!(gate.poll_start(2), StartPermit::Granted);
        assert_eq!(
            gate.poll_start(3),
            StartPermit::Wait,
            "its request postdates those reports"
        );
        report_at(&gate, &[0, 1], DUEL_HOLD);
        assert_eq!(gate.poll_start(3), StartPermit::Granted);

        report_at(&gate, &[2, 3], DUEL_PEN);
        report_at(&gate, &[2, 3], DUEL_HOLD);
        gate.mark_parked(2);
        gate.mark_parked(3);
        assert!(
            !gate.released(),
            "no slot has reported since the last pair parked"
        );
        report_at(&gate, &[0, 1, 2], DUEL_HOLD);
        assert!(!gate.released(), "slot 3 has not reported since");
        report_at(&gate, &[3], DUEL_HOLD);
        assert!(gate.released(), "staging is over");
        report_at(&gate, &[0, 1, 2, 3], DUEL_LOBBY);
        assert_eq!(gate.failure(), None, "released slots may enter the lobby");
    }

    /// R5: the frontend Started on each slot's latest clear bit, which could
    /// predate the Start by any amount (a stalled slot thread while the
    /// server moved the player). A grant now needs a report made after the
    /// request, so a stalled thread holds the Start and its report on
    /// resuming decides it.
    #[test]
    fn a_stale_clear_report_cannot_grant_a_start_while_its_slot_thread_is_stalled() {
        for resumed_at in [DUEL_NEAR_ZONE, DUEL_HOLD] {
            let gate = duel_gate_with_pair1_admitted();
            let live = AtomicBool::new(true);
            let (resume, stalled) = std::sync::mpsc::channel::<()>();
            std::thread::scope(|scope| {
                let slot0 = scope.spawn({
                    let gate = &gate;
                    move || {
                        stalled.recv().expect("resume slot 0");
                        gate.observe(0, duel_tile(resumed_at));
                    }
                });
                let slot1 = scope.spawn(|| {
                    while live.load(Ordering::Acquire) {
                        gate.observe(1, duel_tile(DUEL_HOLD));
                        std::thread::yield_now();
                    }
                });
                for _ in 0..200 {
                    assert_eq!(
                        gate.poll_start(2),
                        StartPermit::Wait,
                        "slot 0's clear reading predates the request while its thread is stalled"
                    );
                    std::thread::sleep(Duration::from_micros(200));
                }
                resume.send(()).expect("slot 0 is waiting");
                slot0.join().expect("slot 0 reports");
                let permit = decided_start(&gate, 2);
                live.store(false, Ordering::Release);
                slot1.join().expect("slot 1 reports");
                if resumed_at == DUEL_HOLD {
                    assert_eq!(permit, StartPermit::Granted, "a fresh clear report grants");
                } else {
                    assert_slot0_breach(permit);
                }
            });
        }
    }

    /// R5: admission checked the breach, then scanned independent per-slot
    /// bits, so a breach recorded between the two still Started the pair. A
    /// breach and a grant now share one lock, and the grant needs a report
    /// after the request: a breach reported concurrently with a Start request
    /// is never granted, whichever takes the lock first.
    #[test]
    fn a_breach_reported_concurrently_with_a_start_request_is_never_granted() {
        let gate = duel_gate_with_pair1_admitted();
        assert_eq!(gate.poll_start(2), StartPermit::Wait, "request first");
        report_at(&gate, &[0], DUEL_NEAR_ZONE);
        report_at(&gate, &[1], DUEL_HOLD);
        assert_slot0_breach(gate.poll_start(2));
        assert_slot0_breach(gate.poll_start(3));

        for _ in 0..500 {
            let gate = duel_gate_with_pair1_admitted();
            let barrier = std::sync::Barrier::new(3);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    barrier.wait();
                    gate.observe(0, duel_tile(DUEL_NEAR_ZONE));
                });
                scope.spawn(|| {
                    barrier.wait();
                    for _ in 0..20 {
                        gate.observe(1, duel_tile(DUEL_HOLD));
                    }
                });
                barrier.wait();
                assert_slot0_breach(decided_start(&gate, 2));
            });
        }
    }

    /// R5: the fence lapsed once every slot had entered a pen, so a parked
    /// slot's late report from near the arena recorded nothing. It now stays
    /// up after every pair has entered a pen, and comes down only after the
    /// last pair has parked and every slot has reported clear since: a late
    /// in-zone report then is a breach, not a release.
    #[test]
    fn the_fence_stays_up_after_every_pair_has_entered_a_pen() {
        for last_pair_parked in [false, true] {
            let gate = duel_gate_with_pair1_admitted();
            assert_eq!(gate.poll_start(2), StartPermit::Wait);
            assert_eq!(gate.poll_start(3), StartPermit::Wait);
            report_at(&gate, &[0, 1], DUEL_HOLD);
            assert_eq!(gate.poll_start(2), StartPermit::Granted);
            assert_eq!(gate.poll_start(3), StartPermit::Granted);
            report_at(&gate, &[2, 3], DUEL_PEN);
            if last_pair_parked {
                report_at(&gate, &[2, 3], DUEL_HOLD);
                gate.mark_parked(2);
                gate.mark_parked(3);
                report_at(&gate, &[1, 2, 3], DUEL_HOLD);
                assert!(
                    !gate.released(),
                    "slot 0 has not reported since the last pair parked"
                );
            }
            report_at(&gate, &[0], DUEL_NEAR_ZONE);
            let failure = gate
                .failure()
                .expect("near the arena after every pair has entered a pen is a breach");
            assert_eq!(failure.slot, 0);
            assert!(
                failure.message.contains("clearance breach"),
                "{}",
                failure.message
            );
            report_at(&gate, &[0], DUEL_HOLD);
            assert!(!gate.released(), "a breach never lowers the fence");
        }
    }

    /// A slot whose client thread exits can no longer report, so while the
    /// fence is up its exit fails the fleet instead of stalling every later
    /// Start; once staging is over (teardown), it does not.
    #[test]
    fn a_slot_thread_exit_fails_the_fleet_only_while_the_fence_is_up() {
        let gate = duel_gate_with_pair1_admitted();
        assert_eq!(gate.poll_start(2), StartPermit::Wait);
        gate.retire(0);
        let StartPermit::Refused(failure) = gate.poll_start(2) else {
            panic!("a retired slot must refuse the pending Start");
        };
        assert_eq!(failure.slot, 0);
        assert!(
            failure.message.contains("client thread exited"),
            "{}",
            failure.message
        );

        let gate = duel_gate_with_pair1_admitted();
        for slot in [2, 3] {
            assert_eq!(gate.poll_start(slot), StartPermit::Wait);
            report_at(&gate, &[0, 1], DUEL_HOLD);
            assert_eq!(gate.poll_start(slot), StartPermit::Granted);
        }
        report_at(&gate, &[2, 3], DUEL_HOLD);
        gate.mark_parked(2);
        gate.mark_parked(3);
        report_at(&gate, &[0, 1, 2, 3], DUEL_HOLD);
        assert!(gate.released());
        for slot in 0..4 {
            gate.retire(slot);
        }
        assert_eq!(
            gate.failure(),
            None,
            "teardown after staging is not a failure"
        );
    }

    fn duel_client_at(tile: WorldTile) -> Client {
        let mut client = Client::new(client::client::ClientConfig {
            host: "127.0.0.1".into(),
            port: 43594,
            cache_dir: "/tmp".into(),
            members: true,
            lowmem: false,
        });
        client.ingame = true;
        client.set_cheat_admission(client::CheatAdmission::Granted);
        client.scene_state = 2;
        client.map_build_base_x = (tile.x >> 6) << 6;
        client.map_build_base_z = (tile.z >> 6) << 6;
        client.minusedlevel = tile.level;
        client.local_player = Some(ClientPlayer::at(
            tile.x - client.map_build_base_x,
            tile.z - client.map_build_base_z,
        ));
        for prot in [
            ServerProt::PLAYER_INFO,
            ServerProt::REBUILD_NORMAL,
            ServerProt::UPDATE_STAT,
        ] {
            client.bump_gens(prot);
        }
        client
    }

    fn set_duel_tile(client: &mut Client, tile: WorldTile) {
        client.map_build_base_x = (tile.x >> 6) << 6;
        client.map_build_base_z = (tile.z >> 6) << 6;
        client.minusedlevel = tile.level;
        client.local_player = Some(ClientPlayer::at(
            tile.x - client.map_build_base_x,
            tile.z - client.map_build_base_z,
        ));
        client.scene_state = 2;
        client.bump_gens(ServerProt::REBUILD_NORMAL);
        client.bump_gens(ServerProt::PLAYER_INFO);
    }

    fn out_contains(client: &Client, needle: &str) -> bool {
        let bytes = &client.out.data()[..client.out.pos];
        bytes
            .windows(needle.len())
            .any(|window| window == needle.as_bytes())
    }

    fn hold_tele_cheat() -> String {
        tele_args(DUEL_HOLD.level, DUEL_HOLD.x, DUEL_HOLD.z)
    }

    /// Slot 0 of a four-slot duel fleet from its completed-duel watch on,
    /// driven through `seed_frame` like `client_frame`, scene-settle gate off.
    fn duel_slot0_after_start(gate: &Arc<DuelPairGate>) -> Seed {
        let mut scenario = scenario::get("duel_arena").expect("duel scenario");
        qualify_duel_arena_fleet(&mut scenario, 4, 0, Some(gate)).expect("even fleet");
        let watch = scenario
            .steps
            .iter()
            .position(|step| step.name == "watch this slot finish a duel with another fleet member")
            .expect("completed-duel watch");
        scenario.steps.drain(..watch);
        scenario.seed.mainland = false;
        scenario.settings.require_mainland_base = false;
        let mut runner = scenario::ScenarioRunner::with_world(scenario, None);
        runner.set_scene_settle(Duration::ZERO);
        Seed {
            runner,
            started: false,
            step_names: Vec::new(),
            last_step: None,
            duel: Some(DuelSlot {
                gate: Arc::clone(gate),
                slot: 0,
            }),
        }
    }

    const DUEL_PEN: WorldTile = WorldTile {
        x: 3340,
        z: 3250,
        level: 0,
    };

    /// Drive slot 0 from the lobby through its duel back to the hold, where
    /// the keep-parked Repeat parks it. Pair 0's other member is reported and
    /// parked directly.
    fn park_duel_slot0(gate: &DuelPairGate, seed: &mut Seed, client: &mut Client) {
        seed_frame(seed, client, false);
        set_duel_tile(client, DUEL_PEN);
        seed_frame(seed, client, false);
        set_duel_tile(client, DUEL_LOBBY);
        seed_frame(seed, client, false);
        seed_frame(seed, client, false);
        set_duel_tile(client, DUEL_HOLD);
        seed_frame(seed, client, false);
        seed_frame(seed, client, false);
        gate.observe(1, duel_tile(DUEL_HOLD));
        gate.mark_parked(1);
    }

    /// `play_slots` runs `memory::client_frame` (this tick) then `slot_frame`
    /// (the frozen card). `ScenarioRunner` only `advance_step()`s when the
    /// completed-duel Await holds, so the parking send is not applied on that
    /// same tick: the already-fought slot is still in the challenge lobby when
    /// the card's `challengeTargets()` would run. Pair 1 must not be a lobby
    /// candidate then — it stays outside until this pair is parked at the hold.
    #[test]
    fn already_fought_pair_is_not_a_lobby_candidate_on_the_completed_duel_advance_frame() {
        let gate = DuelPairGate::new(4);
        for slot in 0..4 {
            gate.mark_holding(slot);
            gate.observe(slot, duel_tile(DUEL_HOLD));
        }

        let mut seed = duel_slot0_after_start(&gate);
        let mut client = duel_client_at(DUEL_LOBBY);

        seed_frame(&mut seed, &mut client, false);
        assert_eq!(
            seed.runner.status(),
            scenario::RunnerStatus::Running { step: 0, total: 3 },
            "seed falls into the completed-duel watch"
        );

        set_duel_tile(&mut client, DUEL_PEN);
        seed_frame(&mut seed, &mut client, false);
        assert!(
            !gate.admitted(2),
            "pen entry must not admit the next pair while this one can still return to the lobby"
        );

        let out_before = client.out.pos;
        set_duel_tile(&mut client, DUEL_LOBBY);
        seed_frame(&mut seed, &mut client, false);
        assert_eq!(
            seed.runner.status(),
            scenario::RunnerStatus::Running { step: 1, total: 3 },
            "completed-duel advances onto the parking tele"
        );
        assert_eq!(
            client.out.pos, out_before,
            "parking send is not applied on the advance tick"
        );
        assert!(
            !out_contains(&client, &hold_tele_cheat()),
            "the hold tele must not have gone out before slot_frame"
        );
        assert!(
            !gate.admitted(2),
            "a starting pair must not share the lobby with an already-fought slot on the advance frame"
        );

        seed_frame(&mut seed, &mut client, false);
        assert!(
            out_contains(&client, &hold_tele_cheat()),
            "the next tick sends the parking tele"
        );
        assert!(!gate.admitted(2), "in-flight tele is not parked");

        set_duel_tile(&mut client, DUEL_HOLD);
        seed_frame(&mut seed, &mut client, false);
        assert_eq!(
            seed.runner.status(),
            scenario::RunnerStatus::Running { step: 2, total: 3 },
            "arrival at the hold advances onto the keep-parked Repeat"
        );
        assert!(
            !gate.admitted(2),
            "arrival without the Repeat send has not latched parked"
        );

        seed_frame(&mut seed, &mut client, false);
        gate.observe(1, duel_tile(DUEL_HOLD));
        gate.mark_parked(1);
        assert!(
            gate.admitted(2),
            "both members parked at the hold admits the next pair"
        );
    }

    /// Parking used to be a sticky latch: the frozen card walks a parked slot
    /// back toward the arena, and the keep-parked Repeat's re-tele is neither
    /// acknowledged nor sent while the scene settles. If it does not apply, the
    /// already-fought slot can reach the lobby while a later admitted pair is
    /// still negotiating. Nearing the challenge area must be a named breach,
    /// seen on the slot's own frame even when the Repeat sends nothing, that
    /// refuses the admitted pair's Start permits and every later admission.
    /// Landing far from the arena (the Lumbridge spawn, seen live) is not a
    /// breach.
    #[test]
    fn a_parked_fighter_nearing_the_challenge_area_fails_the_fleet_before_a_later_pair_can_meet_it()
    {
        let gate = DuelPairGate::new(4);
        for slot in 0..4 {
            gate.mark_holding(slot);
            gate.observe(slot, duel_tile(DUEL_HOLD));
        }
        let mut seed = duel_slot0_after_start(&gate);
        let mut client = duel_client_at(DUEL_LOBBY);
        park_duel_slot0(&gate, &mut seed, &mut client);
        assert!(gate.admitted(2) && gate.admitted(3));
        gate.observe(2, duel_tile(DUEL_LOBBY));
        gate.observe(3, duel_tile(DUEL_LOBBY));

        // Pair 1 is admitted and has not entered a pen. The card walks slot 0
        // off the hold, or it lands at the Lumbridge spawn; the Repeat re-teles
        // it either way and neither is near the challenge area.
        const LUMBRIDGE: WorldTile = WorldTile {
            x: 3222,
            z: 3218,
            level: 0,
        };
        let walked = WorldTile {
            x: DUEL_HOLD.x + 22,
            z: DUEL_HOLD.z + 22,
            level: 0,
        };
        for tile in [walked, LUMBRIDGE] {
            set_duel_tile(&mut client, tile);
            let out_before = client.out.pos;
            seed_frame(&mut seed, &mut client, false);
            let sent = &client.out.data()[out_before..client.out.pos];
            assert!(
                sent.windows(hold_tele_cheat().len())
                    .any(|window| window == hold_tele_cheat().as_bytes()),
                "the Repeat corrects ({}, {})",
                tile.x,
                tile.z
            );
            assert_eq!(gate.failure(), None, "({}, {}) is clear", tile.x, tile.z);
            assert!(gate.admitted(2), "pair 1 stays admitted");
        }

        // That tele does not apply. A scene load arms the settle gate, so the
        // Repeat sends nothing while the card walks on toward the arena.
        seed.runner.set_scene_settle(Duration::from_secs(3600));
        client.scene_state = 1;
        seed_frame(&mut seed, &mut client, false);
        assert!(
            duel_zone_steps(DUEL_NEAR_ZONE.x, DUEL_NEAR_ZONE.z) > 0,
            "still outside the challenge area"
        );
        set_duel_tile(&mut client, DUEL_NEAR_ZONE);
        let out_before = client.out.pos;
        seed_frame(&mut seed, &mut client, false);
        assert_eq!(
            client.out.pos, out_before,
            "the settle-gated Repeat sent no correction"
        );
        assert_slot0_breach(gate.poll_start(2));
        assert_slot0_breach(gate.poll_start(3));
        assert!(
            !gate.admitted(2),
            "an admitted pair is withdrawn by the breach"
        );

        set_duel_tile(&mut client, DUEL_HOLD);
        seed_frame(&mut seed, &mut client, false);
        gate.observe(1, duel_tile(DUEL_HOLD));
        assert_slot0_breach(gate.poll_start(2));
    }

    #[test]
    fn seeded_idle_preserves_setup_and_ends_before_script_start() {
        let active = scenario::thiever_sustained_scenario();
        let idle = seeded_idle_scenario();
        let start = active
            .steps
            .iter()
            .position(|s| matches!(s.kind, scenario::StepKind::StartScript))
            .unwrap();
        assert_eq!(idle.steps.len(), start);
        assert_eq!(
            idle.steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            active.steps[..start]
                .iter()
                .map(|s| s.name)
                .collect::<Vec<_>>()
        );
        assert!(matches!(
            idle.steps.last().unwrap().kind,
            scenario::StepKind::DrainDialogs { .. }
        ));
        assert!(matches!(
            idle.proof,
            scenario::Proof::ArrivedNear {
                x: 2661,
                z: 3306,
                level: 0,
                radius: 10
            }
        ));
        assert!(idle.settings.start_script.is_none());
    }

    #[test]
    fn prepare_seeded_idle_runs_seed_without_catalog() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&[
            "RS2B0T",
            "BOT_MEMORY_OUTPUT",
            "BOT_MEMORY_N",
            "BOT_MEMORY_WORKLOAD",
        ]);
        std::env::set_var("BOT_MEMORY_N", "1");
        std::env::set_var("BOT_MEMORY_WORKLOAD", "seeded-idle");
        let config = Config::from_env().expect("seeded idle config").unwrap();
        assert_eq!(config.workload.as_str(), "seeded-idle");
        let run = Run::prepare(config, "unit").expect("seed without catalog");
        assert!(!run.has_script_card());
        let seeds = SEEDS.lock().unwrap();
        assert_eq!(seeds.as_ref().unwrap().len(), 1);
        assert!(seeds.as_ref().unwrap().contains_key(&run.names[0]));
    }

    #[test]
    fn prepare_idle_n32_mints_thirty_two_unique_names() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
        let run = Run::prepare(unit_config(32, Workload::Idle), "unit").expect("idle n=32");
        assert_eq!(run.names.len(), 32);
        let mut uniq = run.names.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), 32);
        assert!(!run.has_script_card());
        assert!(run.focus_index() < 32);
    }

    #[test]
    fn prepare_active_errors_without_rs2b0t() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
        let err = match Run::prepare(unit_config(1, Workload::Active), "unit") {
            Err(e) => e,
            Ok(_) => panic!("expected RS2B0T error"),
        };
        assert!(err.contains("RS2B0T"), "expected RS2B0T error, got {err}");
    }

    #[test]
    fn prepare_lifecycle_errors_without_rs2b0t() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&["RS2B0T", "BOT_MEMORY_OUTPUT"]);
        let err = match Run::prepare(unit_config(1, Workload::Lifecycle), "unit") {
            Err(e) => e,
            Ok(_) => panic!("expected RS2B0T error"),
        };
        assert!(err.contains("RS2B0T"), "expected RS2B0T error, got {err}");
    }

    #[test]
    fn require_live_benchmark_errors_without_live_env() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _g = EnvGuard::clear(&["LIVE"]);
        let err = require_live_benchmark(crate::ProfileClass::Local).expect_err("LIVE unset");
        assert!(err.contains("LIVE=1"), "got {err}");
    }
}
