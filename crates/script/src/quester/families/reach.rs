//! Native reach/door loop extracted from isolate `reach_entity` / `reach`.
//! Closed barriers open once; already-open passages use the shared native walk.

use crate::gatherer::WorkArea;
use crate::ground_take::FailureLedger;
use crate::interact::InteractReq;
use crate::native::{
    defer_budget, walk::Walk, ActionContext, ActionError, HoldResume, InteractionDispatch,
    NativeMachine, WalkRequest,
};
use crate::reach_rules::{flood, loc_walk_id, Serve, Target};
use api::ground_take::{GroundKey, GroundRefusal, TakeOutcome, TakeSettlement};
use api::quest_progress::EvidenceStamp;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

pub const DOOR_ATTEMPTS: u32 = 8;
pub const PROBE_RADIUS: i32 = 10;
pub const DOOR_WAIT_MS: u64 = 5_000;
pub const CANT_REACH: &str = "i can't reach that";

/// A door or gate on `tile` that still offers Open. An unobserved scene
/// counts as shut.
fn door_shut_at(cx: &ActionContext<'_>, tile: WorldTile) -> bool {
    cx.snapshot().locs().is_none_or(|locs| {
        locs.value.iter().any(|loc| {
            loc.tile == tile
                && loc.name.as_deref().is_some_and(|name| {
                    let name = name.to_ascii_lowercase();
                    name.contains("door") || name.contains("gate")
                })
                && !api::query::door_is_open(loc.actions.iter().flatten().map(String::as_str))
                && loc
                    .actions
                    .iter()
                    .flatten()
                    .any(|op| op.eq_ignore_ascii_case("open"))
        })
    })
}

#[derive(Clone)]
pub struct ReachArgs {
    pub kind: ReachKind,
    pub op: Arc<str>,
    /// Owns the chooser's area (see [`Area`]); `None` searches around the player.
    pub anchor: Option<WorldTile>,
    pub radius: i32,
    pub wait_if_missing: bool,
    /// Select this exact loc tile instead of any matching loc in the area.
    pub target_tile: Option<WorldTile>,
    /// Only click a candidate the live reach flood proves reachable.
    pub reachable_only: bool,
    /// The operation has an approach trigger (`[aploc…]`, `[apnpc…]`): the engine runs
    /// it from inside the approach range with line of sight, so the chooser needs no
    /// reachable stand ([`ApproachMode::applies`] says when) and the click is in range
    /// at [`crate::reach_rules::APPROACH_RANGE`], not beside the target. See
    /// [`Target::range_ready`].
    pub approach: ApproachMode,
}

#[derive(Clone)]
pub enum ReachKind {
    Npc {
        id: i32,
        name: Arc<str>,
    },
    Loc {
        id: Option<i32>,
        name: Option<Arc<str>>,
    },
    Ground {
        id: i32,
        obj: Arc<str>,
    },
    Held {
        id: i32,
        obj: Arc<str>,
    },
    Name {
        name: Arc<str>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Seek,
    Click,
    /// The unsent interaction's inventory goal was met during a hold.
    HoldGoalMet,
    HoldAttemptsExhausted,
    /// The Open click on this door tile went out; walk once it is no longer
    /// shut, or at the `DOOR_WAIT_MS` timeout.
    WaitDoor {
        door: WorldTile,
    },
    OpenDoor {
        id: i32,
        tile: WorldTile,
    },
    WaitWalk {
        door: Option<(i32, WorldTile)>,
    },
}

pub struct Reach {
    args: ReachArgs,
    phase: Phase,
    attempts: u32,
    chat_mark: i32,
    deadline_ms: u64,
    before_count: i32,
    clicked_loc: Option<(i32, WorldTile)>,
    /// The fungible target last clicked; avoided after "I can't reach that!".
    clicked: Option<AvoidKey>,
    avoid: Avoid,
    walk: Option<Walk>,
    walk_retry: crate::native::WalkRetryState,
    /// The last retryable walk failure, used if a fresh target cannot be planned.
    last_walk_failure: Option<Arc<str>>,
    request_id: u64,
    /// The last emitted target click was within interaction range on the
    /// snapshot that chose it, before the server could transform the loc or
    /// teleport the player.
    in_range_at_click: bool,
    ground_attempt: Option<GroundAttempt>,
    ground_outcome: Option<TakeOutcome>,
}

struct GroundAttempt {
    key: GroundKey,
    baseline_pack: i32,
    baseline_rows: usize,
    queued_at: EvidenceStamp,
    map_base: (i32, i32),
    settlement: Option<TakeSettlement>,
}
/// Typed result projection of the same Reach machine for exact ground users.
/// Existing Reach callers retain their boolean success result.
pub struct GroundTake(Reach);

impl NativeMachine for GroundTake {
    type Args = ReachArgs;
    type Output = TakeOutcome;

    const RESUMES_AFTER_HOLD: bool = true;
    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        if !matches!(args.kind, ReachKind::Ground { .. }) || args.target_tile.is_none() {
            return Err(ActionError::Unavailable(
                "ground Take requires an exact ID and tile".into(),
            ));
        }
        Reach::begin(args, cx).map(Self)
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        match self.0.poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(_)) => Poll::Ready(Ok(self
                .0
                .ground_outcome
                .take()
                .unwrap_or(TakeOutcome::Cancelled))),
        }
    }

    fn after_hold(&mut self, cx: &mut ActionContext<'_>) -> Result<HoldResume, ActionError> {
        self.0.resume_after_hold(cx)
    }
    fn cancel(&mut self) {
        self.0.cancel();
    }
}

impl GroundTake {
    pub(crate) fn prereq_allow(
        &self,
        cx: &ActionContext<'_>,
    ) -> Option<crate::native::PrereqAllow> {
        self.0.prereq_allow(cx)
    }
}

/// What the chooser asks the reach loop to do next.
enum Choice {
    /// Request, avoid key, held count before, target within interaction range.
    Click(InteractReq, Option<AvoidKey>, i32, bool),
    /// No NPC or ground match in the area is reachable from here, or the
    /// target is served from a tile it must first be walked to: the nav walk
    /// instead of a raw click. A reach rule ([`Target::walk`]) chose the request.
    Walk(WalkRequest),
    Missing,
}

impl NativeMachine for Reach {
    type Args = ReachArgs;
    type Output = bool;
    const RESUMES_AFTER_HOLD: bool = true;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let mut reach = Self {
            args,
            phase: Phase::Seek,
            attempts: 0,
            chat_mark: last_chat_seq(cx),
            deadline_ms: cx.active_now().as_millis() as u64 + DOOR_WAIT_MS,
            before_count: 0,
            clicked_loc: None,
            clicked: None,
            avoid: Avoid::default(),
            walk: None,
            request_id: 0,
            walk_retry: crate::native::WalkRetryState::default(),
            last_walk_failure: None,
            in_range_at_click: false,
            ground_attempt: None,
            ground_outcome: None,
        };
        reach.click(cx)?;
        Ok(reach)
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        if self.attempts > DOOR_ATTEMPTS
            && self.ground_attempt.is_none()
            && !matches!(self.phase, Phase::HoldGoalMet)
        {
            return Poll::Ready(Ok(false));
        }
        match self.phase {
            Phase::HoldGoalMet => Poll::Ready(Ok(true)),
            Phase::HoldAttemptsExhausted => Poll::Ready(Ok(false)),
            Phase::Seek => {
                // The entry frame can still carry the prior scene's locs.
                if cx.entered_scene() {
                    return Poll::Pending;
                }
                if std::task::ready!(defer_budget(self.click(cx)))? {
                    return Poll::Pending;
                }
                if self.args.wait_if_missing || !matches!(self.args.kind, ReachKind::Ground { .. })
                {
                    Poll::Pending
                } else {
                    Poll::Ready(Ok(false))
                }
            }
            Phase::Click => {
                if self.exact_ground() {
                    return self.poll_ground(cx);
                }
                if matches!(self.args.kind, ReachKind::Held { .. }) {
                    return match cx.interaction_receipt(self.request_id) {
                        Some(receipt) if receipt.accepted => Poll::Ready(Ok(true)),
                        Some(_) => Poll::Ready(Err(ActionError::Failed(Arc::from(
                            "held operation dispatch rejected",
                        )))),
                        None => Poll::Pending,
                    };
                }
                // The host's typed approach end (an unreachable target it
                // would not click, or an approach that stopped moving) takes
                // the same recovery as the engine's own refusal.
                let approach_ended =
                    self.request_id != 0 && cx.approach_end(self.request_id).is_some();
                if approach_ended || saw_cant_reach(cx, self.chat_mark) {
                    // Preserve the response until locs from the entered scene
                    // are observed before choosing a retry or door transition.
                    if cx.entered_scene() {
                        return Poll::Pending;
                    }
                    // A fungible target that answered "I can't reach that!" is
                    // a failed attempt: click another reachable match at once
                    // and avoid the bumped one briefly. With no alternative,
                    // the door fallback still serves the same target.
                    if let Some(key) = self.clicked.filter(|_| self.args.target_tile.is_none()) {
                        let previous = self.avoid;
                        self.avoid.add(key, cx.evidence().tick);
                        let choice = self.choice(cx, self.args.reachable_only, false)?;
                        if matches!(choice, Choice::Click(..)) {
                            let result = self.act(choice, cx);
                            if matches!(result, Err(ActionError::BudgetExhausted)) {
                                self.avoid = previous;
                            }
                            std::task::ready!(defer_budget(result))?;
                            return Poll::Pending;
                        }
                        self.avoid = previous;
                    }
                    return match std::task::ready!(defer_budget(self.clear_door(cx))) {
                        Ok(()) => Poll::Pending,
                        Err(_) => Poll::Ready(Ok(false)),
                    };
                }
                if !matches!(self.args.kind, ReachKind::Ground { .. }) {
                    match cx.interaction_receipt(self.request_id) {
                        Some(receipt) if receipt.accepted => {}
                        Some(_) => return Poll::Ready(Ok(false)),
                        None => return Poll::Pending,
                    }
                    // The op was sent but the player may still be walking to
                    // it. Report success only once the host's watch ends
                    // (arrival or an outcome); a stall ends it with a typed
                    // end, which the recovery branch above takes.
                    if cx.approach_watching(self.request_id) {
                        return Poll::Pending;
                    }
                }
                if let ReachKind::Ground { id, .. } = self.args.kind {
                    return if held_count(cx, id).is_some_and(|count| count > self.before_count) {
                        Poll::Ready(Ok(true))
                    } else {
                        Poll::Pending
                    };
                }
                Poll::Ready(Ok(true))
            }
            Phase::WaitDoor { door } => {
                // Do not infer that a door changed from prior-scene locs.
                if cx.entered_scene() {
                    return Poll::Pending;
                }
                // The engine's `open_door` deletes the shut door and adds the
                // open leaf (moving its collision) in the op's own execution
                // (`content/scripts/doors/scripts/doors.rs2:6-20`): once the
                // clicked tile no longer shows a shut door, walk. 5 s is only
                // the timeout (TICK-FIX #8, C-REACH-WAITDOOR).
                let through = !door_shut_at(cx, door)
                    || cx.active_now().as_millis() as u64 >= self.deadline_ms;
                if through && std::task::ready!(defer_budget(self.walk_to_target(cx))).is_err() {
                    return Poll::Ready(Ok(false));
                }
                Poll::Pending
            }
            Phase::OpenDoor { id, tile } => {
                if cx.entered_scene() {
                    return Poll::Pending;
                }
                if std::task::ready!(defer_budget(self.open_door(id, tile, cx))).is_err() {
                    return Poll::Ready(Ok(false));
                }
                Poll::Pending
            }
            Phase::WaitWalk { door } => {
                if self.walk_retry.pending() {
                    let tick = cx.evidence().tick;
                    if self.walk_retry.waiting_for_next_tick(tick) {
                        return Poll::Pending;
                    }
                    let retry = match door {
                        Some((id, tile)) => self.approach_door(id, tile, cx),
                        None => self.walk_to_target(cx),
                    };
                    match defer_budget(retry) {
                        Poll::Pending => {
                            self.walk_retry.defer_until_next_tick(tick);
                            return Poll::Pending;
                        }
                        Poll::Ready(Err(error)) => {
                            let error = self
                                .last_walk_failure
                                .take()
                                .map_or(error, ActionError::Blocked);
                            return Poll::Ready(Err(error));
                        }
                        Poll::Ready(Ok(())) => return Poll::Pending,
                    }
                }
                match self.walk.as_mut().expect("door recovery walk").poll(cx) {
                    Poll::Pending => Poll::Pending,
                    Poll::Ready(Ok(receipt)) => {
                        if self
                            .walk_retry
                            .observe_approach_failure(&receipt, cx.evidence().tick)
                        {
                            self.last_walk_failure = Some(receipt.failure_detail_or_fallback());
                            self.walk = None;
                            return Poll::Pending;
                        }
                        let arrival = receipt.into_arrival();
                        self.walk = None;
                        if let Err(error) = arrival {
                            return Poll::Ready(Err(error));
                        }
                        self.walk_retry.reset();
                        self.last_walk_failure = None;
                        self.phase = match door {
                            Some((id, tile)) => Phase::OpenDoor { id, tile },
                            None => Phase::Seek,
                        };
                        self.poll(cx)
                    }
                    Poll::Ready(Err(error)) => {
                        self.walk = None;
                        Poll::Ready(Err(error))
                    }
                }
            }
        }
    }

    fn after_hold(&mut self, cx: &mut ActionContext<'_>) -> Result<HoldResume, ActionError> {
        self.resume_after_hold(cx)
    }
    fn cancel(&mut self) {
        if let Some(walk) = self.walk.as_mut() {
            walk.cancel();
        }
    }
}

