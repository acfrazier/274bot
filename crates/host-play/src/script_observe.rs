use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Deref;
use std::sync::{Arc, Mutex};
#[cfg(test)]
use std::time::Duration;
use std::time::Instant;

use api::host_log;
use api::hostlog::{Category, Level};
use api::interact::Driver;
use api::snapshot::GameSnapshot;
#[cfg(any(feature = "js", test))]
use client::client::Client;
use client::config::Cache;
use host::{ScriptRunPolicy, SlotInput};
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use script::slot::SeatWalkTerminal;
#[cfg(any(feature = "js", feature = "luau"))]
use script::surface::{InputDelivery, LentOutcome, SurfaceWake};
use script::{ScriptCtx, SlotScript};

use super::{
    abort_script_walk, apply_watchdog_nav_action, dispatch_native_bank_deposit,
    dispatch_observed_bank_op, dispatch_script_interact_cached_scoped,
    dispatch_script_interact_outcome, pack_cached_reach, recovery_walk_idle, reset_script_nav,
    resumed_walk, route_inspect, script_slot, take_carried_walk, BankDepositDispatch,
    InteractContext, NavBot, ScriptWall,
};
#[cfg(any(feature = "js", feature = "luau"))]
use super::{with_script_snapshot_input_shorts, PostedWalkOutcome};
use crate::debug_enabled;
#[cfg(feature = "memory-profile")]
use crate::memory_diagnostics;
use crate::play_login::SlotArm;
#[cfg(feature = "test-support")]
use crate::tick_engine_test_support::TickEngineTestHook;
#[cfg(test)]
use std::sync::{Condvar, LazyLock, Weak};

/// The selected pack's Wilderness levels, lent to the script crate's combat
/// zone gate through the crate's own `WildernessLevels` trait.
#[derive(Debug, Clone, Copy)]
struct PackWilderness<'a>(nav_planner::contract::WildernessView<'a>);

impl script::native::WildernessLevels for PackWilderness<'_> {
    fn level(&self, tile: api::snapshot::WorldTile) -> i32 {
        self.0.level(tile)
    }
}

#[cfg(test)]
pub(crate) struct DispatchBarrier {
    entered: (Mutex<bool>, Condvar),
    release: (Mutex<bool>, Condvar),
    target: Mutex<Option<std::thread::ThreadId>>,
}
#[cfg(test)]
impl DispatchBarrier {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            entered: (Mutex::new(false), Condvar::new()),
            release: (Mutex::new(false), Condvar::new()),
            target: Mutex::new(None),
        })
    }

    pub(crate) fn wait_entered(&self) {
        let (lock, signal) = &self.entered;
        let (entered, timeout) = signal
            .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(5), |entered| {
                !*entered
            })
            .unwrap();
        assert!(
            *entered && !timeout.timed_out(),
            "dispatch barrier was not entered"
        );
    }

    pub(crate) fn release(&self) {
        let (lock, signal) = &self.release;
        *lock.lock().unwrap() = true;
        signal.notify_all();
    }

    fn wait_release(&self) {
        let (lock, signal) = &self.release;
        let (released, timeout) = signal
            .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(5), |released| {
                !*released
            })
            .unwrap();
        assert!(
            *released && !timeout.timed_out(),
            "dispatch barrier was not released"
        );
    }

    pub(crate) fn arm_for_current_thread(&self) {
        *self.target.lock().unwrap() = Some(std::thread::current().id());
    }

    fn enter(&self) {
        if *self.target.lock().unwrap() != Some(std::thread::current().id()) {
            return;
        }
        let (lock, signal) = &self.entered;
        *lock.lock().unwrap() = true;
        signal.notify_all();
        self.wait_release();
    }
}

#[cfg(test)]
static DISPATCH_BARRIERS: LazyLock<Mutex<Vec<Weak<DispatchBarrier>>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

#[cfg(test)]
pub(crate) fn install_dispatch_barrier(barrier: Arc<DispatchBarrier>) {
    DISPATCH_BARRIERS
        .lock()
        .unwrap()
        .push(Arc::downgrade(&barrier));
}

#[cfg(test)]
fn wait_dispatch_barrier() {
    let barriers = {
        let mut registered = DISPATCH_BARRIERS.lock().unwrap();
        let live: Vec<_> = registered.iter().filter_map(Weak::upgrade).collect();
        registered.retain(|barrier| barrier.strong_count() != 0);
        live
    };
    for barrier in barriers {
        barrier.enter();
    }
}

#[cfg(test)]
type OrderedDispatchHook = Box<dyn FnOnce(&script::native::HostAuthority)>;

#[cfg(test)]
std::thread_local! {
    static ORDERED_DISPATCH_HOOK: std::cell::RefCell<Option<OrderedDispatchHook>> =
        const { std::cell::RefCell::new(None) };
    static DELAY_ORDERED_DRAIN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn install_ordered_dispatch_hook(hook: OrderedDispatchHook) {
    ORDERED_DISPATCH_HOOK.with(|cell| {
        assert!(cell.borrow_mut().replace(hook).is_none());
    });
}

#[cfg(test)]
fn run_ordered_dispatch_hook(authority: &script::native::HostAuthority) {
    let hook = ORDERED_DISPATCH_HOOK.with(|cell| cell.borrow_mut().take());
    if let Some(hook) = hook {
        hook(authority);
    }
}

#[cfg(test)]
pub(crate) fn delay_ordered_drain_for_test() {
    DELAY_ORDERED_DRAIN.with(|delay| assert!(!delay.replace(true)));
}

/// Why observe dispatches script work in this frame, and so what the surface
/// does for it. `Tick` has precedence over `Evidence` over `SeatAnswer`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ObserveWake {
    /// A PLAYER_INFO edge: a full game tick.
    Tick,
    /// A changed iface, inv, stat or chat family, or a host result: parked
    /// waits and opted-in rows recheck, with no tick time.
    Evidence,
    /// A native seat answer, or a prompt or terminal the seat published
    /// after the last accepted seat dispatch: the answered consumer polls
    /// and its next prompt or terminal publishes at the same observed tick.
    SeatAnswer,
    /// Nothing to dispatch.
    None,
}

/// The one place that decides a frame's wake class. `held` is every host
/// hold that freezes script work: the slot loop's hold, the prayer cleanup
/// hold and the watchdog's recovery hold. A tick edge posts through a hold,
/// as it always did; an evidence or seat answer wake never does.
pub(crate) fn observe_wake(
    tick_edge: bool,
    tick: u64,
    evidence_dirty: bool,
    host_results_dirty: bool,
    answer_page_owed: bool,
    held: bool,
) -> ObserveWake {
    if tick_edge {
        return ObserveWake::Tick;
    }
    if tick == 0 || held {
        return ObserveWake::None;
    }
    if evidence_dirty || host_results_dirty {
        return ObserveWake::Evidence;
    }
    if answer_page_owed {
        return ObserveWake::SeatAnswer;
    }
    ObserveWake::None
}

/// Count one seat answer dispatch and write its receipt line: the observed
/// tick, the seat counters the page carried, how the surface answered, and
/// the counts of accepted, refused-page and refused-dispatch attempts so far.
#[cfg(any(feature = "js", feature = "luau"))]
fn note_seat_page(
    slot: &mut SlotScript,
    name: &str,
    tick: u64,
    (carried, carried_terminal, floor): (u64, u64, u64),
    (page_accepted, dispatch_accepted): (bool, bool),
) {
    use script::native::seat::SeatPageOutcome;
    let outcome = match (page_accepted, dispatch_accepted) {
        (true, true) => SeatPageOutcome::Accepted,
        (false, _) => SeatPageOutcome::RefusedPage,
        (true, false) => SeatPageOutcome::RefusedDispatch,
    };
    let counts = slot.note_seat_page(outcome);
    if debug_enabled() {
        host_log!(
            Category::Echo,
            Level::Debug,
            slot = name,
            "seat-page tick={tick} answer_seq={carried} result_seq={carried_terminal} floor={floor} outcome={outcome:?} accepted={} refused_page={} refused_dispatch={}",
            counts.accepted,
            counts.refused_page,
            counts.refused_dispatch
        );
    }
}
#[cfg(any(feature = "js", feature = "luau"))]
/// Delivery mode for one prepared host snapshot page.
enum SurfacePageDelivery<'ctx, 'script> {
    #[cfg(feature = "js")]
    Posted { wake_waits: bool },
    Lent {
        wake: SurfaceWake,
        ctx: &'ctx mut ScriptCtx<'script>,
    },
}

#[cfg(any(feature = "js", feature = "luau"))]
/// Wrap one posted or lent snapshot delivery. Only an accepted delivery counts
/// as the run having seen the walk outcome it carries (`walk_seq`), so only
/// then does the host release the live refusal guard.
pub(crate) fn post_script_snapshot(
    slot: &mut SlotScript,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    walk_seq: u64,
    post: impl FnOnce(&mut SlotScript) -> bool,
) -> bool {
    let accepted = post(slot);
    if accepted {
        if let Some(bot) = navs.lock().unwrap().get_mut(name) {
            bot.mark_walk_outcome_posted(walk_seq);
        }
    }
    accepted
}

fn watchdog_pending_event(slot: &SlotScript) -> Option<Arc<str>> {
    slot.native_status().and_then(|status| {
        status.fields.iter().find_map(|field| {
            if field.key != "last_event" {
                return None;
            }
            match &field.value {
                script::native::StatusValue::Text(text)
                    if !text.is_empty() && text.as_ref() != "started" =>
                {
                    Some(Arc::clone(text))
                }
                _ => None,
            }
        })
    })
}

fn watchdog_restart_line(pending: Option<&str>) -> String {
    match pending.filter(|reason| !reason.is_empty() && *reason != "started") {
        Some(reason) => format!("restarted the script ({reason})"),
        None => "restarted the script".to_owned(),
    }
}

fn trace_watchdog_action(slot: &SlotScript, name: &str, tick: u64, action: script::WatchdogAction) {
    if action == script::WatchdogAction::None || !api::hostlog::debug_enabled() {
        return;
    }
    host_log!(
        Category::Watchdog,
        Level::Debug,
        slot = name,
        "watchdog-action run={:?} tick={} action={:?}",
        slot.native_run(),
        tick,
        action
    );
}

/// Restart a script the watchdog gave up on and log the outcome.
fn watchdog_restart(slot: &mut SlotScript, name: &str, now: Instant) {
    let pending = watchdog_pending_event(slot);
    match slot.restart_from_identity(now) {
        Ok(()) => host_log!(
            Category::Watchdog,
            Level::Warn,
            slot = name,
            "{}",
            watchdog_restart_line(pending.as_deref())
        ),
        Err(e) => host_log!(
            stderr;
            Category::Watchdog,
            Level::Error,
            slot = name,
            "restart failed: {e}"
        ),
    }
}

/// Drain isolate `this.log` / tick-error lines onto stderr when
/// `BOT_DEBUG=1`. Tick errors also become [`SlotScript::last_error`].
fn emit_script_debug_logs(slot: &mut SlotScript, name: &str) {
    let logs = slot.drain_logs();
    #[cfg(feature = "memory-profile")]
    memory_diagnostics::logs(name, &logs);
    if !debug_enabled() {
        return;
    }
    for line in logs {
        host_log!(Category::Echo, Level::Debug, slot = name, "{line}");
    }
    emit_script_paint_title(slot, name);
}

/// Under `BOT_DEBUG=1`, one echo line each time the script's painted title
/// changes. A script publishes its status line there (`ClueSolver` paints
/// `ClueSolver — <status>`), so the live cells' receipts show the status the
/// script moved to after an event, such as the bank close.
fn emit_script_paint_title(slot: &SlotScript, name: &str) {
    static LAST: std::sync::LazyLock<Mutex<HashMap<String, Option<String>>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
    let Some(paint) = slot.paint() else {
        return;
    };
    let mut last = LAST.lock().unwrap();
    if last
        .get(name)
        .is_some_and(|title| title.as_deref() == paint.title.as_deref())
    {
        return;
    }
    last.insert(name.to_owned(), paint.title.clone());
    host_log!(
        Category::Echo,
        Level::Debug,
        slot = name,
        "script-paint title={:?}",
        paint.title
    );
}

/// One observe of a slot's script wiring: gate [`SlotScript::on_is_up`],
/// dispatch [`SlotScript::on_game_tick`] on the PLAYER_INFO edge, then run
/// any cheats the panel queued. `driver` is the slot body's own `Client`
/// (the only `Driver`); `here` is the local player's world tile
/// `(x, z, level)` when the body decoded one, else `None` (then the walk
/// hooks refuse to arm). `state` is the slot's gating facts at observe
/// time (built from its live snapshot); `None` when no player is decoded
/// — the walk arm then routes with the fail-closed empty [`WorldState`],
/// so an edge whose requirements the state cannot prove is never relaxed.
/// `snapshot` is the same per-tick [`GameSnapshot`] the native borrowed view and
/// isolate post read. Queued effects require that observed frame and pass the
/// single shared host dispatch fence. Walk find runs off-pump and follow stays
/// on the slot pump; compiled cards no longer receive direct route closures.
/// `hold` is the slot loop's frame hold (the scene is not ready, the
/// welcome modal is up, the random-event guardian holds, or a session
/// boundary applies): while true the tick is not dispatched (follow is
/// frozen by the pump too), so a script cannot walk through an in-flight
/// dialog or a trapped maze/mime/box — the snapshot blob still posts on
/// the held tick edge, so EventSignal reads the freeze the script is
/// frozen by. `guardian_hold` is the guardian's part of `hold`; only it
/// freezes the seat (`SessionHeld`). `ours` is the guardian's published
/// detected-ours flag (posted into the isolate for `EventSignal.pending()`).
/// Returns whether the driver's
/// out buffer was written (the slot's own `Client` sends on its next
/// mainloop pass). A slot whose script is Idle/Paused publishes nothing
/// — no dispatch, no flush.
// Slot threads pass the same shared handles everywhere; a context struct
// would churn every call site, so the arg count is allowed on purpose.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn script_observe_with_npc_boxes(
    driver: &mut dyn Driver,
    name: &str,
    up: bool,
    tick_edge: bool,
    tick: u64,
    here: Option<(i32, i32, i32)>,
    inv: Option<&[(i32, i32)]>,
    state: Option<WorldState>,
    snapshot: Option<&GameSnapshot>,
    npc_boxes: Option<&[script::native::snapshot_source::NpcBoxInput]>,
    obj_names: Option<&api::obj_names::ObjNames>,
    scripts: &ScriptWall,
    cheats: &Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    world: &Option<Arc<NavWorld>>,
    hold: bool,
    ours: bool,
    canlight: Option<&[u64]>,
    slot_input: Option<&SlotInput>,
) -> bool {
    script_observe_cached(
        driver, name, up, tick_edge, tick, here, inv, state, snapshot, npc_boxes, obj_names,
        scripts, cheats, navs, world, hold, ours, canlight, slot_input, None, None, None,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn script_observe_cached(
    driver: &mut dyn Driver,
    name: &str,
    up: bool,
    tick_edge: bool,
    tick: u64,
    here: Option<(i32, i32, i32)>,
    inv: Option<&[(i32, i32)]>,
    state: Option<WorldState>,
    snapshot: Option<&GameSnapshot>,
    npc_boxes: Option<&[script::native::snapshot_source::NpcBoxInput]>,
    obj_names: Option<&api::obj_names::ObjNames>,
    scripts: &ScriptWall,
    cheats: &Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    world: &Option<Arc<NavWorld>>,
    hold: bool,
    ours: bool,
    canlight: Option<&[u64]>,
    slot_input: Option<&SlotInput>,
    cache: Option<Arc<Cache>>,
    obj_names_arc: Option<Arc<api::obj_names::ObjNames>>,
    run_policy: Option<&mut ScriptRunPolicy>,
) -> bool {
    #[cfg(not(feature = "js"))]
    let _ = npc_boxes;
    script_observe_cached_with_channels(
        driver,
        name,
        up,
        tick_edge,
        false,
        tick,
        here,
        inv,
        state.map(Arc::new),
        snapshot,
        None,
        #[cfg(feature = "js")]
        npc_boxes,
        obj_names,
        scripts,
        cheats,
        navs,
        world,
        hold,
        // The test wrappers model the guardian's hold.
        hold,
        ours,
        None,
        canlight,
        slot_input,
        cache,
        obj_names_arc,
        #[cfg(feature = "js")]
        None,
        #[cfg(feature = "js")]
        super::script_channels::BrokerWorld::Unavailable,
        run_policy,
        None,
        None,
        None,
    )
    .wrote
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct DrainedRunPolicyUpdate {
    producer_generation: u64,
    policy: Option<api::run_policy::RunPolicyOverride>,
}

impl DrainedRunPolicyUpdate {
    pub(crate) fn apply(self, run_policy: &mut ScriptRunPolicy) {
        run_policy.apply_override(self.producer_generation, self.policy);
    }
}

pub(crate) fn drain_observed_host_interacts(
    slot: &mut SlotScript,
    nav: Option<&nav_planner::contract::NavLease>,
) -> (
    Option<DrainedRunPolicyUpdate>,
    Vec<script::interact::QueuedInteract>,
    bool,
) {
    let producer_generation = slot.runtime_generation();
    let (update, interacts, owned) = slot.drain_host_interacts(nav);
    (
        update.map(|policy| DrainedRunPolicyUpdate {
            producer_generation,
            policy,
        }),
        interacts,
        owned,
    )
}

/// Paint ownership leaves the same locked observation that admits and drains
/// game work. The client flag is applied before this pump can rasterize.
#[derive(Default)]
pub(crate) struct ScriptObservation {
    pub wrote: bool,
    pub journal_paint_hidden: bool,
    /// A live nonzero native batch was drained; freeze follow for this key.
    pub exclusive: bool,
}

/// The observed run ended in this frame and its navigation is reset, once per
/// run: its published rows end with it, as in an explicit Stop
/// (`retire_script_run_status`). Runs under the slot lock, which keeps the
/// order script, then statuses. `None` is a caller without status rows.
fn retire_run_status(statuses: Option<&Arc<Mutex<Vec<crate::SlotStatus>>>>, name: &str) {
    if let Some(statuses) = statuses {
        crate::play_scripts::retire_script_run_status(statuses, name);
    }
}

/// Snapshot argument passed by the host observer. The mutable form is used
/// only by the live tick-engine test hook at the ordered-dispatch boundary.
pub(crate) struct SnapshotArgument<'a> {
    source: SnapshotSource<'a>,
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    file: Option<crate::scenario_luau::FileDispatch<'a>>,
}

enum SnapshotSource<'a> {
    ReadOnly(Option<&'a GameSnapshot>),
    #[cfg(feature = "test-support")]
    Mutable(&'a mut GameSnapshot),
}

impl<'a> From<Option<&'a GameSnapshot>> for SnapshotArgument<'a> {
    fn from(snapshot: Option<&'a GameSnapshot>) -> Self {
        Self {
            source: SnapshotSource::ReadOnly(snapshot),
            #[cfg(all(
                feature = "scenario-luau",
                any(feature = "live-harness", feature = "test-support")
            ))]
            file: None,
        }
    }
}

