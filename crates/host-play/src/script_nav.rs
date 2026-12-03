use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use super::route_inspect;
use api::bank_memory::Origin;
use api::identity::{Cancellation, PublishSequence, RequestId, Scope, Settlement, WorkIdentity};
use api::process_condition::ProcessConditions;
use api::quest_progress::EvidenceStamp;
use api::snapshot::{GameSnapshot, SnapshotView, WorldTile};
use api::work::{
    Checkpoint, CooperativeJob, InputRevision, RetainedState, StepContext, StepOutcome,
    SubmissionRefusal, WorkAdmission, WorkTicket,
};
use nav_executor::Traveller;
use nav_planner::arrival::ArrivalKind;
use nav_planner::bank_fetch::{
    verifies_by_trip, BankFetchCursor, BankFetchPlan, BankRows, BankStep, FetchableEdgeCursor,
    FetchableStateCursor, PlanningRowsCursor,
};
use nav_planner::contract::{NavLease, RoutePlanLease};
use nav_planner::producer::{lease as nav_lease, OwnerResultLedger, OwnerResultReservation};
use nav_planner::router::{
    AvoidRect, BlockerDiagnosis, CompactFallbackRoute, CompactRoute, CursorStep, FindOptions,
    MissingReqView, MissingRequirements, Route, RouteError, SearchCursor, SearchOutcome,
    SearchPreflight, SearchRequest, SearchRequestShape, ZoneCause, FIRST_TARGET_BUDGET,
    NODE_BUDGET,
};
use nav_planner::world::NavWorld;
use nav_planner::zones::{ZoneExempt, ZoneFilterOwned, ZoneKey};
use nav_planner::WorldState;
use script::work_admission::{cancellation::WorkCancellation, WorkService};

use crate::walk_permissions::DangerDecision;
use crate::walk_plan::{PendingBankFetch, RouteOutcome, RoutePath, RouteSearchResultKind};

#[path = "script_nav/nav_bot.rs"]
mod nav_bot;
#[path = "script_nav/nav_lifecycle.rs"]
mod nav_lifecycle;
#[path = "script_nav/route_job.rs"]
mod route_job;
#[path = "script_nav/route_output.rs"]
mod route_output;
#[path = "script_nav/route_target.rs"]
mod route_target;
#[path = "script_nav/route_work.rs"]
mod route_work;
#[path = "script_nav/script_walk_arm.rs"]
mod script_walk_arm;

use route_job::*;
use route_output::*;
use route_target::*;
use route_work::*;

pub(in crate::script_runtime) use nav_lifecycle::preserve_recovery_walk_identity;
pub(crate) use nav_lifecycle::{hold_script_nav, reset_script_nav, take_carried_walk};
pub(crate) use route_output::{pump_route_work, route_prereq_content, RoutePrereqContent};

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

/// Exclusions retained with a request so reconnects re-resolve the original
/// symbolic catalog entries at their new arm-time endpoints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScriptRouteExclusions {
    pub(crate) avoid: Vec<AvoidRect>,
    pub(crate) avoid_wire: Vec<script::interact::InspectAvoidWire>,
    pub(crate) cross: Vec<Arc<str>>,
}
impl ScriptRouteExclusions {
    fn is_empty(&self) -> bool {
        self.avoid.is_empty() && self.avoid_wire.is_empty() && self.cross.is_empty()
    }
}

fn native_route_exclusions(
    avoid: &[Arc<str>],
    cross: &[Arc<str>],
    compat: Option<&ScriptRouteExclusions>,
) -> ScriptRouteExclusions {
    // Compat requests keep their original wire entries: re-resolve them at the
    // new endpoints, not at rectangles from the previous find, which would
    // otherwise accumulate on every reissue.
    let mut exclusions = compat.map_or_else(ScriptRouteExclusions::default, |original| {
        ScriptRouteExclusions {
            avoid_wire: original.avoid_wire.clone(),
            cross: original.cross.clone(),
            ..Default::default()
        }
    });
    for name in avoid {
        if !exclusions.avoid_wire.iter().any(|entry| {
            matches!(entry, script::interact::InspectAvoidWire::Catalog(existing) if existing == name.as_ref())
        }) {
            exclusions
                .avoid_wire
                .push(script::interact::InspectAvoidWire::Catalog(name.to_string()));
        }
    }
    for name in cross {
        if !exclusions.cross.contains(name) {
            exclusions.cross.push(Arc::clone(name));
        }
    }
    exclusions
}