impl Reach {
    /// Last target operation queued by the shared reach/click driver.
    pub(crate) fn request_id(&self) -> u64 {
        self.request_id
    }

    pub(crate) fn prereq_allow(
        &self,
        cx: &ActionContext<'_>,
    ) -> Option<crate::native::PrereqAllow> {
        self.walk.as_ref()?.prereq_allow(cx)
    }
}

impl Reach {
    fn exact_ground(&self) -> bool {
        matches!(self.args.kind, ReachKind::Ground { .. }) && self.args.target_tile.is_some()
    }
    fn inventory_goal_after_hold(&self, cx: &ActionContext<'_>) -> Option<i32> {
        match self.args.kind {
            ReachKind::Ground { id, .. } => {
                let baseline = self
                    .ground_attempt
                    .as_ref()
                    .map_or(self.before_count, |attempt| attempt.baseline_pack);
                held_count(cx, id).filter(|count| *count > baseline)
            }
            ReachKind::Held { id, .. } => {
                held_count(cx, id).filter(|count| *count < self.before_count)
            }
            _ => None,
        }
    }

    fn resume_after_hold(&mut self, cx: &mut ActionContext<'_>) -> Result<HoldResume, ActionError> {
        if matches!(self.phase, Phase::Click)
            && self.request_id != 0
            && matches!(
                self.args.kind,
                ReachKind::Ground { .. } | ReachKind::Held { .. }
            )
        {
            if cx.interaction_receipt(self.request_id).is_some() {
                return Ok(HoldResume::Kept("the interaction already has its receipt"));
            }
            if !matches!(
                cx.interaction_dispatch(self.request_id),
                InteractionDispatch::Unsent
            ) {
                return Ok(HoldResume::Kept("the host still holds the interaction"));
            }
            if let Some(count) = self.inventory_goal_after_hold(cx) {
                if self.exact_ground() {
                    let attempt = self
                        .ground_attempt
                        .as_ref()
                        .expect("exact ground click has an attempt");
                    self.ground_outcome = Some(TakeOutcome::Picked {
                        units: count - attempt.baseline_pack,
                    });
                }
                self.phase = Phase::HoldGoalMet;
                return Ok(HoldResume::Kept("the inventory goal is already met"));
            }
            if self.attempts >= DOOR_ATTEMPTS && self.ground_attempt.is_none() {
                self.phase = Phase::HoldAttemptsExhausted;
                return Ok(HoldResume::Kept("the reach attempt limit is reached"));
            }

            self.phase = Phase::Seek;
            self.request_id = 0;
            self.clicked_loc = None;
            self.clicked = None;
            self.in_range_at_click = false;
            self.ground_attempt = None;
            self.ground_outcome = None;
            return match self.click(cx) {
                Ok(true) => Ok(HoldResume::Reissued("reach target request")),
                Ok(false) => Ok(HoldResume::Kept("no matching target after the hold")),
                Err(error) => Err(error),
            };
        }
        if let Some(walk) = self.walk.as_mut() {
            return walk.after_hold(cx);
        }
        Ok(HoldResume::Kept("no Reach request needs resuming"))
    }

