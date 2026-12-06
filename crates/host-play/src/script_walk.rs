use super::script_nav::CompatWalkBot;
use super::{NavBot, SlotStatus};
use api::bank_memory::BankMemory;
use api::condition::BotCondition;
use api::snapshot::{GameSnapshot, WorldTile};
use nav_planner::arrival::ArrivalKind;
use nav_planner::router::FindOptions;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use parking_lot::RwLock;
use script::combat::guard::{GuardRoute, WalkInput};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[cfg(test)]
thread_local! {
    // Count the actual pump lock sites without adding release-path state.
    static STEP_NAV_LOCK_COUNT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Pumps a non-Walk BankBudget step may wait before a truthful abort.
const BANK_STEP_ATTEMPTS: u32 = 32;

struct LiveRouteRefresh {
    to: WorldTile,
    radius: i32,
    loc_id: Option<i32>,
    options: FindOptions,
    arrival: ArrivalKind,
    request_id: u64,
    exclusions: Option<Arc<super::script_nav::ScriptRouteExclusions>>,
    authority: Option<script::native::HostAuthority>,
    quest_evidence: Option<nav_planner::quest_gates::QuestEvidence>,
    compat_tile_intent: bool,
    /// The walk's own danger decision, from its retained admission.
    danger: super::walk_permissions::DangerDecision,
}

#[path = "script_walk/guard_abort.rs"]
mod guard_abort;
pub(crate) use guard_abort::*;
#[path = "script_walk/guard_prayers.rs"]
mod guard_prayers;
pub(crate) use guard_prayers::*;
#[path = "script_walk/guard_tick.rs"]
mod guard_tick;
pub(crate) use guard_tick::*;
#[path = "script_walk/walk_ownership.rs"]
mod walk_ownership;
pub(crate) use walk_ownership::*;
#[path = "script_walk/walk_wait.rs"]
mod walk_wait;
use walk_wait::*;
#[path = "script_walk/nav_step.rs"]
mod nav_step;
pub(crate) use nav_step::*;
#[path = "script_walk/follow_trace.rs"]
mod follow_trace;
use follow_trace::*;
#[path = "script_walk/follow_route.rs"]
mod follow_route;
use follow_route::*;
#[path = "script_walk/bank_fetch.rs"]
mod bank_fetch;
pub(crate) use bank_fetch::*;
#[path = "script_walk/bank_helpers.rs"]
mod bank_helpers;
pub(crate) use bank_helpers::*;

/// A serialized protect cleanup, used by retired walk guards and Combat raises.
/// In-flight guard switches may retain a previously owned style as fallback.
pub(crate) struct WalkGuardOff {
    component: i32,
    fallback_component: Option<i32>,
    admitted_tick: u16,
    nav_defer_tick: u16,
    start_at_first_pump: bool,
    awaiting_on: bool,
    off_tick: Option<u16>,
    retried: bool,
}

/// Stop's accepted Combat raises, serviced one off-click at a time by the
/// same bounded retirement state used by WalkGuard. No idle-slot allocation.
pub(crate) struct CombatPrayerOff {
    owned: script::combat::RaisedPrayers,
    awaiting_on: script::combat::RaisedPrayers,
    admitted_tick: u16,
    current: Option<WalkGuardOff>,
}

#[derive(Debug, Clone, Copy)]
enum GuardOwner {
    Script,
    Manual,
}

struct GuardDispatch<'a> {
    name: &'a str,
    generation: u64,
    owner: GuardOwner,
    condition: Option<&'a BotCondition>,
    cure_policy: script::survival::CurePoison,
    route: Option<GuardRoute<'a>>,
    input: WalkInput,
}

/// The slot handles a watchdog nav action runs against. `state` is the
/// observe frame's gating facts, borrowed.
pub(crate) struct WatchdogNav<'a> {
    pub(crate) here: Option<(i32, i32, i32)>,
    pub(crate) navs: &'a Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    pub(crate) world: &'a Option<Arc<NavWorld>>,
    pub(crate) state: Option<&'a Arc<WorldState>>,
    pub(crate) bank: Option<&'a RwLock<BankMemory>>,
    pub(crate) name: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WalkWaitReason {
    Traveller(nav_executor::TravelWaitReason),
    Route,
    BankStep,
    WalkGuard,
    CombatPrayerCleanup,
    RandomEventHold,
}

struct WalkWaitDetails {
    reason: WalkWaitReason,
    target: Option<WorldTile>,
    target_id: Option<nav_executor::LocId>,
    aim: Option<WorldTile>,
    route_target: Option<WorldTile>,
}

#[cfg(test)]
thread_local! {
    /// A test parks the publishing thread between its navigation read and the
    /// status write, to interleave a Stop at that exact point.
    pub(crate) static BEFORE_PUBLISH: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Shared host inputs for one `step_nav_bot` tick.
pub(crate) struct NavStepContext<'a> {
    pub(crate) name: &'a str,
    pub(crate) here: Option<(i32, i32, i32)>,
    pub(crate) snapshot: &'a GameSnapshot,
    pub(crate) navs: &'a Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    pub(crate) statuses: &'a Arc<Mutex<Vec<SlotStatus>>>,
    pub(crate) world: Option<&'a Arc<NavWorld>>,
    pub(crate) hold: bool,
    pub(crate) map_members: bool,
}

/// Snapshot of the bot's currently armed route and arrival metadata.
struct ArmedRouteSnapshot {
    armed: Option<(
        WorldTile,
        i32,
        bool,
        bool,
        bool,
        nav_planner::zones::ZoneExempt,
    )>,
    endpoint: Option<WorldTile>,
    loc_id: Option<i32>,
    estimated_geometry: (bool, bool),
    arrival: ArrivalKind,
}

/// Result of evaluating route arrival and live endpoint validity.
struct RouteArrivalCheck {
    endpoint_arrival: Option<bool>,
    estimated_endpoint: bool,
    arrived: bool,
    invalid_endpoint: bool,
}

/// Outcome of refreshing an estimated endpoint before route follow.
enum EndpointRefreshOutcome {
    BotMissing,
    Ready { suppress_follow: bool },
}

/// How a pump left the front step.
enum StepEnd {
    /// Still waiting for the snapshot to show it (or for the sub-route).
    Waiting,
    /// A no-send step was rewritten into an immediately admissible sequence.
    Rewritten,
    /// The snapshot shows it done; the detail goes in the log.
    Landed(&'static str),
    /// It cannot land: the session ends with this reason.
    Abort(&'static str),
}
