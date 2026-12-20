//! Per-slot script observe/dispatch/hold transaction and script navigation continuation.

use super::*;
#[path = "script_bank.rs"]
mod bank;
pub(crate) use bank::arc_slice_heap_bytes;
use bank::dispatch_observed_bank_op;
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub use bank::harness::measures_captured_native_bank_pick_cpu;
pub(crate) use bank::open_bank_at_here;
#[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
pub(crate) use bank::BankPickWorkObservation;
#[path = "script_nav.rs"]
mod script_nav;
pub(crate) use script_nav::pump_route_work;
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) use script_nav::PostedWalkOutcome;
pub(super) use script_nav::{
    blocked_zone_detail, hold_script_nav, reset_script_nav, reset_script_nav_named,
    zone_witness_items, AuxNavJobs, NavBot, ScriptRouteExclusions, ScriptWalkArm,
};
use script_nav::{log_walk_arm_bot, take_carried_walk};
pub(crate) use script_nav::{
    manual_route_state, route_prereq_content, snapshot_route_state, RoutePrereqContent,
};

/// Resolve live-fixture crossing grants through the script walk product path:
/// the names are validated, and the zone grant is the danger decision of a
/// script that requests the crossing with the global override off.
#[cfg(feature = "test-support")]
pub fn resolve_script_cross_zones_for_live_test(
    opts: nav_planner::router::FindOptions,
    world: &nav_planner::world::NavWorld,
    from: api::WorldTile,
    to: api::WorldTile,
    state: &nav_planner::WorldState,
    cross: &[&str],
) -> Result<nav_planner::router::FindOptions, String> {
    let exclusions = script_nav::resolve_route_exclusions(
        world,
        from,
        to,
        state,
        ScriptRouteExclusions {
            cross: cross.iter().map(|name| Arc::from(*name)).collect(),
            ..Default::default()
        },
    )?;
    let decision = crate::WalkGlobals::default().danger_decision(
        Default::default(),
        Default::default(),
        crate::walk_permissions::named_crossings(Some(world), &exclusions.cross),
    );
    Ok(nav_planner::router::FindOptions {
        zones: decision.zones(),
        ..opts
    })
}
#[path = "script_walk.rs"]
mod script_walk;
pub(super) use script_walk::{
    abort_script_walk, observe_compat_walk, pause_script, session_freezes_follow,
    step_bank_fetch_on_bot, step_manual_walk_guard, step_nav_bot, step_script_walk_guard,
    take_manual_walk_ownership, ManualGuardFrame, ManualTakeover, NavStepContext,
};
#[cfg(not(test))]
use script_walk::{apply_watchdog_nav_action, WatchdogNav};
#[cfg(test)]
pub(super) use script_walk::{apply_watchdog_nav_action, WatchdogNav};
use script_walk::{recovery_walk_idle, resumed_walk};
#[path = "script_snapshot.rs"]
mod script_snapshot;
use script_snapshot::pack_cached_reach;
pub(super) use script_snapshot::slot_arrival_reach;
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) use script_snapshot::{with_script_snapshot_input_shorts, SnapshotShortsInput};
#[path = "script_interact.rs"]
mod script_interact;
pub(super) use script_interact::{
    dispatch_native_bank_deposit, dispatch_native_server_ordered,
    dispatch_script_interact_cached_scoped, dispatch_script_interact_outcome, BankDepositDispatch,
    InteractContext, OrderedDispatchContext,
};
#[path = "script_paint.rs"]
mod script_paint;
pub(super) use script_paint::{
    publish_script_paint, publish_script_survival, script_paint_of, script_paint_select_advertised,
    script_survival_of,
};

#[path = "route_inspect.rs"]
mod route_inspect;