/// A native walk's exclusions and its one danger decision; a compat walk keeps
/// its original wire entries, and its `crossZones` is the crossing request.
fn native_walk_danger(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    request: (&[Arc<str>], &[Arc<str>], script::native::WalkOptions),
    session_permissions: Option<script::native::WalkPermissions>,
    compat: Option<&ScriptRouteExclusions>,
) -> (ScriptRouteExclusions, FindOptions, DangerDecision) {
    let (avoid, cross, walk) = request;
    let exclusions = native_route_exclusions(avoid, cross, compat);
    let (options, decision) = super::walk_permissions::native_admission(
        navs,
        name,
        walk,
        session_permissions,
        !exclusions.cross.is_empty(),
    );
    (exclusions, options, decision)
}

#[derive(Clone)]
pub(crate) struct RouteQuestContext {
    selected: Arc<api::game_data::SelectedGameData>,
    prereq_catalog: Option<Arc<api::prereq_steps::PrereqCatalog>>,
    stamp: EvidenceStamp,
    local_state: Option<Arc<script::local_state::SlotState>>,
}
/// Retain only immutable catalog ownership and the observation's actual
/// causal stamp. Status rows are copied only when a route is requested.
pub(crate) fn route_quest_context(
    slot: &script::SlotScript,
    tick: u64,
) -> Option<RouteQuestContext> {
    route_quest_context_with_data(slot, tick, slot.compiled_game_data()?)
}

fn route_quest_context_with_data(
    slot: &script::SlotScript,
    tick: u64,
    selected: Arc<api::game_data::SelectedGameData>,
) -> Option<RouteQuestContext> {
    let api::identity::Scope::Slot(key) = slot.work_scope()? else {
        return None;
    };
    let run = slot
        .native_run()
        .or_else(|| slot.seat_run())
        .unwrap_or(api::selected::RunKey {
            slot: key.incarnation().get(),
            run: slot.runtime_generation(),
            session: slot.work_epoch(),
        });
    Some(RouteQuestContext {
        prereq_catalog: selected.try_prereq_steps(),
        selected,
        stamp: EvidenceStamp {
            run,
            tick,
            sequence: tick,
        },
        local_state: slot.local_state().cloned(),
    })
}

pub(crate) fn manual_route_state(
    slot: &mut script::SlotScript,
    snapshot: &GameSnapshot,
    base: &WorldState,
    profile_data: Option<&Arc<api::game_data::SelectedGameData>>,
) -> Option<(
    api::selected::RunKey,
    Option<Arc<api::prereq_steps::PrereqCatalog>>,
    WorldState,
)> {
    let selected = slot
        .compiled_game_data()
        .or_else(|| profile_data.cloned())?;
    let mut context = route_quest_context_with_data(slot, u64::from(snapshot.tick()), selected)?;
    context.stamp.run = slot.capture_manual_route_run();
    let mut state = base.clone();
    state.establishable = context
        .prereq_catalog
        .as_ref()
        .map(|catalog| catalog.establishable_windows());
    state.quest_evidence = captured_route_quests(Some(&context), snapshot, None, context.stamp);
    Some((context.stamp.run, context.prereq_catalog, state))
}

struct RouteQuestProvider {
    memory: api::prereq_knowledge::SessionMemory,
    explicit: Option<Arc<dyn api::quest_progress::EvidenceProvider>>,
    ordinary: api::quest_progress::QuestListEvidenceProvider,
}

impl api::quest_progress::EvidenceProvider for RouteQuestProvider {
    fn observe_gate(
        &self,
        gate: &api::selected::QuestGate,
        required_after: EvidenceStamp,
    ) -> Option<api::prereq_knowledge::Observation> {
        Some(api::prereq_knowledge::compose(
            gate,
            required_after,
            &self.memory,
            self.explicit.as_deref(),
            &self.ordinary,
        ))
    }
}

fn captured_route_quests(
    context: Option<&RouteQuestContext>,
    snapshot: &GameSnapshot,
    explicit: Option<Arc<dyn api::quest_progress::EvidenceProvider>>,
    required_after: EvidenceStamp,
) -> Option<nav_planner::quest_gates::QuestEvidence> {
    let prepared = context.and_then(|context| {
        let quests = context.selected.try_quests()?;
        Some(
            api::quest_progress::QuestListEvidenceProvider::from_snapshot(
                &quests,
                SnapshotView::new(Some(snapshot), context.stamp),
            ),
        )
    });
    if let Some(ordinary) = prepared {
        let layout = std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
            .extend(std::alloc::Layout::new::<RouteQuestProvider>())
            .ok()?
            .0
            .pad_to_align();
        let memory = context
            .and_then(|context| context.local_state.as_ref())
            .map(|state| state.prereq_snapshot())
            .unwrap_or_default();
        let bytes = layout
            .size()
            .checked_add(ordinary.retained_status_bytes())?
            .checked_add(
                memory
                    .retained_bytes()
                    .checked_sub(std::mem::size_of::<api::prereq_knowledge::SessionMemory>())?,
            )?;
        let provider = Arc::new(RouteQuestProvider {
            memory,
            explicit,
            ordinary,
        });
        Some(
            nav_planner::quest_gates::QuestEvidence::new(provider, required_after)
                .with_owned_provider_bytes(bytes),
        )
    } else {
        explicit
            .map(|provider| nav_planner::quest_gates::QuestEvidence::new(provider, required_after))
    }
}
/// Service selection uses the same request-time evidence view as a walk.
pub(super) fn captured_service_quests(
    context: Option<&RouteQuestContext>,
    snapshot: &GameSnapshot,
    required_after: Option<EvidenceStamp>,
) -> Option<nav_planner::quest_gates::QuestEvidence> {
    let context = context?;
    captured_route_quests(
        Some(context),
        snapshot,
        None,
        required_after.unwrap_or(context.stamp),
    )
}

