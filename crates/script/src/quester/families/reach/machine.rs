use super::args::{Choice, Phase, ReachArgs, ReachKind};
use super::chat::last_chat_seq;
use super::chat::saw_cant_reach;
use super::choice::ChoiceMode;
use super::chooser::{Avoid, AvoidKey};
use super::door::door_shut_at;
use super::ground::held_count;
use super::walk::walk_request;
use super::{DOOR_ATTEMPTS, DOOR_WAIT_MS};
use crate::interact::InteractReq;
use crate::native::walk::Walk;
use crate::native::{
    defer_budget, ActionContext, ActionError, HoldResume, NativeMachine, WalkRequest,
};
use api::ground_take::{GroundKey, TakeOutcome, TakeSettlement};
use api::quest_progress::EvidenceStamp;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;

pub(super) struct GroundAttempt {
    pub(super) key: GroundKey,
    pub(super) baseline_pack: i32,
    pub(super) baseline_rows: usize,
    pub(super) queued_at: EvidenceStamp,
    pub(super) map_base: (i32, i32),
    pub(super) settlement: Option<TakeSettlement>,
}

pub struct Reach {
    pub(super) args: ReachArgs,
    pub(super) phase: Phase,
    pub(super) attempts: u32,
    pub(super) chat_mark: i32,
    pub(super) deadline_ms: u64,
    pub(super) before_count: i32,
    pub(super) clicked_loc: Option<(i32, WorldTile)>,
    /// The fungible target last clicked; avoided after "I can't reach that!".
    pub(super) clicked: Option<AvoidKey>,
    pub(super) avoid: Avoid,
    pub(super) walk: Option<Walk>,
    /// The door-recovery walk's episode: one fresh plan after a failure, on a later observed tick.
    /// Absent until a walk begins, so a reach that never walks carries no episode.
    pub(super) recovery: Option<Box<crate::quester::families::ApproachRecovery>>,
    pub(super) request_id: u64,
    /// The last emitted target click was within interaction range on the
    /// snapshot that chose it, before the server could transform the loc or
    /// teleport the player.
    pub(super) in_range_at_click: bool,
    pub(super) ground_attempt: Option<GroundAttempt>,
    pub(super) ground_outcome: Option<TakeOutcome>,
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
            recovery: None,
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
            Phase::Seek => self.poll_seek(cx),
            Phase::Click => self.poll_click(cx),
            Phase::WaitDoor { door } => self.poll_wait_door(door, cx),
            Phase::OpenDoor { id, tile } => self.poll_open_door(id, tile, cx),
            Phase::WaitWalk { door } => self.poll_wait_walk(door, cx),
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
    fn poll_seek(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<bool, ActionError>> {
        // The entry frame can still carry the prior scene's locs.
        if cx.entered_scene() {
            return Poll::Pending;
        }
        if std::task::ready!(defer_budget(self.click(cx)))? {
            return Poll::Pending;
        }
        if self.args.wait_if_missing || !matches!(self.args.kind, ReachKind::Ground { .. }) {
            Poll::Pending
        } else {
            Poll::Ready(Ok(false))
        }
    }

    fn poll_click(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<bool, ActionError>> {
        if self.exact_ground() {
            return self.poll_ground(cx);
        }
        if matches!(self.args.kind, ReachKind::Held { .. }) {
            return self.poll_held_receipt(cx);
        }
        // The host's typed approach end (an unreachable target it
        // would not click, or an approach that stopped moving) takes
        // the same recovery as the engine's own refusal.
        let approach_ended = self.request_id != 0 && cx.approach_end(self.request_id).is_some();
        if approach_ended || saw_cant_reach(cx, self.chat_mark) {
            return self.poll_refused(cx);
        }
        if !matches!(self.args.kind, ReachKind::Ground { .. }) {
            if let Some(outcome) = self.poll_sent_receipt(cx) {
                return outcome;
            }
        }
        self.poll_ground_count(cx)
    }

    fn poll_held_receipt(&self, cx: &mut ActionContext<'_>) -> Poll<Result<bool, ActionError>> {
        match cx.interaction_receipt(self.request_id) {
            Some(receipt) if receipt.accepted => Poll::Ready(Ok(true)),
            Some(_) => Poll::Ready(Err(ActionError::Failed(Arc::from(
                "held operation dispatch rejected",
            )))),
            None => Poll::Pending,
        }
    }

    /// A non-ground click waits for the host's receipt, then for its approach
    /// watch to end. `Some` ends the poll; `None` means the click has settled.
    fn poll_sent_receipt(
        &self,
        cx: &mut ActionContext<'_>,
    ) -> Option<Poll<Result<bool, ActionError>>> {
        match cx.interaction_receipt(self.request_id) {
            Some(receipt) if receipt.accepted => {}
            Some(_) => return Some(Poll::Ready(Ok(false))),
            None => return Some(Poll::Pending),
        }
        // The op was sent but the player may still be walking to
        // it. Report success only once the host's watch ends
        // (arrival or an outcome); a stall ends it with a typed
        // end, which the recovery branch above takes.
        cx.approach_watching(self.request_id)
            .then_some(Poll::Pending)
    }

    fn poll_ground_count(&self, cx: &mut ActionContext<'_>) -> Poll<Result<bool, ActionError>> {
        if let ReachKind::Ground { id, .. } = self.args.kind {
            return if held_count(cx, id).is_some_and(|count| count > self.before_count) {
                Poll::Ready(Ok(true))
            } else {
                Poll::Pending
            };
        }
        Poll::Ready(Ok(true))
    }

    fn poll_refused(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<bool, ActionError>> {
        // Preserve the response until locs from the entered scene
        // are observed before choosing a retry or door transition.
        if cx.entered_scene() {
            return Poll::Pending;
        }
        match self.retry_refused_target(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
            Poll::Ready(Ok(())) => {}
        }
        match std::task::ready!(defer_budget(self.clear_door(cx))) {
            Ok(()) => Poll::Pending,
            Err(_) => Poll::Ready(Ok(false)),
        }
    }

    /// A fungible target that answered "I can't reach that!" is a failed
    /// attempt: click another reachable match at once and avoid the bumped one
    /// briefly. `Ready(Ok(()))` means no alternative was clicked, so the door
    /// fallback still serves the same target.
    fn retry_refused_target(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<(), ActionError>> {
        let Some(key) = self.clicked.filter(|_| self.args.target_tile.is_none()) else {
            return Poll::Ready(Ok(()));
        };
        let previous = self.avoid;
        self.avoid.add(key, cx.evidence().tick);
        let choice = match self.choice(
            cx,
            ChoiceMode {
                strict: self.args.reachable_only,
                approach: false,
            },
        ) {
            Ok(choice) => choice,
            Err(error) => return Poll::Ready(Err(error)),
        };
        if matches!(choice, Choice::Click(..)) {
            let result = self.act(choice, cx);
            if matches!(result, Err(ActionError::BudgetExhausted)) {
                self.avoid = previous;
            }
            if let Err(error) = std::task::ready!(defer_budget(result)) {
                return Poll::Ready(Err(error));
            }
            return Poll::Pending;
        }
        self.avoid = previous;
        Poll::Ready(Ok(()))
    }

    fn poll_wait_door(
        &mut self,
        door: WorldTile,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<bool, ActionError>> {
        // Do not infer that a door changed from prior-scene locs.
        if cx.entered_scene() {
            return Poll::Pending;
        }
        // The engine's `open_door` deletes the shut door and adds the
        // open leaf (moving its collision) in the op's own execution
        // (`content/scripts/doors/scripts/doors.rs2:6-20`): once the
        // clicked tile no longer shows a shut door, walk. 5 s is only
        // the timeout (TICK-FIX #8, C-REACH-WAITDOOR).
        let through =
            !door_shut_at(cx, door) || cx.active_now().as_millis() as u64 >= self.deadline_ms;
        if through && std::task::ready!(defer_budget(self.walk_to_target(cx))).is_err() {
            return Poll::Ready(Ok(false));
        }
        Poll::Pending
    }

    fn poll_open_door(
        &mut self,
        id: i32,
        tile: WorldTile,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<bool, ActionError>> {
        if cx.entered_scene() {
            return Poll::Pending;
        }
        if std::task::ready!(defer_budget(self.open_door(id, tile, cx))).is_err() {
            return Poll::Ready(Ok(false));
        }
        Poll::Pending
    }

    fn poll_wait_walk(
        &mut self,
        door: Option<(i32, WorldTile)>,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<bool, ActionError>> {
        let Some(walk) = self.walk.as_mut() else {
            return self.poll_walk_retry(door, cx);
        };
        let receipt = match walk.poll(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(result) => result,
        };
        self.walk = None;
        let receipt = match receipt {
            Ok(receipt) => receipt,
            Err(error) => return Poll::Ready(Err(error)),
        };
        let Some(recovery) = self.recovery.as_deref_mut() else {
            return Poll::Ready(Err(ActionError::Stale));
        };
        match crate::quester::families::settle_approach_walk(recovery, receipt, cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(_)) => {
                self.recovery = None;
                self.phase = match door {
                    Some((id, tile)) => Phase::OpenDoor { id, tile },
                    None => Phase::Seek,
                };
                self.poll(cx)
            }
        }
    }

    /// The failed approach's episode sends its next attempt on a later observed
    /// tick; planning it anew can find the door or target gone.
    fn poll_walk_retry(
        &mut self,
        door: Option<(i32, WorldTile)>,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<bool, ActionError>> {
        let retry = match door {
            Some((id, tile)) => self.approach_door(id, tile, cx),
            None => self.walk_to_target(cx),
        };
        match defer_budget(retry) {
            Poll::Pending | Poll::Ready(Ok(())) => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(self.with_last_walk_failure(error))),
        }
    }
}

fn clicked_loc_of(request: &InteractReq) -> Option<(i32, WorldTile)> {
    match request {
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
    }
}

fn npc_index_of(request: &InteractReq) -> Option<usize> {
    match request {
        InteractReq::Npc {
            index: Some(index), ..
        } => usize::try_from(*index).ok(),
        _ => None,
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
    pub(super) fn exact_ground(&self) -> bool {
        matches!(self.args.kind, ReachKind::Ground { .. }) && self.args.target_tile.is_some()
    }
}

impl Reach {
    pub(crate) fn interaction_request_id(&self) -> Option<u64> {
        (self.request_id != 0).then_some(self.request_id)
    }
    /// Whether the last emitted target click was within interaction range
    /// when it was chosen. Read before the poll that accepts the click.
    pub(crate) fn in_range_at_click(&self) -> bool {
        self.in_range_at_click
    }
    pub(super) fn click(&mut self, cx: &mut ActionContext<'_>) -> Result<bool, ActionError> {
        let choice = self.choice(
            cx,
            ChoiceMode {
                strict: self.args.reachable_only,
                approach: true,
            },
        )?;
        self.act(choice, cx)
    }

    pub(super) fn act(
        &mut self,
        choice: Choice,
        cx: &mut ActionContext<'_>,
    ) -> Result<bool, ActionError> {
        let (request, key, before, in_range) = match choice {
            Choice::Click(request, key, before, in_range) => (request, key, before, in_range),
            Choice::Walk(request) => return self.act_walk(request, cx),
            Choice::Missing => {
                self.phase = Phase::Seek;
                return Ok(false);
            }
        };
        let clicked_loc = clicked_loc_of(&request);
        let ground_attempt = if self.exact_ground() {
            match self.exact_ground_attempt(key, before, cx) {
                Some(attempt) => Some(attempt),
                None => return Ok(false),
            }
        } else {
            None
        };
        let npc_index = npc_index_of(&request);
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

    fn act_walk(
        &mut self,
        request: WalkRequest,
        cx: &mut ActionContext<'_>,
    ) -> Result<bool, ActionError> {
        self.walk_with(request, cx)?;
        self.ground_attempt = None;
        // Count admitted approaches, not same-tick budget deferrals.
        self.attempts += 1;
        self.clicked_loc = None;
        self.clicked = None;
        Ok(true)
    }

    fn exact_ground_attempt(
        &self,
        key: Option<AvoidKey>,
        before: i32,
        cx: &mut ActionContext<'_>,
    ) -> Option<GroundAttempt> {
        let Some(AvoidKey::Ground(key)) = key else {
            return None;
        };
        let snapshot = cx.snapshot();
        let (Some(rows), Some(world)) = (snapshot.ground_items(), snapshot.world()) else {
            return None;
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
    }

    /// Send the episode's next walk. While the episode waits for a later observed tick the attempt
    /// is `BudgetExhausted`, which every caller's `defer_budget` already turns into a wait that
    /// spends nothing.
    pub(super) fn begin_walk(
        &mut self,
        request: WalkRequest,
        door: Option<(i32, WorldTile)>,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        let recovery = self.recovery.get_or_insert_with(Box::default);
        let (attempt, _) = match recovery.next(&request, None, cx) {
            Poll::Pending => return Err(ActionError::BudgetExhausted),
            Poll::Ready(attempt) => attempt?,
        };
        self.walk = Some(Walk::begin(request, cx)?);
        recovery.submitted(attempt, cx);
        self.phase = Phase::WaitWalk { door };
        Ok(())
    }

    /// The most recent real failure of the approach, reported in place of an error that only says
    /// a retry could not be planned.
    pub(super) fn with_last_walk_failure(&self, error: ActionError) -> ActionError {
        self.recovery
            .as_deref()
            .and_then(crate::quester::families::ApproachRecovery::last_receipt)
            .map_or(error, |failed| {
                ActionError::Blocked(failed.failure_detail_or_fallback())
            })
    }

    pub(super) fn walk_with(
        &mut self,
        request: WalkRequest,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        self.begin_walk(request, None, cx)
    }

    pub(super) fn walk_to(
        &mut self,
        target: WorldTile,
        loc_id: Option<i32>,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        self.begin_walk(walk_request(target, 1, loc_id, cx.evidence()), None, cx)
    }
}