#[cfg(feature = "test-support")]
impl<'a> From<&'a mut GameSnapshot> for SnapshotArgument<'a> {
    fn from(snapshot: &'a mut GameSnapshot) -> Self {
        Self {
            source: SnapshotSource::Mutable(snapshot),
            #[cfg(feature = "scenario-luau")]
            file: None,
        }
    }
}

impl SnapshotArgument<'_> {
    fn read(&self) -> Option<&GameSnapshot> {
        match &self.source {
            SnapshotSource::ReadOnly(snapshot) => *snapshot,
            #[cfg(feature = "test-support")]
            SnapshotSource::Mutable(snapshot) => Some(snapshot),
        }
    }
}

#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
impl<'a> SnapshotArgument<'a> {
    pub(crate) fn with_file(
        mut self,
        dispatch: Option<crate::scenario_luau::FileDispatch<'a>>,
    ) -> Self {
        self.file = dispatch;
        self
    }
}

impl Deref for SnapshotArgument<'_> {
    type Target = GameSnapshot;

    fn deref(&self) -> &Self::Target {
        self.read()
            .expect("snapshot access requires a published snapshot")
    }
}

/// Immutable host inputs shared across helpers within one observe pass.
struct ObserveFrame<'f> {
    name: &'f str,
    up: bool,
    tick_edge: bool,
    wait_families_dirty: bool,
    tick: u64,
    here: Option<(i32, i32, i32)>,
    inv: Option<&'f [(i32, i32)]>,
    state: Option<Arc<WorldState>>,
    bank_memory: Option<&'f parking_lot::RwLock<api::bank_memory::BankMemory>>,
    #[cfg(feature = "js")]
    npc_boxes: Option<&'f [script::native::snapshot_source::NpcBoxInput]>,
    obj_names: Option<&'f api::obj_names::ObjNames>,
    scripts: &'f ScriptWall,
    navs: &'f Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    world: &'f Option<Arc<NavWorld>>,
    hold: bool,
    guardian_hold: bool,
    ours: bool,
    #[cfg(any(feature = "js", feature = "luau"))]
    guardian_active_event: Option<&'f str>,
    canlight: Option<&'f [u64]>,
    slot_input: Option<&'f SlotInput>,
    cache: Option<Arc<Cache>>,
    obj_names_arc: Option<Arc<api::obj_names::ObjNames>>,
    service_arm: Option<&'f SlotArm>,
    statuses: Option<&'f Arc<Mutex<Vec<crate::SlotStatus>>>>,
    cure_poison: script::survival::CurePoison,
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    file: Option<crate::scenario_luau::FileDispatch<'f>>,
}

impl<'f> ObserveFrame<'f> {
    fn interact_context<'s>(
        &'s self,
        snapshot: &'s GameSnapshot,
        compatibility_scope: Option<api::identity::Scope>,
    ) -> InteractContext<'s> {
        InteractContext {
            snapshot,
            obj_names: self.obj_names,
            here: self.here,
            navs: self.navs,
            world: self.world,
            state: self.state.as_ref(),
            bank: self.bank_memory,
            name: self.name,
            compatibility_scope,
            cache: &self.cache,
            obj_names_arc: &self.obj_names_arc,
        }
    }

    fn walk_arm(&self) -> super::ScriptWalkArm {
        super::ScriptWalkArm {
            here: self.here,
            world: self.world.clone(),
            navs: Arc::clone(self.navs),
            name: self.name.to_owned(),
            state: self.state.clone(),
            bank: super::slot_bank_memory::planner_rows(self.bank_memory),
        }
    }
}

/// Mutable state accumulated across one slot observe and dispatch pass.
#[derive(Default)]
struct ObservePassState {
    wrote: bool,
    journal_paint_hidden: bool,
    exclusive: bool,
    interact: Vec<script::interact::QueuedInteract>,
    pending_withdraw_x_active: bool,
    pending_bank_op_active: bool,
    slot_work_epoch: Option<u64>,
    has_native_actions: bool,
    has_approach_watch: bool,
    walk_permissions: Option<script::native::WalkPermissions>,
    #[cfg(feature = "js")]
    channel_generation: u64,
    #[cfg(feature = "js")]
    channel_active: bool,
    policy_runtime_generation: Option<u64>,
    run_policy_update: Option<DrainedRunPolicyUpdate>,
    loc_projection_wanted: bool,
    /// The script's own wait for the result of its own interaction, read after
    /// this frame's script tick; the host holds its auto-run press meanwhile.
    script_wait: Option<host::ScriptWait>,
    /// The Guardian's Fight child has rows to dispatch this frame, and may.
    child_rows: bool,
}

/// Per-tick inputs passed into `tick_running_slot`.
struct SlotTickInput<'a> {
    wake: ObserveWake,
    isolate_hold: bool,
    walk_permissions: Option<script::native::WalkPermissions>,
    #[cfg(any(feature = "js", feature = "luau"))]
    bank_selection: script::native::snapshot_source::BankSelectionInput,
    nav: Option<&'a nav_planner::contract::NavLease>,
}

/// Snapshot of navigation outcomes posted to a script surface.
#[cfg(any(feature = "js", feature = "luau"))]
struct PostedNavState {
    teleports_enabled: bool,
    walk: PostedWalkOutcome,
    door_crossing: Option<(u64, Arc<nav_executor::DoorCrossing>)>,
    walk_missing_carry: Vec<super::script_nav::MissingCarry>,
    inspect_posted: route_inspect::PostedInspect,
    bank_selection: script::native::snapshot_source::BankSelectionInput,
}

/// Host metadata for one drained batch of native/surface interactions.
struct NativeInteractionMeta {
    authority: script::native::HostAuthority,
    #[cfg(test)]
    batch: u64,
    bank_deposit: Option<Arc<script::native::BankDepositTrace>>,
    compatibility_work_scope: Option<api::identity::Scope>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "the shared observer preserves its established host call surface"
)]
pub(crate) fn script_observe_cached_with_channels<'a, S>(
    driver: &mut dyn Driver,
    name: &str,
    up: bool,
    tick_edge: bool,
    wait_families_dirty: bool,
    tick: u64,
    here: Option<(i32, i32, i32)>,
    inv: Option<&[(i32, i32)]>,
    state: Option<Arc<WorldState>>,
    snapshot: S,
    bank_memory: Option<&parking_lot::RwLock<api::bank_memory::BankMemory>>,
    #[cfg(feature = "js")] npc_boxes: Option<&[script::native::snapshot_source::NpcBoxInput]>,
    obj_names: Option<&api::obj_names::ObjNames>,
    scripts: &ScriptWall,
    cheats: &Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    world: &Option<Arc<NavWorld>>,
    hold: bool,
    guardian_hold: bool,
    ours: bool,
    guardian_active_event: Option<&str>,
    canlight: Option<&[u64]>,
    slot_input: Option<&SlotInput>,
    cache: Option<Arc<Cache>>,
    obj_names_arc: Option<Arc<api::obj_names::ObjNames>>,
    #[cfg(feature = "js")] channels: Option<&super::script_channels::SlotChannels>,
    #[cfg(feature = "js")] channel_world: super::script_channels::BrokerWorld,
    run_policy: Option<&mut ScriptRunPolicy>,
    debug_replies: Option<&mut super::debug_replies::DebugReplies>,
    service_arm: Option<&SlotArm>,
    statuses: Option<&Arc<Mutex<Vec<crate::SlotStatus>>>>,
) -> ScriptObservation
where
    S: Into<SnapshotArgument<'a>>,
{
    let mut snapshot = snapshot.into();
    #[cfg(not(any(feature = "js", feature = "luau")))]
    let _ = guardian_active_event;
    if let Some(inp) = slot_input {
        inp.set_host_consume_allowed(up && !hold);
        if let Some(snapshot) = snapshot.read() {
            inp.observe_input_session(driver.revision(), snapshot.gens().session);
        }
        if !up || hold || guardian_hold {
            inp.with_server_ordered_input(|state| state.invalidate_content_expectation());
        }
    }
    // One relaxed load of the slot's Cure poison mirror per frame: a
    // durable settings write is visible on the next frame the slot
    // observes. The NavBot copy serves host consumers with no script
    // context (the walk guard); the same value posts to native
    // machines in the compiled tick below.
    let cure_poison = service_arm.map(SlotArm::cure_poison).unwrap_or_default();
    {
        let mut navs = navs.lock().unwrap();
        if let Some(bot) = navs.get_mut(name) {
            bot.cure_poison = cure_poison;
        }
    }
    route_inspect::poll_inspection(navs, name);
    // Advance the host service even though only the native seat publishes the
    // public selection. Asynchronous picks otherwise never deliver a receipt.
    let _ = super::bank::poll_bank_pick(navs, name, Instant::now());
    let frame = ObserveFrame {
        name,
        up,
        tick_edge,
        wait_families_dirty,
        tick,
        here,
        inv,
        state,
        bank_memory,
        #[cfg(feature = "js")]
        npc_boxes,
        obj_names,
        scripts,
        navs,
        world,
        hold,
        guardian_hold,
        ours,
        #[cfg(any(feature = "js", feature = "luau"))]
        guardian_active_event,
        canlight,
        slot_input,
        cache,
        obj_names_arc,
        service_arm,
        statuses,
        cure_poison,
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        file: snapshot.file,
    };
    let observed_slot = script_slot(scripts, name);
    let mut pass = ObservePassState::default();
    if let Some(slot) = observed_slot.as_ref() {
        if let Ok(mut slot) = slot.lock() {
            #[cfg(feature = "memory-profile")]
            let consumed_tick =
                observe_script_slot(&frame, driver, &snapshot, &mut slot, &mut pass);
            #[cfg(not(feature = "memory-profile"))]
            observe_script_slot(&frame, driver, &snapshot, &mut slot, &mut pass);
            #[cfg(feature = "memory-profile")]
            if consumed_tick {
                crate::work_oracle_profile::consume_latest(name, tick);
            }
        }
    }
    if let Some(run_policy) = run_policy {
        run_policy.sync_runtime(pass.policy_runtime_generation);
        run_policy.set_loc_projection_wanted(pass.loc_projection_wanted);
        if let Some(update) = pass.run_policy_update.take() {
            update.apply(run_policy);
        }
        run_policy.observe_script_wait(pass.script_wait, tick);
    }
    #[cfg(feature = "js")]
    if let Some(channels) = channels {
        pump_slot_channels(scripts, channels, channel_world, up, &mut pass);
    }
    #[cfg(test)]
    if DELAY_ORDERED_DRAIN.with(|delay| delay.replace(false)) {
        pass.has_native_actions = false;
    }
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    if let (Some(file), Some(snapshot)) = (frame.file, snapshot.read()) {
        file.role.dispatch_calls(file.run, snapshot, file.source);
        if file.role.fenced() {
            return ScriptObservation {
                wrote: pass.wrote,
                journal_paint_hidden: pass.journal_paint_hidden,
                exclusive: true,
            };
        }
        if cheats
            .lock()
            .unwrap()
            .get(frame.name)
            .is_some_and(|rows| !rows.is_empty())
        {
            file.role.reject_effect(file.run, "queued cheat");
            return ScriptObservation {
                wrote: pass.wrote,
                journal_paint_hidden: pass.journal_paint_hidden,
                exclusive: true,
            };
        }
    }
    if !dispatch_observed_slot_actions(
        &frame,
        driver,
        &mut snapshot,
        observed_slot.as_ref(),
        &mut pass,
    ) {
        return ScriptObservation {
            wrote: pass.wrote,
            journal_paint_hidden: pass.journal_paint_hidden,
            exclusive: pass.exclusive,
        };
    }
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    if frame.file.is_none() {
        dispatch_queued_cheats(
            &frame,
            driver,
            &snapshot,
            cheats,
            debug_replies,
            &mut pass.wrote,
        );
    }
    #[cfg(not(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    )))]
    dispatch_queued_cheats(
        &frame,
        driver,
        &snapshot,
        cheats,
        debug_replies,
        &mut pass.wrote,
    );
    ScriptObservation {
        wrote: pass.wrote,
        journal_paint_hidden: pass.journal_paint_hidden,
        exclusive: pass.exclusive,
    }
}

fn observe_script_slot(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &SnapshotArgument<'_>,
    slot: &mut SlotScript,
    pass: &mut ObservePassState,
) -> WorkOracleTickConsumed {
    #[cfg(feature = "memory-profile")]
    let mut work_tick_consumed = false;
    let nav = frame
        .world
        .as_ref()
        .and_then(|world| nav_planner::producer::lease(world).ok());
    slot.observe_lifecycle();
    let bank_selection = slot.bank_selection_input();
    let work_scope = slot.work_scope();
    if let Some(bot) = frame
        .navs
        .lock()
        .expect("navigation state mutex is not poisoned")
        .get_mut(frame.name)
    {
        bot.work_scope = work_scope;
        bot.quest_context = super::script_nav::route_quest_context(slot, frame.tick);
    }
    // Only the random-event guardian holds the seat (`SessionHeld`,
    // `28-seat-sg.md:65`; `27-decision-r5.md` §6). Every other frame
    // hold is a held tick (`28-seat-sg.md:64`): the seat is not frozen,
    // it drops the held frames' gameplay, and it keeps the abort releases
    // for the first frame after the hold (operator decision
    // 2026-10-16, `SlotScript::seat_host_hold`). A session boundary
    // reconnects or resets the seat (`SlotScript::reconnect_session_work`,
    // `reset_session_work`); a native run's seat also holds through
    // `align_seat_session`.
    slot.seat_guardian_hold(frame.guardian_hold);
    slot.observe_player_fix(frame.tick, snapshot.read());
    slot.seat_host_hold(frame.hold && !frame.guardian_hold);
    let prayer_cleanup_hold = apply_prayer_cleanup(frame, driver, snapshot.read(), slot);
    if matches!(
        slot.state(),
        script::RunState::Starting | script::RunState::Paused
    ) && slot.surface_active()
    {
        let (update, queued, _) = drain_observed_host_interacts(slot, nav.as_ref());
        if let Some(update) = update {
            pass.run_policy_update = Some(update);
        }
        // Ownership already removed game rows; retained non-game rows
        // follow the same pause rule as an unowned batch in every frame.
        slot.restore_host_interacts(queued);
    }
    // Reap a script-requested Stop before advancing host continuations.
    emit_script_debug_logs(slot, frame.name);
    if matches!(
        slot.state(),
        script::RunState::Idle | script::RunState::Error
    ) {
        retire_terminal_slot(frame, slot);
    }
    slot.on_is_up(frame.up);
    // Compiled clue machine: apply the owed abort and this frame's
    // pause/hold freeze here, on the slot's own thread, whether or not
    // this frame dispatches a tick. A Load slot's isolate thread runs the
    // same hooks for its own instance.
    slot.sync_compiled_clue(
        frame.hold
            || frame.ours
            || !frame.up
            || !snapshot
                .read()
                .is_some_and(|snap| snap.ingame() && snap.scene_state() == 2),
    );
    let mut host_results_dirty = deliver_slot_nav_outcomes(frame, slot, bank_selection);
    pass.slot_work_epoch = Some(slot.work_epoch());
    #[cfg(feature = "js")]
    {
        pass.channel_generation = slot.runtime_generation();
        // Region loads briefly clear `up`; the isolate and its browser-style
        // channel survive them. Session boundaries suspend the broker in the
        // slot loop before this observation runs.
        pass.channel_active = slot.surface_active()
            && matches!(
                slot.state(),
                script::RunState::Running | script::RunState::Paused
            );
    }
    pass.pending_bank_op_active = settle_pending_bank_op(frame, snapshot.read(), slot);
    pass.pending_withdraw_x_active =
        settle_pending_withdraw_x(frame, driver, snapshot.read(), slot, &mut pass.wrote);
    host_results_dirty |= slot.posted_snapshot_facts().is_some_and(|last| {
        last.withdraw_x_result_seq != slot.withdraw_x_result().0
            || last.bank_op_result_seq != slot.bank_op_result().0
    });
    // Evidence wakes use the latest observed PLAYER_INFO tick. They poll
    // compiled/API/compat machines, never dispatch another JS game tick.
    // Held runs remain frozen, and frames before the first tick cannot
    // obtain an interaction budget.
    let recovery_hold = slot.watchdog().holds_script_actions();
    let wake = observe_wake(
        frame.tick_edge,
        frame.tick,
        frame.wait_families_dirty,
        host_results_dirty,
        slot.seat_answer_owed(),
        prayer_cleanup_hold || frame.hold || recovery_hold,
    );
    // Load Gather owns its own committed permissions; other native
    // ticks use the compiled card's current permissions. Pass the
    // same callback value to selection and route admission.
    pass.walk_permissions = slot
        .api_gather_walk_permissions()
        .or_else(|| slot.native_walk_permissions());
    if wake != ObserveWake::None && (slot.surface_active() || slot.native_run().is_some()) {
        let globals = {
            let navs = frame.navs.lock().unwrap();
            super::walk_permissions::globals_for(navs.get(frame.name))
        };
        let allow_wilderness = globals.allow_wilderness
            || pass
                .walk_permissions
                .is_some_and(|bits| bits.allow_wilderness);
        slot.refresh_bank_preferences(snapshot.read(), allow_wilderness);
    }
    let running = slot.state() == script::RunState::Running;
    if wake != ObserveWake::None && running {
        let tick_input = SlotTickInput {
            wake,
            // Guardian `hold` freezes clocks/nav and cancels owned recovery.
            // Recovery hold is host-owned and must still reach the isolate so
            // loop/pump freeze, without being treated as that external freeze.
            // `recovery_hold` is read above: the watchdog hold is part of the wake gate.
            isolate_hold: frame.hold || recovery_hold || prayer_cleanup_hold,
            walk_permissions: pass.walk_permissions,
            #[cfg(any(feature = "js", feature = "luau"))]
            bank_selection,
            nav: nav.as_ref(),
        };
        #[cfg(feature = "memory-profile")]
        {
            let observer_consumed = tick_running_slot(
                frame,
                driver,
                snapshot.read(),
                slot,
                &tick_input,
                &mut pass.wrote,
            );
            work_tick_consumed = frame.tick_edge
                && running
                && !tick_input.isolate_hold
                && !frame.ours
                && observer_consumed;
        }
        #[cfg(not(feature = "memory-profile"))]
        tick_running_slot(
            frame,
            driver,
            snapshot.read(),
            slot,
            &tick_input,
            &mut pass.wrote,
        );
    }
    pass.child_rows = step_guardian_fight_child(
        frame,
        driver,
        snapshot.read(),
        slot,
        host_results_dirty,
        &mut pass.wrote,
    );
    sync_nav_bot_slot_state(frame, slot, false);
    emit_script_debug_logs(slot, frame.name);
    if slot.surface_active() && slot.state() != script::RunState::Running {
        slot.retain_held_seat_batches();
    }
    let journal_wall_now =
        step_slot_watchdog(frame, driver, snapshot.read(), slot, &mut pass.interact);
    drain_slot_interacts(
        frame,
        snapshot.read(),
        slot,
        nav.as_ref(),
        prayer_cleanup_hold,
        pass,
    );
    // Lifecycle/log/watchdog work above can stop or replace the runtime.
    // Sync to the state that leaves this observation; each drained policy
    // row retains its producer generation so a pre-restart row fails the
    // host fence instead of being relabelled as the replacement runtime.
    pass.policy_runtime_generation = matches!(
        slot.state(),
        script::RunState::Starting | script::RunState::Running | script::RunState::Paused
    )
    .then_some(slot.runtime_generation());
    pass.loc_projection_wanted = slot.loc_projection_wanted();
    pass.has_native_actions = slot.has_native_actions();
    pass.has_approach_watch = slot.has_approach_watch();
    pass.journal_paint_hidden = journal_wall_now.is_some_and(|now| slot.journal_paint_hidden(now));
    pass.script_wait = slot
        .script_interaction_wait(journal_wall_now.unwrap_or_else(Instant::now), frame.tick)
        .map(|wait| host::ScriptWait {
            key: wait.key,
            deadline_tick: wait.deadline_tick,
        });
    #[cfg(feature = "memory-profile")]
    {
        work_tick_consumed
    }
    #[cfg(not(feature = "memory-profile"))]
    {}
}