/// The first Load request remains the logical owner while native repair walks
/// use their own request IDs. Only an active compatibility walk allocates this.
pub(crate) struct CompatWalk {
    run: api::selected::RunKey,
    request_id: u64,
    generation: u64,
    key: (WorldTile, i32, bool, bool, bool, ZoneExempt),
    exclusions: Option<Arc<ScriptRouteExclusions>>,
    /// Taken once when the direct traveller hands ownership to the API seat.
    outer: Option<script::native::OuterWalk>,
}

/// Ten distinct observed ticks identify a sustained wait before the default
/// 60-tick hop budget. This controls logging only and never delays or retries.
pub(crate) const WALK_NO_PROGRESS_INFO_TICKS: u32 = 10;

pub(crate) struct WalkNoProgress {
    request_id: u64,
    tile: WorldTile,
    last_tick: u32,
    ticks: u32,
    reported: bool,
}

impl Default for WalkNoProgress {
    fn default() -> Self {
        Self {
            request_id: 0,
            tile: WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            last_tick: 0,
            ticks: 0,
            reported: false,
        }
    }
}

impl WalkNoProgress {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Return the tick count once, on the first threshold crossing in an
    /// episode. Repeated snapshots do not count. Movement starts a new episode.
    pub(crate) fn observe(&mut self, request_id: u64, tile: WorldTile, tick: u32) -> Option<u32> {
        if request_id == 0 {
            self.reset();
            return None;
        }
        if self.request_id != request_id {
            self.request_id = request_id;
            self.tile = tile;
            self.last_tick = tick;
            self.ticks = 0;
            self.reported = false;
            return None;
        }

        if self.tile != tile {
            self.tile = tile;
            self.last_tick = tick;
            self.ticks = 0;
            self.reported = false;
            return None;
        }

        let elapsed = nav_executor::TickCount::credit_since(self.last_tick, tick);
        self.last_tick = tick;
        self.ticks = self.ticks.saturating_add(elapsed);
        if !self.reported && self.ticks >= WALK_NO_PROGRESS_INFO_TICKS {
            self.reported = true;
            Some(self.ticks)
        } else {
            None
        }
    }
}

