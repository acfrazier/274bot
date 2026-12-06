use std::collections::HashMap;
use std::sync::Arc;

use crate::SharedMutex as Mutex;

use api::interact::Driver;
use api::snapshot::{GameSnapshot, WorldTile};
use nav_executor::Traveller;
use nav_planner::quest_gates::QuestEvidence;
use nav_planner::router::{FindOptions, Route};
use nav_planner::tile::Tile;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;

use crate::admission::{Admission, RouteAdmission};
use crate::script_runtime::{
    session_freezes_follow, step_bank_fetch_on_bot, NavBot, RoutePrereqContent,
};
use crate::walk_plan::{
    route_or_bank_fetch, PendingBankFetch, RouteLeg, RouteOutcome, RouteSearchResultKind,
};
use nav_planner::zones::ZoneKey;
use script::combat::risk::RouteAssessment;
use script::native::{OuterWalk, WalkRefusal};

mod follow;

pub use follow::step_walk_arm_follow;
/// Per-username WalkTo arm: the whole-world [`Traveller`] plus the
/// [`Route`] it is following. [`arm_walk_on`] stores the route (found
/// over the shared [`NavWorld`]); the slot hook polls
/// [`Traveller::follow`] with a clone of it one step per player-info
/// tick. `route` being set is the "armed" gate the status row and the
/// overlay read; any terminal outcome clears it (arrival and stall
/// alike). A pending [`PendingBankFetch`] freezes follow for non-Walk
/// steps (Open / Withdraw / Wear / Close); Walk follows the
/// access-tile sub-route only (never `final_route` until the session clears).
/// Shared by the panel and the TUI so a walk armed from either view
/// drives the same follow path.
#[derive(Default)]
pub struct WalkArm {
    pub traveller: Traveller,
    pub route: Option<Arc<Route>>,
    /// Changes when a route is installed or cancelled, fencing the prior owner.
    pub route_generation: u64,
    pub bank_fetch: Option<PendingBankFetch>,
    pub admission: Option<Box<Admission>>,
    pub assessment: Option<Arc<RouteAssessment>>,
    pub last_assessment: Option<Arc<RouteAssessment>>,
    pub quest_evidence: Option<QuestEvidence>,
    pub refusal: Option<WalkRefusal>,
    pub refusal_detail: Option<Arc<str>>,
    pub admission_pending: bool,
    pub manual_prereq: Option<Box<ManualWalkPrereqContext>>,
}

#[derive(Clone)]
pub struct ManualWalkPrereqContext {
    outer: OuterWalk,
    route_run: api::selected::RunKey,
    content: Arc<RoutePrereqContent>,
    handover_enabled: bool,
    start: crate::ScriptStartHandle,
    slot: Arc<str>,
}

impl ManualWalkPrereqContext {
    pub(crate) fn new(
        outer: OuterWalk,
        route_run: api::selected::RunKey,
        content: Arc<RoutePrereqContent>,
        handover_enabled: bool,
        start: crate::ScriptStartHandle,
        slot: Arc<str>,
    ) -> Self {
        Self {
            outer,
            route_run,
            content,
            handover_enabled,
            start,
            slot,
        }
    }
}

#[cfg(feature = "test-support")]
impl WalkArm {
    /// Build an idle arm with the supplied essence-mine return session.
    pub fn with_latched_essence(session: Option<nav_planner::essence::EssenceSession>) -> Self {
        let mut traveller = Traveller::new();
        traveller.set_essence(session);
        Self {
            traveller,
            ..Default::default()
        }
    }
}

impl WalkArm {
    /// The current follow target, or `None` when no hop is active.
    pub fn current_aim(&self) -> Option<WorldTile> {
        self.traveller.current_aim()
    }

    /// The latched essence-mine return session, if one is known.
    pub fn essence(&self) -> Option<nav_planner::essence::EssenceSession> {
        self.traveller.essence()
    }

    /// The armed route's dest as a tile, `None` when idle.
    pub fn queued_tile(&self) -> Option<Tile> {
        self.route.as_ref().map(|r| Tile {
            x: r.dest.x,
            z: r.dest.z,
            level: r.dest.level,
        })
    }

    /// Current assessment or retained refusal; cloning the Arc needs no new text.
    pub fn risk_reason(&self) -> Option<&Arc<str>> {
        if let Some(detail) = self.refusal_detail.as_ref() {
            return Some(detail);
        }
        let assessment = self.assessment.as_ref().or(self.last_assessment.as_ref())?;
        Some(&assessment.reason)
    }

