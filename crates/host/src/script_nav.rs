use super::route_inspect;
use super::{nav_cell, NavCell, NavWall};
use crate::walk_plan::PendingBankFetch;
use crate::walk_plan::RouteOutcome;
use crate::walk_plan::RoutePath;
use api::identity::Scope;
use api::identity::Settlement;
use api::snapshot::WorldTile;
use nav_executor::Traveller;
use nav_planner::arrival::ArrivalKind;
use nav_planner::bank_fetch::BankRows;
use nav_planner::router::FindOptions;
use nav_planner::router::Route;
use nav_planner::world::NavWorld;
use nav_planner::zones::ZoneExempt;
use nav_planner::zones::ZoneKey;
use nav_planner::WorldState;
use std::sync::Arc;
use std::sync::Mutex;

#[path = "script_nav/nav_bot.rs"]
mod nav_bot;
#[path = "script_nav/nav_lifecycle.rs"]
mod nav_lifecycle;
#[path = "script_nav/route_ask.rs"]
mod route_ask;
#[path = "script_nav/route_exclusions.rs"]
mod route_exclusions;
#[path = "script_nav/route_job.rs"]
mod route_job;
#[path = "script_nav/route_output.rs"]
mod route_output;
#[path = "script_nav/route_quest_context.rs"]
mod route_quest_context;
#[path = "script_nav/route_quest_patch.rs"]
mod route_quest_patch;
#[path = "script_nav/route_request.rs"]
mod route_request;
#[path = "script_nav/route_target.rs"]
mod route_target;
#[path = "script_nav/route_work.rs"]
mod route_work;
#[path = "script_nav/route_world_state.rs"]
mod route_world_state;
#[path = "script_nav/script_walk_arm.rs"]
mod script_walk_arm;
#[path = "script_nav/walk_progress.rs"]
mod walk_progress;

pub(crate) use route_ask::*;
pub(crate) use route_exclusions::*;
use route_job::*;
use route_output::*;
pub(crate) use route_quest_context::*;
pub(crate) use route_request::*;
use route_target::*;
use route_work::*;
pub(crate) use route_world_state::*;
pub(crate) use walk_progress::*;

pub(crate) use nav_bot::CompatWalkBot;
pub(in crate::script_runtime) use nav_lifecycle::preserve_recovery_walk_identity;
pub(crate) use nav_lifecycle::{
    hold_script_nav, reset_script_nav, reset_script_nav_named, take_carried_walk,
};
pub(crate) use route_exclusions::{
    blocked_zone_detail, resolve_route_exclusions, zone_witness_items,
};
pub(crate) use route_output::{pump_route_work, route_prereq_content, RoutePrereqContent};
pub(super) use route_quest_patch::{
    patch_bank_quest_evidence, patch_route_coin_reserve, patch_route_quest_evidence,
};

#[cfg(any(feature = "js", feature = "luau"))]
/// Host-published walk outcome copied onto the isolate snapshot.
#[derive(Clone, Copy, Default)]
pub(crate) struct PostedWalkOutcome {
    pub(crate) seq: u64,
    pub(crate) generation: u64,
    pub(crate) request_id: u64,
    pub(crate) failed: bool,
    pub(crate) x: i32,
    pub(crate) z: i32,
    pub(crate) level: i32,
    pub(crate) radius: i32,
    pub(crate) allow_teleports: bool,
    /// The settled route end is frozen `'blocked'`.
    pub(crate) blocked: bool,
    /// The host proved no route for this outcome.
    pub(crate) no_path: bool,
    /// Current Traveller request id and remaining walk-hop tiles.
    pub(crate) remaining_request_id: u64,
    pub(crate) remaining: u64,
    pub(crate) cancel_reason: script::native::WalkCancelReason,
    pub(crate) user_move_intent_seq: u64,
}

/// One navigator-named gate short of a failed walk: the `MissingReq::Carry` row
/// [`find_missing_item_reqs`] reported. It carries what the diagnosis named; a
/// display name missing from the pack never drops the row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct MissingCarry {
    pub(crate) id: i32,
    pub(crate) count: i32,
}