/// Per-uid nav state: the whole-world traveller plus the route it follows,
/// produced by the shared route-work service over [`NavWorld`]. The slot pump
/// polls [`Traveller::follow`] one step per player-info tick; a pending
/// BankBudget session freezes follow until its steps finish.
#[derive(Default)]
pub(crate) struct NavBot {
    /// The slot-thread condition owner, also read by admission at arm time.
    pub(crate) condition: super::slot_condition::SlotCondition,
    /// The profile's Cure poison policy for this slot, copied from the arm's
    /// mirror on every observed frame beside the condition fact; native
    /// machines read the same value through `ActionContext::cure_poison`.
    pub(crate) cure_poison: script::survival::CurePoison,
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
    pub(crate) poison_hold: Option<crate::poison_hold::PoisonHold>,
    pub(crate) last_assessment: Option<Arc<script::combat::risk::RouteAssessment>>,
    pub(crate) route_basis: Option<Arc<crate::admission::RouteBasis>>,
    pub(crate) admission_pending: bool,
    pub(crate) risk_refusal: Option<Box<(u64, script::native::WalkRefusal)>>,
    pub(crate) assess_result:
        Option<Box<(script::native::HostAuthority, script::native::AssessReceipt)>>,
    pub(crate) advisory_request_id: u64,
    pub(crate) manual_arm: Option<std::sync::Weak<crate::SharedMutex<crate::WalkArm>>>,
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
    /// Preference among answers when the live route reaches a crossing dialogue.
    pub(crate) route_dialogue_prefer: Option<api::crossing_dialogue::AnswerPreference>,
    /// Dest, radius, FindOptions bits, and the per-walk zone exemptions.
    pub(crate) requested_route: Option<(WorldTile, i32, bool, bool, bool, ZoneExempt)>,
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
    pub(crate) bank_fetch: Option<PendingBankFetch>,
    /// The clue duel partner this slot's accept gate validated on the offer
    /// screen: its confirm accepts only that partner, in this session.
    pub(crate) duel_offer_partner: Option<String>,
    /// Isolate-allocated walk request id for the armed or in-flight find,
    /// distinct from `route_generation` (the route-job token).
    pub(crate) walk_request_id: u64,
    /// Unpublished current-wait refusal id, distinct from `walk_request_id`:
    /// older armed-route terminals must not overwrite it before a snapshot
    /// copies it.
    pub(crate) walk_live_refusal_id: u64,
    /// Last packed-walk `allow_teleports` opt-in (`Traversal.teleportsEnabled`).
    pub(crate) allow_teleports: bool,
    /// Bounded published walk outcome. Seq `0` means never published.
    pub(crate) walk_outcome_seq: u64,
    pub(crate) walk_outcome_generation: u64,
    pub(crate) walk_outcome_request_id: u64,
    pub(crate) walk_outcome_failed: bool,
    pub(crate) walk_outcome_x: i32,
    pub(crate) walk_outcome_z: i32,
    pub(crate) walk_outcome_level: i32,
    pub(crate) walk_outcome_radius: i32,
    pub(crate) walk_outcome_allow_teleports: bool,
    /// The published route end is frozen `'blocked'`
    /// ([`nav_executor::HopFailure::EndBlocked`]).
    pub(crate) walk_outcome_blocked: bool,
    /// The host proved no route for this outcome.
    pub(crate) walk_outcome_no_path: bool,
    pub(crate) walk_outcome_cancel_reason: script::native::WalkCancelReason,
    pub(crate) manual_walk_cancelled_detail: bool,
    /// Every qualifying human gesture, including when no route exists.
    pub(crate) user_move_intent_seq: u64,
    /// Requests based on an older outcome cannot reclaim movement ownership.
    pub(crate) manual_takeover_watermark: u64,
    /// Navigator-named gate shorts of that published outcome: set only on a
    /// diagnosed `NoPath`, and cleared with the outcome, so the list never
    /// outlives its failure.
    pub(crate) walk_missing_carry: Vec<MissingCarry>,
    pub(crate) walk_outcome_detail: Option<Arc<str>>,
    pub(crate) inspect: route_inspect::InspectNav,
    pub(crate) bank_pick: super::bank::BankPickState,
    /// A held script walk, or receipt-only identity while the watchdog
    /// replaces its route; only a held walk is eligible for automatic carry
    /// dispatch. Boxed only while held or recovering.
    pub(crate) carried_walk: Option<Box<CarriedWalk>>,
    /// Exactly one guard per slot, whether the script or the frontend owns the walk.
    pub(crate) walk_guard: Option<script::combat::WalkGuard>,
    pub(crate) manual_guard_generation: Option<u64>,
    pub(crate) walk_guard_off: Option<super::script_walk::WalkGuardOff>,
    pub(crate) combat_prayer_off: Option<super::script_walk::CombatPrayerOff>,
    /// Non-terminal protection warnings, drained to the correlated owner.
    pub(crate) walk_guard_events: Vec<(script::native::HostAuthority, script::native::WalkEvent)>,
    pub(crate) terminal_nav_reset_generation: Option<u64>,
}

pub(crate) struct NativeEndRisk {
    pub assessment: Option<Arc<script::combat::risk::RouteAssessment>>,
    pub refusal: Option<script::native::WalkRefusal>,
    pub escape: Option<script::combat::guard::Escape>,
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
    pub(crate) navs: Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    pub(crate) name: String,
    /// The slot's gating facts at arm time; `None` when no player is decoded,
    /// and the route job then searches the fail-closed empty [`WorldState`].
    pub(crate) state: Option<Arc<WorldState>>,
    /// The account's bank memory rows at arm time; a BankBudget session is
    /// planned over them.
    pub(crate) bank: BankRows,
}

/// One route request as the arm queues it. [`RouteAsk::new`] holds the plain
/// reach-walk defaults; callers override the fields their walk sets.
pub(crate) struct RouteAsk {
    pub(crate) x: i32,
    pub(crate) z: i32,
    pub(crate) level: i32,
    pub(crate) opts: FindOptions,
    pub(crate) radius: i32,
    pub(crate) retarget: bool,
    pub(crate) request_id: u64,
    pub(crate) exclusions: ScriptRouteExclusions,
    pub(crate) authority: Option<script::native::HostAuthority>,
    pub(crate) loc_id: Option<i32>,
    pub(crate) arrival: ArrivalKind,
    pub(crate) danger: DangerDecision,
    pub(crate) request_admission: Option<crate::admission::Admission>,
    pub(crate) compat_tile_intent: bool,
    pub(crate) candidate_goals: Option<script::native::WalkGoals>,
}