    fn poll_ground(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<bool, ActionError>> {
        let Some(attempt) = self.ground_attempt.as_mut() else {
            return Poll::Ready(Ok(false));
        };
        let snapshot = cx.snapshot();
        let ready = !cx.entered_scene()
            && cx.run() == attempt.queued_at.run
            && snapshot.ground_items().is_some()
            && snapshot.local_player().is_some_and(|player| {
                ground_zone_live(
                    player.value.player.network,
                    attempt.map_base,
                    attempt.key.tile,
                )
            })
            && snapshot.world().is_some_and(|world| {
                (world.value.map_base_x, world.value.map_base_z) == attempt.map_base
            });
        if !ready {
            self.ground_outcome = Some(TakeOutcome::Cancelled);
            return Poll::Ready(Err(ActionError::Stale));
        }
        if attempt.settlement.is_none() {
            let Some(receipt) = cx.interaction_receipt(self.request_id).copied() else {
                return Poll::Pending;
            };
            if !receipt.accepted {
                self.ground_outcome = Some(TakeOutcome::Cancelled);
                return Poll::Ready(Ok(false));
            }
            self.chat_mark = receipt.chat_since;
            attempt.settlement = Some(TakeSettlement::new(
                attempt.key,
                attempt.baseline_pack,
                attempt.baseline_rows,
                receipt.evidence,
            ));
        }
        let rows = snapshot.ground_items().map(|rows| {
            rows.value
                .iter()
                .filter(|row| row.def.id == attempt.key.id && row.tile == attempt.key.tile)
                .count()
        });
        let outcome = attempt
            .settlement
            .as_mut()
            .expect("dispatch bound")
            .evaluate(cx.evidence(), ready, held_count(cx, attempt.key.id), rows);
        // Inventory wins even when a refusal or removal arrives in this drain.
        if let Some(TakeOutcome::Picked { .. }) = outcome {
            self.ground_outcome = outcome;
            return Poll::Ready(Ok(true));
        }
        if let Some(refusal) = ground_refusal(cx, self.chat_mark, attempt.key.id) {
            return Poll::Ready(Err(ActionError::GroundTake(refusal)));
        }
        match outcome {
            Some(outcome) => {
                self.ground_outcome = Some(outcome);
                Poll::Ready(Ok(false))
            }
            None => Poll::Pending,
        }
    }

    pub(crate) fn interaction_request_id(&self) -> Option<u64> {
        (self.request_id != 0).then_some(self.request_id)
    }
    /// Whether the last emitted target click was within interaction range
    /// when it was chosen. Read before the poll that accepts the click.
    pub(crate) fn in_range_at_click(&self) -> bool {
        self.in_range_at_click
    }
    fn click(&mut self, cx: &mut ActionContext<'_>) -> Result<bool, ActionError> {
        let choice = self.choice(cx, self.args.reachable_only, true)?;
        self.act(choice, cx)
    }

    /// Pick the next target with the shared chooser. A reachable match (or,
    /// unless `strict`, an unverified one) is clicked. With `approach`, an
    /// unreachable best NPC or ground item is nav-walked to instead of
    /// clicked; an unreachable loc keeps the click and its door recovery
    /// (anchored quest locs already walk to their stand before this).
    fn choice(
        &self,
        cx: &ActionContext<'_>,
        strict: bool,
        approach: bool,
    ) -> Result<Choice, ActionError> {
        /// `Some(true)` clicks, `Some(false)` approaches.
        fn decide<T>(pick: Pick<T>, strict: bool, approach: bool) -> Option<(T, bool)> {
            match pick {
                Pick::Reachable(value) => Some((value, true)),
                Pick::Unverified(value) if !strict => Some((value, true)),
                Pick::Unreachable(value) if !strict && approach => Some((value, false)),
                _ => None,
            }
        }
        let avoid = self.avoid.at(cx.evidence().tick);
        let op = self.args.op.as_ref();
        let ap = self.args.approach;
        let snapshot = cx.snapshot();
        // An approach-trigger target needs no reachable stand: the engine serves its
        // click from range, so `strict` (a proven reachable stand) does not apply.
        let loc_choice = |pick: Pick<&api::snapshot::LocView>| {
            let serve = Serve::of(ap, !matches!(pick, Pick::Unreachable(_)));
            let ap_on = matches!(serve, Serve::Range(_));
            match decide(pick, strict && !ap_on, approach) {
                Some((loc, _)) => Choice::Click(
                    InteractReq::Loc {
                        x: loc.tile.x,
                        z: loc.tile.z,
                        level: loc.tile.level,
                        action: op.to_string(),
                        id: Some(loc.id),
                    },
                    Some(AvoidKey::Tile(loc.tile)),
                    0,
                    Target::loc(loc).ready(snapshot, serve),
                ),
                None => Choice::Missing,
            }
        };
        Ok(match &self.args.kind {
            ReachKind::Npc { id, name } => {
                let pick = choose_npc(
                    cx,
                    *id,
                    Some(op),
                    Area::new(self.args.anchor, self.args.radius),
                    &avoid,
                );
                let serve = Serve::of(ap, !matches!(pick, Pick::Unreachable(_)));
                let click = |npc: &api::snapshot::NpcView, in_range: bool| {
                    Choice::Click(
                        InteractReq::Npc {
                            name: name.to_string(),
                            action: op.to_string(),
                            index: Some(npc.index as i32),
                        },
                        Some(AvoidKey::Npc(npc.index)),
                        0,
                        in_range,
                    )
                };
                if let (Some(npc), Serve::Range(_)) = (pick.any(), serve) {
                    // Served from range: click inside it with sight of the NPC, else
                    // walk to a tile with sight (or, with none known, toward the NPC).
                    let target = Target::npc(npc);
                    return Ok(match target.walk(snapshot, serve, cx.evidence()) {
                        None => click(npc, target.ready(snapshot, serve)),
                        Some(approach) => Choice::Walk(approach.request),
                    });
                }
                match decide(pick, strict, approach) {
                    Some((npc, true)) => click(npc, Target::npc(npc).operable(snapshot)),
                    Some((npc, false)) => Target::npc(npc)
                        .walk(snapshot, Serve::Stand { reachable: false }, cx.evidence())
                        .map_or(Choice::Missing, |approach| Choice::Walk(approach.request)),
                    None => Choice::Missing,
                }
            }
            ReachKind::Loc { id, name } => loc_choice(choose_loc(
                cx,
                *id,
                name.as_deref(),
                Some(op),
                loc_area(self.args.anchor, PROBE_RADIUS, self.args.target_tile, ap),
                self.args.target_tile,
                &avoid,
            )),
            ReachKind::Name { name } => loc_choice(choose_loc(
                cx,
                None,
                Some(name),
                Some(op),
                loc_area(
                    self.args.anchor,
                    self.args.radius,
                    self.args.target_tile,
                    ap,
                ),
                self.args.target_tile,
                &avoid,
            )),
            ReachKind::Ground { id, obj } => {
                let Some(area) = selected_ground_area(
                    cx,
                    self.args.anchor,
                    self.args.radius,
                    self.args.target_tile,
                ) else {
                    return Ok(Choice::Missing);
                };
                let pick = choose_ground(cx, *id, self.args.target_tile, area, &avoid);
                match decide(pick, strict, approach) {
                    Some((item, true)) => {
                        if self.exact_ground() && item.steps != Some(0) {
                            return Ok(item.stand.map_or(Choice::Missing, |stand| {
                                Choice::Walk(walk_request(stand, 0, None, cx.evidence()))
                            }));
                        }
                        let Some(before) = held_count(cx, *id) else {
                            return Ok(Choice::Missing);
                        };
                        Choice::Click(
                            InteractReq::Obj {
                                x: item.tile.x,
                                z: item.tile.z,
                                level: item.tile.level,
                                id: Some(item.def.id),
                                name: Some(obj.to_string()),
                                action: op.to_string(),
                            },
                            Some(AvoidKey::Ground(GroundKey {
                                id: item.def.id,
                                tile: item.tile,
                            })),
                            before,
                            item.steps == Some(0),
                        )
                    }
                    Some((item, false)) => Target::ground(item.tile)
                        .walk(
                            cx.snapshot(),
                            Serve::Stand { reachable: false },
                            cx.evidence(),
                        )
                        .map_or(Choice::Missing, |approach| Choice::Walk(approach.request)),
                    None => Choice::Missing,
                }
            }
            ReachKind::Held { id, obj } => {
                let Some(inventory) = cx.snapshot().inventory() else {
                    return Ok(Choice::Missing);
                };
                let mut selected = None;
                let mut before = 0;
                for item in inventory.value {
                    if item.def.id != *id {
                        continue;
                    }
                    before += item.count;
                    if selected.is_none() && item.count > 0 {
                        selected = Some(item);
                    }
                }
                let Some(item) = selected else {
                    return Ok(Choice::Missing);
                };
                if !item
                    .actions
                    .iter()
                    .flatten()
                    .any(|action| action.eq_ignore_ascii_case(op))
                {
                    return Err(ActionError::Unavailable(Arc::from(
                        "held item does not offer the authored operation",
                    )));
                }
                Choice::Click(
                    InteractReq::Held {
                        name: obj.to_string(),
                        action: op.to_string(),
                        slot: Some(item.slot),
                        target_item_id: Some(item.def.id),
                    },
                    None,
                    before,
                    false,
                )
            }
        })
    }

    fn act(&mut self, choice: Choice, cx: &mut ActionContext<'_>) -> Result<bool, ActionError> {
        let (request, key, before, in_range) = match choice {
            Choice::Click(request, key, before, in_range) => (request, key, before, in_range),
            Choice::Walk(request) => {
                self.walk_with(request, cx)?;
                self.ground_attempt = None;
                // Count admitted approaches, not same-tick budget deferrals.
                self.attempts += 1;
                self.clicked_loc = None;
                self.clicked = None;
                return Ok(true);
            }
            Choice::Missing => {
                self.phase = Phase::Seek;
                return Ok(false);
            }
        };
        let clicked_loc = match &request {
            InteractReq::Loc {
                id: Some(id),
                x,
                z,
                level,
                ..
            } => Some((
                *id,
                WorldTile {
                    x: *x,
                    z: *z,
                    level: *level,
                },
            )),
            _ => None,
        };
        let ground_attempt = if self.exact_ground() {
            let Some(AvoidKey::Ground(key)) = key else {
                return Ok(false);
            };
            let snapshot = cx.snapshot();
            let (Some(rows), Some(world)) = (snapshot.ground_items(), snapshot.world()) else {
                return Ok(false);
            };
            Some(GroundAttempt {
                key,
                baseline_pack: before,
                baseline_rows: rows
                    .value
                    .iter()
                    .filter(|row| row.def.id == key.id && row.tile == key.tile)
                    .count(),
                queued_at: cx.evidence(),
                map_base: (world.value.map_base_x, world.value.map_base_z),
                settlement: None,
            })
        } else {
            None
        };
        let npc_index = match &request {
            InteractReq::Npc {
                index: Some(index), ..
            } => usize::try_from(*index).ok(),
            _ => None,
        };
        self.request_id = cx.emit(request)?;
        if let Some(index) = npc_index {
            cx.set_quester_npc_pin(index);
        }
        self.ground_attempt = ground_attempt;
        self.ground_outcome = None;
        self.before_count = before;
        self.in_range_at_click = in_range;
        self.clicked_loc = clicked_loc;
        self.clicked = key;
        self.phase = Phase::Click;
        self.attempts += 1;
        self.chat_mark = last_chat_seq(cx);
        Ok(true)
    }

    fn clear_door(&mut self, cx: &mut ActionContext<'_>) -> Result<(), ActionError> {
        let Some(locs) = cx.snapshot().locs() else {
            return Err(ActionError::Failed(Arc::from("no locs")));
        };
        let door = locs
            .value
            .iter()
            .filter(|loc| {
                (loc.actions
                    .iter()
                    .flatten()
                    .any(|op| op.eq_ignore_ascii_case("open"))
                    || api::query::door_is_open(loc.actions.iter().flatten().map(String::as_str)))
                    && loc.name.as_deref().is_some_and(|name| {
                        name.to_ascii_lowercase().contains("door")
                            || name.to_ascii_lowercase().contains("gate")
                    })
            })
            .min_by_key(|loc| loc.distance);
        let Some(door) = door else {
            return Err(ActionError::Failed(Arc::from("no door")));
        };
        if api::query::door_is_open(door.actions.iter().flatten().map(String::as_str)) {
            return self.walk_to_target(cx);
        }
        let (id, tile) = (door.id, door.tile);
        self.approach_door(id, tile, cx)
    }

    /// Open door `id` on `tile` from here when the reach capability says it is
    /// operable, else walk to the tile its wall rule names ([`Target::walk`]:
    /// the facing tile, or the wall's own tile from another side). A door that
    /// is gone is not in the way: walk on to the target.
    fn approach_door(
        &mut self,
        id: i32,
        tile: WorldTile,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        let snapshot = cx.snapshot();
        let Some(door) = snapshot.locs().and_then(|locs| {
            locs.value
                .iter()
                .find(|loc| loc.id == id && loc.tile == tile)
        }) else {
            return self.walk_to_target(cx);
        };
        let approach =
            Target::loc(door).walk(snapshot, Serve::Stand { reachable: true }, cx.evidence());
        let Some(approach) = approach else {
            return self.open_door(id, tile, cx);
        };
        self.walk = Some(Walk::begin(approach.request, cx)?);
        self.walk_retry.action_submitted();
        self.phase = Phase::WaitWalk {
            door: Some((id, tile)),
        };
        Ok(())
    }

    fn open_door(
        &mut self,
        id: i32,
        tile: WorldTile,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        let snapshot = cx.snapshot();
        let locs = snapshot
            .locs()
            .ok_or_else(|| ActionError::Failed(Arc::from("no locs")))?;
        let Some(door) = locs
            .value
            .iter()
            .find(|loc| loc.id == id && loc.tile == tile)
        else {
            return self.walk_to_target(cx);
        };
        if api::query::door_is_open(door.actions.iter().flatten().map(String::as_str)) {
            return self.walk_to_target(cx);
        }
        // The capability's verdict decides (`Target::operable`): a straight wall
        // the engine models is operated only from the sides its wall rule
        // accepts, so a tile on the refused side stays refused however near.
        if !Target::loc(door).operable(snapshot) {
            return Err(ActionError::Failed(Arc::from(
                "door approach not reachable",
            )));
        }
        let op = door
            .actions
            .iter()
            .flatten()
            .find(|op| op.eq_ignore_ascii_case("open"))
            .ok_or_else(|| ActionError::Failed(Arc::from("door has no Open operation")))?
            .clone();
        cx.emit(InteractReq::Loc {
            x: tile.x,
            z: tile.z,
            level: tile.level,
            action: op,
            id: Some(id),
        })?;
        self.phase = Phase::WaitDoor { door: tile };
        self.deadline_ms = cx.active_now().as_millis() as u64 + DOOR_WAIT_MS;
        Ok(())
    }

    fn walk_to_target(&mut self, cx: &mut ActionContext<'_>) -> Result<(), ActionError> {
        if self.exact_ground() {
            let ReachKind::Ground { id, .. } = self.args.kind else {
                unreachable!("exact ground kind");
            };
            let area = selected_ground_area(
                cx,
                self.args.anchor,
                self.args.radius,
                self.args.target_tile,
            )
            .ok_or_else(|| ActionError::Unavailable("ground area is not ready".into()))?;
            let stand = choose_ground(
                cx,
                id,
                self.args.target_tile,
                area,
                &self.avoid.at(cx.evidence().tick),
            )
            .reachable()
            .and_then(|choice| choice.stand)
            .ok_or_else(|| {
                ActionError::Unavailable("exact ground target has no legal stand".into())
            })?;
            return self.walk_with(walk_request(stand, 0, None, cx.evidence()), cx);
        }
        let clicked = self.clicked_loc;
        let target = clicked.map(|(_, tile)| tile).or_else(|| {
            let avoid = self.avoid.at(cx.evidence().tick);
            match &self.args.kind {
                ReachKind::Npc { id, .. } => choose_npc(
                    cx,
                    *id,
                    Some(&self.args.op),
                    Area::new(self.args.anchor, self.args.radius),
                    &avoid,
                )
                .any()
                .map(|npc| npc.network),
                ReachKind::Ground { id, .. } => choose_ground(
                    cx,
                    *id,
                    self.args.target_tile,
                    selected_ground_area(
                        cx,
                        self.args.anchor,
                        self.args.radius,
                        self.args.target_tile,
                    )?,
                    &avoid,
                )
                .any()
                .map(|item| item.tile),
                _ => self.args.anchor,
            }
        });
        let target = target.ok_or_else(|| ActionError::Failed(Arc::from("no reach target")))?;
        // A clicked loc only gets footprint intent when the shared approach
        // model recognizes it. Doors and other non-footprint locs retain the
        // tile-anchor fallback instead of waiting for a footprint that cannot exist.
        let loc_id = clicked.and_then(|(id, tile)| {
            let locs = cx.snapshot().locs()?;
            let loc = locs
                .value
                .iter()
                .find(|loc| loc.id == id && loc.tile == tile)?;
            loc_walk_id(loc)
        });
        self.walk_to(target, loc_id, cx)
    }

    fn walk_with(
        &mut self,
        request: WalkRequest,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        self.walk = Some(Walk::begin(request, cx)?);
        self.walk_retry.action_submitted();
        self.phase = Phase::WaitWalk { door: None };
        Ok(())
    }

    fn walk_to(
        &mut self,
        target: WorldTile,
        loc_id: Option<i32>,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        self.walk = Some(Walk::begin(
            walk_request(target, 1, loc_id, cx.evidence()),
            cx,
        )?);
        self.walk_retry.action_submitted();
        self.phase = Phase::WaitWalk { door: None };
        Ok(())
    }
}

/// Whether a scene target has a reachable candidate in its area. Held items
/// are available while the pack offers the authored operation. A loc or NPC
/// with an approach trigger needs only to be in the area: its click is served
/// from range, so a target across water or behind a railing counts.
pub fn target_available(
    cx: &ActionContext<'_>,
    kind: &ReachKind,
    op: &str,
    radius: i32,
    anchor: Option<WorldTile>,
    target_tile: Option<WorldTile>,
    approach: ApproachMode,
) -> bool {
    let none = Avoid::default();
    match kind {
        ReachKind::Ground { id, .. } => selected_ground_area(cx, anchor, radius, target_tile)
            .map(|area| choose_ground(cx, *id, target_tile, area, &none))
            .unwrap_or(Pick::None)
            .usable()
            .is_some(),
        ReachKind::Held { id, .. } => cx.snapshot().inventory().is_some_and(|inventory| {
            inventory.value.iter().any(|item| {
                item.def.id == *id
                    && item.count > 0
                    && item
                        .actions
                        .iter()
                        .flatten()
                        .any(|action| action.eq_ignore_ascii_case(op))
            })
        }),
        ReachKind::Loc { id, name } => {
            let pick = choose_loc(
                cx,
                *id,
                name.as_deref(),
                Some(op),
                loc_area(anchor, PROBE_RADIUS, target_tile, approach),
                target_tile,
                &none,
            );
            if approach != ApproachMode::Never {
                pick.any().is_some()
            } else {
                pick.usable().is_some()
            }
        }
        ReachKind::Name { name } => choose_loc(
            cx,
            None,
            Some(name),
            Some(op),
            loc_area(anchor, radius, target_tile, approach),
            target_tile,
            &none,
        )
        .usable()
        .is_some(),
        ReachKind::Npc { id, .. } => {
            let pick = choose_npc(cx, *id, Some(op), Area::new(anchor, radius), &none);
            if approach != ApproachMode::Never {
                pick.any().is_some()
            } else {
                pick.usable().is_some()
            }
        }
    }
}

/// The chooser area for a loc. An approach loc pinned to an exact tile with no
/// anchor may lie anywhere in the scene: the tile names it, and the server
/// serves the click from [`APPROACH_RANGE`], which can exceed the player probe.
pub fn loc_area(
    anchor: Option<WorldTile>,
    radius: i32,
    target_tile: Option<WorldTile>,
    approach: ApproachMode,
) -> Area {
    if approach != ApproachMode::Never && anchor.is_none() && target_tile.is_some() {
        Area::new(None, 0)
    } else {
        Area::new(anchor, radius)
    }
}

pub use crate::reach_rules::APPROACH_RANGE;
pub use api::game_data::ApproachMode;
/// Ground items keep their historical twelve-tile player probe without an
/// anchor; an anchor owns the area otherwise.
pub fn ground_area(anchor: Option<WorldTile>, radius: i32) -> Area {
    Area::new(anchor, if anchor.is_some() { radius } else { 12 })
}

fn selected_ground_area(
    cx: &ActionContext<'_>,
    anchor: Option<WorldTile>,
    radius: i32,
    target: Option<WorldTile>,
) -> Option<GroundArea> {
    if target.is_none() {
        return Some(GroundArea::Legacy(ground_area(anchor, radius)));
    }
    let anchor = anchor.or_else(|| {
        cx.snapshot()
            .local_player()
            .map(|player| player.value.player.network)
    })?;
    Some(GroundArea::Exact(WorkArea::at_start(
        anchor,
        u16::try_from(radius).ok()?,
    )))
}

/// Ticks a target that answered "I can't reach that!" stays out of the chooser.
pub const AVOID_TICKS: u64 = 10;
/// Opportunistic retargets allowed for one approach walk.
pub const RETARGET_LIMIT: u8 = 3;
/// A match found while walking replaces the walk only within this many route steps.
pub const RETARGET_STEPS: u32 = 12;

/// The chooser's search area: the authored anchor's area, or the player's
/// radius when no anchor was authored (`radius <= 0` means the whole scene).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub anchor: Option<WorldTile>,
    pub radius: i32,
}

