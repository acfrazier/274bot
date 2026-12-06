//! Bounded, opt-in diagnostics for memory runs. Never drains application logs.
use api::snapshot::WorldTile;
use script::native::{NativePhase, ScriptStatus, StatusValue};
use script::RunState;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Instant;

mod geometry;
mod sampling;
mod verdict;

pub(crate) use sampling::gatherer_frame;
use sampling::{gatherer_requests, gatherer_sent};
pub(crate) use verdict::{gatherer_verdict_current, gatherer_verdict_json};

const GATHERER_RESOURCE_WAIT: &str = "waiting for a resource";
const GATHERER_WOODCUTTING_STAT: usize = 8;
const MAX_GATHERER_CHOP_RECEIPTS: usize = 300;
// Warm restart: Load, Configure, Construct, Seal dispatches per slot on the
// shared FIFO work-admission worker, each with a soft 10 ms wall-clock slice
// (script/src/{preparation,work_admission}.rs and slot/compiled.rs). Lifecycle
// queues every slot in one harness tick. Full admission defers submission;
// poll_compiled adopts completed work at the next lifecycle observe.
// N10 measurements put every slot Running 0.43-0.93 s after Start. Three
// PLAYER_INFO ticks are an N10 qualification bound, not a scheduler guarantee.
pub(crate) const GATHERER_RESTART_MEASURED_N: usize = 10;
const GATHERER_RESTART_TICKS: u64 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GathererRestart {
    Stopped,
    Starting { tick: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DeniedSample {
    tick: u64,
    tile: WorldTile,
    zone: u16,
}

#[derive(Clone, Copy)]
struct MissingPositionSample {
    tick: u64,
    reason: &'static str,
    run_state: Option<RunState>,
    ingame: bool,
    scene_state: i32,
    raw_tile: Option<(i32, i32, i32)>,
    planned_restart: Option<GathererRestart>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ChopReceipt {
    tick: u64,
    id: i32,
    target: WorldTile,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SafeStandReceipt {
    tick: u64,
    id: i32,
    origin: WorldTile,
    tile: WorldTile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingChop {
    tick: u64,
    id: i32,
    target: WorldTile,
}

struct EligibleTree {
    id: i32,
    origin: WorldTile,
    safe_stands: Vec<WorldTile>,
}

struct GathererGeometry {
    trees: Vec<EligibleTree>,
    candidate_placements: usize,
    excluded_placements: usize,
    world: Option<Arc<nav_planner::world::NavWorld>>,
    filter: Option<nav_planner::zones::ZoneFilterOwned>,
}

#[derive(Default)]
struct GathererBot {
    anchor: Option<WorldTile>,
    last_tick: Option<u64>,
    latest_tile: Option<WorldTile>,
    latest_xp: Option<i32>,
    combat_level: Option<i32>,
    start_tick: Option<u64>,
    start_xp: Option<i32>,
    window_end_tick: Option<u64>,
    window_end_xp: Option<i32>,
    sampled_positions: u32,
    missing_position_samples: u32,
    first_missing_position: Option<MissingPositionSample>,
    denied_samples: u32,
    first_denied: Option<DeniedSample>,
    safe_stand_trees: Vec<SafeStandReceipt>,
    deaths: i64,
    deaths_seen: bool,
    native_failure: Option<String>,
    final_run_state: Option<RunState>,
    planned_restart: Option<GathererRestart>,
    final_phase: Option<NativePhase>,
    final_phase_label: Option<Arc<str>>,
    final_event: Option<Arc<str>>,
    native_status_tick: Option<u64>,
    last_status_sample_tick: Option<u64>,
    resource_wait_samples: u32,
    pending_chop: Option<PendingChop>,
    successful_chop_dispatches: u32,
    failed_chop_dispatches: u32,
    window_chop_dispatches: u32,
    chop_receipts: Vec<ChopReceipt>,
}

impl GathererBot {
    fn planned_stop(&mut self) {
        self.planned_restart = Some(GathererRestart::Stopped);
    }

    fn planned_start(&mut self) {
        if self.planned_restart == Some(GathererRestart::Stopped) {
            self.planned_restart = self
                .last_tick
                .map(|tick| GathererRestart::Starting { tick });
        }
    }

    fn observe_run_state(&mut self, state: RunState) {
        self.final_run_state = Some(state);
        if let Some(GathererRestart::Starting { tick }) = self.planned_restart {
            if state == RunState::Running
                && self
                    .last_tick
                    .is_some_and(|now| now.saturating_sub(tick) <= GATHERER_RESTART_TICKS)
            {
                self.planned_restart = None;
            }
        }
    }

    fn record_missing_position(
        &mut self,
        tick: u64,
        reason: &'static str,
        c: &client::client::Client,
        run_state: Option<RunState>,
    ) {
        self.missing_position_samples = self.missing_position_samples.saturating_add(1);
        self.first_missing_position
            .get_or_insert_with(|| MissingPositionSample {
                tick,
                reason,
                run_state,
                ingame: c.ingame,
                scene_state: c.scene_state,
                raw_tile: crate::player_here_tile(c),
                planned_restart: self.planned_restart,
            });
    }
}

struct GathererFleet {
    names: Vec<String>,
    budget_ticks: u32,
    radius: i32,
    world: Option<Arc<nav_planner::world::NavWorld>>,
    catalog: Option<Arc<api::gather_methods::GatherCatalog>>,
    anchor: Option<WorldTile>,
    anchor_owner: Option<String>,
    anchor_error: Option<String>,
    geometries: HashMap<i32, Result<Arc<GathererGeometry>, String>>,
    bots: HashMap<String, GathererBot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GathererVerdict {
    Pending,
    Pass { fleet_xp_delta: i64 },
    Fail(String),
}

static GATHERER_FLEET: LazyLock<Mutex<Option<GathererFleet>>> = LazyLock::new(|| Mutex::new(None));
static GATHERER_ENABLED: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Slot {
    snapshot: Value,
    logs: VecDeque<String>,
    requests: VecDeque<String>,
    last_capture: Option<Instant>,
    sent_batches: u64,
    request_batches: u64,
}
static SLOTS: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
pub(crate) fn clear_gatherer_fleet() {
    GATHERER_ENABLED.store(false, Ordering::Relaxed);
    *GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned") = None;
}

pub(crate) fn configure_gatherer_fleet(
    names: &[String],
    budget_ticks: u32,
    radius: i32,
    world: Option<Arc<nav_planner::world::NavWorld>>,
) {
    let bots = names
        .iter()
        .cloned()
        .map(|name| (name, GathererBot::default()))
        .collect();
    *GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned") = Some(GathererFleet {
        names: names.to_vec(),
        budget_ticks,
        radius,
        world,
        catalog: None,
        anchor: None,
        anchor_owner: None,
        anchor_error: None,
        geometries: HashMap::new(),
        bots,
    });
    GATHERER_ENABLED.store(true, Ordering::Relaxed);
}

pub(crate) fn gatherer_catalog(catalog: Arc<api::gather_methods::GatherCatalog>) {
    let mut all = GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned");
    if let Some(fleet) = all.as_mut() {
        if fleet.catalog.is_none() {
            fleet.catalog = Some(catalog);
        }
    }
}

pub(crate) fn gatherer_anchor(name: &str, c: &client::client::Client) {
    if !GATHERER_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Some(tile) = current_tile(c) else { return };
    let mut all = GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned");
    let Some(fleet) = all.as_mut() else { return };
    let Some(bot) = fleet.bots.get_mut(name) else {
        return;
    };
    if bot.anchor.is_some() {
        return;
    }
    bot.anchor = Some(tile);
    match fleet.anchor {
        None => {
            fleet.anchor = Some(tile);
            fleet.anchor_owner = Some(name.to_owned());
        }
        Some(anchor) if anchor != tile => {
            let owner = fleet.anchor_owner.as_deref().unwrap_or("unknown");
            fleet.anchor_error.get_or_insert_with(|| {
                format!(
                    "gatherer_anchor_mismatch:{name}:{}:{}:{} differs from {owner}:{}:{}:{}",
                    tile.x, tile.z, tile.level, anchor.x, anchor.z, anchor.level
                )
            });
        }
        Some(_) => {}
    }
}

pub(crate) fn gatherer_started(name: &str) {
    let mut all = GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned");
    let Some(bot) = all.as_mut().and_then(|fleet| fleet.bots.get_mut(name)) else {
        return;
    };
    if bot.start_tick.is_none() {
        if let (Some(tick), Some(xp)) = (bot.last_tick, bot.latest_xp) {
            bot.start_tick = Some(tick);
            bot.start_xp = Some(xp);
        }
    }
}

/// Only the lifecycle harness's own Stop arms a restart allowance.
pub(crate) fn gatherer_planned_stop(name: &str) {
    let mut all = GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned");
    if let Some(bot) = all.as_mut().and_then(|fleet| fleet.bots.get_mut(name)) {
        bot.planned_stop();
    }
}

/// Start the tick bound only after the harness successfully admits its Start.
pub(crate) fn gatherer_planned_start(name: &str) {
    let mut all = GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned");
    if let Some(bot) = all.as_mut().and_then(|fleet| fleet.bots.get_mut(name)) {
        bot.planned_start();
    }
}

pub(crate) fn gatherer_script_error(name: &str, error: &str) {
    let mut all = GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned");
    if let Some(bot) = all.as_mut().and_then(|fleet| fleet.bots.get_mut(name)) {
        bot.native_failure
            .get_or_insert_with(|| format!("script error: {error}"));
    }
}

pub(crate) fn gatherer_native_status(name: &str, state: RunState, status: Option<&ScriptStatus>) {
    let mut all = GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned");
    let Some(fleet) = all.as_mut() else { return };
    let budget_ticks = fleet.budget_ticks;
    let Some(bot) = fleet.bots.get_mut(name) else {
        return;
    };
    bot.observe_run_state(state);
    let Some(status) = status else { return };
    let tick = bot.last_tick;
    bot.native_status_tick = tick;
    bot.final_phase = Some(status.phase);
    bot.final_phase_label = status_arc_text(status, "phase");
    bot.final_event = status_arc_text(status, "last_event");
    if status.card.0 != "Gatherer" {
        bot.native_failure
            .get_or_insert_with(|| format!("unexpected native card {}", status.card.0));
    }
    if let Some(failure) = &status.failure {
        bot.native_failure
            .get_or_insert_with(|| format!("{}: {}", failure.code, failure.message));
    }
    if let Some(deaths) = status_integer(status, "deaths") {
        bot.deaths_seen = true;
        bot.deaths = bot.deaths.max(deaths);
    }
    let new_status_sample = tick.is_some_and(|tick| {
        in_gatherer_window(bot.start_tick, tick, budget_ticks)
            && bot.last_status_sample_tick != Some(tick)
    });
    if new_status_sample {
        bot.last_status_sample_tick = tick;
        if is_resource_wait_sample(
            state,
            status.phase,
            bot.final_phase_label.as_deref(),
            bot.final_event.as_deref(),
        ) {
            bot.resource_wait_samples = bot.resource_wait_samples.saturating_add(1);
        }
    }
}

fn is_resource_wait_sample(
    state: RunState,
    phase: NativePhase,
    phase_label: Option<&str>,
    event: Option<&str>,
) -> bool {
    state == RunState::Running
        && phase == NativePhase::Waiting
        && phase_label == Some("waiting")
        && event == Some(GATHERER_RESOURCE_WAIT)
}

fn status_arc_text(status: &ScriptStatus, key: &str) -> Option<Arc<str>> {
    status
        .fields
        .iter()
        .find(|field| field.key == key)
        .and_then(|field| match &field.value {
            StatusValue::Text(text) => Some(Arc::clone(text)),
            _ => None,
        })
}

fn status_integer(status: &ScriptStatus, key: &str) -> Option<i64> {
    status
        .fields
        .iter()
        .find(|field| field.key == key)
        .and_then(|field| match &field.value {
            StatusValue::Integer(value) => Some(*value),
            _ => None,
        })
}

fn in_gatherer_window(start_tick: Option<u64>, tick: u64, budget_ticks: u32) -> bool {
    start_tick
        .is_some_and(|start| tick > start && tick <= start.saturating_add(u64::from(budget_ticks)))
}

fn current_tile(c: &client::client::Client) -> Option<WorldTile> {
    if !c.ingame || c.scene_state != 2 {
        return None;
    }
    let (x, z, level) = crate::player_here_tile(c)?;
    Some(WorldTile { x, z, level })
}

fn geometry_for_combat(
    fleet: &GathererFleet,
    combat: Option<i32>,
) -> Option<&Result<Arc<GathererGeometry>, String>> {
    fleet.geometries.get(&combat?)
}

pub(crate) fn enable(names: &[String]) {
    let _ = SLOTS.set(Mutex::new(
        names.iter().map(|n| (n.clone(), Slot::default())).collect(),
    ));
}
fn bounded_push(queue: &mut VecDeque<String>, text: &str) {
    if queue.len() == 32 {
        queue.pop_front();
    }
    queue.push_back(text.chars().take(512).collect());
}
pub(crate) fn logs(name: &str, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    let Some(all) = SLOTS.get() else { return };
    if let Some(slot) = all.lock().expect("all mutex poisoned").get_mut(name) {
        for line in lines {
            bounded_push(&mut slot.logs, line)
        }
    }
}
pub(crate) fn requests(name: &str, reqs: &[script::interact::InteractReq]) {
    gatherer_requests(name, reqs);
    if reqs.is_empty() {
        return;
    }
    let Some(all) = SLOTS.get() else { return };
    if let Some(slot) = all.lock().expect("all mutex poisoned").get_mut(name) {
        slot.request_batches += 1;
        for req in reqs {
            bounded_push(&mut slot.requests, &format!("{req:?}"))
        }
    }
}
pub(crate) fn sent(name: &str, wrote: bool) {
    gatherer_sent(name, wrote);
    let Some(all) = SLOTS.get() else { return };
    if wrote {
        if let Some(slot) = all.lock().expect("all mutex poisoned").get_mut(name) {
            slot.sent_batches += 1;
        }
    }
}
pub(crate) fn frame(c: &client::client::Client, name: &str, hold: bool) {
    let Some(all) = SLOTS.get() else { return };
    let mut all = all.lock().expect("all mutex poisoned");
    let Some(slot) = all.get_mut(name) else {
        return;
    };
    if slot
        .last_capture
        .is_some_and(|t| t.elapsed().as_millis() < 1000)
    {
        return;
    }
    let guards: Vec<_>=c.npc_ids.iter().take(c.npc_count.max(0) as usize).filter_map(|index| {
        let npc=c.npc.get(*index as usize)?.as_ref()?;
        let kind=c.cache.npcs.get(npc.r#type?)?;
        if kind.name != "Guard" {return None}
        Some(json!({"index":index,"type":npc.r#type,"x":c.map_build_base_x+npc.route_x[0],"z":c.map_build_base_z+npc.route_z[0],"face_entity":npc.face_entity,"animation":npc.primary_anim}))
    }).take(16).collect();
    slot.snapshot = json!({"client_tick":c.gens.player,"loop_cycle":c.loop_cycle,
        "xp":c.stat_xp.get(17),"hp":c.stat_effective_level.get(3),
        "position":crate::player_here_tile(c),"ingame":c.ingame,"scene_state":c.scene_state,
        "drawing":c.draw,"hold":hold,"animation":c.local_player.as_ref().map(|p|p.primary_anim),
        "spot_animation":c.local_player.as_ref().map(|p|p.spotanim_id),
        "spot_animation_start_cycle":c.local_player.as_ref().map(|p|p.spotanim_last_cycle),
        "face_entity":c.local_player.as_ref().map(|p|p.face_entity),
        "chat":c.chat_text.first(),"guards":guards});
    slot.last_capture = Some(Instant::now());
}
pub(crate) fn sample(name: &str) -> Value {
    let Some(all) = SLOTS.get() else {
        return Value::Null;
    };
    let all = all.lock().expect("all mutex poisoned");
    let Some(slot) = all.get(name) else {
        return Value::Null;
    };
    // Detailed navigation history belongs to the excluded campaign capture hooks.
    json!({"client":slot.snapshot,"snapshot_age_ms":slot.last_capture.map(|t|t.elapsed().as_millis()),"recent_logs":slot.logs,"recent_requests":slot.requests,"recent_navigation":Value::Null,"request_batches":slot.request_batches,"sent_batches":slot.sent_batches})
}