    /// Whether a WalkArm / scenario follow may poll this frame. Guardian
    /// hold freezes follow; the armed route stays latched.
    pub fn may_follow(hold: bool) -> bool {
        !hold
    }
}

/// The per-slot walk arms keyed by username (shared with the panel and
/// TUI; [`arm_walk_on`] latches the picked route on the focused slot).
pub type WalkArms = Arc<Mutex<HashMap<String, Arc<Mutex<WalkArm>>>>>;

/// `arm_walk_on` route failure: the picked dest has no route, or the strict
/// search was incomplete. The caller keeps its picked dest and shows detail.
#[derive(Debug)]
pub struct NoPath {
    pub assessment: Option<Arc<RouteAssessment>>,
    pub refusal: Option<WalkRefusal>,
    pub detail: Option<Arc<str>>,
    pub incomplete_search: bool,
    pub generation: u64,
}

#[derive(Debug)]
pub struct WalkRoute {
    pub route: Route,
    pub assessment: Arc<RouteAssessment>,
    pub generation: u64,
}
/// Route `from` → `dest` over `world` and latch the found route on the
/// focused slot's [`WalkArm`] (keyed by username) when one is named.
/// `options` carries the caller's nav settings (`allow_teleports` /
/// `allow_wilderness` / `allow_bank_fetch`); the focused arm's latched
/// essence-mine session is fed in after — a player inside the mine can
/// walk out through the exit portal's return hop, a slot with no latch
/// keeps the mine sealed. `state` gates payable edges: the focused slot's
/// last published snapshot facts, fail-closed [`WorldState::empty`] when
/// none. `bank` is the account's bank memory rows ([`crate::Play::bank_rows`])
/// the BankBudget session is planned over
/// ([`nav_planner::bank_fetch::planning_rows`]): a `Session` or `Unknown`
/// bank that lacks a missing item is `NoPath`; a `Hint` plans the one
/// verifying trip, which the open bank settles.
/// On success the caller's picked dest is stored by the arm's route;
/// when `allow_bank_fetch` is on and `find` fails only on missing
/// item/worn reqs, a [`PendingBankFetch`] is latched and the post-session
/// route is armed. Returns `Err(NoPath)` when no path (and no session)
/// exists.
#[expect(
    clippy::too_many_arguments,
    reason = "arming a walk takes the world, endpoints, requirements and policy flags as separate inputs"
)]
pub fn arm_walk_on(
    world: &NavWorld,
    from: Tile,
    dest: Tile,
    options: FindOptions,
    state: &WorldState,
    bank: &nav_planner::bank_fetch::BankRows,
    admission: Admission,
    travellers: &WalkArms,
    focused: Option<&str>,
) -> Result<WalkRoute, NoPath> {
    arm_walk_on_with_prereq(
        ArmRoute {
            world,
            from,
            dest,
            options,
            state,
            bank,
            admission,
            travellers,
            focused,
        },
        |_| None,
    )
}

/// The route inputs the shared arm boundary retains.
pub(crate) struct ArmRoute<'a> {
    pub(crate) world: &'a NavWorld,
    pub(crate) from: Tile,
    pub(crate) dest: Tile,
    pub(crate) options: FindOptions,
    pub(crate) state: &'a WorldState,
    pub(crate) bank: &'a nav_planner::bank_fetch::BankRows,
    pub(crate) admission: Admission,
    pub(crate) travellers: &'a WalkArms,
    pub(crate) focused: Option<&'a str>,
}

pub(crate) fn arm_walk_on_with_prereq(
    route: ArmRoute<'_>,
    manual_prereq: impl FnOnce(&Route) -> Option<Box<ManualWalkPrereqContext>>,
) -> Result<WalkRoute, NoPath> {
    let AdmittedArm {
        target,
        admission,
        outcome,
        verdict,
    } = admit_arm(route);
    let generation = admission.generation;
    match outcome {
        outcome @ (RouteOutcome::Routed(_) | RouteOutcome::BankSession { .. }) => {
            Ok(latch_found_route(
                &target,
                outcome,
                verdict.assessment,
                admission,
                manual_prereq,
                generation,
            ))
        }
        RouteOutcome::IncompleteSearch { .. } | RouteOutcome::NoPath => {
            Err(latch_refused_route(&target, admission, verdict, generation))
        }
    }
}