/// Per-uid nav state: the whole-world traveller plus the route it follows,
/// produced by the shared route-work service over [`NavWorld`]. The slot pump
/// polls [`Traveller::follow`] one step per player-info tick; a pending
/// BankBudget session freezes follow until its steps finish.
#[derive(Default)]
pub(crate) struct NavBot {
    pub(crate) guard: WalkGuardState,
    pub(crate) aux: AuxNavJobs,
    pub(crate) outcome: WalkOutcomeState,
    /// Shared session globals, attached before a production slot starts.
    pub(crate) walk_globals: Option<Arc<Mutex<super::WalkGlobals>>>,
    pub(crate) quest_context: Option<RouteQuestContext>,
    /// Actual compiled-slot identity. None is a fail-closed admission state.
    pub(crate) work_scope: Option<Scope>,
    /// The shared preferences each admission reads the globals from.
    pub(crate) walk_globals_store: Option<super::local_state::Preferences>,
    /// The compiled instance's effective Start/config revision, never a draft.
    /// `None` identifies isolate walks, which keep their existing option wiring.
    pub(crate) native_permissions: Option<script::native::WalkPermissions>,
    pub(crate) bank_preferences: api::named_banks::BankPreferences,
    pub(crate) compat_v1: bool,
    pub(crate) admission: Option<Box<crate::admission::Admission>>,
    /// Shared Path food reservations retained through publication and reroutes.
    pub(crate) walk_protected_items: Option<Arc<[script::combat::FoodReserve]>>,
    pub(crate) assessment: Option<Arc<script::combat::risk::RouteAssessment>>,
    pub(crate) last_assessment: Option<Arc<script::combat::risk::RouteAssessment>>,
    pub(crate) route_basis: Option<Arc<crate::admission::RouteBasis>>,
    pub(crate) admission_pending: bool,
    pub(crate) risk_refusal: Option<Box<(u64, script::native::WalkRefusal)>>,
    pub(crate) assess_result:
        Option<Box<(script::native::HostAuthority, script::native::AssessReceipt)>>,
    pub(crate) advisory_request_id: u64,
    pub(crate) route_generation: u64,
    pub(crate) map_route_generation: u64,
    pub(crate) pending_route: Option<Box<RouteDemand>>,
    pub(crate) route_ticket: Option<Box<RouteTicketOwner>>,
    /// Route family metadata retained with the caller-owned result.
    pub(crate) route_result_custody: Option<Arc<dyn std::any::Any + Send + Sync>>,
    /// Native ownership survives worker handoff, but not action revocation.
    pub(crate) native_walk: Option<script::native::HostAuthority>,
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub(crate) file_walk: Option<Box<crate::scenario_luau::WalkTrace>>,
    pub(crate) native_receipt_seq: u64,
    pub(crate) compat_walk: Option<Box<CompatWalk>>,
    pub(crate) native_walk_failure: Option<(u64, script::native::WalkEnd)>,
    pub(crate) native_walk_blocked: Option<(u64, Arc<[ZoneKey]>)>,
    /// A native walk's terminal that no published outcome carries: a host
    /// refusal, or a Pause / displacement / abort. Delivered once to its
    /// still-live owner by the next observation.
    pub(crate) native_end: Option<(script::native::HostAuthority, script::native::WalkEnd)>,
    pub(crate) native_end_risk: Option<Box<NativeEndRisk>>,
    /// Evidence retained with the published route, not a newer pending retarget.
    pub(crate) route_quest_evidence: Option<nav_planner::quest_gates::QuestEvidence>,
    /// Active quest id bypassed by the published route (for follow-time gate checks and live refreshes).
    pub(crate) route_bypass_quest: Option<api::selected::QuestBypass>,
    /// Preference among answers when the live route reaches a crossing dialogue.
    pub(crate) route_dialogue_prefer: Option<api::crossing_dialogue::AnswerPreference>,
    /// Dest, radius, FindOptions bits, and the per-walk zone exemptions.
    pub(crate) requested_route: Option<(WorldTile, i32, bool, bool, bool, ZoneExempt)>,
    /// Whether the script's wire request for `requested_route` carried the
    /// blanket danger-zone flag. Kept as asked: the resolved exemptions above
    /// also reflect the walk permissions, so a reconnect cannot rebuild it.
    pub(crate) requested_danger_zones: bool,
    /// The current route came from a compat tile-destination walk.
    pub(crate) route_compat_tile_intent: bool,
    /// Explicit loc identity; tile walks never infer it from scene contents.
    pub(crate) route_loc_id: Option<i32>,
    /// Settlement mode for the current armed route and its live refreshes.
    pub(crate) route_arrival: ArrivalKind,
    /// Arm-time estimate inputs: target in scene, footprint modeled.
    pub(crate) route_loc_geometry: (bool, bool),
    /// Request exclusions retained for reconnect carry and retransmission gates.
    pub(crate) requested_exclusions: Option<Arc<ScriptRouteExclusions>>,
    pub(crate) traveller: Traveller,
    /// Latest measured crossing for the route that actually followed the door.
    pub(crate) door_crossing: Option<(u64, Arc<nav_executor::DoorCrossing>)>,
    /// Whether the armed walk requested measured door crossings.
    pub(crate) track_door_crossing: bool,
    pub(crate) crossing_tracker: nav_executor::DoorCrossings,
    /// Counts the current no-tile-progress episode for this slot's walk.
    pub(crate) walk_no_progress: WalkNoProgress,
    pub(crate) route: Option<Arc<Route>>,
    pub(crate) compact_route: Option<RoutePath>,
    /// The walk request id `publish_route` installed `route` for. A retarget
    /// moves the armed id while the old route is still followed; only a route
    /// end owned by the armed walk may settle its wait.
    pub(crate) route_request_id: u64,
    /// Isolate-allocated walk request id for the armed or in-flight find,
    /// distinct from `route_generation` (the route-job token).
    pub(crate) walk_request_id: u64,
    /// Last packed-walk `allow_teleports` opt-in (`Traversal.teleportsEnabled`).
    pub(crate) allow_teleports: bool,
    pub(crate) walk_outcome_generation: u64,
    pub(crate) walk_outcome_request_id: u64,
    pub(crate) walk_outcome_detail: Option<Arc<str>>,
    /// A held script walk, or receipt-only identity while the watchdog
    /// replaces its route; only a held walk is eligible for automatic carry
    /// dispatch. Boxed only while held or recovering.
    pub(crate) carried_walk: Option<Box<CarriedWalk>>,
    pub(crate) terminal_nav_reset_generation: Option<u64>,
}