fn apply_prayer_cleanup(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
) -> bool {
    let stop_prayers = slot.take_stop_prayer_cleanup();
    let Some(snapshot) = snapshot.filter(|_| frame.up) else {
        return false;
    };
    let mut bots = frame.navs.lock().unwrap();
    if !stop_prayers.is_empty() {
        // The bot exists on every steady frame; `entry` would build
        // an owned key per call. Borrow it first, and pay for the
        // key only on the one path that inserts.
        let bot = match bots.get_mut(frame.name) {
            Some(bot) => bot,
            None => bots.entry(frame.name.to_owned()).or_default(),
        };
        super::script_walk::owe_combat_prayers_off(bot, stop_prayers, snapshot.tick() as u16);
    }
    if let Some(bot) = bots.get_mut(frame.name) {
        super::script_walk::finish_combat_prayers(driver, snapshot, bot, Some(frame.name));
        bot.combat_prayer_off.is_some()
    } else {
        false
    }
}

fn retire_terminal_slot(frame: &ObserveFrame<'_>, slot: &mut SlotScript) {
    if let Some(generation) = slot.terminal_lifecycle_generation() {
        if frame
            .navs
            .lock()
            .unwrap()
            .get(frame.name)
            .is_some_and(|bot| bot.compat_walk_request_id().is_some())
        {
            super::script_interact::retire_logical_walk(
                Some(slot),
                frame.navs,
                frame.name,
                None,
                script::native::WalkEnd::Cancelled,
            );
        }
        if reset_script_nav(frame.navs, frame.name, Some(generation)) {
            retire_run_status(frame.statuses, frame.name);
        }
    } else if frame
        .navs
        .lock()
        .unwrap()
        .get(frame.name)
        .is_some_and(|bot| bot.script_walk_armed() || bot.compat_walk_request_id().is_some())
    {
        // Legacy self-stops without a terminal receipt can only own a walk.
        super::script_interact::retire_logical_walk(
            Some(slot),
            frame.navs,
            frame.name,
            None,
            script::native::WalkEnd::Cancelled,
        );
        retire_run_status(frame.statuses, frame.name);
    }
}

fn deliver_slot_nav_outcomes(
    frame: &ObserveFrame<'_>,
    slot: &mut SlotScript,
    bank_selection: script::native::snapshot_source::BankSelectionInput,
) -> bool {
    // Deliver only the terminal belonging to this still-live native owner.
    // The slot repeats the run/action fence before accepting the receipt.
    let mut host_results_dirty = false;
    if let Some(bot) = frame.navs.lock().unwrap().get_mut(frame.name) {
        host_results_dirty |= host_completion_changed(slot, bot, bank_selection);
        let native_terminal = bot
            .native_end
            .as_ref()
            .is_some_and(|(owner, _)| owner.request_id().get() == bot.walk_outcome_request_id)
            || bot.native_walk.as_ref().is_some_and(|owner| {
                owner.live() && owner.request_id().get() == bot.walk_outcome_request_id
            });
        deliver_native_walk_end(slot, bot, frame.tick);
        let compat_handover = super::observe_compat_walk(
            slot,
            bot,
            frame
                .here
                .map(|(x, z, level)| api::snapshot::WorldTile { x, z, level }),
            frame.name,
        );
        host_results_dirty |= deliver_native_advice(slot, bot, frame.tick);
        // A newly armed walk may already have replaced the completed
        // route. Its predecessor still owns a release slot. Only when
        // the same request id remains armed must the route generation
        // match, so a stale outcome cannot free the new arm.
        let terminal_request = if compat_handover {
            None
        } else {
            api::identity::RequestId::from_raw(bot.walk_outcome_request_id)
                .filter(|request| {
                    request.get() != bot.walk_request_id
                        || bot.walk_outcome_generation == bot.route_generation
                })
                .map(|request| {
                    if native_terminal {
                        SeatWalkTerminal::Native(request)
                    } else {
                        SeatWalkTerminal::Load(request)
                    }
                })
        };
        host_results_dirty |= slot.observe_walk_outcome(
            bot.walk_outcome_seq,
            bot.compiled_walk_cancel_reason(),
            terminal_request,
        );
    }
    host_results_dirty
}

fn bank_session_valid(snapshot: Option<&GameSnapshot>, bank_generation: u64) -> bool {
    snapshot.is_some_and(|snap| {
        snap.bank_component_id() >= 0
            && snap.bank_loaded()
            && snap.bank_session_generation() == bank_generation
    })
}

fn settle_pending_bank_op(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
) -> bool {
    let Some(pending) = slot.pending_bank_op() else {
        return false;
    };
    if frame.hold || slot.state() == script::RunState::Paused {
        slot.freeze_pending_bank_op();
        return true;
    }
    slot.resume_pending_bank_op();
    if !bank_session_valid(snapshot, pending.bank_generation) {
        slot.complete_bank_op(false);
        return false;
    }
    if matches!(
        pending.kind,
        script::slot::PendingBankOpKind::WithdrawXAction
    ) {
        // Raw open-only `Withdraw X`: the accepted menu action is
        // the result the frozen caller awaits (it types the amount
        // + Enter itself), so no bank or inventory delta can exist
        // yet. Acknowledge on the same generation/bank-open gate
        // the counted ops settle through.
        slot.complete_bank_op(true);
        return false;
    }
    let current = snapshot.map_or(0, |snap| match pending.kind {
        script::slot::PendingBankOpKind::Deposit => snap
            .bank_side()
            .iter()
            .filter(|item| item.def.id == pending.item_id)
            .map(|item| item.count)
            .sum(),
        // The open-only X kind never reaches the delta
        // branch: it acknowledged on the session gate above.
        script::slot::PendingBankOpKind::Withdraw
        | script::slot::PendingBankOpKind::WithdrawXAction => snap
            .bank()
            .iter()
            .filter(|item| item.def.id == pending.item_id)
            .map(|item| item.count)
            .sum(),
    });
    let inventory_increased = matches!(pending.kind, script::slot::PendingBankOpKind::Withdraw)
        && frame.inv.is_some_and(|items| {
            items
                .iter()
                .filter(|(id, _)| *id == pending.item_id)
                .map(|(_, count)| *count)
                .sum::<i32>()
                > pending.before_inventory_count
        });
    if current < pending.before_count || inventory_increased {
        slot.complete_bank_op(true);
        false
    } else if pending.expired() {
        slot.complete_bank_op(false);
        false
    } else {
        true
    }
}