#[path = "script_observe.rs"]
mod script_observe;
#[cfg(feature = "js")]
pub(super) use script_observe::deliver_channel_events;
use script_observe::try_clone_world_state;
#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
pub(super) use script_observe::SnapshotArgument;
pub(super) use script_observe::{
    nav_world_state_for_observe, observe_script_inv, script_observe_cached_with_channels,
    NavWorldStateCache, ObserveInputs, ScriptInvGate, ScriptObservation, WorldStateNeeds,
};
#[cfg(feature = "js")]
pub(super) use script_observe::{project_npc_boxes_for_isolate_snapshot, projected_npc_boxes};
/// Per-uid script cell on the wall. Encode/post/drain take the slot lock
/// only — the wall map lock is held briefly for lookup/insert.
pub(super) type ScriptSlot = Arc<SlotCell>;

/// One slot behind its lock. Beside the lock is the cell through which a
/// control thread posts a Stop request to the slot's live run before it
/// waits for the lock (ADR 0023 item 29).
pub(super) struct SlotCell {
    script: Mutex<SlotScript>,
    stop_post: Arc<script::surface::StopPost>,
}

impl SlotCell {
    fn new(mut script: SlotScript) -> Self {
        let stop_post = script.stop_post();
        Self {
            script: Mutex::new(script),
            stop_post,
        }
    }

    /// The posted-Stop cell of this slot. Reading it takes no slot lock.
    pub(super) fn stop_post(&self) -> &script::surface::StopPost {
        &self.stop_post
    }
}

impl std::ops::Deref for SlotCell {
    type Target = Mutex<SlotScript>;

    fn deref(&self) -> &Self::Target {
        &self.script
    }
}
/// Lock order: wall before slot; never hold slot then wall.
pub(super) type ScriptWall = Arc<Mutex<HashMap<String, ScriptSlot>>>;

pub(super) fn script_slot(wall: &ScriptWall, name: &str) -> Option<ScriptSlot> {
    wall.lock().expect("wall mutex poisoned").get(name).cloned()
}

pub(super) fn script_slot_or_insert(wall: &ScriptWall, name: &str) -> ScriptSlot {
    wall.lock()
        .expect("wall mutex poisoned")
        .entry(name.to_string())
        .or_insert_with(|| {
            let incarnation = allocate_slot_incarnation();
            let mut slot = SlotScript::new();
            slot.bind_incarnation(incarnation);
            #[cfg(feature = "js")]
            bind_js_surface_factory(&mut slot);
            #[cfg(feature = "luau")]
            bind_luau_surface_factory(&mut slot);
            Arc::new(SlotCell::new(slot))
        })
        .clone()
}

/// One slot's navigation state behind its own lock. Per-frame bot work locks
/// only this cell; the wall is never held while the cell is locked.
pub(crate) type NavCell = crate::SharedMutex<NavBot>;

/// Per-uid nav cells on the wall. Lock order: wall before cell, but only for
/// cold lookup, insert, remove and whole-map snapshots: every helper clones the
/// `Arc` cell and drops the wall guard before the caller locks the bot.
pub(crate) type NavWall = Arc<std::sync::Mutex<HashMap<String, Arc<NavCell>>>>;

pub(crate) fn nav_cell(wall: &NavWall, name: &str) -> Option<Arc<NavCell>> {
    wall.lock().expect("navs wall poisoned").get(name).cloned()
}

pub(crate) fn nav_cell_or_insert(wall: &NavWall, name: &str) -> Arc<NavCell> {
    Arc::clone(
        wall.lock()
            .expect("navs wall poisoned")
            .entry(name.to_owned())
            .or_default(),
    )
}

pub(crate) fn nav_cell_remove(wall: &NavWall, name: &str) -> Option<Arc<NavCell>> {
    wall.lock().expect("navs wall poisoned").remove(name)
}

/// Every cell with its slot name, cloned out so the caller locks each cell
/// after the wall is released.
pub(crate) fn nav_cells(wall: &NavWall) -> Vec<(String, Arc<NavCell>)> {
    wall.lock()
        .expect("navs wall poisoned")
        .iter()
        .map(|(name, cell)| (name.clone(), Arc::clone(cell)))
        .collect()
}