impl Area {
    pub fn new(anchor: Option<WorldTile>, radius: i32) -> Self {
        Self { anchor, radius }
    }

    /// Whether a target at `tile` (`player_distance` from the player) is in the area.
    pub fn contains(&self, tile: WorldTile, player_distance: i32) -> bool {
        match self.anchor {
            Some(anchor) => chebyshev(anchor, tile) <= self.radius.max(PROBE_RADIUS),
            None => self.radius <= 0 || player_distance <= self.radius,
        }
    }

    fn tie_break(&self, tile: WorldTile, player_distance: i32) -> i32 {
        self.anchor
            .map_or(player_distance, |anchor| chebyshev(anchor, tile))
    }
}

/// One chooser result. `Unreachable` is the best in-area match by anchor
/// distance when no match is route-reachable from the live player tile.
/// `Unverified` is the nearest straight-line match when no live reach flood
/// is posted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick<T> {
    Reachable(T),
    Unverified(T),
    Unreachable(T),
    None,
}

impl<T> Pick<T> {
    /// A match proven reachable by the live flood.
    pub fn reachable(self) -> Option<T> {
        match self {
            Pick::Reachable(value) => Some(value),
            _ => None,
        }
    }

    /// A match not known to be unreachable.
    pub fn usable(self) -> Option<T> {
        match self {
            Pick::Reachable(value) | Pick::Unverified(value) => Some(value),
            _ => None,
        }
    }