fn settle_pending_withdraw_x(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    wrote: &mut bool,
) -> bool {
    let Some(pending) = slot.pending_withdraw_x() else {
        return false;
    };
    if frame.hold || slot.state() == script::RunState::Paused {
        slot.freeze_pending_withdraw_x();
        return true;
    }
    slot.resume_pending_withdraw_x();
    if !bank_session_valid(snapshot, pending.bank_generation) {
        slot.complete_withdraw_x(false);
        return false;
    }
    match pending.phase {
        script::slot::PendingWithdrawXPhase::Dialog => {
            if pending.expired() {
                slot.complete_withdraw_x(false);
                false
            } else if snapshot.is_some_and(GameSnapshot::count_dialog_open) {
                let sent = snapshot.is_some_and(|snap| {
                    matches!(
                        api::interact::Interactions::new(snap, driver).answer_count(pending.count),
                        api::interact::SendResult::Sent { .. }
                    )
                });
                if sent {
                    *wrote = true;
                    slot.set_pending_withdraw_x(Some(pending.waiting_settlement()));
                    true
                } else {
                    slot.complete_withdraw_x(false);
                    false
                }
            } else {
                true
            }
        }
        script::slot::PendingWithdrawXPhase::Settlement => {
            let (current, full) = if let Some(rows) = frame.inv {
                (
                    rows.iter()
                        .filter(|(id, _)| *id == pending.item_id)
                        .map(|(_, count)| *count)
                        .sum::<i32>(),
                    snapshot.is_some_and(|snap| {
                        snap.inventory_size() > 0 && rows.len() >= snap.inventory_size() as usize
                    }),
                )
            } else {
                snapshot.map_or((0, false), |snap| {
                    (
                        snap.inventory()
                            .iter()
                            .filter(|item| item.def.id == pending.item_id)
                            .map(|item| item.count)
                            .sum::<i32>(),
                        snap.inventory_size() > 0
                            && snap.inventory().len() >= snap.inventory_size() as usize,
                    )
                })
            };
            if current >= pending.target || (current > pending.before && full) {
                slot.complete_withdraw_x(true);
                false
            } else if pending.expired() {
                slot.complete_withdraw_x(false);
                false
            } else {
                true
            }
        }
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
fn snapshot_nav_state(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    bank_selection: script::native::snapshot_source::BankSelectionInput,
) -> PostedNavState {
    let mut all = navs.lock().unwrap();
    match all.get_mut(name) {
        Some(b) => {
            #[cfg(feature = "js")]
            let inspect_posted = b.inspect.posted();
            #[cfg(not(feature = "js"))]
            let inspect_posted = route_inspect::PostedInspect::default();
            // The live refusal guard is released only once the isolate accepts
            // the snapshot carrying this outcome (`post_script_snapshot`).
            PostedNavState {
                teleports_enabled: b.allow_teleports,
                walk: PostedWalkOutcome {
                    seq: b.walk_outcome_seq,
                    generation: b.walk_outcome_generation,
                    request_id: b.walk_outcome_request_id,
                    failed: b.walk_outcome_failed,
                    x: b.walk_outcome_x,
                    z: b.walk_outcome_z,
                    level: b.walk_outcome_level,
                    radius: b.walk_outcome_radius,
                    allow_teleports: b.walk_outcome_allow_teleports,
                    blocked: b.walk_outcome_blocked,
                    no_path: b.walk_outcome_no_path,
                    remaining_request_id: b.walk_request_id,
                    remaining: b.traveller.remaining() as u64,
                    cancel_reason: b.walk_outcome_cancel_reason,
                    user_move_intent_seq: b.user_move_intent_seq,
                },
                door_crossing: b.door_crossing.clone(),
                walk_missing_carry: b.walk_missing_carry.clone(),
                inspect_posted,
                bank_selection,
            }
        }
        None => PostedNavState {
            teleports_enabled: false,
            walk: PostedWalkOutcome {
                seq: 0,
                generation: 0,
                request_id: 0,
                failed: false,
                x: 0,
                z: 0,
                level: 0,
                radius: 0,
                allow_teleports: false,
                blocked: false,
                no_path: false,
                remaining_request_id: 0,
                remaining: 0,
                cancel_reason: script::native::WalkCancelReason::None,
                user_move_intent_seq: 0,
            },
            door_crossing: None,
            walk_missing_carry: Vec::new(),
            inspect_posted: route_inspect::PostedInspect::default(),
            bank_selection: script::native::snapshot_source::BankSelectionInput::default(),
        },
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
fn post_surface_page(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    tick_input: &SlotTickInput<'_>,
    delivery: SurfacePageDelivery<'_, '_>,
) -> bool {
    // Post the FlatBuffer snapshot blob on every tick edge — held or not — so
    // the isolate's Game/Inventory/Skills/Bank/Banking/EventSignal read what
    // this observe saw (only these fields — no World clone). The blob's `hold`
    // mirrors onto `__rs2b0t_host.hold` so a posted hold freezes the isolate
    // without a probe poke. The post is a delta — `tick` always, other fields
    // only when changed vs the slot's last post (a 50+ isolate wall never
    // resends unchanged tables). The packed banks are re-posted when the
    // NavWorld identity changed (identity = the shared Arc's pointer), not
    // when the stand list merely rebuilds identical.
    #[cfg(feature = "js")]
    let world_id = frame.world.as_ref().map(|w| Arc::as_ptr(w) as usize);
    #[cfg(feature = "js")]
    let force_banks = world_id.is_some_and(|id| slot.last_world_id() != Some(id));
    #[cfg(feature = "js")]
    let npc_boxes = frame.npc_boxes;
    #[cfg(not(feature = "js"))]
    let npc_boxes: Option<&[script::native::snapshot_source::NpcBoxInput]> = None;

    let posted_nav = snapshot_nav_state(frame.navs, frame.name, tick_input.bank_selection);
    let walk_seq = posted_nav.walk.seq;
    let (withdraw_x_result_seq, withdraw_x_result) = slot.withdraw_x_result();
    let (bank_op_result_seq, bank_op_result) = slot.bank_op_result();
    // The published failure's shopping list, as the isolate reads
    // it: the diagnosis' own ids and counts, with the host obj
    // table's display name beside them when it has one. Always
    // supplied — an empty list is the observed "no named short",
    // so a clear is never omitted.
    let carry_rows: Vec<script::native::snapshot_source::CarryInput<'_>> = posted_nav
        .walk_missing_carry
        .iter()
        .map(|row| script::native::snapshot_source::CarryInput {
            id: row.id,
            count: row.count,
            name: frame.obj_names.and_then(|names| names.name(row.id)),
        })
        .collect();
    let packed = pack_cached_reach(
        slot.reach_pack_cache(),
        snapshot,
        frame.here,
        frame.world.as_deref(),
        frame.canlight,
    );
    let door_crossing = posted_nav
        .door_crossing
        .as_ref()
        .map(
            |(request_id, crossing)| script::native::snapshot_source::DoorCrossingInput {
                request_id: *request_id,
                tile: script::native::snapshot_source::TileInput {
                    x: crossing.tile.x,
                    z: crossing.tile.z,
                    level: crossing.tile.level,
                },
                name: &crossing.name,
                open_sent: crossing.open_sent,
                opened: crossing.opened,
                stepped: crossing.stepped,
                crossed: crossing.crossed,
            },
        );
    let accepted = with_script_snapshot_input_shorts(
        frame.tick,
        frame.here,
        frame.up,
        frame.inv,
        snapshot,
        frame.obj_names,
        frame.world.as_deref(),
        npc_boxes,
        tick_input.isolate_hold,
        frame.ours,
        posted_nav.teleports_enabled,
        withdraw_x_result_seq,
        withdraw_x_result,
        bank_op_result_seq,
        bank_op_result,
        frame.canlight,
        posted_nav.walk,
        door_crossing,
        &carry_rows,
        posted_nav.inspect_posted,
        posted_nav.bank_selection,
        Some(packed.view.as_ref()),
        packed.flood.as_deref(),
        packed.stamp,
        Some(frame.guardian_active_event.unwrap_or("")),
        |input, native| {
            post_script_snapshot(
                slot,
                frame.navs,
                frame.name,
                walk_seq,
                |slot| match delivery {
                    #[cfg(feature = "js")]
                    SurfacePageDelivery::Posted { wake_waits } => {
                        if wake_waits {
                            slot.post_snapshot_wake(
                                input,
                                native,
                                force_banks,
                                frame.inv.is_none() && input.inv_size == 0,
                            )
                        } else {
                            slot.post_snapshot_delta(input, native, force_banks)
                        }
                    }
                    SurfacePageDelivery::Lent { wake, ctx } => {
                        let outcome = match wake {
                            SurfaceWake::Tick { held } => {
                                slot.on_game_tick_lent(ctx, held, input, native)
                            }
                            SurfaceWake::Evidence => {
                                slot.on_snapshot_change_lent(ctx, input, native)
                            }
                            SurfaceWake::SeatPage { release_floor } => {
                                slot.on_seat_page_lent(ctx, release_floor, input, native)
                            }
                        };
                        matches!(outcome, LentOutcome::Accepted)
                    }
                },
            )
        },
    );
    #[cfg(feature = "js")]
    if matches!(slot.surface_input_delivery(), InputDelivery::Posted) {
        slot.store_last_world_id(world_id);
    }
    accepted
}
#[cfg(feature = "memory-profile")]
type WorkOracleTickConsumed = bool;
#[cfg(not(feature = "memory-profile"))]
type WorkOracleTickConsumed = ();

fn tick_running_slot(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    tick_input: &SlotTickInput<'_>,
    wrote: &mut bool,
) -> WorkOracleTickConsumed {
    #[cfg(feature = "memory-profile")]
    let mut tick_consumed = false;
    // A seat answer posts its page after its poll, below.
    #[cfg(feature = "js")]
    if tick_input.wake != ObserveWake::SeatAnswer
        && slot.surface_active()
        && matches!(slot.surface_input_delivery(), InputDelivery::Posted)
    {
        let wake_waits = tick_input.wake == ObserveWake::Evidence;
        post_surface_page(
            frame,
            snapshot,
            slot,
            tick_input,
            SurfacePageDelivery::Posted { wake_waits },
        );
    }
    if tick_input.isolate_hold {
        #[cfg(any(feature = "js", feature = "luau"))]
        if slot.surface_active() && matches!(slot.surface_input_delivery(), InputDelivery::Lent) {
            let mut ctx = ScriptCtx {
                driver,
                tick: frame.tick,
                here: frame.here,
                walk: None,
                walk_with: None,
                inv: frame.inv,
                snapshot,
                obj_names: frame.obj_names,
                compiled: script::CompiledTick {
                    hold: tick_input.isolate_hold,
                    ..Default::default()
                },
            };
            let _accepted = post_surface_page(
                frame,
                snapshot,
                slot,
                tick_input,
                SurfacePageDelivery::Lent {
                    wake: SurfaceWake::Tick {
                        held: tick_input.isolate_hold,
                    },
                    ctx: &mut ctx,
                },
            );
            *wrote = true;
        }
        if !frame.guardian_hold && !slot.surface_active() {
            slot.seat_held_tick();
        }
        // Isolate: tick for onPaint only (hold gate inside V8 via
        // snapshot.hold). Recovery hold is distinct from guardian hold:
        // nav follow of the owned recovery route continues, but script
        // walk arms are not provided. Compiled: skip on guardian hold.
        #[cfg(feature = "js")]
        if slot.surface_active() && matches!(slot.surface_input_delivery(), InputDelivery::Posted) {
            slot.on_game_tick(&mut ScriptCtx {
                driver,
                tick: frame.tick,
                here: frame.here,
                walk: None,
                walk_with: None,
                inv: frame.inv,
                snapshot,
                obj_names: frame.obj_names,
                compiled: script::CompiledTick {
                    hold: tick_input.isolate_hold,
                    ..Default::default()
                },
            });
            *wrote = true;
        }
        #[cfg(feature = "memory-profile")]
        return false;
        #[cfg(not(feature = "memory-profile"))]
        return;
    }

    let selected = slot.compiled_game_data();
    let world_members = slot.world_members();
    let packed = selected.as_ref().map(|_| {
        pack_cached_reach(
            slot.reach_pack_cache(),
            snapshot,
            frame.here,
            frame.world.as_deref(),
            frame.canlight,
        )
    });
    // The compiled tick borrows the account's bank memory through this read
    // guard and nothing after it does (design-bank-snapshot §1.2): the guard
    // ends with this function, before effect dispatch, logging and queued cheats.
    let bank_memory = frame.bank_memory.map(parking_lot::RwLock::read);
    // Keep the real lifecycle gate stable through this callback.
    // Its guard drops when this function returns, before the caller
    // dispatches host effects.
    let service_gate_guard = if slot.native_run().is_some() || slot.surface_active() {
        frame.service_arm.map(SlotArm::session_gate)
    } else {
        None
    };
    let service_gate = service_gate_guard.as_deref();
    let walk_danger = frame.world.as_deref().map(|world| {
        crate::walk_permissions::SelectionDangerQuery::new(
            frame.navs,
            frame.name,
            world,
            snapshot,
            tick_input.walk_permissions,
        )
    });
    let wilderness = frame
        .world
        .as_deref()
        .and_then(|world| nav_planner::producer::wilderness_view(world).ok())
        .map(PackWilderness);
    // Copy only the small fact, not the slot owner or its tables.
    let (condition, poison_unknown_pulse, pvp_globals) = {
        let navs = frame.navs.lock().unwrap();
        let bot = navs.get(frame.name);
        (
            bot.and_then(|bot| bot.condition.current().copied()),
            bot.map(|bot| bot.condition.unknown_pulse()),
            // The cached, worker-built projection of the shared
            // preferences; a cold or refused store reads as no
            // setting, which a combat request then treats as off.
            bot.and_then(|bot| bot.walk_globals_store.as_ref())
                .and_then(|preferences| preferences.pvp_globals().ok()),
        )
    };
    let mut ctx = ScriptCtx {
        driver,
        tick: frame.tick,
        here: frame.here,
        walk: None,
        walk_with: None,
        inv: frame.inv,
        snapshot,
        obj_names: frame.obj_names,
        compiled: script::CompiledTick {
            service_gate,
            selected: selected.as_deref(),
            reach: packed.as_ref().map(|packed| packed.view.as_ref()),
            reach_flood: packed.as_ref().and_then(|packed| packed.flood.as_deref()),
            bank_memory: bank_memory.as_deref(),
            bank_preferences: slot.bank_preferences(),
            condition,
            poison_unknown_pulse,
            cure_poison: frame.cure_poison,
            collision: frame
                .world
                .as_deref()
                .and_then(|world| nav_planner::producer::collision_view(world).ok()),
            nav: tick_input.nav,
            wilderness: wilderness
                .as_ref()
                .map(|levels| levels as &dyn script::native::WildernessLevels),
            pvp_globals,
            walk_danger: walk_danger
                .as_ref()
                .map(|query| query as &dyn script::native::WalkDangerQuery),
            shop_keepers: frame
                .world
                .as_deref()
                .and_then(|world| world.shop_keeper_facts()),
            hold: frame.hold || frame.ours,
            world_members,
            ..Default::default()
        },
    };
    if let Some(gate) = service_gate {
        slot.align_seat_session(gate.ready());
    }
    match tick_input.wake {
        ObserveWake::Tick => {
            #[cfg(any(feature = "js", feature = "luau"))]
            {
                if slot.surface_active()
                    && matches!(slot.surface_input_delivery(), InputDelivery::Lent)
                {
                    let _accepted = post_surface_page(
                        frame,
                        snapshot,
                        slot,
                        tick_input,
                        SurfacePageDelivery::Lent {
                            wake: SurfaceWake::Tick {
                                held: tick_input.isolate_hold,
                            },
                            ctx: &mut ctx,
                        },
                    );
                    #[cfg(feature = "memory-profile")]
                    {
                        tick_consumed = _accepted;
                    }
                } else {
                    #[cfg(feature = "memory-profile")]
                    let native_dispatch = !slot.surface_active() && slot.native_run().is_some();
                    slot.on_game_tick(&mut ctx);
                    #[cfg(feature = "memory-profile")]
                    {
                        tick_consumed = native_dispatch;
                    }
                }
            }
            #[cfg(all(feature = "memory-profile", not(any(feature = "js", feature = "luau"))))]
            let native_dispatch = slot.native_run().is_some();
            #[cfg(not(any(feature = "js", feature = "luau")))]
            slot.on_game_tick(&mut ctx);
            #[cfg(all(feature = "memory-profile", not(any(feature = "js", feature = "luau"))))]
            {
                tick_consumed = native_dispatch;
            }
        }
        ObserveWake::Evidence => {
            #[cfg(any(feature = "js", feature = "luau"))]
            {
                if slot.surface_active()
                    && matches!(slot.surface_input_delivery(), InputDelivery::Lent)
                {
                    let _accepted = post_surface_page(
                        frame,
                        snapshot,
                        slot,
                        tick_input,
                        SurfacePageDelivery::Lent {
                            wake: SurfaceWake::Evidence,
                            ctx: &mut ctx,
                        },
                    );
                } else {
                    slot.on_snapshot_change(&mut ctx);
                }
            }
            #[cfg(not(any(feature = "js", feature = "luau")))]
            slot.on_snapshot_change(&mut ctx);
        }
        ObserveWake::SeatAnswer => {
            #[cfg(any(feature = "js", feature = "luau"))]
            {
                if slot.surface_active()
                    && matches!(slot.surface_input_delivery(), InputDelivery::Lent)
                {
                    if slot.on_seat_answer(&mut ctx) {
                        let carried = slot.seat_answer_seq();
                        let carried_terminal = slot.seat_result_seq();
                        let floor = slot.seat_terminal_dispatched();
                        let accepted = post_surface_page(
                            frame,
                            snapshot,
                            slot,
                            tick_input,
                            SurfacePageDelivery::Lent {
                                wake: SurfaceWake::SeatPage {
                                    release_floor: floor,
                                },
                                ctx: &mut ctx,
                            },
                        );
                        if accepted {
                            slot.mark_seat_answer_dispatched(carried, carried_terminal);
                        }
                        note_seat_page(
                            slot,
                            frame.name,
                            frame.tick,
                            (carried, carried_terminal, floor),
                            (accepted, accepted),
                        );
                        *wrote = true;
                    }
                } else {
                    // Poll only the answered consumers, then publish what
                    // the poll produced as one page and one seat dispatch.
                    #[cfg(feature = "js")]
                    if slot.on_seat_answer(&mut ctx) {
                        let carried = slot.seat_answer_seq();
                        let carried_terminal = slot.seat_result_seq();
                        let floor = slot.seat_terminal_dispatched();
                        let page_accepted = post_surface_page(
                            frame,
                            snapshot,
                            slot,
                            tick_input,
                            SurfacePageDelivery::Posted { wake_waits: true },
                        );
                        let dispatch_accepted = slot.on_seat_page_at(frame.tick, floor);
                        if page_accepted && dispatch_accepted {
                            slot.mark_seat_answer_dispatched(carried, carried_terminal);
                        }
                        note_seat_page(
                            slot,
                            frame.name,
                            frame.tick,
                            (carried, carried_terminal, floor),
                            (page_accepted, dispatch_accepted),
                        );
                        *wrote = true;
                    }
                    #[cfg(not(feature = "js"))]
                    let _ = &mut ctx;
                }
            }
            #[cfg(not(any(feature = "js", feature = "luau")))]
            let _ = &mut ctx;
        }
        ObserveWake::None => {}
    }
    if tick_input.wake != ObserveWake::SeatAnswer {
        *wrote = true;
    }
    #[cfg(feature = "memory-profile")]
    {
        tick_consumed
    }
    #[cfg(not(feature = "memory-profile"))]
    {}
}
#[cfg(all(test, feature = "memory-profile"))]
mod work_oracle_consumption_tests {
    use super::{script_observe_cached, Client};
    use client::client::ClientConfig;
    use script::native::{NativeTick, Script, ScriptFailure, ScriptFlow};
    use std::collections::{HashMap, VecDeque};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    struct CountingTick(Arc<AtomicUsize>);

    impl Script for CountingTick {
        fn tick(&mut self, _ctx: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(ScriptFlow::Continue)
        }
    }

    #[test]
    fn only_dispatched_native_ticks_are_profiled() {
        if !api::test_support::game_data_available() {
            return;
        }
        const ACCOUNT: &str = "work-oracle-observer-test";
        let _guard = crate::work_oracle_profile::TEST_LOCK.lock().unwrap();
        crate::work_oracle_profile::clear_for_test();

        let mut client = Client::new(ClientConfig {
            host: "127.0.0.1".into(),
            port: 1,
            cache_dir: String::new(),
            members: true,
            lowmem: true,
        });
        let scripts: super::super::ScriptWall = Arc::new(Mutex::new(HashMap::new()));
        let ticks = Arc::new(AtomicUsize::new(0));
        let slot = super::super::script_slot_or_insert(&scripts, ACCOUNT);
        slot.lock()
            .unwrap()
            .start_test_script(Box::new(CountingTick(Arc::clone(&ticks))), None)
            .unwrap();

        let cheats: Arc<Mutex<HashMap<String, VecDeque<String>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        cheats
            .lock()
            .unwrap()
            .insert(ACCOUNT.to_owned(), VecDeque::new());
        let navs = Arc::new(crate::SharedMutex::new(HashMap::new()));
        let world = None;
        let mut observe = |tick, hold| {
            script_observe_cached(
                &mut client,
                ACCOUNT,
                true,
                true,
                tick,
                None,
                None,
                None,
                None,
                None,
                None,
                &scripts,
                &cheats,
                &navs,
                &world,
                hold,
                false,
                None,
                None,
                None,
                None,
                None,
            );
        };

        crate::work_oracle_profile::begin_window(ACCOUNT);
        crate::work_oracle_profile::receive_range(ACCOUNT, 1, 1);
        observe(104, false);
        assert_eq!(ticks.load(Ordering::Relaxed), 1);

        crate::work_oracle_profile::receive_range(ACCOUNT, 2, 1);
        observe(105, true);
        assert_eq!(ticks.load(Ordering::Relaxed), 1);

        slot.lock().unwrap().pause();
        crate::work_oracle_profile::receive_range(ACCOUNT, 3, 1);
        observe(106, false);
        assert_eq!(ticks.load(Ordering::Relaxed), 1);

        let profile = crate::work_oracle_profile::snapshots();
        let slot = profile["slots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|slot| slot["account"].as_str() == Some(ACCOUNT))
            .unwrap();
        assert_eq!(slot["received"].as_array().unwrap().len(), 3);
        let consumed = slot["consumed"].as_array().unwrap();
        assert_eq!(consumed.len(), 1);
        assert_eq!(consumed[0]["seq"], 1);
        assert_eq!(consumed[0]["game_tick"], 104);

        crate::work_oracle_profile::end_window(ACCOUNT);
        crate::work_oracle_profile::clear_for_test();
    }
}

fn step_guardian_fight_child(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    host_results_dirty: bool,
    wrote: &mut bool,
) -> bool {
    // The Guardian's Fight child (design V11D 4.2, step 5). It steps on the
    // fresh snapshot under the Guardian's own hold, only for the token the
    // Guardian published this frame, and never inside a card's tick. Its
    // rows go out through the one dispatch below, and the walk out of a
    // fight that handed over goes through its upkeep guard first.
    let Some((token, online)) = frame.service_arm.and_then(|arm| arm.fight.open()) else {
        return false;
    };
    let (true, Some(snap)) = (slot.guardian_token() == Some(token), snapshot) else {
        return false;
    };
    let (condition, pulse) = {
        let navs = frame.navs.lock().unwrap();
        let bot = navs.get(frame.name);
        (
            bot.and_then(|bot| bot.condition.current().copied()),
            bot.map(|bot| bot.condition.unknown_pulse()),
        )
    };
    if online && (frame.tick_edge || frame.wait_families_dirty || host_results_dirty) {
        let packed = pack_cached_reach(
            slot.reach_pack_cache(),
            Some(snap),
            frame.here,
            frame.world.as_deref(),
            frame.canlight,
        );
        let wilderness = frame
            .world
            .as_deref()
            .and_then(|world| nav_planner::producer::wilderness_view(world).ok())
            .map(PackWilderness);
        let mut ctx = ScriptCtx {
            driver: &mut *driver,
            tick: frame.tick,
            here: frame.here,
            walk: None,
            walk_with: None,
            inv: frame.inv,
            snapshot: Some(snap),
            obj_names: frame.obj_names,
            compiled: script::CompiledTick {
                reach: Some(packed.view.as_ref()),
                reach_flood: packed.flood.as_deref(),
                condition,
                poison_unknown_pulse: pulse,
                cure_poison: frame.cure_poison,
                wilderness: wilderness
                    .as_ref()
                    .map(|levels| levels as &dyn script::native::WildernessLevels),
                ..Default::default()
            },
        };
        slot.guardian_tick(&mut ctx, online);
    }
    if let (true, Some(arm)) = (online, frame.service_arm) {
        let fact = condition.filter(|fact| fact.tick == snap.tick());
        let blocked = slot.guardian_escape_upkeep(token, snap.tick() as u16, |guard| {
            super::script_walk::tick_walk_guard(
                &mut *driver,
                snap,
                guard,
                fact.as_ref(),
                Some(frame.name),
                frame.cure_poison,
            );
        });
        if blocked == Some(false) {
            if let Some(intent) = arm.fight.take_staged(token) {
                let sent = intent.send(&mut *driver, snap);
                if sent.fled() {
                    slot.guardian_escape_sent(token);
                }
                arm.fight.record_sent(sent);
                *wrote = true;
            }
        }
    }
    online && slot.guardian_has_actions()
}

fn sync_nav_bot_slot_state(frame: &ObserveFrame<'_>, slot: &SlotScript, for_dispatch: bool) {
    let mut navs = frame.navs.lock().unwrap();
    // The bot exists on every steady frame; `entry` would build an
    // owned key per observe. Borrow it first, and pay for the key
    // only on the one path that inserts.
    let bot = match navs.get_mut(frame.name) {
        Some(bot) => bot,
        None => navs.entry(frame.name.to_owned()).or_default(),
    };
    bot.work_scope = slot.work_scope();
    if for_dispatch {
        bot.quest_context = super::script_nav::route_quest_context(slot, frame.tick);
    }
    bot.native_permissions = slot.native_walk_permissions();
    bot.bank_preferences = slot.bank_preferences();
    bot.compat_v1 = slot.surface_family() == Some(script::surface::SurfaceFamily::JsV1);
    if !for_dispatch {
        bot.cure_poison = frame.cure_poison;
    }
}

fn step_slot_watchdog(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    interact: &mut Vec<script::interact::QueuedInteract>,
) -> Option<Instant> {
    // Ordinary Pause leaves the isolate queue untouched. Guardian hold
    // has already discarded gameplay and bounded repeated control pages.
    // Running frames drain those controls through the seat below.
    if !(slot.surface_active() || slot.native_run().is_some()) {
        return None;
    }
    let mut lifecycle = Vec::new();
    if slot.state() == script::RunState::Running {
        lifecycle.extend(slot.drain_lifecycle());
    }
    let ready = frame.up
        && frame.here.is_some()
        && snapshot.is_some_and(|snap| snap.ingame() && snap.scene_state() == 2);
    let frozen = frame.hold || !ready || slot.state() == script::RunState::Paused;
    if ready {
        if let Some(snapshot) = snapshot {
            slot.note_levels(snapshot.stats().iter().map(|stat| stat.base));
        }
    }
    let mut xp_slots = [0; 25];
    let xp = if let Some(snapshot) = snapshot {
        for (xp, stat) in xp_slots.iter_mut().zip(snapshot.stats()) {
            *xp = stat.xp;
        }
        &xp_slots[..snapshot.stats().len()]
    } else {
        &[]
    };
    let now = Instant::now();
    if frame.tick_edge {
        if let Some(snapshot) = snapshot {
            slot.note_tick_health(&snapshot.tick_health(), now);
        }
    }
    if frozen {
        if slot.watchdog().recovering_anchor().is_some() {
            if frame.hold {
                let _ = slot.notify_hold_during_walk();
            } else {
                let _ = slot.abort_owned_recovery();
            }
            abort_script_walk(frame.navs, frame.name);
        }
    } else if slot.watchdog().recovering_anchor().is_some() {
        let far = frame
            .here
            .map(|(x, z, level)| {
                slot.watchdog().recovering_anchor().is_some_and(|anchor| {
                    level != anchor.level
                        || script::watchdog::chebyshev_xz((x, z), (anchor.x, anchor.z))
                            > script::watchdog::WALK_RADIUS
                })
            })
            .unwrap_or(true);
        // A recovery Resume re-entered is idle until `feed_watchdog`
        // re-arms its walk below: that is not a failed walk.
        if far && !slot.watchdog().rearm_pending() && recovery_walk_idle(frame.navs, frame.name) {
            match slot.notify_walk_failed(now) {
                script::WatchdogAction::Restart { .. } => {
                    interact.clear();
                    watchdog_restart(slot, frame.name, now);
                }
                other => apply_watchdog_nav_action(
                    other,
                    driver,
                    snapshot,
                    frame.here,
                    frame.navs,
                    frame.world,
                    frame.state.as_ref(),
                    frame.bank_memory,
                    frame.name,
                ),
            }
        }
    }
    let running = slot.state() == script::RunState::Running;
    let action = slot.feed_watchdog(now, frame.here, xp, frozen, running, &lifecycle);
    trace_watchdog_action(slot, frame.name, frame.tick, action);
    match action {
        script::WatchdogAction::Restart { .. } => {
            interact.clear();
            if frozen {
                host_log!(
                    stderr;
                    Category::Watchdog,
                    Level::Warn,
                    slot = frame.name,
                    "restart ignored: frozen"
                );
            } else {
                watchdog_restart(slot, frame.name, now);
            }
        }
        script::WatchdogAction::RequestAnchor => slot.request_recovery_anchor(),
        script::WatchdogAction::WarnHungLoop => {
            // The slot stages its own "watchdog: hung loop" line, which
            // the operator session moves onto the slot log.
            host_log!(
                Category::Echo,
                Level::Warn,
                slot = frame.name,
                "watchdog hung loop (10s)"
            );
        }
        script::WatchdogAction::WarnNoGamePackets => {
            host_log!(
                Category::Echo,
                Level::Warn,
                slot = frame.name,
                "watchdog no game packets for 10 s"
            );
        }
        script::WatchdogAction::HoldInFightPen => {
            host_log!(
                Category::Echo,
                Level::Warn,
                slot = frame.name,
                "watchdog: holding recovery in a Duel Arena fight pen; the recovery anchor is outside the pen"
            );
        }
        other => apply_watchdog_nav_action(
            other,
            driver,
            snapshot,
            frame.here,
            frame.navs,
            frame.world,
            frame.state.as_ref(),
            frame.bank_memory,
            frame.name,
        ),
    }
    slot.sync_native_input_gate();
    Some(now)
}

fn drain_slot_interacts(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    nav: Option<&nav_planner::contract::NavLease>,
    prayer_cleanup_hold: bool,
    pass: &mut ObservePassState,
) {
    if slot.surface_active() {
        if slot.state() != script::RunState::Running {
            return;
        }
        // The seat admits controls and filters captured gameplay before
        // this host stage. A live API Session still fences a carried
        // pre-seat route, not releases or already-admitted rows.
        let (update, reqs, owned) = drain_observed_host_interacts(slot, nav);
        if let Some(update) = update {
            pass.run_policy_update = Some(update);
        }
        if slot.watchdog().holds_script_actions() || owned {
            if owned {
                let _ = take_carried_walk(frame.navs, frame.name, slot.runtime_generation());
                pass.interact
                    .extend(take_script_interacts(reqs, frame.slot_input));
            }
            return;
        }
        let carried = (frame.up && !frame.hold && frame.here.is_some() && snapshot.is_some())
            .then(|| take_carried_walk(frame.navs, frame.name, slot.runtime_generation()))
            .flatten();
        let queued = take_script_interacts(reqs, frame.slot_input);
        let resumed = resumed_walk(carried, queued.iter().map(|q| &q.req), |dest, radius| {
            let (Some((x, z, level)), Some(snapshot)) = (frame.here, snapshot) else {
                return false;
            };
            let view = pack_cached_reach(
                slot.reach_pack_cache(),
                Some(snapshot),
                frame.here,
                frame.world.as_deref(),
                frame.canlight,
            )
            .view;
            api::query::is_arrived(
                api::snapshot::WorldTile { x, z, level },
                dest,
                radius,
                || view,
            )
        });
        pass.interact.extend(resumed.map(|req| {
            script::interact::QueuedInteract {
                req,
                observed_walk_outcome_seq: frame
                    .navs
                    .lock()
                    .unwrap()
                    .get(frame.name)
                    .map_or(0, |bot| bot.walk_outcome_seq),
            }
        }));
        pass.interact.extend(queued);
    } else if (slot.state() == script::RunState::Running
        && !slot.watchdog().holds_script_actions()
        && !prayer_cleanup_hold)
        || slot.completed_seat_dispatch_open()
    {
        let (update, reqs, _) = drain_observed_host_interacts(slot, nav);
        if let Some(update) = update {
            pass.run_policy_update = Some(update);
        }
        pass.interact
            .extend(take_script_interacts(reqs, frame.slot_input));
    }
}

#[cfg(feature = "js")]
fn pump_slot_channels(
    scripts: &ScriptWall,
    channels: &super::script_channels::SlotChannels,
    channel_world: super::script_channels::BrokerWorld,
    up: bool,
    pass: &mut ObservePassState,
) {
    // Channel requests are the broker's, never the game's. A frame with
    // none allocates nothing, and an untracked slot takes no lock.
    let is_channel = |queued: &script::interact::QueuedInteract| {
        matches!(
            queued.req,
            script::interact::InteractReq::ChannelOpen { .. }
                | script::interact::InteractReq::ChannelPost { .. }
                | script::interact::InteractReq::ChannelClose { .. }
        )
    };
    let channel_reqs = if pass.interact.iter().any(is_channel) {
        let (reqs, game) = std::mem::take(&mut pass.interact)
            .into_iter()
            .partition(is_channel);
        pass.interact = game;
        reqs
    } else {
        Vec::new()
    };
    if !channel_reqs.is_empty() || (channels.tracks() && (up || !pass.channel_active)) {
        let deliveries = channels.pump(
            pass.channel_generation,
            channel_world,
            pass.channel_active,
            channel_reqs.into_iter().map(|queued| queued.req).collect(),
        );
        deliver_channel_events(scripts, deliveries);
    }
}

/// Returns `false` when the slot lock is poisoned and the observer should
/// return immediately before dispatching queued cheats.
fn dispatch_observed_slot_actions(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &mut SnapshotArgument<'_>,
    observed_slot: Option<&Arc<Mutex<SlotScript>>>,
    pass: &mut ObservePassState,
) -> bool {
    // Dispatch the shim's interact requests through the slot's own Driver
    // (open/deposit/withdraw) and the shared walk arm (bank-stand walks
    // with default FindOptions, so wilderness/quest gates fail closed).
    // The guardian's hold drops them: the script's parked wait stays
    // frozen, and a later retry re-queues what still matters.
    // The card's own work goes out outside every hold. The Guardian's Fight
    // child goes out under the Guardian's hold, and only its rows do.
    // An armed approach watch needs each pass's snapshot to see the silent
    // wait after its click went out, so it opens the gate with no queued row.
    let ordinary_gate = frame.up
        && !frame.hold
        && (!pass.interact.is_empty() || pass.has_native_actions || pass.has_approach_watch);
    let child_gate = frame.up && pass.child_rows;
    if !(ordinary_gate || child_gate) {
        if !pass.interact.is_empty() {
            return reject_unhandled_bank_reqs(
                frame,
                observed_slot,
                &pass.interact,
                pass.slot_work_epoch,
            );
        }
        return true;
    }
    if snapshot.read().is_none() {
        return reject_unhandled_bank_reqs(
            frame,
            observed_slot,
            &pass.interact,
            pass.slot_work_epoch,
        );
    }
    #[cfg(test)]
    wait_dispatch_barrier();
    let Some(dispatch_slot) = script_slot(frame.scripts, frame.name) else {
        return true;
    };
    let same_lifetime = observed_slot.is_some_and(|observed| Arc::ptr_eq(observed, &dispatch_slot));
    let Ok(mut slot) = dispatch_slot.lock() else {
        return false;
    };
    let card_open = ordinary_gate
        && (slot.state() == script::RunState::Running || slot.completed_seat_dispatch_open());
    if same_lifetime && (card_open || child_gate) && Some(slot.work_epoch()) == pass.slot_work_epoch
    {
        let compatibility_work_scope = slot.work_scope();
        sync_nav_bot_slot_state(frame, &slot, true);
        // The native seat encodes release rows ahead of gameplay,
        // but its two host consumers drain separately. Deliver JS
        // Walk releases before the native action loop as well, so
        // a fresh native drive cannot overtake a reserved stop.
        if card_open
            && pass
                .interact
                .iter()
                .any(|queued| matches!(queued.req, script::interact::InteractReq::AbortWalk { .. }))
        {
            let (releases, remaining): (Vec<_>, Vec<_>) = std::mem::take(&mut pass.interact)
                .into_iter()
                .partition(|queued| {
                    matches!(queued.req, script::interact::InteractReq::AbortWalk { .. })
                });
            pass.interact = remaining;
            pass.wrote |= dispatch_script_interact_cached_scoped(
                driver,
                &frame.interact_context(snapshot, compatibility_work_scope),
                Some(&mut slot),
                releases
                    .into_iter()
                    .map(|queued| queued.req)
                    .collect::<Vec<_>>(),
            );
        }
        // Count observed server ticks of an armed approach watch
        // from this pass's snapshot before the pass dispatches.
        slot.observe_native_approach(snapshot, frame.tick);
        dispatch_native_actions(
            frame,
            driver,
            snapshot,
            &mut slot,
            card_open,
            compatibility_work_scope,
            pass,
        );
        if !card_open {
            // Under the Guardian's hold the card's own requests are
            // not sent. The ones that wait for an answer get their
            // refusal, as the held path gives them.
            for queued in std::mem::take(&mut pass.interact) {
                match queued.req {
                    script::interact::InteractReq::WithdrawX { .. } => {
                        slot.complete_withdraw_x(false);
                    }
                    script::interact::InteractReq::Deposit { .. }
                    | script::interact::InteractReq::Withdraw { .. } => {
                        slot.complete_bank_op(false);
                    }
                    _ => {}
                }
            }
        }
        dispatch_queued_interacts(
            frame,
            driver,
            snapshot,
            &mut slot,
            compatibility_work_scope,
            pass,
        );
    } else if same_lifetime
        && Some(slot.work_epoch()) != pass.slot_work_epoch
        && pass.has_native_actions
    {
        // The existing session-work revocation owns stale
        // outbox cleanup. Do not leave an admitted batch to be
        // dispatched against a later observation key.
        slot.reset_session_work();
    } else if !same_lifetime && pass.has_native_actions {
        // A replacement slot must not inherit the old object's
        // admitted batch rows; revoke through its lifecycle path.
        if let Some(stale_slot) = observed_slot {
            if let Ok(mut stale_slot) = stale_slot.lock() {
                stale_slot.reset_session_work();
            }
        }
    } else if same_lifetime
        && slot.state() == script::RunState::Paused
        && Some(slot.work_epoch()) == pass.slot_work_epoch
    {
        slot.restore_host_interacts(std::mem::take(&mut pass.interact));
    }
    true
}

fn dispatch_native_actions(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &mut SnapshotArgument<'_>,
    slot: &mut SlotScript,
    card_open: bool,
    compatibility_work_scope: Option<api::identity::Scope>,
    pass: &mut ObservePassState,
) {
    let mut refused_batch = None;
    while let Some(mut action) = slot.take_dispatch_action(!card_open) {
        let batch = action.batch();
        let authority = action.authority();
        let bank_deposit = action.take_bank_deposit();
        if !authority.live() {
            continue;
        }
        if batch != 0 {
            pass.exclusive = true;
        }
        if batch != 0 && refused_batch == Some(batch) {
            slot.complete_native_interaction(
                &authority,
                script::native::InteractionReceipt {
                    request_id: authority.request_id().get(),
                    evidence: api::quest_progress::EvidenceStamp {
                        run: authority.run(),
                        tick: frame.tick,
                        sequence: frame.tick,
                    },
                    accepted: false,
                    chat_since: snapshot
                        .chat_lines()
                        .first()
                        .map_or(0, |line| line.sequence),
                },
            );
            continue;
        }
        let current = frame
            .navs
            .lock()
            .unwrap()
            .get(frame.name)
            .is_none_or(|bot| bot.walking_decision_is_current(action.observed_walk_outcome_seq));
        if !current
            && matches!(
                &action.effect,
                script::native::HostEffect::Walk(_)
                    | script::native::HostEffect::Interaction(
                        script::interact::InteractReq::WalkTo { .. }
                    )
            )
        {
            continue;
        }
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        if let Some(file) = frame.file {
            if !file.role.fenced() {
                file.role.reject_effect(
                    file.run,
                    match &action.effect {
                        script::native::HostEffect::Interaction(_) => "native interaction effect",
                        script::native::HostEffect::Walk(_) => "native walk effect",
                        script::native::HostEffect::BankPick(_) => "native bank-pick effect",
                        script::native::HostEffect::ServicePick(_) => "native service-pick effect",
                        script::native::HostEffect::AssessWalk(_) => "native walk-assess effect",
                        script::native::HostEffect::ServerOrdered(_) => {
                            "native server-ordered effect"
                        }
                    },
                );
            }
            break;
        }
        match action.effect {
            script::native::HostEffect::ServerOrdered(envelope) => {
                dispatch_native_server_ordered_effect(
                    frame,
                    driver,
                    snapshot,
                    slot,
                    &authority,
                    &envelope,
                    &mut pass.wrote,
                );
            }
            script::native::HostEffect::Interaction(request) => {
                let meta = NativeInteractionMeta {
                    authority,
                    #[cfg(test)]
                    batch,
                    bank_deposit,
                    compatibility_work_scope,
                };
                if !dispatch_native_interaction_effect(
                    frame, driver, snapshot, slot, request, &meta, pass,
                ) && batch != 0
                {
                    refused_batch = Some(batch);
                }
            }
            script::native::HostEffect::Walk(request) => {
                #[cfg(test)]
                crate::combat_proof::record_walk(
                    frame.name,
                    frame.tick,
                    authority.run(),
                    authority.request_id().get(),
                    authority.action_id().get(),
                    &request,
                    snapshot,
                );
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "native-walk-request tick={} request_id={}",
                    frame.tick,
                    authority.request_id().get()
                );
                let prereq_allow = super::walk_permissions::native_prereq_allow(
                    frame.navs,
                    frame.name,
                    request.options,
                    pass.walk_permissions,
                );
                slot.capture_native_walk_prereq_allow(&authority, prereq_allow);
                // A refusal reaches the owner as a typed `Refused` receipt on
                // the next observation.
                frame.walk_arm().queue_native_route(
                    snapshot,
                    request,
                    authority,
                    pass.walk_permissions,
                    slot.manual_route_bank_fetch(),
                );
            }
            script::native::HostEffect::AssessWalk(request) => {
                frame.walk_arm().queue_native_assess(
                    snapshot,
                    request,
                    authority.clone(),
                    api::quest_progress::EvidenceStamp {
                        run: authority.run(),
                        tick: frame.tick,
                        sequence: frame.tick,
                    },
                    pass.walk_permissions,
                    slot.manual_route_bank_fetch(),
                );
            }
            script::native::HostEffect::BankPick(request) => {
                let evidence = api::quest_progress::EvidenceStamp {
                    run: authority.run(),
                    tick: frame.tick,
                    sequence: frame.tick,
                };
                let Some(scope) = compatibility_work_scope else {
                    slot.complete_native_bank_pick(
                        &authority,
                        script::native_bank::BankPickReceipt {
                            request_id: authority.request_id().get(),
                            evidence,
                            outcome: script::native_bank::BankPickOutcome::NoCandidate {
                                detail: Arc::from("bank selection has no current work scope"),
                            },
                        },
                    );
                    continue;
                };
                super::bank::queue_native_bank_pick_scoped(
                    frame.navs,
                    frame.name,
                    scope,
                    frame.world,
                    frame.state.as_ref(),
                    snapshot
                        .read()
                        .expect("snapshot access requires a published snapshot"),
                    super::bank::NativeBankPickInput {
                        request,
                        authority,
                        evidence,
                    },
                    pass.walk_permissions,
                );
            }
            script::native::HostEffect::ServicePick(request) => {
                let evidence = api::quest_progress::EvidenceStamp {
                    run: authority.run(),
                    tick: frame.tick,
                    sequence: frame.tick,
                };
                let Some(scope) = compatibility_work_scope else {
                    slot.complete_native_service_pick(
                        &authority,
                        script::native_bank::ServicePickReceipt {
                            request_id: authority.request_id().get(),
                            evidence,
                            outcome: script::native_bank::ServicePickOutcome::NotSettled,
                        },
                    );
                    continue;
                };
                super::bank::queue_native_service_pick_scoped(
                    frame.navs,
                    frame.name,
                    scope,
                    frame.world,
                    frame.state.as_ref(),
                    snapshot
                        .read()
                        .expect("snapshot access requires a published snapshot"),
                    super::bank::NativeServicePickInput {
                        request,
                        authority,
                        evidence,
                        session_permissions: slot.api_gather_walk_permissions(),
                    },
                );
            }
        }
    }
}

fn dispatch_native_server_ordered_effect(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &mut SnapshotArgument<'_>,
    slot: &mut SlotScript,
    authority: &script::native::HostAuthority,
    envelope: &script::surface::ServerOrderedEnvelope,
    wrote: &mut bool,
) {
    #[cfg(test)]
    run_ordered_dispatch_hook(authority);
    let selected = slot.compiled_game_data();
    let builtin_gatherer_knife = slot.is_builtin_gatherer_run(authority.run());
    let dispatch = {
        let mut dispatch_with_snapshot = |dispatch_snapshot: &GameSnapshot| {
            super::dispatch_native_server_ordered(
                driver,
                super::OrderedDispatchContext {
                    snapshot: dispatch_snapshot,
                    selected: selected.as_deref(),
                    input: frame.slot_input,
                    builtin_gatherer_knife,
                },
                authority,
                envelope,
            )
        };
        #[cfg(feature = "test-support")]
        let dispatch = if let Some(hook) = TickEngineTestHook::current() {
            match &mut snapshot.source {
                SnapshotSource::Mutable(snapshot) => {
                    let guard = hook.begin_dispatch(
                        Some(&mut **snapshot),
                        frame.tick as u32,
                        authority,
                        envelope,
                    );
                    let dispatch = dispatch_with_snapshot(
                        guard.snapshot().expect("mutable dispatch snapshot exists"),
                    );
                    hook.record_dispatch(
                        dispatch,
                        frame.tick,
                        guard.request_debug(),
                        guard.mutation_applied(),
                    );
                    dispatch
                }
                SnapshotSource::ReadOnly(snapshot) => {
                    let guard = hook.begin_dispatch(None, frame.tick as u32, authority, envelope);
                    let dispatch = dispatch_with_snapshot(
                        snapshot.as_deref().expect("dispatch snapshot is published"),
                    );
                    hook.record_dispatch(
                        dispatch,
                        frame.tick,
                        guard.request_debug(),
                        guard.mutation_applied(),
                    );
                    dispatch
                }
            }
        } else {
            dispatch_with_snapshot(snapshot)
        };
        #[cfg(not(feature = "test-support"))]
        let dispatch = dispatch_with_snapshot(snapshot);
        dispatch
    };
    *wrote |= dispatch.wire_events != 0;
    slot.complete_native_server_ordered(
        authority,
        script::native::ServerOrderedCompletion {
            evidence: api::quest_progress::EvidenceStamp {
                run: authority.run(),
                tick: frame.tick,
                sequence: frame.tick,
            },
            dispatch,
        },
    );
}

fn dispatch_native_interaction_effect(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    slot: &mut SlotScript,
    request: script::interact::InteractReq,
    meta: &NativeInteractionMeta,
    pass: &mut ObservePassState,
) -> bool {
    let authority = &meta.authority;
    let bank_deposit = &meta.bank_deposit;
    #[cfg(test)]
    let proof_capture = crate::combat_proof::capture_enabled(frame.name);
    #[cfg(test)]
    let packet_trace_enabled =
        bank_deposit.is_some() || api::hostlog::enabled(Category::InteractTrace) || proof_capture;
    #[cfg(not(test))]
    let packet_trace_enabled =
        bank_deposit.is_some() || api::hostlog::enabled(Category::InteractTrace);
    let packet_trace = packet_trace_enabled
        .then(|| driver.packet_checkpoint())
        .flatten();
    #[cfg(test)]
    let proof_request = proof_capture.then(|| request.clone());
    #[cfg(test)]
    let mut proof_wire_opcodes = proof_capture.then(Vec::new);
    #[cfg(test)]
    let mut proof_decoded = false;
    #[cfg(all(windows, test, feature = "journal-paint-proof"))]
    let proof_close = matches!(&request, script::interact::InteractReq::CloseModal);
    let bank_dispatch = bank_deposit.as_ref().map(|trace| {
        let matches = matches!(
            &request,
            script::interact::InteractReq::InvButton {
                id,
                slot,
                component,
                operation,
                bank_generation,
            } if *id == trace.id
                && *slot == trace.slot
                && *component == trace.component
                && *operation == trace.operation
                && *bank_generation == trace.generation
        );
        if matches {
            #[cfg(test)]
            if super::gatherer_recovery_live::refuse_deposit_once(
                frame.name, authority, trace, frame.tick,
            ) {
                return BankDepositDispatch {
                    accepted: false,
                    refusal: Some("bank deposit dispatch was refused".to_owned()),
                };
            }
            dispatch_native_bank_deposit(driver, snapshot, trace)
        } else {
            BankDepositDispatch {
                accepted: false,
                refusal: Some("metadata-mismatch".to_owned()),
            }
        }
    });
    let mut approach_reach = None;
    let mut approach_watch = None;
    let accepted = if let Some(dispatch) = bank_dispatch.as_ref() {
        dispatch.accepted
    } else if matches!(request, script::interact::InteractReq::WithdrawX { .. }) {
        if pass.pending_withdraw_x_active {
            false
        } else if let Some(pending) = super::bank::dispatch_observed_withdraw_x(
            driver,
            snapshot,
            frame.obj_names,
            frame.inv,
            &request,
        ) {
            slot.set_pending_withdraw_x(Some(pending));
            pass.pending_withdraw_x_active = true;
            true
        } else {
            false
        }
    } else {
        let outcome = dispatch_script_interact_outcome(
            driver,
            &frame.interact_context(snapshot, meta.compatibility_work_scope),
            Some(slot),
            [request],
        );
        approach_reach = outcome.reach;
        approach_watch = outcome.watch;
        outcome.wrote
    };
    let mut emitted_packets = 0;
    let mut opcode = None;
    if let Some(checkpoint) = packet_trace {
        let decoded = driver.trace_packets(*checkpoint, &mut |packet_opcode| {
            emitted_packets += 1;
            opcode.get_or_insert(packet_opcode);
            #[cfg(test)]
            if let Some(opcodes) = proof_wire_opcodes.as_mut() {
                opcodes.push(packet_opcode);
            }
            host_log!(
                Category::InteractTrace,
                Level::Debug,
                "native-packet account={} run={:?} tick={} request={} opcode={packet_opcode}",
                frame.name,
                authority.run(),
                frame.tick,
                authority.request_id(),
            );
        });
        #[cfg(test)]
        {
            proof_decoded = decoded;
        }
        host_log!(
            Category::InteractTrace,
            Level::Debug,
            "native-packets account={} run={:?} tick={} request={} count={emitted_packets} decoded={decoded} accepted={accepted}",
            frame.name,
            authority.run(),
            frame.tick,
            authority.request_id(),
        );
    }
    if let (Some(trace), Some(dispatch)) = (bank_deposit.as_ref(), bank_dispatch.as_ref()) {
        host_log!(
            Category::BankOp,
            Level::Debug,
            "bank-deposit-dispatch run={:?} bank_generation={} transfer={} request={} click_tick={} tick={} id={} slot={} component={} option={} operation={} accepted={} refusal={:?} emitted_packets={} opcode={:?}",
            authority.run(),
            trace.generation,
            trace.transfer,
            authority.request_id(),
            trace.click_tick,
            frame.tick,
            trace.id,
            trace.slot,
            trace.component,
            trace.option,
            trace.operation,
            dispatch.accepted,
            dispatch.refusal.as_deref(),
            emitted_packets,
            opcode,
        );
    }
    #[cfg(test)]
    if let Some(request) = proof_request.as_ref() {
        crate::combat_proof::record_interaction(
            frame.name,
            frame.tick,
            (authority.request_id().get(), meta.batch),
            authority,
            request,
            (
                accepted,
                proof_decoded,
                proof_wire_opcodes.as_deref().unwrap_or_default(),
            ),
            snapshot,
        );
    }
    pass.wrote |= accepted;
    #[cfg(all(windows, test, feature = "journal-paint-proof"))]
    if proof_close {
        eprintln!(
            "journal-proof-close origin=host-native effect=CloseModal accepted={accepted} run={:?} request={} tick={} snapshot_root={:?} unix_ns={}",
            authority.run(),
            authority.request_id().get(),
            frame.tick,
            snapshot.modals().main,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("journal proof clock")
                .as_nanos(),
        );
    }
    slot.complete_native_interaction(
        authority,
        script::native::InteractionReceipt {
            request_id: authority.request_id().get(),
            evidence: api::quest_progress::EvidenceStamp {
                run: authority.run(),
                tick: frame.tick,
                sequence: frame.tick,
            },
            accepted,
            chat_since: snapshot
                .chat_lines()
                .first()
                .map_or(0, |line| line.sequence),
        },
    );
    match (approach_reach, approach_watch.take()) {
        (Some(api::interact::OpReach::Unreachable), _) => {
            slot.complete_native_approach(
                authority,
                script::native::ApproachEnd::Unreachable,
                api::quest_progress::EvidenceStamp {
                    run: authority.run(),
                    tick: frame.tick,
                    sequence: frame.tick,
                },
            );
        }
        (_, Some(watch)) if accepted => {
            slot.arm_native_approach(authority, watch);
        }
        _ => {}
    }
    accepted
}

#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
/// `None` refuses the request. `Some(None)` admits a walk root.
/// `Some(Some(id))` admits a non-walk action root that the caller must
/// dispatch alone and report through `note_action_send`.
fn admit_file_interact(
    frame: &ObserveFrame<'_>,
    snapshot: &GameSnapshot,
    file: crate::scenario_luau::FileDispatch<'_>,
    request: &script::interact::InteractReq,
) -> Option<Option<u64>> {
    use script::interact::InteractReq;
    if file.role.fenced() {
        return None;
    }
    let radius = match request {
        InteractReq::WalkNear { radius, .. } => u16::try_from(*radius).ok(),
        _ => Some(0),
    };
    let (id, target) = match request {
        InteractReq::Walk {
            x,
            z,
            level,
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            allow_prereq_dialogue,
            allow_quest_start,
            request_id,
            track_door_crossing,
            avoid,
            cross,
        }
        | InteractReq::WalkNear {
            x,
            z,
            level,
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            allow_prereq_dialogue,
            allow_quest_start,
            request_id,
            track_door_crossing,
            avoid,
            cross,
            ..
        } if !allow_teleports
            && !allow_wilderness
            && !allow_bank_fetch
            && !track_door_crossing
            && *allow_prereq_dialogue != Some(true)
            && *allow_quest_start != Some(true)
            && avoid.is_empty()
            && cross.is_empty() =>
        {
            (
                *request_id,
                api::snapshot::WorldTile {
                    x: *x,
                    z: *z,
                    level: *level,
                },
            )
        }
        InteractReq::Walk { .. } | InteractReq::WalkNear { .. } => {
            file.role
                .reject_effect(file.run, "walk outside the File walk contract");
            return None;
        }
        _ => {
            return file
                .role
                .admit_action(file.run, snapshot, request)
                .map(Some)
        }
    };
    let Some(radius) = radius else {
        file.role
            .reject_effect(file.run, "walk without a contracted radius");
        return None;
    };
    if !file.role.admit_walk(file.run, snapshot, target, radius, id) {
        return None;
    }
    let mut navs = frame.navs.lock().unwrap();
    let bot = navs.entry(frame.name.to_owned()).or_default();
    **bot.file_walk.get_or_insert_default() = crate::scenario_luau::WalkTrace {
        request: id,
        ..Default::default()
    };
    Some(None)
}

fn dispatch_queued_interacts(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    slot: &mut SlotScript,
    compatibility_work_scope: Option<api::identity::Scope>,
    pass: &mut ObservePassState,
) {
    let interact = std::mem::take(&mut pass.interact);
    let mut dispatchable = Vec::with_capacity(interact.len());
    let mut armed = None;
    let mut armed_bank_op = None;
    let mut rejected_withdraw_x = 0usize;
    let mut rejected_bank_op = 0usize;
    for queued in interact {
        if queued.req.is_automatic_walk()
            && frame
                .navs
                .lock()
                .unwrap()
                .get(frame.name)
                .is_some_and(|bot| {
                    !bot.walking_decision_is_current(queued.observed_walk_outcome_seq)
                })
        {
            continue;
        }
        let req = queued.req;
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        if let Some(file) = frame.file {
            match admit_file_interact(frame, snapshot, file, &req) {
                None => return,
                Some(None) => {}
                Some(Some(id)) => {
                    // One root per dispatch, so `wrote` is this root's native send result.
                    let wrote = dispatch_script_interact_cached_scoped(
                        driver,
                        &frame.interact_context(snapshot, compatibility_work_scope),
                        Some(slot),
                        vec![req],
                    );
                    pass.wrote |= wrote;
                    file.role.note_action_send(file.run, snapshot, id, wrote);
                    continue;
                }
            }
        }
        #[cfg(test)]
        crate::combat_proof::record_shim_interactions(
            frame.name,
            frame.tick,
            std::slice::from_ref(&req),
            snapshot,
        );
        match req {
            req @ (script::interact::InteractReq::Deposit { .. }
            | script::interact::InteractReq::Withdraw { .. }) => {
                if pass.pending_bank_op_active || armed_bank_op.is_some() {
                    rejected_bank_op += 1;
                } else if let Some(pending) =
                    dispatch_observed_bank_op(driver, snapshot, frame.obj_names, frame.inv, &req)
                {
                    armed_bank_op = Some(pending);
                    pass.pending_bank_op_active = true;
                    pass.wrote = true;
                } else {
                    rejected_bank_op += 1;
                }
            }
            req @ script::interact::InteractReq::WithdrawX { .. } => {
                let pending = (armed.is_none() && !pass.pending_withdraw_x_active)
                    .then(|| {
                        super::bank::dispatch_observed_withdraw_x(
                            driver,
                            snapshot,
                            frame.obj_names,
                            frame.inv,
                            &req,
                        )
                    })
                    .flatten();
                if let Some(pending) = pending {
                    armed = Some(pending);
                    pass.pending_withdraw_x_active = true;
                    pass.wrote = true;
                } else {
                    rejected_withdraw_x += 1;
                }
            }
            req => dispatchable.push(req),
        }
    }
    pass.wrote |= dispatch_script_interact_cached_scoped(
        driver,
        &frame.interact_context(snapshot, compatibility_work_scope),
        Some(slot),
        dispatchable,
    );
    if (armed.is_some()
        || armed_bank_op.is_some()
        || rejected_withdraw_x != 0
        || rejected_bank_op != 0)
        && Some(slot.work_epoch()) == pass.slot_work_epoch
    {
        for _ in 0..rejected_withdraw_x {
            slot.complete_withdraw_x(false);
        }
        for _ in 0..rejected_bank_op {
            slot.complete_bank_op(false);
        }
        if let Some(pending) = armed_bank_op {
            if matches!(
                slot.state(),
                script::RunState::Running | script::RunState::Paused
            ) {
                slot.set_pending_bank_op(Some(pending));
                if slot.state() == script::RunState::Paused {
                    slot.freeze_pending_bank_op();
                }
            }
        }
        if let Some(pending) = armed {
            if matches!(
                slot.state(),
                script::RunState::Running | script::RunState::Paused
            ) {
                slot.set_pending_withdraw_x(Some(pending));
                if slot.state() == script::RunState::Paused {
                    slot.freeze_pending_withdraw_x();
                }
            }
        }
    }
}

/// Completes any unhandled bank requests as rejected when the frame cannot
/// dispatch interactions. Returns `false` if the slot lock is poisoned.
fn reject_unhandled_bank_reqs(
    frame: &ObserveFrame<'_>,
    observed_slot: Option<&Arc<Mutex<SlotScript>>>,
    interact: &[script::interact::QueuedInteract],
    slot_work_epoch: Option<u64>,
) -> bool {
    let rejected_x = interact
        .iter()
        .filter(|queued| matches!(queued.req, script::interact::InteractReq::WithdrawX { .. }))
        .count();
    let rejected_bank = interact
        .iter()
        .filter(|queued| {
            matches!(
                queued.req,
                script::interact::InteractReq::Deposit { .. }
                    | script::interact::InteractReq::Withdraw { .. }
            )
        })
        .count();
    if rejected_x == 0 && rejected_bank == 0 {
        return true;
    }
    if let Some(slot) = script_slot(frame.scripts, frame.name) {
        let same_lifetime = observed_slot.is_some_and(|observed| Arc::ptr_eq(observed, &slot));
        let Ok(mut slot) = slot.lock() else {
            return false;
        };
        if same_lifetime && Some(slot.work_epoch()) == slot_work_epoch {
            for _ in 0..rejected_x {
                slot.complete_withdraw_x(false);
            }
            for _ in 0..rejected_bank {
                slot.complete_bank_op(false);
            }
        }
    }
    true
}

fn dispatch_queued_cheats(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &SnapshotArgument<'_>,
    cheats: &Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    mut debug_replies: Option<&mut super::debug_replies::DebugReplies>,
    wrote: &mut bool,
) {
    let cmds = {
        let mut all = cheats.lock().unwrap();
        all.get_mut(frame.name)
            .map(std::mem::take)
            .unwrap_or_default()
    };
    for queued in cmds.into_iter().filter(|_| frame.up) {
        let (cmd, observe_replies) = match queued.strip_prefix(crate::Play::INTERNAL_CHEAT_PREFIX) {
            Some(cmd) => (cmd.to_string(), false),
            None => (queued, true),
        };
        if api::interact::cheat(driver, &cmd) == client::CheatSend::Sent {
            #[cfg(test)]
            if let Some(snapshot) = snapshot.read() {
                crate::combat_proof::record_other_request(
                    frame.name,
                    Some(frame.tick),
                    snapshot,
                    "cheat",
                    &cmd,
                );
            } else {
                crate::combat_proof::mark_invalid(
                    frame.name,
                    "cheat emitted without a capture snapshot",
                );
            }
            *wrote = true;
            if observe_replies {
                if let (Some(replies), Some(snapshot)) =
                    (debug_replies.as_deref_mut(), snapshot.read())
                {
                    replies.sent(frame.name, cmd, snapshot);
                }
            }
        } else {
            api::host_log!(
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Warn,
                slot = frame.name,
                "debug ::{cmd}: refused by client cheat admission"
            );
        }
    }
}

/// Hand a native walk's terminal to its owner's ledger. Two sources: a
/// terminal no walk outcome carries (host refusal, or a Pause, displacement
/// or abort that ended the follow), and the published outcome of the route
/// the owner still holds. A revoked owner receives neither.
fn deliver_native_walk_end(slot: &mut script::SlotScript, bot: &mut NavBot, tick: u64) {
    // The route follower started an enforced clock: progress for the walk
    // that the host is routing. The owner's deadline moves to this tick plus
    // the longest clock in force plus one.
    if let Some(clock) = bot.traveller.take_clock_progress() {
        if let Some(owner) = bot
            .native_walk
            .as_ref()
            .filter(|owner| owner.live() && owner.request_id().get() == bot.walk_request_id)
        {
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "native-walk-progress tick={tick} request_id={} clock={clock}",
                owner.request_id().get()
            );
            slot.post_native_walk_progress(owner, clock, tick);
        }
    }
    for (owner, event) in bot.walk_guard_events.drain(..) {
        slot.notify_native_walk(&owner, event);
    }
    let receipt = |owner: &script::native::HostAuthority,
                   end,
                   blocked,
                   detail,
                   assessment,
                   refusal,
                   escape,
                   goal| script::native::WalkReceipt {
        goal,
        request_id: owner.request_id().get(),
        evidence: api::quest_progress::EvidenceStamp {
            run: owner.run(),
            tick,
            sequence: tick,
        },
        end,
        blocked,
        detail,
        assessment,
        refusal,
        escape,
        prereq_allow: None,
    };
    if let Some((owner, end)) = bot.native_end.take() {
        let request_id = owner.request_id().get();
        let detail =
            if bot.walk_outcome_request_id == 0 || bot.walk_outcome_request_id == request_id {
                bot.walk_outcome_detail.take()
            } else {
                None
            };
        let (assessment, refusal, escape, blocked) = bot
            .native_end_risk
            .take()
            .map_or((None, None, None, None), |risk| {
                (risk.assessment, risk.refusal, risk.escape, risk.blocked)
            });
        if let script::native::WalkEnd::GateRefused(observation) = &end {
            slot.record_gate_refusal(observation.fact.observed.run, observation);
        }
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "native-walk-deliver tick={tick} request_id={request_id} source=terminal end={end:?}"
        );
        slot.complete_native_walk(
            &owner,
            receipt(
                &owner, end, blocked, detail, assessment, refusal, escape, None,
            ),
        );
        if bot.walk_outcome_request_id == request_id {
            bot.walk_outcome_detail = None;
        }
    }
    let Some(owner) = bot.native_walk.as_ref() else {
        return;
    };
    // Compatibility walks and native actions can reuse request ids. Only
    // the current route generation can complete the owner's walk.
    if !owner.live()
        || bot.walk_outcome_seq == 0
        || bot.native_receipt_seq == bot.walk_outcome_seq
        || bot.walk_outcome_request_id != owner.request_id().get()
        || bot.walk_outcome_generation != bot.route_generation
    {
        return;
    }
    let request_id = owner.request_id().get();
    let typed_failure = bot
        .native_walk_failure
        .as_ref()
        .filter(|(request, _)| *request == request_id)
        .map(|(_, end)| end.clone());
    let end = typed_failure.unwrap_or({
        if bot.walk_outcome_no_path {
            script::native::WalkEnd::NoPath
        } else if bot.walk_outcome_blocked {
            script::native::WalkEnd::Blocked
        } else if bot.walk_outcome_failed {
            script::native::WalkEnd::Failed
        } else {
            script::native::WalkEnd::RouteEnded
        }
    });
    let blocked = bot
        .native_walk_blocked
        .as_ref()
        .filter(|(request, _)| *request == request_id)
        .map(|(_, keys)| Arc::clone(keys));
    let detail = (bot.walk_outcome_request_id == request_id)
        .then(|| bot.walk_outcome_detail.clone())
        .flatten();
    let refusal = bot
        .risk_refusal
        .as_deref()
        .filter(|(request, _)| *request == request_id)
        .map(|(_, refusal)| refusal.clone());
    let assessment = bot.assessment.clone();
    let escape = bot
        .admission
        .as_deref()
        .and_then(|admission| admission.escape);
    // The existing correlated outcome already retains the chosen exact Area
    // goal. No additional per-bot destination state is needed. Other walk
    // modes keep their original target/radius settlement contract.
    let goal = (matches!(
        &end,
        script::native::WalkEnd::Arrived | script::native::WalkEnd::RouteEnded
    ) && bot.route_arrival == nav_planner::contract::ArrivalKind::Area
        && bot.route_loc_id.is_none()
        && bot.walk_outcome_radius == 0)
        .then_some(api::snapshot::WorldTile {
            x: bot.walk_outcome_x,
            z: bot.walk_outcome_z,
            level: bot.walk_outcome_level,
        });
    api::host_log!(
        api::hostlog::Category::NavTrace,
        api::hostlog::Level::Debug,
        "native-walk-deliver tick={tick} request_id={request_id} source=outcome end={end:?}"
    );
    if let script::native::WalkEnd::GateRefused(observation) = &end {
        slot.record_gate_refusal(observation.fact.observed.run, observation);
    }
    slot.complete_native_walk(
        owner,
        receipt(
            owner, end, blocked, detail, assessment, refusal, escape, goal,
        ),
    );
    bot.native_receipt_seq = bot.walk_outcome_seq;
    bot.native_walk_blocked = None;
    bot.walk_outcome_detail = None;
}

fn deliver_native_advice(slot: &mut script::SlotScript, bot: &mut NavBot, tick: u64) -> bool {
    let mut completed = false;
    if let Some((authority, receipt)) = bot.bank_pick.take_native_receipt() {
        slot.complete_native_bank_pick(&authority, receipt);
        completed = true;
    }
    if let Some((authority, receipt)) = bot.bank_pick.take_service_receipt() {
        slot.complete_native_service_pick(&authority, receipt);
        completed = true;
    }
    if let Some(result) = bot.assess_result.take() {
        let (authority, receipt) = *result;
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "assess-deliver tick={tick} request_id={} live={} route_ticks={} refusal={:?} detail={:?}",
            receipt.request_id,
            authority.live(),
            receipt.route_ticks,
            receipt.refusal,
            receipt.detail
        );
        slot.complete_native_assess_walk(&authority, receipt);
        completed = true;
    }
    completed
}

/// Compare only completion identities against the snapshot already retained
/// by the slot. Route progress does not allocate a posted route on clean frames.
fn host_completion_changed(
    slot: &script::SlotScript,
    bot: &NavBot,
    bank_selection: script::native::snapshot_source::BankSelectionInput,
) -> bool {
    slot.posted_snapshot_facts().is_some_and(|last| {
        let inspect = &bot.inspect;
        let route = last.route_inspect;
        last.bank_selection != bank_selection
            || last.walk_outcome_seq != bot.walk_outcome_seq
            || route.latest
                != inspect
                    .latest
                    .as_ref()
                    .map_or((0, 0, 0), |end| (end.seq, end.generation, end.request_id))
            || route.prev
                != inspect
                    .prev
                    .as_ref()
                    .map_or((0, 0, 0), |end| (end.seq, end.generation, end.request_id))
            || route.replaced_id != inspect.replaced_id
            || route.replaced_prev_id != inspect.replaced_prev_id
            || route.refused != inspect.refused
    })
}

#[cfg(feature = "js")]
pub(crate) fn deliver_channel_events(
    scripts: &ScriptWall,
    deliveries: Vec<super::script_channels::Delivery>,
) {
    let mut batches: HashMap<(String, u64), Vec<script::interact::InteractReq>> = HashMap::new();
    for delivery in deliveries {
        batches
            .entry((delivery.account, delivery.generation))
            .or_default()
            .push(delivery.event);
    }
    for ((account, generation), events) in batches {
        let Some(slot) = script_slot(scripts, &account) else {
            continue;
        };
        let Ok(mut slot) = slot.lock() else {
            continue;
        };
        if slot.runtime_generation() != generation
            || !slot.surface_active()
            || !matches!(
                slot.state(),
                script::RunState::Running | script::RunState::Paused
            )
        {
            continue;
        }
        let _ = slot.post_channel_events(&events);
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn script_observe(
    driver: &mut dyn Driver,
    name: &str,
    up: bool,
    tick_edge: bool,
    tick: u64,
    here: Option<(i32, i32, i32)>,
    inv: Option<&[(i32, i32)]>,
    state: Option<WorldState>,
    snapshot: Option<&GameSnapshot>,
    obj_names: Option<&api::obj_names::ObjNames>,
    scripts: &ScriptWall,
    cheats: &Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    world: &Option<Arc<NavWorld>>,
    hold: bool,
    ours: bool,
) -> bool {
    script_observe_with_npc_boxes(
        driver, name, up, tick_edge, tick, here, inv, state, snapshot, None, obj_names, scripts,
        cheats, navs, world, hold, ours, None, None,
    )
}

pub(crate) fn take_script_interacts<T: std::borrow::Borrow<script::interact::InteractReq>>(
    reqs: Vec<T>,
    slot_input: Option<&SlotInput>,
) -> Vec<T> {
    let mut out = Vec::with_capacity(reqs.len());
    for req in reqs {
        match req.borrow() {
            script::interact::InteractReq::KeyGesture {
                key,
                duration_ms,
                identity,
            } => {
                if let Some(input) = slot_input {
                    let gesture = api::native_input::GestureKey::parse(key)
                        .and_then(|key| api::native_input::KeyGesture::new(key, *duration_ms));
                    match gesture.and_then(|gesture| {
                        input.authority().script_key_gesture(*identity, gesture)
                    }) {
                        Ok(_) => {}
                        Err(error) => host_log!(
                            Category::InteractTrace,
                            Level::Warn,
                            "key gesture refused: {error}"
                        ),
                    }
                }
            }
            script::interact::InteractReq::Mouse {
                down,
                x,
                y,
                button,
                identity,
            } => {
                if let Some(inp) = slot_input {
                    inp.enqueue_script_mouse_at(*identity, *down, *x, *y, *button);
                }
            }
            script::interact::InteractReq::RunPolicyOverride { .. } => {
                // Host callers split these before dispatch. A raw/direct caller
                // cannot turn host policy into a game interact.
            }
            _ => out.push(req),
        }
    }
    out
}
/// The generations that feed a slot's cached gating facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WorldStateCacheKey {
    inventory: (u64, u64, Option<u64>),
    equipment: (u64, u64, Option<u64>),
    stats: u64,
    varps: u64,
    completed_quests: u64,
    map_members: bool,
    session: (u64, u64, u64),
}

impl WorldStateCacheKey {
    fn for_snapshot(snapshot: &GameSnapshot, map_members: bool, session_epoch: u64) -> Self {
        let gens = snapshot.gens();
        Self {
            inventory: (gens.inv, gens.iface, snapshot.inventory_packet_generation()),
            equipment: (gens.inv, gens.iface, snapshot.equipment_packet_generation()),
            stats: gens.stat,
            varps: gens.varp,
            completed_quests: gens.iface,
            map_members,
            session: (gens.session, gens.invalidations, session_epoch),
        }
    }
}
fn try_copy_map<K, V>(
    source: &HashMap<K, V>,
) -> Result<HashMap<K, V>, std::collections::TryReserveError>
where
    K: Copy + Eq + std::hash::Hash,
    V: Copy,
{
    let mut copied = HashMap::new();
    copied.try_reserve(source.len())?;
    copied.extend(source.iter().map(|(&key, &value)| (key, value)));
    Ok(copied)
}

fn try_copy_set<T>(source: &HashSet<T>) -> Result<HashSet<T>, std::collections::TryReserveError>
where
    T: Copy + Eq + std::hash::Hash,
{
    let mut copied = HashSet::new();
    copied.try_reserve(source.len())?;
    copied.extend(source.iter().copied());
    Ok(copied)
}

pub(super) fn try_clone_world_state(
    state: &WorldState,
) -> Result<WorldState, std::collections::TryReserveError> {
    let mut quests = HashSet::new();
    quests.try_reserve(state.quests.len())?;
    for quest in &state.quests {
        let mut copied = String::new();
        copied.try_reserve_exact(quest.len())?;
        copied.push_str(quest);
        quests.insert(copied);
    }
    Ok(WorldState {
        inv: try_copy_map(&state.inv)?,
        inventory_ready: state.inventory_ready,
        worn: try_copy_set(&state.worn)?,
        equipment_ready: state.equipment_ready,
        allow_fetchable_worn: state.allow_fetchable_worn,
        stats: try_copy_map(&state.stats)?,
        combat_level: state.combat_level,
        varps: try_copy_map(&state.varps)?,
        quests,
        map_members: state.map_members,
        establishable: state.establishable.clone(),
        quest_evidence: state.quest_evidence.clone(),
    })
}

/// Per-slot cache of snapshot-derived facts. It never stores quest evidence.
/// Route captures attach evidence from the current context at queue time.
#[derive(Default)]
pub(crate) struct NavWorldStateCache {
    key: Option<WorldStateCacheKey>,
    state: Option<Arc<WorldState>>,
}

impl NavWorldStateCache {
    pub(crate) fn clear(&mut self) {
        self.key = None;
        self.state = None;
    }

    fn get_or_build(
        &mut self,
        key: WorldStateCacheKey,
        snapshot: &GameSnapshot,
        map_members: bool,
    ) -> Arc<WorldState> {
        if self.key != Some(key) {
            self.state = Some(Arc::new(
                WorldState::from_snapshot(snapshot).with_map_members(map_members),
            ));
            self.key = Some(key);
        }
        Arc::clone(
            self.state
                .as_ref()
                .expect("a WorldState cache key always has a backing state"),
        )
    }
}

// The cost probe's baseline arm forces a fresh backing on every active observe.
#[cfg(feature = "observe-cost-profile")]
fn world_state_cache_bypassed() -> bool {
    static BYPASS: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::env::var("BOT_WORLD_STATE_CACHE_BYPASS").is_ok_and(|value| value == "1")
    });
    *BYPASS
}