/// Slot protection state; exactly one guard per slot, whether the script or
/// the frontend owns the walk.
#[derive(Default)]
pub(crate) struct WalkGuardState {
    /// The slot-thread condition owner, also read by admission at arm time.
    pub(crate) condition: super::slot_condition::SlotCondition,
    /// The profile's Cure poison policy, copied from the arm's mirror on every
    /// observed frame; native machines read it through `ActionContext::cure_poison`.
    pub(crate) cure_poison: script::survival::CurePoison,
    pub(crate) walk_guard: Option<script::combat::WalkGuard>,
    pub(crate) manual_guard_generation: Option<u64>,
    pub(crate) walk_guard_off: Option<super::script_walk::WalkGuardOff>,
    pub(crate) combat_prayer_off: Option<super::script_walk::CombatPrayerOff>,
    /// Non-terminal protection warnings, drained to the correlated owner.
    pub(crate) walk_guard_events: Vec<(script::native::HostAuthority, script::native::WalkEvent)>,
    pub(crate) manual_arm: Option<std::sync::Weak<crate::SharedMutex<crate::WalkArm>>>,
}

/// Bank pick, route inspect, bank fetch and duel jobs riding the slot's walk.
#[derive(Default)]
pub(crate) struct AuxNavJobs {
    pub(crate) bank_pick: super::bank::BankPickState,
    pub(crate) inspect: route_inspect::InspectNav,
    pub(crate) bank_fetch: Option<PendingBankFetch>,
    /// Native walk clock progress posted by non-walk bank-fetch steps while follow is frozen.
    pub(crate) bank_fetch_clock_progress: Option<u32>,
    /// The clue duel partner this slot's accept gate validated on the offer
    /// screen: its confirm accepts only that partner, in this session.
    pub(crate) duel_offer_partner: Option<String>,
}