    pub fn any(self) -> Option<T> {
        match self {
            Pick::Reachable(value) | Pick::Unverified(value) | Pick::Unreachable(value) => {
                Some(value)
            }
            Pick::None => None,
        }
    }

    /// Strict selection only accepts a proven reachable match.
    pub fn select(self, strict: bool) -> Option<T> {
        if strict {
            self.reachable()
        } else {
            self.any()
        }
    }
}

/// Target identity the chooser can briefly avoid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvoidKey {
    Npc(usize),
    Tile(WorldTile),
    Ground(GroundKey),
}

/// A small, fixed set of recently unreachable targets, expiring by game tick.
#[derive(Debug, Clone, Copy, Default)]
pub struct Avoid {
    entries: [Option<(AvoidKey, u64)>; 4],
    next: usize,
    now: u64,
}

impl Avoid {
    /// Avoid `key` for [`AVOID_TICKS`] after `tick`.
    pub fn add(&mut self, key: AvoidKey, tick: u64) {
        self.entries[self.next] = Some((key, tick.saturating_add(AVOID_TICKS)));
        self.next = (self.next + 1) % self.entries.len();
    }

    /// Evaluate expiry against the current game tick.
    pub fn at(mut self, tick: u64) -> Self {
        self.now = tick;
        self
    }

    fn contains(&self, key: AvoidKey) -> bool {
        self.entries
            .iter()
            .flatten()
            .any(|(entry, until)| *entry == key && self.now < *until)
    }
}

/// Distance between the player's and NPC's server path-head tiles.
/// An absent player or a different level cannot establish proximity.
pub(crate) fn npc_distance(cx: &ActionContext<'_>, npc: &api::snapshot::NpcView) -> i32 {
    cx.snapshot().local_player().map_or(i32::MAX, |player| {
        chebyshev(player.value.player.network, npc.network)
    })
}

/// Shared Quester target chooser. In-area matches that the player can reach
/// (footprint adjacency through wall-valid edges) rank by walking distance,
/// then by anchor distance (player distance without an anchor). Unknown
/// reachability keeps straight-line player distance as the walking estimate.
/// `target` names each row's rectangle and its observed distance from the player.
fn choose<'a, T>(
    cx: &ActionContext<'_>,
    area: Area,
    rows: impl IntoIterator<Item = &'a T>,
    target: impl for<'r> Fn(&'r T) -> (Target<'r>, i32),
) -> Pick<&'a T> {
    let snapshot = cx.snapshot();
    let view = flood::live(
        snapshot.reach().map(|reach| reach.value),
        snapshot
            .local_player()
            .map(|player| player.value.player.network),
    );
    let mut reachable: Option<((u32, i32, u16), &'a T)> = None;
    let mut unreachable: Option<((i32, i32), &'a T)> = None;
    for row in rows {
        let (target, distance) = target(row);
        let tile = target.origin();
        if !area.contains(tile, distance) {
            continue;
        }
        let tie = area.tie_break(tile, distance);
        let steps = match view {
            Some(view) => target
                .route_stand_in(view)
                .map(|stand| (stand.steps, stand.rank)),
            None => Some((u32::try_from(distance).unwrap_or(u32::MAX), 0)),
        };
        match steps {
            Some((walk, rank)) => {
                let key = (walk, tie, rank);
                if reachable.is_none_or(|(best, _)| key < best) {
                    reachable = Some((key, row));
                }
            }
            None => {
                let key = (tie, distance);
                if unreachable.is_none_or(|(best, _)| key < best) {
                    unreachable = Some((key, row));
                }
            }
        }
    }
    match (reachable, unreachable) {
        (Some((_, row)), _) if view.is_some() => Pick::Reachable(row),
        (Some((_, row)), _) => Pick::Unverified(row),
        (None, Some((_, row))) => Pick::Unreachable(row),
        (None, None) => Pick::None,
    }
}

pub fn choose_npc_matching<'a>(
    cx: &'a ActionContext<'_>,
    area: Area,
    avoid: &Avoid,
    matches: impl Fn(&api::snapshot::NpcView) -> bool,
) -> Pick<&'a api::snapshot::NpcView> {
    let Some(npcs) = cx.snapshot().npcs() else {
        return Pick::None;
    };
    choose(
        cx,
        area,
        npcs.value
            .iter()
            .filter(|npc| matches(npc) && !avoid.contains(AvoidKey::Npc(npc.index))),
        |npc| (Target::npc(npc), npc_distance(cx, npc)),
    )
}

/// The Quester's NPC chooser for `interact` and `use_on`: the NPC the last
/// click chose (`QuesterRetained::npc_pin`) while it is still that instance
/// ([`NpcSighting::admits`](crate::quester::npc_pin::NpcSighting::admits): a
/// reused slot index does not count), matches, lies in `area`, is not avoided
/// and is reachable, else the nearest match. A Prod moves its sheep one tile
/// (`diseased_sheep.rs2:88`) and three sheep of a kind stand together
/// (`m40_52.jm2:7334-7345`), so the nearest match changes from one operation
/// to the next. An unreachable pin yields to a reachable match, and a gone
/// pin to the nearest.
pub fn choose_npc_sticky<'a>(
    cx: &'a ActionContext<'_>,
    area: Area,
    avoid: &Avoid,
    matches: impl Fn(&api::snapshot::NpcView) -> bool,
) -> Pick<&'a api::snapshot::NpcView> {
    if let Some(pin) = cx.quester_npc_pin() {
        let pinned = choose_npc_matching(cx, area, avoid, |npc| pin.admits(npc) && matches(npc));
        if matches!(pinned, Pick::Reachable(_) | Pick::Unverified(_)) {
            return pinned;
        }
    }
    choose_npc_matching(cx, area, avoid, matches)
}

pub fn choose_npc<'a>(
    cx: &'a ActionContext<'_>,
    id: i32,
    op: Option<&str>,
    area: Area,
    avoid: &Avoid,
) -> Pick<&'a api::snapshot::NpcView> {
    choose_npc_sticky(cx, area, avoid, |npc| {
        npc.r#type == Some(id as usize)
            && op.is_none_or(|op| {
                npc.actions
                    .iter()
                    .flatten()
                    .any(|action| action.eq_ignore_ascii_case(op))
            })
    })
}

/// Borrowed IDs and run exclusions. Single-ID callers keep their old policy.
#[derive(Clone, Copy)]
pub enum GroundIds<'a> {
    One(i32),
    /// At most 32 prepared IDs. A longer selection is rejected as a whole.
    Selected {
        ids: &'a [i32],
        /// Excluded positions in `ids`, stored without a per-run ID copy.
        excluded: u32,
        failures: Option<&'a FailureLedger>,
    },
}

impl From<i32> for GroundIds<'_> {
    fn from(id: i32) -> Self {
        Self::One(id)
    }
}

impl GroundIds<'_> {
    fn allows(self, key: GroundKey, tick: u64) -> bool {
        match self {
            Self::One(id) => key.id == id,
            Self::Selected {
                ids,
                excluded,
                failures,
            } => {
                ids.len() <= u32::BITS as usize
                    && ids
                        .iter()
                        .position(|id| *id == key.id)
                        .is_some_and(|index| excluded & (1u32 << index) == 0)
                    && failures.is_none_or(|failures| failures.is_eligible(key, tick))
            }
        }
    }
}

/// Exact ground collection does not inherit the loc/NPC radius floor.
#[derive(Clone, Copy)]
pub enum GroundArea {
    Legacy(Area),
    Exact(WorkArea),
}

impl From<Area> for GroundArea {
    fn from(area: Area) -> Self {
        Self::Legacy(area)
    }
}

impl From<WorkArea> for GroundArea {
    fn from(area: WorkArea) -> Self {
        Self::Exact(area)
    }
}

/// The selected row and the legal stand already resolved by the posted flood.
#[derive(Debug, Clone, Copy)]
pub struct GroundChoice<'a> {
    pub item: &'a api::snapshot::GroundItemView,
    pub stand: Option<WorldTile>,
    pub steps: Option<u32>,
}

impl std::ops::Deref for GroundChoice<'_> {
    type Target = api::snapshot::GroundItemView;
    fn deref(&self) -> &Self::Target {
        self.item
    }
}

/// Whether a row lies in the player's active zones and the current build clip.
/// `map_base` is `(origin_zone - 6) * 8` in the 289 build area.
pub fn ground_zone_live(here: WorldTile, map_base: (i32, i32), tile: WorldTile) -> bool {
    let axis = |player: i32, base: i32, target: i32| {
        let player_zone = player.div_euclid(8);
        let origin_zone = base.div_euclid(8) + 6;
        let target_zone = target.div_euclid(8);
        (player_zone - 3..=player_zone + 3).contains(&target_zone)
            && (origin_zone - 6..=origin_zone + 6).contains(&target_zone)
    };
    tile.level == here.level && axis(here.x, map_base.0, tile.x) && axis(here.z, map_base.1, tile.z)
}