/// Whether this observe pass needs a [`WorldState`] from the slot snapshot.
/// The cache belongs to one slot and only retains facts while navigation is
/// active. Family generations catch changes within a game tick.
pub(crate) fn nav_world_state_for_observe(
    cache: &mut NavWorldStateCache,
    here: Option<(i32, i32, i32)>,
    snapshot: &GameSnapshot,
    script_running: bool,
    nav_armed: bool,
    map_members: bool,
    session_epoch: u64,
) -> Option<Arc<WorldState>> {
    #[cfg(feature = "observe-cost-profile")]
    if world_state_cache_bypassed() {
        cache.clear();
    }

    if here.is_none() || !(script_running || nav_armed) {
        cache.clear();
        return None;
    }
    let key = WorldStateCacheKey::for_snapshot(snapshot, map_members, session_epoch);
    Some(cache.get_or_build(key, snapshot, map_members))
}
/// Borrow the current session's inventory only on running tick edges.
pub(crate) fn observe_script_inv(
    running: bool,
    tick_edge: bool,
    snapshot: &GameSnapshot,
) -> Option<&[(i32, i32)]> {
    (running && tick_edge).then(|| snapshot.inv())
}

#[cfg(any(feature = "js", test))]
/// Project only the client's bounded active-NPC list. A ready scene with no
/// projectable NPCs is an available empty update; a non-ready scene is
/// unavailable so isolates clear any prior geometry.
pub(crate) fn projected_npc_boxes(
    client: &Client,
) -> Option<Vec<script::native::snapshot_source::NpcBoxInput>> {
    if !client.ingame || client.scene_state != 2 {
        return None;
    }
    Some(
        client
            .npc_ids
            .iter()
            .take(usize::try_from(client.npc_count).unwrap_or(0))
            .filter_map(|&index| {
                let slot = usize::try_from(index).ok()?;
                client::render::npc_overlay_box(client, slot)
                    .map(|points| script::native::snapshot_source::NpcBoxInput { index, points })
            })
            .collect(),
    )
}