/// A route search that has been admitted: the latch target, the admission it
/// ran under, and the outcome and evidence the arm decides from.
struct AdmittedArm<'a> {
    target: ArmTarget<'a>,
    admission: Admission,
    outcome: RouteOutcome,
    verdict: ArmVerdict,
}

/// Runs the admitted search for one arm request, with the focused slot's
/// essence latch applied to the options.
fn admit_arm(route: ArmRoute<'_>) -> AdmittedArm<'_> {
    let mut admission = route.admission;
    if admission.generation == 0 {
        admission.generation = crate::walk_map::next_map_route_generation();
    }
    let from_w = world_tile(route.from);
    let dest_w = world_tile(route.dest);
    // The focused slot's latched essence-mine session: a player standing
    // inside the mine can WalkTo out through the exit portal (the router
    // synthesizes the return hop from the latch). A slot with no latch
    // stays fail-closed — the mine is sealed, exactly like the packed
    // graph.
    let mut options = route.options;
    options.essence = focused_essence(route.travellers, route.focused);
    let admitted = crate::admission::route(
        route.world,
        &admission,
        options,
        |options| {
            route_or_bank_fetch(
                route.world,
                RouteLeg {
                    from: from_w,
                    to: dest_w,
                    opts: options,
                },
                route.state,
                route.bank,
                &[],
            )
        },
        || {
            nav_planner::router::find_blocking_zones(
                nav_planner::router::SearchEnv {
                    collision: &route.world.collision,
                    graph: &route.world.graph,
                    state: route.state,
                    avoid: &[],
                },
                from_w,
                dest_w,
                options,
            )
        },
    );
    let search_result = search_result_kind(&admitted);
    let incomplete_search = matches!(
        search_result,
        Some(RouteSearchResultKind::BudgetExhausted { .. })
    );
    let RouteAdmission {
        outcome,
        assessment,
        refusal,
        blocked,
    } = admitted;
    let verdict = ArmVerdict {
        assessment,
        refusal,
        blocked,
        search_result,
        incomplete_search,
    };
    let outcome = if verdict.refusal.is_some() || incomplete_search {
        RouteOutcome::NoPath
    } else {
        outcome
    };
    AdmittedArm {
        target: ArmTarget {
            world: route.world,
            travellers: route.travellers,
            focused: route.focused,
            from: from_w,
            state: route.state,
        },
        admission,
        outcome,
        verdict,
    }
}

fn world_tile(tile: Tile) -> WorldTile {
    WorldTile {
        x: tile.x,
        z: tile.z,
        level: tile.level,
    }
}

/// The focused slot's latched essence-mine session, or `None` for a slot with
/// no latch (fail-closed: the mine stays sealed).
fn focused_essence(
    travellers: &WalkArms,
    focused: Option<&str>,
) -> Option<nav_planner::essence::EssenceSession> {
    let name = focused?;
    let registry = travellers
        .lock()
        .expect("a panic while holding the walk-arm registry invalidates its route ownership");
    registry.get(name).and_then(|arm| {
        arm.lock()
            .expect("a panic while holding a walk arm invalidates its traveller state")
            .traveller
            .essence()
    })
}

/// The arm-facing kind of a search that did not find a route, if it did not.
fn search_result_kind(admitted: &RouteAdmission) -> Option<RouteSearchResultKind> {
    match &admitted.outcome {
        RouteOutcome::IncompleteSearch { search_result } => Some(*search_result),
        RouteOutcome::NoPath if !admitted.blocked.is_empty() => Some(RouteSearchResultKind::Danger),
        RouteOutcome::NoPath if admitted.refusal.is_some() => Some(RouteSearchResultKind::Refusal),
        RouteOutcome::NoPath => Some(RouteSearchResultKind::NoPath),
        RouteOutcome::Routed(_) | RouteOutcome::BankSession { .. } => None,
    }
}

/// The slot a route is latched on, and the world and facts it was routed over.
struct ArmTarget<'a> {
    world: &'a NavWorld,
    travellers: &'a WalkArms,
    focused: Option<&'a str>,
    from: WorldTile,
    state: &'a WorldState,
}

/// What the admitted search left for the arm: its assessment, refusal, blocked
/// zones and search result.
struct ArmVerdict {
    assessment: Option<Arc<RouteAssessment>>,
    refusal: Option<WalkRefusal>,
    blocked: Box<[ZoneKey]>,
    search_result: Option<RouteSearchResultKind>,
    incomplete_search: bool,
}