pub fn choose_ground<'a, 'ids>(
    cx: &'a ActionContext<'_>,
    ids: impl Into<GroundIds<'ids>>,
    tile: Option<WorldTile>,
    area: impl Into<GroundArea>,
    avoid: &Avoid,
) -> Pick<GroundChoice<'a>> {
    let snapshot = cx.snapshot();
    let Some(items) = snapshot.ground_items() else {
        return Pick::None;
    };
    let ids = ids.into();
    let area = area.into();
    let here = snapshot
        .local_player()
        .map(|player| player.value.player.network);
    let view = flood::live(snapshot.reach().map(|reach| reach.value), here);
    let exact = matches!(area, GroundArea::Exact(_));
    let world = snapshot.world();
    if exact && (view.is_none() || world.is_none()) {
        return Pick::None;
    }
    let mut reachable = None;
    let mut unreachable = None;
    for item in items.value {
        let key = GroundKey {
            id: item.def.id,
            tile: item.tile,
        };
        if !ids.allows(key, cx.evidence().tick)
            || tile.is_some_and(|tile| item.tile != tile)
            || avoid.contains(AvoidKey::Ground(key))
            || avoid.contains(AvoidKey::Tile(item.tile))
        {
            continue;
        }
        let (contains, tie) = match area {
            GroundArea::Legacy(area) => (
                area.contains(item.tile, item.distance),
                area.tie_break(item.tile, item.distance),
            ),
            GroundArea::Exact(area) => (
                area.contains(item.tile)
                    && here.zip(world).is_some_and(|(here, world)| {
                        ground_zone_live(
                            here,
                            (world.value.map_base_x, world.value.map_base_z),
                            item.tile,
                        )
                    }),
                0,
            ),
        };
        if !contains {
            continue;
        }
        let stand = view.and_then(|view| Target::ground(item.tile).route_stand_in(view));
        let choice = GroundChoice {
            item,
            stand: stand.map(|stand| stand.tile),
            steps: stand.map(|stand| stand.steps),
        };
        let identity = if exact {
            (item.def.id, item.tile.level, item.tile.x, item.tile.z)
        } else {
            (0, 0, 0, 0)
        };
        if let Some(steps) = stand.map(|stand| stand.steps).or_else(|| {
            (!exact && view.is_none()).then_some(u32::try_from(item.distance).unwrap_or(u32::MAX))
        }) {
            let rank = stand.map_or(0, |stand| stand.rank);
            let key = (steps, tie, if exact { 0 } else { rank }, identity);
            if reachable.as_ref().is_none_or(|(best, _)| key < *best) {
                reachable = Some((key, choice));
            }
        } else if !exact {
            let key = (tie, item.distance, identity);
            if unreachable.as_ref().is_none_or(|(best, _)| key < *best) {
                unreachable = Some((key, choice));
            }
        }
    }
    match (reachable, unreachable) {
        (Some((_, choice)), _) if view.is_some() => Pick::Reachable(choice),
        (Some((_, choice)), _) => Pick::Unverified(choice),
        (None, Some((_, choice))) => Pick::Unreachable(choice),
        (None, None) => Pick::None,
    }
}

/// An explicit `target_tile` selects that exact loc; without one any matching
/// loc in the area is fungible.
pub fn choose_loc<'a>(
    cx: &'a ActionContext<'_>,
    id: Option<i32>,
    name: Option<&str>,
    op: Option<&str>,
    area: Area,
    target_tile: Option<WorldTile>,
    avoid: &Avoid,
) -> Pick<&'a api::snapshot::LocView> {
    let Some(locs) = cx.snapshot().locs() else {
        return Pick::None;
    };
    choose(
        cx,
        area,
        locs.value.iter().filter(|loc| {
            id.map_or_else(
                || {
                    name.is_some_and(|want| {
                        loc.name
                            .as_deref()
                            .is_some_and(|n| n.eq_ignore_ascii_case(want))
                    })
                },
                |id| loc.id == id,
            ) && op.is_none_or(|op| {
                loc.actions
                    .iter()
                    .flatten()
                    .any(|a| a.eq_ignore_ascii_case(op))
            }) && target_tile.is_none_or(|tile| loc.tile == tile)
                && !avoid.contains(AvoidKey::Tile(loc.tile))
        }),
        |loc| (Target::loc(loc), loc.distance),
    )
}

fn held_count(cx: &ActionContext<'_>, id: i32) -> Option<i32> {
    Some(
        cx.snapshot()
            .inventory()?
            .value
            .iter()
            .filter(|item| item.def.id == id)
            .map(|item| item.count)
            .sum(),
    )
}

pub fn last_chat_seq(cx: &ActionContext<'_>) -> i32 {
    cx.snapshot()
        .chat_lines(0)
        .and_then(|lines| lines.value.iter().map(|line| line.sequence).max())
        .unwrap_or(0)
}

pub(in crate::quester) fn saw_cant_reach(cx: &ActionContext<'_>, since: i32) -> bool {
    saw_game_message(cx, since, CANT_REACH)
}

pub(crate) fn saw_game_message(cx: &ActionContext<'_>, since: i32, message: &str) -> bool {
    cx.snapshot().chat_lines(since).is_some_and(|lines| {
        lines.value.iter().any(|line| {
            line.username.is_none()
                && line.type_ == 0
                && line
                    .text
                    .get(..message.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(message))
        })
    })
}

/// Content refusals are server lines newer than this dispatch's chat mark.
fn ground_refusal(cx: &ActionContext<'_>, since: i32, id: i32) -> Option<GroundRefusal> {
    if saw_game_message(
        cx,
        since,
        "You don't have enough inventory space to hold that item.",
    ) {
        return Some(GroundRefusal::Capacity);
    }
    let message = match id {
        1419 => "You already have a scythe, you don't need another one.",
        1037 => "You don't need another set of bunny ears.",
        _ => return None,
    };
    saw_game_message(cx, since, message).then_some(GroundRefusal::AlreadyOwned { id })
}

fn chebyshev(a: WorldTile, b: WorldTile) -> i32 {
    if a.level != b.level {
        return i32::MAX;
    }
    (a.x - b.x).abs().max((a.z - b.z).abs())
}

/// Build a walk request; `None` preserves tile-anchor arrival, while
/// `Some(loc_id)` explicitly opts into that loc's footprint arrival rule.
pub fn walk_request(
    tile: WorldTile,
    radius: u16,
    loc_id: Option<i32>,
    required_after: EvidenceStamp,
) -> WalkRequest {
    WalkRequest {
        dialogue_prefer: None,
        target: tile,
        candidate_goals: None,
        loc_id,
        radius,
        arrival: nav_planner::contract::ArrivalKind::Reach,
        options: crate::native::WalkOptions::default(),
        required_after,
        evidence: None,
        cross: Vec::new().into_boxed_slice(),
        avoid: Box::new([]),
        protect: false,
        food_guard: true,
        cure_guard: false,
        allow: crate::native::WalkAllow {
            food: true,
            ..Default::default()
        },
    }
}

pub fn within(here: WorldTile, dest: WorldTile, radius: i32) -> bool {
    chebyshev(here, dest) <= radius
}