/// Evaluate native NPC projection only for a frame that can post an isolate
/// snapshot. Held running isolates still satisfy this gate because they post
/// the snapshot before dispatching their paint-only tick; idle, paused,
/// compiled-only, and non-tick frames do not consume one.
#[cfg(any(feature = "js", test))]
pub(crate) fn project_npc_boxes_for_isolate_snapshot<F>(
    scripts: &ScriptWall,
    name: &str,
    tick_edge: bool,
    project: F,
) -> Option<Vec<script::native::snapshot_source::NpcBoxInput>>
where
    F: FnOnce() -> Option<Vec<script::native::snapshot_source::NpcBoxInput>>,
{
    if !tick_edge {
        return None;
    }
    let consumes_snapshot = script_slot(scripts, name).is_some_and(|slot| {
        slot.lock()
            .ok()
            .is_some_and(|slot| slot.state() == script::RunState::Running && slot.surface_active())
    });
    if consumes_snapshot {
        project()
    } else {
        None
    }
}

#[cfg(test)]
mod watchdog_restart_tests {
    #[test]
    fn restart_line_includes_pending_event() {
        assert_eq!(
            super::watchdog_restart_line(Some("waiting for world")),
            "restarted the script (waiting for world)"
        );
        assert_eq!(super::watchdog_restart_line(None), "restarted the script");
        assert_eq!(
            super::watchdog_restart_line(Some("")),
            "restarted the script"
        );
        assert_eq!(
            super::watchdog_restart_line(Some("started")),
            "restarted the script"
        );
    }