/// Bounded published walk outcome.
#[derive(Default)]
pub(crate) struct WalkOutcomeState {
    /// Seq `0` means never published.
    pub(crate) seq: u64,
    pub(crate) failed: bool,
    pub(crate) x: i32,
    pub(crate) z: i32,
    pub(crate) level: i32,
    pub(crate) radius: i32,
    pub(crate) allow_teleports: bool,
    /// The published route end is frozen `'blocked'`
    /// ([`nav_executor::HopFailure::EndBlocked`]).
    pub(crate) blocked: bool,
    /// The host proved no route for this outcome.
    pub(crate) no_path: bool,
    pub(crate) cancel_reason: script::native::WalkCancelReason,
    pub(crate) manual_cancelled_detail: bool,
    /// Every qualifying human gesture, including when no route exists.
    pub(crate) user_move_intent_seq: u64,
    /// Navigator-named gate shorts: set only on a diagnosed `NoPath` and
    /// cleared with the outcome, so the list never outlives its failure.
    pub(crate) missing_carry: Vec<MissingCarry>,
    /// Unpublished current-wait refusal id, distinct from `walk_request_id`:
    /// older armed-route terminals must not overwrite it before a snapshot
    /// copies it.
    pub(crate) live_refusal_id: u64,
}

pub(crate) struct NativeEndRisk {
    pub assessment: Option<Arc<script::combat::risk::RouteAssessment>>,
    pub refusal: Option<script::native::WalkRefusal>,
    pub blocked: Option<Arc<[ZoneKey]>>,
}

/// A held script walk or its identity across a watchdog-owned replacement.
pub(crate) struct CarriedWalk {
    /// `Some(run)` may be re-sent across Pause/reconnect. `None` is receipt-only
    /// recovery identity: it must never dispatch as carry after recovery.
    runtime_generation: Option<u64>,
    /// Route generation before `hold_script_nav` ends the session's follow.
    route_generation: u64,
    request: script::interact::InteractReq,
}

/// The route-work service handles searches; the slot pump owns follow
/// and dispatch.
#[derive(Clone)]
pub(crate) struct ScriptWalkArm {
    pub(crate) here: Option<(i32, i32, i32)>,
    pub(crate) world: Option<Arc<NavWorld>>,
    /// The slot's own nav cell; the arm never touches the wall.
    pub(crate) nav: Arc<NavCell>,
    pub(crate) name: String,
    /// The slot's gating facts at arm time; `None` when no player is decoded,
    /// and the route job then searches the fail-closed empty [`WorldState`].
    pub(crate) state: Option<Arc<WorldState>>,
    /// The account's bank memory rows at arm time; a BankBudget session is
    /// planned over them.
    pub(crate) bank: BankRows,
}

pub(super) struct EndedRoute {
    pub(super) to: WorldTile,
    pub(super) radius: i32,
    pub(super) allow_teleports: bool,
}

pub(crate) struct CompactRouteHandover {
    pub(crate) route: RoutePath,
    pub(crate) pending: Option<PendingBankFetch>,
    pub(crate) custody: Arc<dyn std::any::Any + Send + Sync>,
    pub(crate) quest_evidence: Option<nav_planner::quest_gates::QuestEvidence>,
    pub(crate) bypass_quest: Option<api::selected::QuestBypass>,
}

fn walk_arm_outcome_tag(outcome: &RouteOutcome) -> &'static str {
    match outcome {
        RouteOutcome::Routed(_) => "Routed",
        RouteOutcome::BankSession { .. } => "BankSession",
        RouteOutcome::IncompleteSearch { .. } => "IncompleteSearch",
        RouteOutcome::NoPath => "NoPath",
    }
}

fn log_walk_arm(name: &str, build: impl FnOnce() -> String) {
    api::host_log!(
        api::hostlog::Category::NavTrace,
        api::hostlog::Level::Debug,
        slot = name,
        "walk-arm {}",
        build()
    );
}

pub(super) fn log_walk_arm_bot(build: impl FnOnce() -> String) {
    api::host_log!(
        api::hostlog::Category::NavTrace,
        api::hostlog::Level::Debug,
        "walk-arm {}",
        build()
    );
}