pub fn duration_ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::ledger::{self, TickBudget};
    use crate::native::{ActionHandle, HostEffect, WalkEnd};
    use crate::quester::families::tests::{
        def, host_accepts, host_drops_queued_work, host_takes_queued_work, local_player,
        post_walk_receipt, with_tick, with_tick_budget_reach, with_tick_snapshots,
    };
    use api::snapshot::{
        GameSnapshot, GroundItemView, ItemActionFamily, ItemContainer, ItemView, LocLayer, LocView,
        SceneView, SnapshotView, WorldStateView,
    };

    fn tile(x: i32, z: i32) -> WorldTile {
        WorldTile { x, z, level: 0 }
    }

    fn seek_args() -> ReachArgs {
        ReachArgs {
            kind: ReachKind::Ground {
                id: 1944,
                obj: Arc::from("Egg"),
            },
            op: Arc::from("Take"),
            anchor: None,
            radius: 10,
            wait_if_missing: true,
            target_tile: None,
            reachable_only: false,
            approach: Default::default(),
        }
    }

    fn wheel_args(wheel: WorldTile) -> ReachArgs {
        ReachArgs {
            kind: ReachKind::Loc {
                id: Some(2644),
                name: None,
            },
            op: Arc::from("Spin"),
            anchor: Some(wheel),
            radius: 10,
            wait_if_missing: true,
            target_tile: Some(wheel),
            reachable_only: false,
            approach: Default::default(),
        }
    }

    fn loc(id: i32, name: &str, action: &str, tile: WorldTile, layer: LocLayer) -> LocView {
        LocView {
            id,
            name: Some(name.into()),
            actions: vec![Some(action.into())],
            tile,
            distance: 0,
            typecode: 0,
            info: 0,
            description: None,
            layer,
            shape: 0,
            angle: 0,
            width: 1,
            length: 1,
            footprint_width: 1,
            footprint_length: 1,
            block_walk: false,
            block_range: false,
            active: true,
            animation: -1,
            map_function: -1,
            map_scene: -1,
            force_approach: 0,
        }
    }

    fn scene(origin: (i32, i32), player: WorldTile, locs: Vec<LocView>) -> GameSnapshot {
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_world(WorldStateView {
            map_base_x: origin.0,
            map_base_z: origin.1,
            ..Default::default()
        });
        snapshot.seed_local_player(local_player(player));
        snapshot.seed_inventory(vec![], 28);
        snapshot.seed_locs(locs);
        snapshot
    }

    fn reach_in_phase(
        args: ReachArgs,
        phase: Phase,
        clicked_loc: Option<(i32, WorldTile)>,
    ) -> Reach {
        Reach {
            args,
            phase,
            attempts: 0,
            chat_mark: 0,
            deadline_ms: 0,
            before_count: 0,
            clicked_loc,
            clicked: None,
            avoid: Avoid::default(),
            walk: None,
            walk_retry: crate::native::WalkRetryState::default(),
            last_walk_failure: None,
            request_id: 0,
            in_range_at_click: false,
            ground_attempt: None,
            ground_outcome: None,
        }
    }
    fn inventory_item(count: i32, action: &str) -> ItemView {
        ItemView {
            def: def(1944, "Egg"),
            count,
            slot: 0,
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            actions: vec![Some(action.into())],
            component_id: 3214,
        }
    }

    fn ground_snapshot(here: WorldTile, target: WorldTile, pack_count: i32) -> GameSnapshot {
        let mut snapshot = scene((3168, 3168), here, Vec::new());
        let pack = if pack_count > 0 {
            vec![inventory_item(pack_count, "Read")]
        } else {
            Vec::new()
        };
        snapshot.seed_inventory(pack, 28);
        snapshot.seed_ground_items(vec![GroundItemView {
            def: def(1944, "Egg"),
            count: 1,
            actions: vec![Some("Take".into())],
            tile: target,
            distance: chebyshev(here, target),
        }]);
        snapshot
    }

    fn held_snapshot(pack_count: i32) -> GameSnapshot {
        let here = tile(3216, 3216);
        let mut snapshot = scene((3168, 3168), here, Vec::new());
        let pack = if pack_count > 0 {
            vec![inventory_item(pack_count, "Read")]
        } else {
            Vec::new()
        };
        snapshot.seed_inventory(pack, 28);
        snapshot
    }

    fn ground_flood(here: WorldTile) -> api::query::ReachQueryView {
        let scene = SceneView {
            available: true,
            base_x: 3180,
            base_z: 3180,
            level: here.level,
            width: 72,
            height: 72,
            collision_flags: vec![0; 72 * 72],
        };
        let flood = api::query::SceneQuery::new(&scene, Some(here)).flood_reach();
        api::query::pack_reach_query(&scene, flood.as_ref())
    }

    fn exact_take_args(target: WorldTile) -> ReachArgs {
        let mut args = seek_args();
        args.anchor = Some(target);
        args.target_tile = Some(target);
        args.reachable_only = true;
        args
    }

    fn held_args() -> ReachArgs {
        ReachArgs {
            kind: ReachKind::Held {
                id: 1944,
                obj: Arc::from("Egg"),
            },
            op: Arc::from("Read"),
            anchor: None,
            radius: 10,
            wait_if_missing: false,
            target_tile: None,
            reachable_only: false,
            approach: Default::default(),
        }
    }

    fn begin_with_tick<M: NativeMachine>(
        args: M::Args,
        snapshot: &GameSnapshot,
        reach: Option<&api::query::ReachQueryView>,
        ledger: &mut Option<Box<ledger::Ledger>>,
        budget: &mut TickBudget,
    ) -> ActionHandle<M> {
        with_tick_budget_reach(snapshot, reach, ledger, budget, 1, |tick| {
            tick.actions.begin::<M>(args, &mut tick.cx).unwrap()
        })
    }

    fn poll_with_tick<M: NativeMachine>(
        handle: &ActionHandle<M>,
        snapshot: &GameSnapshot,
        reach: Option<&api::query::ReachQueryView>,
        ledger: &mut Option<Box<ledger::Ledger>>,
        budget: &mut TickBudget,
        tick: u64,
    ) -> Poll<Result<M::Output, ActionError>> {
        with_tick_budget_reach(snapshot, reach, ledger, budget, tick, |native| {
            native.actions.poll(handle, &mut native.cx)
        })
    }

    fn queued_request_id(ledger: &Option<Box<ledger::Ledger>>) -> u64 {
        ledger
            .as_ref()
            .expect("interaction ledger")
            .outbox
            .last()
            .expect("queued interaction")
            .authority()
            .request_id()
            .get()
    }

    fn drop_queued_interaction_for_hold(
        ledger: &mut Option<Box<ledger::Ledger>>,
        budget: &mut TickBudget,
    ) {
        budget.hold_begin();
        assert_eq!(
            host_drops_queued_work(ledger),
            1,
            "one interaction was queued"
        );
        budget.hold_end();
    }

    fn assert_dropped_reach_reissues(args: ReachArgs, snapshot: &GameSnapshot) {
        let (mut ledger, mut budget) = (None, TickBudget::default());
        let handle = begin_with_tick::<Reach>(args, snapshot, None, &mut ledger, &mut budget);
        let first = queued_request_id(&ledger);
        assert!(matches!(
            &ledger.as_ref().unwrap().outbox[0].effect,
            HostEffect::Interaction(_)
        ));
        drop_queued_interaction_for_hold(&mut ledger, &mut budget);

        assert!(poll_with_tick(&handle, snapshot, None, &mut ledger, &mut budget, 2).is_pending());
        assert!(ledger.as_ref().unwrap().outbox.is_empty());
        assert!(poll_with_tick(&handle, snapshot, None, &mut ledger, &mut budget, 3).is_pending());
        assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);
        assert_ne!(queued_request_id(&ledger), first);
        assert!(poll_with_tick(&handle, snapshot, None, &mut ledger, &mut budget, 4).is_pending());
        assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);
    }

    #[test]
    fn exact_ground_take_dropped_by_hold_reselects_after_settle() {
        if !api::test_support::game_data_available() {
            return;
        }
        let here = tile(3216, 3216);
        let snapshot = ground_snapshot(here, here, 0);
        let reach = ground_flood(here);
        let (mut ledger, mut budget) = (None, TickBudget::default());
        let handle = begin_with_tick::<GroundTake>(
            exact_take_args(here),
            &snapshot,
            Some(&reach),
            &mut ledger,
            &mut budget,
        );
        let first = queued_request_id(&ledger);
        drop_queued_interaction_for_hold(&mut ledger, &mut budget);

        assert!(poll_with_tick(
            &handle,
            &snapshot,
            Some(&reach),
            &mut ledger,
            &mut budget,
            2
        )
        .is_pending());
        assert!(ledger.as_ref().unwrap().outbox.is_empty());
        assert!(poll_with_tick(
            &handle,
            &snapshot,
            Some(&reach),
            &mut ledger,
            &mut budget,
            3
        )
        .is_pending());
        assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);
        assert_ne!(queued_request_id(&ledger), first);
        assert!(poll_with_tick(
            &handle,
            &snapshot,
            Some(&reach),
            &mut ledger,
            &mut budget,
            4
        )
        .is_pending());
        assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);
    }

    #[test]
    fn exact_ground_take_checks_pack_goal_before_resending_after_hold() {
        if !api::test_support::game_data_available() {
            return;
        }
        let here = tile(3216, 3216);
        let before = ground_snapshot(here, here, 0);
        let after = ground_snapshot(here, here, 1);
        let reach = ground_flood(here);
        let (mut ledger, mut budget) = (None, TickBudget::default());
        let handle = begin_with_tick::<GroundTake>(
            exact_take_args(here),
            &before,
            Some(&reach),
            &mut ledger,
            &mut budget,
        );
        drop_queued_interaction_for_hold(&mut ledger, &mut budget);
        assert!(
            poll_with_tick(&handle, &after, Some(&reach), &mut ledger, &mut budget, 2).is_pending()
        );
        assert_eq!(
            poll_with_tick(&handle, &after, Some(&reach), &mut ledger, &mut budget, 3),
            Poll::Ready(Ok(TakeOutcome::Picked { units: 1 }))
        );
        assert!(ledger.as_ref().unwrap().outbox.is_empty());
    }

    #[test]
    fn accepted_exact_ground_take_is_not_reissued_after_hold() {
        if !api::test_support::game_data_available() {
            return;
        }
        let here = tile(3216, 3216);
        let snapshot = ground_snapshot(here, here, 0);
        let reach = ground_flood(here);
        let (mut ledger, mut budget) = (None, TickBudget::default());
        let handle = begin_with_tick::<GroundTake>(
            exact_take_args(here),
            &snapshot,
            Some(&reach),
            &mut ledger,
            &mut budget,
        );
        let (authority, effect) = host_takes_queued_work(&mut ledger).pop().unwrap();
        assert!(matches!(effect, HostEffect::Interaction(_)));
        host_accepts(&mut ledger, &authority, 2);
        budget.hold_begin();
        budget.hold_end();

        assert!(poll_with_tick(
            &handle,
            &snapshot,
            Some(&reach),
            &mut ledger,
            &mut budget,
            2
        )
        .is_pending());
        assert!(poll_with_tick(
            &handle,
            &snapshot,
            Some(&reach),
            &mut ledger,
            &mut budget,
            3
        )
        .is_pending());
        assert!(ledger.as_ref().unwrap().outbox.is_empty());
    }

    #[test]
    fn fungible_ground_take_checks_pack_goal_before_resending_after_hold() {
        if !api::test_support::game_data_available() {
            return;
        }
        let here = tile(3216, 3216);
        let before = ground_snapshot(here, here, 0);
        let after = ground_snapshot(here, here, 1);
        let (mut ledger, mut budget) = (None, TickBudget::default());
        let handle = begin_with_tick::<Reach>(seek_args(), &before, None, &mut ledger, &mut budget);
        drop_queued_interaction_for_hold(&mut ledger, &mut budget);
        assert!(poll_with_tick(&handle, &after, None, &mut ledger, &mut budget, 2).is_pending());
        assert_eq!(
            poll_with_tick(&handle, &after, None, &mut ledger, &mut budget, 3),
            Poll::Ready(Ok(true))
        );
        assert!(ledger.as_ref().unwrap().outbox.is_empty());
    }

    #[test]
    fn held_operation_dropped_by_hold_reselects_after_settle() {
        if !api::test_support::game_data_available() {
            return;
        }
        assert_dropped_reach_reissues(held_args(), &held_snapshot(1));
    }

    #[test]
    fn held_operation_checks_pack_goal_before_resending_after_hold() {
        if !api::test_support::game_data_available() {
            return;
        }
        let before = held_snapshot(1);
        let after = held_snapshot(0);
        let (mut ledger, mut budget) = (None, TickBudget::default());
        let handle = begin_with_tick::<Reach>(held_args(), &before, None, &mut ledger, &mut budget);
        drop_queued_interaction_for_hold(&mut ledger, &mut budget);
        assert!(poll_with_tick(&handle, &after, None, &mut ledger, &mut budget, 2).is_pending());
        assert_eq!(
            poll_with_tick(&handle, &after, None, &mut ledger, &mut budget, 3),
            Poll::Ready(Ok(true))
        );
        assert!(ledger.as_ref().unwrap().outbox.is_empty());
    }

    #[test]
    fn fungible_ground_take_dropped_by_hold_reselects_after_settle() {
        if !api::test_support::game_data_available() {
            return;
        }
        let here = tile(3216, 3216);
        assert_dropped_reach_reissues(seek_args(), &ground_snapshot(here, here, 0));
    }

    #[test]
    fn wait_door_does_not_walk_from_scene_entry_evidence() {
        if !api::test_support::game_data_available() {
            return;
        }
        let door = tile(6, 5);
        let wheel = tile(8, 5);
        let prior = scene(
            (3200, 3200),
            tile(5, 5),
            vec![
                loc(1530, "Door", "Open", door, LocLayer::Wall),
                loc(
                    2644,
                    "Spinning wheel",
                    "Spin",
                    wheel,
                    LocLayer::GroundDecoration,
                ),
            ],
        );
        let entered = scene(
            (3208, 3200),
            tile(5, 5),
            vec![loc(
                2644,
                "Spinning wheel",
                "Spin",
                wheel,
                LocLayer::GroundDecoration,
            )],
        );
        let mut ledger = None;
        let (_owner, action_id) = with_tick(&prior, &mut ledger, 1, |tick| {
            let owner = tick
                .actions
                .begin::<Reach>(seek_args(), &mut tick.cx)
                .unwrap();
            (owner, tick.cx.action_id)
        });
        let mut reach = reach_in_phase(
            wheel_args(wheel),
            Phase::WaitDoor { door },
            Some((2644, wheel)),
        );

        with_tick_snapshots(&prior, &entered, &mut ledger, 2, |tick, entered| {
            tick.cx.action_id = action_id;
            tick.cx.budget.observe_frame(1, Some(&prior));
            tick.cx.budget.observe_frame(2, Some(entered));
            assert!(tick.cx.entered_scene());
            tick.cx.snapshot = SnapshotView::new(Some(entered), tick.cx.evidence());
            assert!(NativeMachine::poll(&mut reach, &mut tick.cx).is_pending());
            assert!(
                tick.cx.ledger.as_ref().unwrap().outbox.is_empty(),
                "WaitDoor must not start a walk from prior-scene loc evidence"
            );

            tick.cx.budget.observe_frame(3, Some(entered));
            assert!(!tick.cx.entered_scene());
            assert!(NativeMachine::poll(&mut reach, &mut tick.cx).is_pending());
            assert!(tick
                .cx
                .ledger
                .as_ref()
                .unwrap()
                .outbox
                .iter()
                .any(|action| matches!(action.effect, HostEffect::Walk(_))));
        });
    }

    #[test]
    fn open_door_waits_until_after_scene_entry() {
        if !api::test_support::game_data_available() {
            return;
        }
        let door = tile(6, 5);
        let prior = scene(
            (3200, 3200),
            door,
            vec![loc(1530, "Door", "Open", door, LocLayer::Wall)],
        );
        let entered = scene(
            (3208, 3200),
            door,
            vec![loc(1530, "Door", "Open", door, LocLayer::Wall)],
        );
        let mut ledger = None;
        let (_owner, action_id) = with_tick(&prior, &mut ledger, 1, |tick| {
            let owner = tick
                .actions
                .begin::<Reach>(seek_args(), &mut tick.cx)
                .unwrap();
            (owner, tick.cx.action_id)
        });
        let mut reach = reach_in_phase(
            wheel_args(door),
            Phase::OpenDoor {
                id: 1530,
                tile: door,
            },
            None,
        );

        with_tick_snapshots(&prior, &entered, &mut ledger, 2, |tick, entered| {
            tick.cx.action_id = action_id;
            tick.cx.budget.observe_frame(1, Some(&prior));
            tick.cx.budget.observe_frame(2, Some(entered));
            assert!(tick.cx.entered_scene());
            tick.cx.snapshot = SnapshotView::new(Some(entered), tick.cx.evidence());
            assert!(NativeMachine::poll(&mut reach, &mut tick.cx).is_pending());
            assert!(
                tick.cx.ledger.as_ref().unwrap().outbox.is_empty(),
                "OpenDoor must not click a door from the scene-entry frame"
            );

            tick.cx.budget.observe_frame(3, Some(entered));
            assert!(!tick.cx.entered_scene());
            assert!(NativeMachine::poll(&mut reach, &mut tick.cx).is_pending());
            assert!(matches!(
                &tick
                    .cx
                    .ledger
                    .as_ref()
                    .unwrap()
                    .outbox
                    .last()
                    .unwrap()
                    .effect,
                HostEffect::Interaction(InteractReq::Loc { id: Some(1530), .. })
            ));
        });
    }

    /// A west-facing straight wall (shape 0, angle 0) is operated from its own
    /// tile or from the west, never from the east (`ReachStrategy.ts:98-128`).
    /// East of it the flood reaches the wall's tile, so the generic radius-one
    /// arrival holds there, but the door recovery takes the capability's wall
    /// verdict: its Open stays refused, and a fresh recovery walks onto the
    /// wall's own tile at radius 0 instead of clicking.
    #[test]
    fn door_recovery_keeps_the_wall_side_refusal_final() {
        if !api::test_support::game_data_available() {
            return;
        }
        let door = tile(6, 5);
        let east = tile(7, 5);
        let mut snapshot = scene(
            (3200, 3200),
            east,
            vec![loc(1530, "Door", "Open", door, LocLayer::Wall)],
        );
        let mut flags = vec![0; 144];
        let at = |t: WorldTile| (t.x * 12 + t.z) as usize;
        flags[at(door)] = client::dash3d::CollisionFlag::W_W;
        flags[at(tile(5, 5))] = client::dash3d::CollisionFlag::W_E;
        snapshot.seed_scene(api::snapshot::SceneView {
            available: true,
            base_x: 0,
            base_z: 0,
            level: 0,
            width: 12,
            height: 12,
            collision_flags: flags,
        });
        let flood = crate::quester::families::tests::scene_reach(&snapshot);
        assert!(
            api::query::is_arrived(east, door, 1, || &flood),
            "the generic radius-one arrival holds east of the wall"
        );
        let mut ledger = None;
        let (_owner, action_id) = with_tick(&snapshot, &mut ledger, 1, |tick| {
            let owner = tick
                .actions
                .begin::<Reach>(seek_args(), &mut tick.cx)
                .unwrap();
            (owner, tick.cx.action_id)
        });
        crate::quester::families::tests::with_tick_reach(
            &snapshot,
            &flood,
            &mut ledger,
            2,
            |tick| {
                tick.cx.action_id = action_id;
                let mut reach = reach_in_phase(
                    wheel_args(door),
                    Phase::OpenDoor {
                        id: 1530,
                        tile: door,
                    },
                    None,
                );
                assert!(matches!(
                    reach.open_door(1530, door, &mut tick.cx),
                    Err(ActionError::Failed(reason))
                        if reason.as_ref() == "door approach not reachable"
                ));
                let outbox = || &tick.cx.ledger.as_ref().unwrap().outbox;
                assert!(
                    !outbox()
                        .iter()
                        .any(|entry| matches!(entry.effect, HostEffect::Interaction(_))),
                    "no Open from the refused side"
                );
                reach.clear_door(&mut tick.cx).unwrap();
                assert!(matches!(
                    &tick.cx.ledger.as_ref().unwrap().outbox.last().unwrap().effect,
                    HostEffect::Walk(request) if request.target == door && request.radius == 0
                ));
                assert!(matches!(
                    reach.phase,
                    Phase::WaitWalk {
                        door: Some((1530, at_door))
                    } if at_door == door
                ));
            },
        );
    }
    #[test]
    fn retry_replanning_failure_keeps_the_walk_receipt_detail() {
        if !api::test_support::game_data_available() {
            return;
        }
        let player = tile(5, 5);
        let target = tile(7, 5);
        let mut seen = scene((3200, 3200), player, Vec::new());
        seen.seed_ground_items(vec![GroundItemView {
            def: crate::quester::families::tests::def(1944, "Egg"),
            count: 1,
            actions: vec![Some("Take".into())],
            tile: target,
            distance: 2,
        }]);
        let missing = scene((3200, 3200), player, Vec::new());
        let scene = api::snapshot::SceneView {
            available: true,
            base_x: player.x,
            base_z: player.z,
            level: player.level,
            width: 1,
            height: 1,
            collision_flags: vec![0],
        };
        let flood = api::query::SceneQuery::new(&scene, Some(player)).flood_reach();
        let reach = api::query::pack_reach_query(&scene, flood.as_ref());
        let mut ledger = None;
        let handle = crate::quester::families::tests::with_tick_reach(
            &seen,
            &reach,
            &mut ledger,
            1,
            |tick| {
                let handle = tick
                    .actions
                    .begin::<Reach>(seek_args(), &mut tick.cx)
                    .unwrap();
                assert!(matches!(
                    &tick
                        .cx
                        .ledger
                        .as_ref()
                        .unwrap()
                        .outbox
                        .last()
                        .unwrap()
                        .effect,
                    HostEffect::Walk(_)
                ));
                handle
            },
        );

        post_walk_receipt(
            &mut ledger,
            2,
            WalkEnd::NoPath,
            Some("the specific first route failure"),
        );
        assert!(crate::quester::families::tests::with_tick_reach(
            &seen,
            &reach,
            &mut ledger,
            2,
            |tick| tick.actions.poll(&handle, &mut tick.cx)
        )
        .is_pending());
        assert!(crate::quester::families::tests::with_tick_reach(
            &seen,
            &reach,
            &mut ledger,
            2,
            |tick| tick.actions.poll(&handle, &mut tick.cx)
        )
        .is_pending());
        assert!(matches!(
            crate::quester::families::tests::with_tick_reach(
                &missing,
                &reach,
                &mut ledger,
                3,
                |tick| tick.actions.poll(&handle, &mut tick.cx)
            ),
            Poll::Ready(Err(ActionError::Blocked(detail)))
                if detail.as_ref() == "the specific first route failure"
        ));
    }

    #[test]
    fn quester_reach_walk_requests_food_guard() {
        let request = walk_request(
            tile(10, 20),
            1,
            None,
            EvidenceStamp {
                run: api::selected::RunKey {
                    slot: 1,
                    run: 1,
                    session: 1,
                },
                tick: 1,
                sequence: 1,
            },
        );
        assert!(request.food_guard);
        assert!(request.allow.food);
    }
}

#[cfg(test)]
#[path = "ground_tests.rs"]
mod ground_tests;