    #[test]
    fn watchdog_action_trace_is_debug_only_and_none_is_silent() {
        const CHILD: &str = "GRINCH_WATCHDOG_ACTION_LOG_TEST";
        if std::env::var(CHILD).as_deref() != Ok("1") {
            let output = crate::test_process::output(
                std::process::Command::new(crate::test_process::executable())
                    .args([
                        "--exact",
                        "script_runtime::script_observe::watchdog_restart_tests::watchdog_action_trace_is_debug_only_and_none_is_silent",
                        "--nocapture",
                    ])
                    .env(CHILD, "1")
                    .env_remove("BOT_DEBUG"),
            )
            .expect("run isolated diagnostic sink test");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed; 0 failed;"),
                "diagnostic child failed: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        struct Capture(std::sync::Mutex<Vec<String>>);
        impl api::hostlog::Sink for Capture {
            fn record(&self, record: &api::hostlog::Record<'_>) {
                assert_eq!(record.source, api::hostlog::Source::Watchdog);
                assert_eq!(record.level, api::hostlog::Level::Debug);
                self.0.lock().unwrap().push(record.message.to_owned());
            }
        }
        static CAPTURE: Capture = Capture(std::sync::Mutex::new(Vec::new()));
        assert!(api::hostlog::install_sink(&CAPTURE));
        let slot = script::SlotScript::new();
        let action = script::WatchdogAction::ArmWalk {
            x: 1,
            z: 2,
            level: 0,
        };
        let interaction_formats = std::cell::Cell::new(0);
        let interaction_traces = || {
            api::host_log!(
                api::hostlog::Category::InteractTrace,
                api::hostlog::Level::Debug,
                "native-packet account=grinch-trace run={:?} tick=7 request={} opcode=110",
                slot.native_run(),
                {
                    interaction_formats.set(interaction_formats.get() + 1);
                    1
                },
            );
            api::host_log!(
                api::hostlog::Category::InteractTrace,
                api::hostlog::Level::Debug,
                "native-packets account=grinch-trace run={:?} tick=7 request={} count=1 decoded=true accepted=true",
                slot.native_run(),
                {
                    interaction_formats.set(interaction_formats.get() + 1);
                    1
                },
            );
        };

        api::hostlog::set_debug(true);
        let none = allocation_counter::measure(|| {
            super::trace_watchdog_action(
                &slot,
                "grinch-watchdog-trace",
                7,
                script::WatchdogAction::None,
            );
        });
        assert_eq!(none.count_total, 0, "{none:?}");
        assert!(CAPTURE.0.lock().unwrap().is_empty());

        api::hostlog::set_debug(false);
        assert!(!api::hostlog::debug_enabled());
        let disabled = allocation_counter::measure(|| {
            super::trace_watchdog_action(&slot, "grinch-watchdog-trace", 7, action);
            interaction_traces();
        });
        assert_eq!(disabled.count_total, 0, "{disabled:?}");
        assert!(CAPTURE.0.lock().unwrap().is_empty());
        assert_eq!(interaction_formats.get(), 0);

        api::hostlog::set_debug(true);
        interaction_traces();
        assert_eq!(interaction_formats.get(), 2);
        assert!(CAPTURE.0.lock().unwrap().is_empty());
        super::trace_watchdog_action(&slot, "grinch-watchdog-trace", 7, action);
        assert_eq!(
            *CAPTURE.0.lock().unwrap(),
            ["watchdog-action run=None tick=7 action=ArmWalk { x: 1, z: 2, level: 0 }"]
        );
    }
}

#[cfg(test)]
mod world_state_cache_tests {
    use super::{NavWorldStateCache, WorldStateCacheKey};
    use api::snapshot::{GameSnapshot, StatView};
    use std::fmt::Write as _;
    use std::sync::Arc;