impl RouteAsk {
    pub(crate) fn new(
        x: i32,
        z: i32,
        level: i32,
        opts: FindOptions,
        request_id: u64,
        danger: DangerDecision,
    ) -> Self {
        Self {
            x,
            z,
            level,
            opts,
            radius: 0,
            retarget: false,
            request_id,
            exclusions: ScriptRouteExclusions::default(),
            authority: None,
            loc_id: None,
            arrival: ArrivalKind::Reach,
            danger,
            request_admission: None,
            compat_tile_intent: false,
            candidate_goals: None,
        }
    }
}

/// What admission checks against the bot's in-flight route: the request's
/// wire identity.
struct RouteGate<'a> {
    to: WorldTile,
    radius: i32,
    key: (WorldTile, i32, bool, bool, bool, ZoneExempt),
    exclusions: &'a Option<Arc<ScriptRouteExclusions>>,
    retarget: bool,
    request_id: u64,
    native: Option<&'a script::native::HostAuthority>,
    loc_id: Option<i32>,
    arrival: ArrivalKind,
    compat_tile_intent: bool,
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
}

fn walk_arm_outcome_tag(outcome: &RouteOutcome) -> &'static str {
    match outcome {
        RouteOutcome::Routed(_) => "Routed",
        RouteOutcome::BankSession { .. } => "BankSession",
        RouteOutcome::IncompleteSearch { .. } => "IncompleteSearch",
        RouteOutcome::NoPath => "NoPath",
    }
}

/// Gating facts for a native walk: reuse the arm's observe-time [`WorldState`]
/// when it exists, and rebuild from the snapshot only when the arm is `None`.
/// That rebuild lets posted skills open a skill-gated door (Fishing Guild 68)
/// instead of routing on the fail-closed empty state.
pub(crate) fn route_world_state(
    snapshot: &GameSnapshot,
    armed: Option<Arc<WorldState>>,
) -> Arc<WorldState> {
    armed.unwrap_or_else(|| Arc::new(WorldState::from_snapshot(snapshot)))
}

/// Attach the loc-state observations of the snapshot to a route state.
/// Worlds without state variables keep the existing state and allocation.
pub(crate) fn observe_route_world_state(
    world: &Arc<NavWorld>,
    snapshot: &GameSnapshot,
    state: Option<Arc<WorldState>>,
) -> Option<Arc<WorldState>> {
    if !world.graph.has_state_vars() {
        return state;
    }
    let base = match state {
        Some(state) => Arc::try_unwrap(state).unwrap_or_else(|shared| (*shared).clone()),
        None => WorldState::empty(),
    };
    Some(Arc::new(snapshot_route_state(world, base, snapshot)))
}

/// The state of one snapshot-backed route request: `base` with the completed
/// loc observations of `snapshot` attached under the lease of `world`, the
/// pack the request routes on (§5.4). When no lease can be minted no
/// observation is attached, so every `state_is` row stays Unknown.
pub(crate) fn snapshot_route_state(
    world: &Arc<NavWorld>,
    base: WorldState,
    snapshot: &GameSnapshot,
) -> WorldState {
    match nav_planner::producer::lease(world) {
        Ok(lease) => base.with_loc_state(&lease, snapshot),
        Err(_) => WorldState {
            loc_state: None,
            ..base
        },
    }
}

/// Attach evidence to a request-owned view without changing the cached base; an
/// unchanged empty value shares the original backing. A private-copy allocation
/// failure returns `RouteJobError::Allocation`.
pub(super) fn patch_route_quest_evidence(
    state: Arc<WorldState>,
    evidence: Option<nav_planner::quest_gates::QuestEvidence>,
) -> Result<Arc<WorldState>, RouteJobError> {
    if evidence.is_none() && state.quest_evidence.is_none() {
        return Ok(state);
    }
    let mut private =
        super::try_clone_world_state(&state).map_err(|_| RouteJobError::Allocation)?;
    private.quest_evidence = evidence;
    Ok(Arc::new(private))
}

/// Keep shop purchase and return coins out of both selection and execution.
/// Never subtract from the host's cached snapshot or a sibling request.
pub(super) fn patch_route_coin_reserve(
    mut state: Arc<WorldState>,
    reserve: i32,
) -> Result<Arc<WorldState>, RouteJobError> {
    const COINS: i32 = 995;
    if reserve <= 0 {
        return Ok(state);
    }
    let Some(&held) = state.inv.get(&COINS).filter(|&&count| count > 0) else {
        return Ok(state);
    };
    let private = match Arc::get_mut(&mut state) {
        Some(private) => private,
        None => {
            let copy =
                super::try_clone_world_state(&state).map_err(|_| RouteJobError::Allocation)?;
            state = Arc::new(copy);
            Arc::get_mut(&mut state).expect("private navigation state")
        }
    };
    private
        .inv
        .insert(COINS, held.saturating_sub(reserve).max(0));
    Ok(state)
}