/// Latches a found route (or a BankBudget session's post route) on the focused arm.
fn latch_found_route(
    target: &ArmTarget<'_>,
    outcome: RouteOutcome,
    assessment: Option<Arc<RouteAssessment>>,
    admission: Admission,
    manual_prereq: impl FnOnce(&Route) -> Option<Box<ManualWalkPrereqContext>>,
    generation: u64,
) -> WalkRoute {
    let assessment = assessment.expect("a found route is always assessed");
    crate::admission::log(target.focused, &assessment, false);
    let (route, bank_fetch) = match outcome {
        RouteOutcome::Routed(route) => (Arc::new(route), None),
        RouteOutcome::BankSession { pending, .. } => (
            Arc::clone(
                pending
                    .final_route
                    .legacy_route()
                    .expect("panel route session retains its legacy route"),
            ),
            Some(pending),
        ),
        RouteOutcome::IncompleteSearch { .. } | RouteOutcome::NoPath => unreachable!(),
    };
    let manual_prereq = manual_prereq(&route);
    replace_walk_arm(
        target.travellers,
        target.focused,
        target.from,
        ReplacementArm {
            route: Arc::clone(&route),
            bank_fetch,
            admission,
            assessment: Arc::clone(&assessment),
            quest_evidence: target.state.quest_evidence.as_ref(),
            manual_prereq,
        },
    );
    WalkRoute {
        route: route.as_ref().clone(),
        assessment,
        generation,
    }
}

/// Reports a refused or incomplete search and, when the focused arm keeps its
/// prior walk, latches the refusal on it.
fn latch_refused_route(
    target: &ArmTarget<'_>,
    admission: Admission,
    verdict: ArmVerdict,
    generation: u64,
) -> NoPath {
    let detail = arm_detail(
        refusal_detail(target.world, &verdict),
        verdict.search_result,
    );
    if !verdict.incomplete_search {
        latch_refused_arm(target, admission, &verdict, &detail);
    }
    NoPath {
        assessment: verdict.assessment,
        refusal: verdict.refusal,
        detail,
        incomplete_search: verdict.incomplete_search,
        generation,
    }
}

/// The assessment's reason, or else the refusal text naming any blocked zones.
fn refusal_detail(world: &NavWorld, verdict: &ArmVerdict) -> Option<Arc<str>> {
    let refusal = verdict.refusal.as_ref()?;
    Some(match verdict.assessment.as_ref() {
        Some(assessment) => Arc::clone(&assessment.reason),
        None => refusal_text(world, verdict, refusal),
    })
}

fn refusal_text(world: &NavWorld, verdict: &ArmVerdict, refusal: &WalkRefusal) -> Arc<str> {
    let blocked = world
        .graph
        .zones
        .as_ref()
        .filter(|_| !verdict.blocked.is_empty());
    Arc::from(match blocked {
        Some(table) => format!(
            "{refusal:?}; {}",
            crate::blocked_zone_detail(table, &verdict.blocked)
        ),
        None => format!("{refusal:?}"),
    })
}

/// The refusal detail, prefixed with the search result when there is one.
fn arm_detail(
    refusal_detail: Option<Arc<str>>,
    search_result: Option<RouteSearchResultKind>,
) -> Option<Arc<str>> {
    match search_result {
        Some(search_result) => {
            let search_detail = format!("search_result={search_result}");
            Some(Arc::from(match refusal_detail {
                Some(refusal_detail) => format!("{search_detail}; {refusal_detail}"),
                None => search_detail,
            }))
        }
        None => refusal_detail,
    }
}

/// Latches a refusal on the focused arm when its enforcing policy keeps the
/// prior walk; a non-enforcing NoPath leaves the previous arm unchanged.
fn latch_refused_arm(
    target: &ArmTarget<'_>,
    admission: Admission,
    verdict: &ArmVerdict,
    detail: &Option<Arc<str>>,
) {
    let retain = admission.decision.enforce;
    let Some(name) = target
        .focused
        .filter(|_| retain && (verdict.assessment.is_some() || verdict.refusal.is_some()))
    else {
        return;
    };
    if let Some(assessment) = verdict.assessment.as_ref() {
        crate::admission::log(Some(name), assessment, false);
    }
    let arm = target
        .travellers
        .lock()
        .expect("a panic while holding the walk-arm registry invalidates its route ownership")
        .entry(name.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(WalkArm::default())))
        .clone();
    let mut arm = arm
        .lock()
        .expect("a panic while holding a walk arm invalidates its admission state");
    if let Some(assessment) = verdict.assessment.as_ref() {
        arm.last_assessment = Some(Arc::clone(assessment));
    }
    arm.traveller.clear();
    arm.route = None;
    arm.bank_fetch = None;
    arm.assessment = None;
    arm.quest_evidence = None;
    arm.admission = Some(Box::new(admission));
    arm.route_generation = admission.generation;
    arm.admission_pending = false;
    arm.refusal.clone_from(&verdict.refusal);
    arm.refusal_detail.clone_from(detail);
}