    fn snapshot_with(
        change: impl FnOnce(&mut client::client::ClientGens),
        inventory_packet: Option<u64>,
        equipment_packet: Option<u64>,
    ) -> GameSnapshot {
        let mut snapshot = GameSnapshot::new();
        let mut generations = snapshot.gens();
        change(&mut generations);
        snapshot.reset_session(generations);
        snapshot.seed_inventory_packet_generations(inventory_packet, None);
        snapshot.seed_equipment_packet_generation(equipment_packet);
        snapshot
    }

    fn key(snapshot: &GameSnapshot, map_members: bool, session_epoch: u64) -> WorldStateCacheKey {
        WorldStateCacheKey::for_snapshot(snapshot, map_members, session_epoch)
    }

    fn assert_only_differs(
        baseline: WorldStateCacheKey,
        changed: WorldStateCacheKey,
        expected: &[&str],
        family: &str,
    ) {
        let fields = [
            ("inventory", baseline.inventory != changed.inventory),
            ("equipment", baseline.equipment != changed.equipment),
            ("stats", baseline.stats != changed.stats),
            ("varps", baseline.varps != changed.varps),
            (
                "completed_quests",
                baseline.completed_quests != changed.completed_quests,
            ),
            ("map_members", baseline.map_members != changed.map_members),
            ("session", baseline.session != changed.session),
        ];
        for (name, differs) in fields {
            assert_eq!(
                expected.contains(&name),
                differs,
                "{family} changed unexpected dependency {name}"
            );
        }
    }

    #[test]
    fn cache_key_invalidates_only_each_gating_fact_dependant() {
        let baseline_snapshot = snapshot_with(|_| {}, Some(3), Some(4));
        let baseline = key(&baseline_snapshot, false, 5);

        let inventory = snapshot_with(
            |generations| generations.inv = generations.inv.wrapping_add(1),
            Some(3),
            Some(4),
        );
        assert_only_differs(
            baseline,
            key(&inventory, false, 5),
            &["inventory", "equipment"],
            "inventory family",
        );

        let interface = snapshot_with(
            |generations| generations.iface = generations.iface.wrapping_add(1),
            Some(3),
            Some(4),
        );
        assert_only_differs(
            baseline,
            key(&interface, false, 5),
            &["inventory", "equipment", "completed_quests"],
            "interface family",
        );

        let inventory_packet = snapshot_with(|_| {}, Some(8), Some(4));
        assert_only_differs(
            baseline,
            key(&inventory_packet, false, 5),
            &["inventory"],
            "inventory packet generation",
        );

        let equipment_packet = snapshot_with(|_| {}, Some(3), Some(9));
        assert_only_differs(
            baseline,
            key(&equipment_packet, false, 5),
            &["equipment"],
            "equipment packet generation",
        );

        let stats = snapshot_with(
            |generations| generations.stat = generations.stat.wrapping_add(1),
            Some(3),
            Some(4),
        );
        assert_only_differs(baseline, key(&stats, false, 5), &["stats"], "stats family");

        let varps = snapshot_with(
            |generations| generations.varp = generations.varp.wrapping_add(1),
            Some(3),
            Some(4),
        );
        assert_only_differs(baseline, key(&varps, false, 5), &["varps"], "varps family");

        let session = snapshot_with(
            |generations| generations.session = generations.session.wrapping_add(1),
            Some(3),
            Some(4),
        );
        assert_only_differs(
            baseline,
            key(&session, false, 5),
            &["session"],
            "client session",
        );

        let invalidation = snapshot_with(
            |generations| generations.invalidations = generations.invalidations.wrapping_add(1),
            Some(3),
            Some(4),
        );
        assert_only_differs(
            baseline,
            key(&invalidation, false, 5),
            &["session"],
            "client invalidation",
        );

        assert_only_differs(
            baseline,
            key(&baseline_snapshot, true, 5),
            &["map_members"],
            "world membership",
        );
        assert_only_differs(
            baseline,
            key(&baseline_snapshot, false, 8),
            &["session"],
            "host session epoch",
        );
    }

    fn stats_snapshot(generation: u64, effective: i32) -> GameSnapshot {
        let snapshot = snapshot_with(|generations| generations.stat = generation, None, None);
        let mut snapshot = snapshot;
        snapshot.seed_stats(vec![StatView {
            index: 10,
            name: "fishing".into(),
            base: effective,
            effective,
            xp: 0,
            used: true,
        }]);
        snapshot
    }

    #[test]
    fn changed_fact_generation_never_serves_stale_world_state() {
        let mut cache = NavWorldStateCache::default();
        let first_snapshot = stats_snapshot(1, 68);
        let first_key = key(&first_snapshot, false, 1);
        let first = cache.get_or_build(first_key, &first_snapshot, false);
        assert_eq!(first.stats.get(&10), Some(&68));

        let second_snapshot = stats_snapshot(2, 69);
        let second_key = key(&second_snapshot, false, 1);
        let second = cache.get_or_build(second_key, &second_snapshot, false);
        assert!(
            !Arc::ptr_eq(&first, &second),
            "a changed stats generation must replace the cached state"
        );
        assert_eq!(
            first.stats.get(&10),
            Some(&68),
            "queued frame A stays stable"
        );
        assert_eq!(
            second.stats.get(&10),
            Some(&69),
            "frame B must not receive frame A's stale stat"
        );

        let mut unrelated_snapshot = stats_snapshot(2, 69);
        let mut generations = unrelated_snapshot.gens();
        generations.player = generations.player.wrapping_add(1);
        unrelated_snapshot.reset_session(generations);
        unrelated_snapshot.seed_stats(vec![StatView {
            index: 10,
            name: "fishing".into(),
            base: 69,
            effective: 69,
            xp: 0,
            used: true,
        }]);
        let unrelated_key = key(&unrelated_snapshot, false, 1);
        assert_eq!(second_key, unrelated_key);
        let reused = cache.get_or_build(unrelated_key, &unrelated_snapshot, false);
        assert!(Arc::ptr_eq(&second, &reused));
        assert_eq!(
            reused.stats.get(&10),
            Some(&69),
            "an unrelated player generation must not invalidate gating facts"
        );
    }

    #[test]
    fn cache_hits_reuse_the_backing_without_allocating() {
        let snapshot = stats_snapshot(1, 68);
        let cache_key = key(&snapshot, false, 1);
        let mut cache = NavWorldStateCache::default();
        let first = cache.get_or_build(cache_key, &snapshot, false);
        let mut reused = None;
        let allocations = allocation_counter::measure(|| {
            reused = Some(cache.get_or_build(cache_key, &snapshot, false));
        });
        assert_eq!(allocations.count_total, 0, "{allocations:?}");
        assert!(
            Arc::ptr_eq(&first, reused.as_ref().expect("cache hit")),
            "unchanged fact generations retain the same immutable backing"
        );
    }

    #[test]
    fn world_state_cache_and_arc_backing_stay_within_size_budgets() {
        assert!(
            std::mem::size_of::<NavWorldStateCache>() <= 160,
            "cache metadata grew beyond its 160-byte inline budget"
        );
        let world_state_size = std::mem::size_of::<nav_planner::WorldState>();
        assert!(
            world_state_size <= 384,
            "WorldState inline representation ({world_state_size} bytes) grew beyond its 384-byte layout budget"
        );

        let snapshot = stats_snapshot(1, 68);
        let state = nav_planner::WorldState::from_snapshot(&snapshot);
        let mut backing = None;
        let allocation = allocation_counter::measure(|| {
            backing = Some(Arc::new(state));
        });
        assert_eq!(allocation.count_total, 1, "{allocation:?}");
        assert_eq!(
            usize::try_from(allocation.bytes_total).expect("Arc allocation size fits usize"),
            std::mem::size_of::<nav_planner::WorldState>() + 2 * std::mem::size_of::<usize>(),
            "one cached Arc backing is the inline state plus its two counters"
        );
        drop(backing);
    }

    #[test]
    fn late_profile_world_state_stays_under_12_kib() {
        let mut state = nav_planner::WorldState::default();
        for id in 0..20 {
            state.inv.insert(id, id + 1);
        }
        state.inventory_ready = true;
        state.worn.extend(0..5);
        state.equipment_ready = true;
        state.stats.extend((0..25).map(|index| (index, 80)));
        state.varps.extend((0..394).map(|index| (index, index * 3)));
        state.quests.extend((0..62).map(|index| {
            let suffix = if index < 46 { "xxxxxx" } else { "xxxxx" };
            let mut name = String::with_capacity("quest-".len() + 2 + 1 + suffix.len());
            write!(&mut name, "quest-{index:02}-{suffix}")
                .expect("writing a fixed quest name to String cannot fail");
            name
        }));
        state.map_members = true;
        state.combat_level = Some(80);

        assert_eq!(state.inv.len(), 20);
        assert_eq!(state.worn.len(), 5);
        assert_eq!(state.stats.len(), 25);
        assert_eq!(state.varps.len(), 394);
        assert_eq!(state.quests.len(), 62);
        assert_eq!(state.quests.iter().map(String::len).sum::<usize>(), 914);
        assert_eq!(
            state.quests.iter().map(String::capacity).sum::<usize>(),
            914,
            "tripwire quest names must use exact capacity"
        );
        // 9,786 B leaves 2,502 B of headroom under the 12 KiB tripwire.
        let retained_bytes = state
            .try_shared_retained_bytes()
            .expect("late-profile retained size fits usize");
        assert!(
            retained_bytes <= 12 * 1024,
            "late-profile WorldState retained {retained_bytes} bytes"
        );
    }

    #[test]
    fn fallible_private_copy_retains_establishable_windows_and_keeps_the_base_immutable() {
        let windows: Arc<[api::selected::StageWindow]> = Arc::from([api::selected::StageWindow {
            quest: api::selected::FactKey::new("quest"),
            signal: api::selected::FactKey::new("stage"),
            values: api::selected::InclusiveRange {
                min: Some(1),
                max: Some(2),
            },
        }]);
        let mut state = nav_planner::WorldState::empty().with_establishable(Arc::clone(&windows));
        state.inv.insert(995, 3);
        let base = Arc::new(state);
        let mut private = super::try_clone_world_state(&base).expect("private route facts");
        assert_eq!(private, *base);
        assert!(Arc::ptr_eq(
            private.establishable.as_ref().expect("captured windows"),
            &windows
        ));
        private.inv.insert(995, 9);
        private.establishable = None;
        assert_eq!(base.inv.get(&995), Some(&3));
        assert!(Arc::ptr_eq(
            base.establishable.as_ref().expect("base windows"),
            &windows
        ));
    }

    #[test]
    fn inactive_observation_releases_the_slot_cache() {
        let snapshot = stats_snapshot(1, 68);
        let mut cache = NavWorldStateCache::default();
        let state = super::nav_world_state_for_observe(
            &mut cache,
            Some((1, 2, 0)),
            &snapshot,
            true,
            false,
            false,
            1,
        )
        .expect("running script needs navigation facts");
        assert!(Arc::ptr_eq(
            cache.state.as_ref().expect("cache retains active facts"),
            &state
        ));

        assert!(super::nav_world_state_for_observe(
            &mut cache,
            Some((1, 2, 0)),
            &snapshot,
            false,
            false,
            false,
            1,
        )
        .is_none());
        assert!(cache.key.is_none());
        assert!(cache.state.is_none());
    }
}