/// `name`'s script slot, bound to `incarnation`: the slot key of the worker
/// arm whose session gate the slot's seat aligns to. A slot a helper inserted
/// before the worker spawned is rebound, so the gate and the script agree.
pub(super) fn script_slot_bind_incarnation(
    wall: &ScriptWall,
    name: &str,
    incarnation: u64,
) -> ScriptSlot {
    let slot = script_slot_or_insert(wall, name);
    slot.lock()
        .expect("slot_script mutex poisoned")
        .bind_incarnation(incarnation);
    slot
}

/// The next slot incarnation: process-unique and never reused.
fn allocate_slot_incarnation() -> u64 {
    static NEXT_INCARNATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT_INCARNATION
        .try_update(
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
            |next| next.checked_add(1),
        )
        .expect("slot incarnation exhausted")
}

#[cfg(feature = "js")]
fn shared_js_surface_factory() -> Arc<script_js::surface::JsSurfaceFactory> {
    static FACTORY: std::sync::LazyLock<Arc<script_js::surface::JsSurfaceFactory>> =
        std::sync::LazyLock::new(|| Arc::new(script_js::surface::JsSurfaceFactory));
    Arc::clone(&FACTORY)
}

#[cfg(feature = "js")]
fn bind_js_surface_factory(slot: &mut SlotScript) {
    slot.bind_surface_factory(shared_js_surface_factory());
}
#[cfg(feature = "luau")]
fn shared_luau_surface_factory() -> Arc<script_luau::LuauSurfaceFactory> {
    static FACTORY: std::sync::LazyLock<Arc<script_luau::LuauSurfaceFactory>> =
        std::sync::LazyLock::new(|| Arc::new(script_luau::LuauSurfaceFactory));
    Arc::clone(&FACTORY)
}

#[cfg(feature = "luau")]
fn bind_luau_surface_factory(slot: &mut SlotScript) {
    slot.bind_surface_factory(shared_luau_surface_factory());
}

/// The slot's retained JS identity: execution source plus the checked
/// identity from preparation. Nothing here reads the family from the source.
#[cfg(feature = "js")]
pub(super) fn js_start_card(
    card_name: impl Into<Arc<str>>,
    source: String,
    checked: script_js::CheckedLoad,
    siblings: Vec<(String, String)>,
) -> Arc<script_js::surface::JsStartCard> {
    Arc::new(script_js::surface::JsStartCard {
        card_name: card_name.into(),
        source: Arc::<str>::from(source),
        checked,
        siblings: Arc::from(siblings),
    })
}

#[cfg(feature = "js")]
/// The account-scoped facts a JS start surface carries beside its card.
pub(super) struct JsSurfaceInputs {
    pub(super) settings_bag: Option<Arc<script::native::SettingsBag>>,
    pub(super) game_data: Option<Arc<api::game_data::SelectedGameData>>,
    pub(super) named_banks: Arc<api::named_banks::NamedBankFacts>,
    pub(super) loadouts: Arc<[api::loadout::Loadout]>,
    pub(super) wilderness_rules: Arc<dyn script::surface::WildernessLevels>,
}

#[cfg(feature = "js")]
pub(super) fn js_surface_start_for_account(
    card: Arc<script_js::surface::JsStartCard>,
    account: &str,
    inputs: JsSurfaceInputs,
) -> script::surface::SurfaceStart {
    let JsSurfaceInputs {
        settings_bag,
        game_data,
        named_banks,
        loadouts,
        wilderness_rules,
    } = inputs;
    #[cfg(feature = "memory-profile")]
    let card: Arc<dyn script::surface::SurfaceCard> =
        Arc::new(script_js::surface::ProfiledJsStartCard {
            card,
            profile_account: Arc::from(account),
        });
    #[cfg(not(feature = "memory-profile"))]
    let card: Arc<dyn script::surface::SurfaceCard> = {
        let _ = account;
        card
    };
    script::surface::SurfaceStart {
        card,
        settings_bag,
        game_data,
        named_banks,
        loadouts,
        wilderness_rules,
    }
}