/// Bank diagnosis may request a journal observation, not a world interaction.
/// Keep the cached snapshot immutable and use the normal fallible private copy.
pub(super) fn patch_bank_quest_evidence(
    state: Arc<WorldState>,
    evidence: Option<nav_planner::quest_gates::QuestEvidence>,
    context: Option<&RouteQuestContext>,
) -> Result<Arc<WorldState>, RouteJobError> {
    // No matched request-time provider means no journal diagnosis authority.
    let context = context.filter(|_| evidence.is_some());
    let establishable =
        if let Some(catalog) = context.and_then(|context| context.prereq_catalog.as_ref()) {
            let all = catalog.establishable_windows();
            let journal = |window: &api::selected::StageWindow| {
                catalog
                    .for_journal(&api::selected::QuestGate::Window(window.clone()))
                    .is_some()
            };
            if all.is_empty() {
                None
            } else if all.iter().all(journal) {
                Some(all)
            } else {
                let mut windows = Vec::new();
                windows
                    .try_reserve_exact(all.len())
                    .map_err(|_| RouteJobError::Allocation)?;
                windows.extend(all.iter().filter(|window| journal(window)).cloned());
                (!windows.is_empty()).then(|| Arc::from(windows))
            }
        } else {
            None
        };
    if evidence.is_none()
        && state.quest_evidence.is_none()
        && establishable.is_none()
        && state.establishable.is_none()
    {
        return Ok(state);
    }
    let mut private =
        super::try_clone_world_state(&state).map_err(|_| RouteJobError::Allocation)?;
    private.quest_evidence = evidence;
    private.establishable = establishable;
    Ok(Arc::new(private))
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
/// One `label [name]` item per zone key, in key order: the text a refusal
/// names each blocking zone by.
pub(crate) fn zone_witness_items(
    table: &nav_planner::zones::ZoneTable,
    keys: &[ZoneKey],
) -> Vec<String> {
    keys.iter()
        .map(|&key| format!("{} [{}]", table.label(key), table.name(key)))
        .collect()
}

pub(crate) fn blocked_zone_detail(
    table: &nav_planner::zones::ZoneTable,
    keys: &[ZoneKey],
) -> String {
    format!(
        "{BLOCKED_ZONES_PREFIX}{}",
        zone_witness_items(table, keys).join(", ")
    )
}
const BLOCKED_ZONES_PREFIX: &str = "blocked by danger zones: ";
const ZONE_HINT_PREFIX: &str = "a route exists if these zones are crossed: ";

fn zone_hint_detail(table: &nav_planner::zones::ZoneTable, keys: &[ZoneKey]) -> String {
    format!(
        "{ZONE_HINT_PREFIX}{}",
        zone_witness_items(table, keys).join(", ")
    )
}

/// How a user lets a script walk cross the zones its refusal names.
/// WalkTo carries its own one-walk hint (`walk_map/actions.rs`).
const SCRIPT_DANGER_HINT: &str =
    "to allow it, set Danger routing to Always in Nav config, or allow danger zones in the script's own settings if it has that option";

/// Resolve a walk's frozen avoid rectangles and validate its named crossings.
/// A non-empty `cross` list reaches the one danger decision as
/// `crossing_requested`, never here.
pub(crate) fn resolve_route_exclusions(
    world: &NavWorld,
    from: WorldTile,
    to: WorldTile,
    state: &WorldState,
    mut exclusions: ScriptRouteExclusions,
) -> Result<ScriptRouteExclusions, String> {
    if exclusions.avoid_wire.len() > route_inspect::MAX_AVOID {
        return Err("avoidZones: more than 16 entries".to_string());
    }
    let zones = world.graph.zones.as_ref();
    for entry in &exclusions.avoid_wire {
        match entry {
            script::interact::InspectAvoidWire::Rect {
                min_x,
                max_x,
                min_z,
                max_z,
                level,
            } => exclusions.avoid.push(AvoidRect {
                min_x: *min_x,
                max_x: *max_x,
                min_z: *min_z,
                max_z: *max_z,
                level: *level,
            }),
            script::interact::InspectAvoidWire::Catalog(id) => {
                let Some(table) = zones else {
                    return Err(format!(
                        "avoidZones: zone catalog unavailable for {id:?} (legacy grid pack)"
                    ));
                };
                if !nav_planner::zones::AVOID_CATALOG_IDS.contains(&id.as_str()) {
                    return Err(format!("avoidZones: unknown zone {id:?}"));
                }
                let Some(group) = table.resolve(id).and_then(|key| match key {
                    ZoneKey::Group(index) => table.groups().get(usize::from(index)),
                    ZoneKey::Zone(_) => None,
                }) else {
                    return Err(format!(
                        "avoidZones: catalog zone {id:?} has no baked group geometry"
                    ));
                };
                match id.as_str() {
                    "white-wolf-mountain" => exclusions.avoid.push(group.rect),
                    "draynor-jail-guards" => {
                        let member_rect = |member: &u16| {
                            let zone = &table.zones()[usize::from(*member)];
                            AvoidRect {
                                min_x: zone.min_x,
                                max_x: zone.max_x,
                                min_z: zone.min_z,
                                max_z: zone.max_z,
                                level: Some(i32::from(zone.level)),
                            }
                        };
                        let endpoint_inside = group.members.iter().any(|member| {
                            let rect = member_rect(member);
                            rect.contains(from) || rect.contains(to)
                        });
                        let combat_high = state.combat_level.is_some_and(|level| level > 50);
                        if !endpoint_inside && !combat_high {
                            exclusions
                                .avoid
                                .extend(group.members.iter().map(member_rect));
                        }
                    }
                    _ => unreachable!(),
                }
            }
            script::interact::InspectAvoidWire::Unsupported => {
                return Err(
                    "avoidZones: expected a rectangle or a known catalog zone id".to_string(),
                );
            }
        }
    }
    if exclusions.avoid.len() > route_inspect::MAX_AVOID {
        return Err("avoidZones: more than 16 entries".to_string());
    }
    if exclusions.avoid.iter().any(|rect| {
        rect.min_x > rect.max_x
            || rect.min_z > rect.max_z
            || rect.level.is_some_and(|level| !(0..=3).contains(&level))
    }) {
        return Err("avoidZones: a rectangle with inverted bounds or a level off 0-3".to_string());
    }
    // Every name must resolve against the pack's catalog. The list has no
    // length limit.
    for name in &exclusions.cross {
        let Some(table) = zones else {
            return Err(format!(
                "crossZones: zone catalog unavailable (legacy grid pack); cannot resolve {name:?}"
            ));
        };
        if table.resolve(name).is_none() {
            return Err(format!("crossZones: unknown zone {name:?}"));
        }
    }
    Ok(exclusions)
}

pub(crate) struct ScriptRouteRequest {
    pub(crate) generation: u64,
    pub(crate) request_id: u64,
    pub(crate) world: Arc<NavWorld>,
    pub(crate) from: WorldTile,
    pub(crate) to: WorldTile,
    pub(crate) candidate_goals: Option<script::native::WalkGoals>,
    pub(crate) radius: i32,
    pub(crate) loc_id: Option<i32>,
    pub(crate) arrival: ArrivalKind,
    pub(crate) opts: FindOptions,
    pub(crate) state: Option<Arc<WorldState>>,
    pub(crate) admission: crate::admission::Admission,
    pub(crate) prereq_catalog: Option<Arc<api::prereq_steps::PrereqCatalog>>,
    /// The arm's bank memory ([`ScriptWalkArm::bank`]), its origin beside
    /// its rows so the byte packs into this request's own padding.
    pub(crate) bank_origin: Origin,
    pub(crate) bank: Vec<(i32, i32)>,
    /// Explicit live-loc footprint input; stands are built after admission.
    pub(crate) live_geometry: Option<LocGeometryCapture>,
    /// Frozen request exclusions: every search keeps out of rects and carries
    /// the original wire entries across a resume for arm-time re-resolution.
    pub(crate) exclusions: Option<Arc<ScriptRouteExclusions>>,
    /// A compat tile walk prefers its requested walkable tile, then falls back
    /// to the ordinary in-radius endpoints if that route is unavailable.
    pub(crate) compat_tile_intent: bool,
    pub(crate) completion: RouteCompletion,
}

impl ScriptRouteRequest {
    fn avoid(&self) -> &[AvoidRect] {
        self.exclusions
            .as_deref()
            .map_or(&[][..], |exclusions| exclusions.avoid.as_slice())
    }
}
#[cfg(test)]
impl ScriptRouteRequest {
    /// Convert the completed production job to the test route view.
    fn project_route_job_outcome(
        outcome: RouteJobOutcome,
        opts: FindOptions,
        bank_avoid_copy: Vec<AvoidRect>,
        world: &NavWorld,
    ) -> RouteOutcome {
        match outcome {
            RouteJobOutcome::Route(route) => RouteOutcome::Routed(route.to_route(&world.graph)),
            RouteJobOutcome::Bank {
                steps,
                route,
                final_route,
            } => {
                let final_route = final_route.to_route(&world.graph);
                let route = route
                    .map(|route| route.to_route(&world.graph))
                    .unwrap_or_else(|| final_route.clone());
                RouteOutcome::BankSession {
                    pending: PendingBankFetch {
                        steps,
                        dest: final_route.dest,
                        opts,
                        final_route: RoutePath::legacy(Arc::new(final_route)),
                        avoid: bank_avoid_copy,
                        progress: Default::default(),
                    },
                    route,
                }
            }
            RouteJobOutcome::NoPath => RouteOutcome::NoPath,
        }
    }

    fn route_test_identity(index: u64) -> WorkIdentity {
        WorkIdentity::new(
            RequestId::from_raw(RequestId::HOST_FIRST + index)
                .expect("test route identity is valid"),
            api::identity::ProcessIncarnation::from_start_nonce(
                std::num::NonZeroU64::new(1).expect("test incarnation is nonzero"),
            ),
            Scope::Slot(
                api::identity::SlotKey::from_incarnation(1)
                    .expect("test slot incarnation is valid"),
            ),
            None,
        )
        .expect("test route identity is valid")
    }

    fn drive_route_stage_for_test(worker: &mut RouteWorkJob) -> RouteStageResult {
        use api::identity::Deadline;
        use api::work::{MonotonicClock, SharedCancellation, SliceBudget, SystemClock};

        let clock = SystemClock;
        let cancellation = SharedCancellation::new();
        // Keep production's 64-unit yields, including in the real-pack
        // parity driver. Its finite 4M-settlement queries need more slices.
        for _ in 0..25_000_000 {
            let budget = SliceBudget::new(
                std::num::NonZeroU32::new(script::work_admission::WORK_UNITS_PER_SLICE)
                    .expect("slice budget is nonzero"),
                Deadline::after(clock.now(), script::work_admission::WORK_SLICE),
            );
            let mut context = StepContext::new(&clock, budget, &cancellation);
            match worker.step(&mut context) {
                StepOutcome::Yielded => {}
                StepOutcome::Completed(result) => return result,
                StepOutcome::Failed(error) => panic!("route stage failed: {error}"),
            }
        }
        panic!("route stage exceeded the bounded slice count");
    }

    fn drive_prepared_route_job_for_test(
        job: RouteJob,
        world: Arc<NavWorld>,
    ) -> (RouteJobOutput, Vec<WorldTile>, Arc<NavWorld>) {
        let mut next = Some(Box::new(job));
        for stage_index in 0..64u64 {
            let job = next.take().expect("the prior route stage continued");
            let mut worker = RouteWorkJob::new(job);
            match Self::drive_route_stage_for_test(&mut worker) {
                RouteStageResult::Continue(mut job) => {
                    assert!(job.search_cursor.is_none());
                    job.prepare_continuation()
                        .expect("test route continuation prepares");
                    job.identity = Some(Self::route_test_identity(stage_index + 1));
                    next = Some(job);
                }
                RouteStageResult::Complete(output) => {
                    let targets = worker
                        .job
                        .as_ref()
                        .expect("completed route worker retains its job")
                        .targets
                        .clone();
                    return (output, targets, world);
                }
            }
        }
        panic!("route job exceeded the bounded stage count");
    }

    fn drive_route_job_output_for_test(self) -> (RouteJobOutput, Vec<WorldTile>, Arc<NavWorld>) {
        self.drive_route_job_output_with_diagnostic_budget_for_test(DIAGNOSTIC_BUDGET)
    }

    fn drive_route_job_output_with_diagnostic_budget_for_test(
        self,
        diagnostic_budget: usize,
    ) -> (RouteJobOutput, Vec<WorldTile>, Arc<NavWorld>) {
        let world = Arc::clone(&self.world);
        let mut job = RouteJob::prepare(
            "route-rule-test",
            Box::new(self),
            RouteDemandKind::Walk { authority: None },
        )
        .expect("test route request prepares");
        job.diagnostic_budget = diagnostic_budget;
        job.identity = Some(Self::route_test_identity(0));
        Self::drive_prepared_route_job_for_test(job, world)
    }

    /// Drive this request through the cooperative route jobs used by the production worker.
    /// Keep Admission unchanged because its policy can change production search options.
    pub(crate) fn drive_route_job_for_test(self) -> (RouteOutcome, Vec<WorldTile>) {
        let (output, targets, world) = Self::drive_route_job_output_for_test(self);
        let RouteJobOutput {
            outcome,
            opts,
            bank_avoid_copy,
            ..
        } = output;
        (
            Self::project_route_job_outcome(outcome, opts, bank_avoid_copy, &world),
            targets,
        )
    }
}