// Adapt route state only. WalkGuard and prayer debt live on the slot NavBot
// and are observed before the frontend is allowed to enter this projection.
fn with_walk_arm_bot<R>(arm: &mut WalkArm, run: impl FnOnce(&mut NavBot) -> R) -> R {
    let mut bot = NavBot {
        route: arm.route.take(),
        bank_fetch: arm.bank_fetch.take(),
        traveller: std::mem::take(&mut arm.traveller),
        route_generation: arm.route_generation,
        admission: arm.admission.take(),
        assessment: arm.assessment.take(),
        last_assessment: arm.last_assessment.take(),
        admission_pending: std::mem::take(&mut arm.admission_pending),
        ..Default::default()
    };
    let result = run(&mut bot);
    arm.route = bot.route.take();
    arm.bank_fetch = bot.bank_fetch.take();
    arm.traveller = std::mem::take(&mut bot.traveller);
    arm.admission = bot.admission.take();
    arm.assessment = bot.assessment.take();
    arm.last_assessment = bot.last_assessment.take();
    arm.admission_pending = bot.admission_pending;
    if let Some(refusal) = bot.risk_refusal {
        arm.refusal = Some(refusal.1);
        arm.refusal_detail = arm
            .last_assessment
            .as_ref()
            .map(|assessment| Arc::clone(&assessment.reason));
    }
    result
}
/// Public WalkArm BankBudget pump (panel / TUI follow path). Same step
/// semantics as the script [`NavBot`] pump: the session, with its step
/// budget and in-flight latch, moves through the pump and back, so both
/// persist across pumps.
pub fn step_walk_arm_bank_fetch<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    arm: &mut WalkArm,
    world: Option<&NavWorld>,
    here: Option<(i32, i32, i32)>,
    map_members: bool,
) -> bool {
    with_walk_arm_bot(arm, |bot| {
        if let Some(world) = world {
            crate::admission::publish(bot, world, snapshot, map_members, None);
        }
        let wrote = step_bank_fetch_on_bot(driver, snapshot, bot, world, here, map_members);
        if let Some(world) = world {
            crate::admission::publish(bot, world, snapshot, map_members, None);
        }
        wrote
    })
}

/// Whether a WalkArm BankBudget session freezes follow this frame
/// (panel / TUI). Same rule as the script [`NavBot`] pump.
pub fn walk_arm_bank_fetch_freezes_follow(arm: &WalkArm) -> bool {
    session_freezes_follow(arm.bank_fetch.as_ref(), arm.route.as_deref())
}

fn walk_destination(arm: &WalkArm) -> Option<WorldTile> {
    match arm.bank_fetch.as_ref() {
        Some(pending) => Some(pending.dest),
        None => arm.route.as_ref().map(|route| route.dest),
    }
}

fn bank_stand_route_active(arm: &WalkArm) -> bool {
    let Some(route) = arm.route.as_ref() else {
        return false;
    };
    arm.bank_fetch.as_ref().is_some_and(|pending| {
        matches!(
            pending.steps.front(),
            Some(nav_planner::bank_fetch::BankStep::Walk { x, z, level })
                if route.dest.x == *x && route.dest.z == *z && route.dest.level == *level
        )
    })
}

/// A newly routed request and the state its arm latches.
struct ReplacementArm<'a> {
    route: Arc<Route>,
    bank_fetch: Option<PendingBankFetch>,
    admission: Admission,
    assessment: Arc<RouteAssessment>,
    quest_evidence: Option<&'a QuestEvidence>,
    manual_prereq: Option<Box<ManualWalkPrereqContext>>,
}