#[cfg(feature = "luau")]
pub(super) fn luau_surface_start(
    source: String,
    settings_bag: Option<Arc<script::native::SettingsBag>>,
    game_data: Option<Arc<api::game_data::SelectedGameData>>,
    named_banks: Arc<api::named_banks::NamedBankFacts>,
) -> script::surface::SurfaceStart {
    let card: Arc<dyn script::surface::SurfaceCard> =
        Arc::new(script_luau::LuauStartCard::new("Load", source));
    script::surface::SurfaceStart {
        card,
        settings_bag,
        game_data,
        named_banks,
        wilderness_rules: script::surface::no_wilderness(),
        loadouts: Arc::from([]),
    }
}

/// Resolve `name`'s lifecycle and read its latest Start under one lock; a
/// slot that no longer exists owes nothing.
pub(super) fn poll_start(wall: &ScriptWall, name: &str) -> script::StartPoll {
    let Some(slot) = script_slot(wall, name) else {
        return script::StartPoll::NotOwed;
    };
    let Ok(mut slot) = slot.lock() else {
        return script::StartPoll::NotOwed;
    };
    let poll = slot.poll_start();
    if let script::StartPoll::Settled(outcome) = &poll {
        log_start_outcome(name, outcome, slot.state());
    }
    poll
}

fn log_start_outcome(name: &str, outcome: &script::StartOutcome, state: script::RunState) {
    use api::host_log;
    use api::hostlog::{Category, Level};
    match outcome {
        script::StartOutcome::Ready => {
            let status = match state {
                script::RunState::Running => "running",
                script::RunState::Starting => "starting",
                _ => "ready",
            };
            host_log!(
                Category::ScriptLifecycle,
                Level::Info,
                slot = name,
                "start {status}"
            );
        }
        script::StartOutcome::Rejected(error) => {
            host_log!(stderr; Category::ScriptLifecycle, Level::Error, slot = name, "start rejected: {error}");
        }
        script::StartOutcome::Failed(error) => {
            host_log!(stderr; Category::ScriptLifecycle, Level::Error, slot = name, "start failed: {error}");
        }
        script::StartOutcome::Cancelled => {
            host_log!(stderr; Category::ScriptLifecycle, Level::Warn, slot = name, "start cancelled");
        }
    }
}

/// One frame's script facts, taken under a single wall + slot lock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ScriptFrame {
    pub(super) state: Option<script::RunState>,
    /// The watchdog's clocks are frozen (guardian hold, pause).
    pub(super) frozen: bool,
    /// The watchdog has seen no game packets for 10 s.
    pub(super) no_game_packets: bool,
    pub(super) runtime_generation: u64,
}

/// Capture one script-state projection for the frame's ownership, inventory
/// and capacity gates. Script observation re-checks the state under its own
/// dispatch fence.
pub(super) fn script_frame(scripts: &ScriptWall, name: &str) -> ScriptFrame {
    let Some(cell) = script_slot(scripts, name) else {
        return ScriptFrame::default();
    };
    let Ok(slot) = cell.lock() else {
        return ScriptFrame::default();
    };
    ScriptFrame {
        state: Some(slot.state()),
        frozen: slot.watchdog().frozen(),
        no_game_packets: slot.watchdog().no_game_packets(),
        runtime_generation: slot.runtime_generation(),
    }
}

pub(super) fn script_movement_owned(state: Option<script::RunState>) -> bool {
    matches!(
        state,
        Some(
            script::RunState::Starting
                | script::RunState::Running
                | script::RunState::Paused
                | script::RunState::Stopping
        )
    )
}

/// A script is running or paused on the slot (frozen `scriptActive()`,
/// `AutoRelogin.ts:138-141`): started and not stopping. An offline slot's
/// started script reads Paused.
pub(super) fn script_active(scripts: &ScriptWall, name: &str) -> bool {
    let Some(cell) = script_slot(scripts, name) else {
        return false;
    };
    let Ok(slot) = cell.lock() else {
        return false;
    };
    matches!(
        slot.state(),
        script::RunState::Starting | script::RunState::Running | script::RunState::Paused
    )
}

#[cfg(test)]
#[path = "play_scripts/slot_incarnation_tests.rs"]
mod slot_incarnation_tests;