/// Replace the focused slot's in-flight WalkTo state with a newly routed
/// request, preserving one consistent cancellation receipt for both direct
/// routes and BankBudget sessions.
fn replace_walk_arm(
    travellers: &WalkArms,
    focused: Option<&str>,
    from: WorldTile,
    replacement: ReplacementArm<'_>,
) {
    let ReplacementArm {
        route,
        bank_fetch,
        admission,
        assessment,
        quest_evidence,
        manual_prereq,
    } = replacement;
    let Some(name) = focused else {
        return;
    };
    let arm = travellers
        .lock()
        .expect("travellers mutex poisoned")
        .entry(name.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(WalkArm::default())))
        .clone();
    let replaced = {
        let mut arm = arm.lock().expect("arm mutex poisoned");
        let replaced =
            walk_destination(&arm).map(|destination| (destination, arm.route_generation));
        // A fresh arm replaces any in-flight follow run and its prior
        // BankBudget session. Traveller::clear preserves the essence latch.
        arm.traveller.clear();
        arm.bank_fetch = bank_fetch;
        arm.route = Some(Arc::clone(&route));
        arm.route_generation = admission.generation;
        arm.admission = Some(Box::new(admission));
        arm.assessment = Some(assessment);
        arm.quest_evidence = quest_evidence.cloned();
        arm.refusal = None;
        arm.refusal_detail = None;
        arm.admission_pending = true;
        arm.manual_prereq = manual_prereq;
        replaced
    };
    if let Some((destination, generation)) = replaced {
        crate::walk_map::emit_walk_cancelled(
            Some(name),
            destination,
            Some(from),
            generation,
            "Replaced",
        );
    }
}

/// Publish a manual worker result against the current observed snapshot.
/// Both frontends call this before their hold/mover gates: observation and
/// refusal do not emit a movement click.
pub fn observe_walk_arm_admission(
    snapshot: &GameSnapshot,
    arm: &mut WalkArm,
    world: &NavWorld,
    map_members: bool,
    slot: Option<&str>,
) -> bool {
    if !arm.admission_pending {
        return false;
    }
    let before = walk_destination(arm);
    with_walk_arm_bot(arm, |bot| {
        crate::admission::publish(bot, world, snapshot, map_members, slot);
    });
    finish_walk_arm_refusal(before, snapshot, arm, slot, world.graph.zones.is_none())
}

fn finish_walk_arm_refusal(
    before: Option<WorldTile>,
    snapshot: &GameSnapshot,
    arm: &mut WalkArm,
    slot: Option<&str>,
    zones_unknown: bool,
) -> bool {
    if let (Some(destination), None, Some(assessment)) =
        (before, walk_destination(arm), arm.last_assessment.as_ref())
    {
        if arm.refusal.is_some() {
            crate::walk_map::emit_walk_aborted(
                slot,
                destination,
                snapshot
                    .tile()
                    .map(|(x, z, level)| WorldTile { x, z, level }),
                &assessment.reason,
                zones_unknown,
            );
            clear_admission(arm);
            return true;
        }
    }
    false
}

/// Content-derived loc crossing dialogues shared by every traveller.
pub(crate) fn crossing_dialogues(
    revision: api::selected::ClientRevision,
) -> Option<Arc<[api::crossing_dialogue::CrossingDialogue]>> {
    api::game_data::for_revision(revision)
        .ok()?
        .crossing_dialogues()
}

fn clear_admission(arm: &mut WalkArm) {
    arm.admission = None;
    arm.assessment = None;
    arm.quest_evidence = None;
    arm.admission_pending = false;
    arm.manual_prereq = None;
}

/// Cancel one active manual WalkTo at a frontend/session ownership boundary.
/// Returns whether an active request was closed.
pub fn cancel_walk_arm(
    slot: Option<&str>,
    arm: &mut WalkArm,
    at: Option<WorldTile>,
    reason: &'static str,
) -> bool {
    let Some(destination) = walk_destination(arm) else {
        return false;
    };
    crate::walk_map::emit_walk_cancelled(slot, destination, at, arm.route_generation, reason);
    arm.traveller.clear();
    arm.route_generation = arm.route_generation.wrapping_add(1);
    arm.route = None;
    arm.bank_fetch = None;
    clear_admission(arm);
    true
}

/// Both frontends call this before any scenario, local-player or hold return.
/// Cancelling one member never changes another slot or pauses an unrelated script.
pub fn cancel_walk_arm_on_manual_input(
    slot: &str,
    arms: &WalkArms,
    at: Option<WorldTile>,
    frame: crate::SlotFrameInput,
) -> bool {
    if frame.manual_move_count() == 0 {
        return false;
    }
    let Some(arm) = arms.lock().expect("arms mutex poisoned").get(slot).cloned() else {
        return false;
    };
    let mut owned = arm.lock().expect("arm mutex poisoned");
    cancel_walk_arm(Some(slot), &mut owned, at, "UserInput")
}
