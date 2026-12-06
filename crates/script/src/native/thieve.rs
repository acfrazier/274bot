use super::thieving_core::{
    level_ready, ChatEvidence, Decision, Failure, Observation, ThieveCore, HERO_STUN_TICKS,
    PICKPOCKET, STANDARD_STUN_TICKS, STEAL_FROM,
};
use super::walk::Walk;
use super::{ActionContext, ActionError, HoldResume, InteractionDispatch, NativeMachine};
use crate::gatherer::oneop::{OneOp, OneOpArgs};
use crate::quester::families::reach::{self, Reach, ReachArgs, ReachKind};
use api::snapshot::{NpcView, SnapshotView, StatView};
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

#[derive(Clone)]
pub(crate) struct Target {
    pub id: i32,
    pub display: Arc<str>,
    pub action: Arc<str>,
    pub required_level: i32,
    /// The selected NPC config's `respawnrate`, in game ticks, from
    /// `api::game_data::SelectedGameData::thieving_npc_respawn_ticks`.
    pub respawn_ticks: u32,
}
impl Target {
    fn stun_ticks(&self) -> u64 {
        if self.id == HERO_NPC_ID && self.action.eq_ignore_ascii_case(PICKPOCKET) {
            HERO_STUN_TICKS
        } else {
            STANDARD_STUN_TICKS
        }
    }
}

pub(crate) struct ThieveActionArgs {
    pub targets: Arc<[Target]>,
    pub item_id: i32,
    pub goal_qty: i32,
    pub anchor: Option<WorldTile>,
    pub radius: u8,
    pub deadline: Duration,
    /// Observed game ticks to wait for one of the step's selectable spawns
    /// once the player is inside the anchor. The compile step sets this to
    /// the largest `Target::respawn_ticks` plus one observed tick; the
    /// compiled target refuses when any selected id has no respawn fact.
    pub no_target_wait_ticks: u64,
}

pub(crate) struct Thieve {
    args: ThieveActionArgs,
    core: ThieveCore,
    area_anchor: Option<WorldTile>,
    walk: Option<Walk>,
    walk_retry: super::WalkRecovery,
    reach: Option<Reach>,
    reach_request_id: Option<u64>,
    reach_target: Option<(i32, &'static str)>,
    modal: Option<OneOp>,
    pending_action: Option<&'static str>,
    pending_target_id: Option<i32>,
    /// Duration for the most recently dispatched attempt, retained for delayed stun chat.
    last_attempt_stun_ticks: Option<u64>,
    /// First observed tick with the player inside the anchor and no target.
    no_target_since: Option<u64>,
    /// Set when the empty-anchor wait ends by dispatching the spawn it saw.
    ///
    /// That attempt began on the tick the content spawned the target, which
    /// can be after the action's wall-clock deadline. The deadline must not
    /// kill it; it still ends the approach walk and later attempts.
    anchor_spawn_attempt: bool,
}

/// The chat-dialog and approach-walk facts one poll gates on before it observes the tick.
struct WalkChatGate {
    walk_pending: bool,
    chat_dialog_open: bool,
    chat_dialog_fingerprint: Option<u64>,
}

/// One poll's observation, its core decision, and the facts the decision acts on.
struct Approach {
    observation: Observation,
    decision: Decision,
    dispatch: Option<(i32, Arc<str>, Arc<str>)>,
    here: Option<WorldTile>,
    walk_pending: bool,
    chat_dialog_open: bool,
    recovering_walk: bool,
    entered_waiting: bool,
}

/// Named terminal failure for the empty-anchor wait.
const NO_TARGET_FAILURE: &str = "no thieving target appeared at the anchor";
// Selected game data maps the content's `hero` NPC to id 21 in supported revisions.
const HERO_NPC_ID: i32 = 21;

impl NativeMachine for Thieve {
    type Args = ThieveActionArgs;
    type Output = i32;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        if args.targets.is_empty()
            || args.item_id <= 0
            || args.goal_qty < 0
            || !(1..=32).contains(&args.radius)
            || args.deadline.is_zero()
            || args.no_target_wait_ticks == 0
            || args.targets.iter().any(|target| {
                target.id < 0
                    || target.display.is_empty()
                    || target.required_level < 1
                    || !is_thieving_action(&target.action)
            })
        {
            return Err(failed("invalid thieving action configuration"));
        }
        let snapshot = cx.snapshot();
        let now = cx.active_now();
        let area_anchor = args
            .anchor
            .or(snapshot.here().map(|here| here.value));
        let core = ThieveCore::new(
            now,
            args.deadline,
            Some(args.goal_qty),
            None,
            true,
            reach::last_chat_seq(cx),
        )
        .map_err(|_| failed("invalid thieving action configuration"))?;
        Ok(Self {
            args,
            core,
            area_anchor,
            walk: None,
            walk_retry: super::WalkRecovery::default(),
            reach: None,
            reach_request_id: None,
            reach_target: None,
            modal: None,
            pending_action: None,
            pending_target_id: None,
            last_attempt_stun_ticks: None,
            no_target_since: None,
            anchor_spawn_attempt: false,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        let now = cx.active_now();
        self.apply_receipt(cx);
        let snapshot = cx.snapshot();
        let core_polled_for_modal = match self.poll_open_modal(now, cx) {
            Ok(polled) => polled,
            Err(done) => return done,
        };
        if let Some(done) = self.begin_stray_modal(now, cx, snapshot, core_polled_for_modal) {
            return done;
        }
        let gate = match self.poll_chat_and_walk(cx, snapshot) {
            Ok(gate) => gate,
            Err(done) => return done,
        };
        let approach = self.observe_approach(cx, snapshot, gate, now);
        if let Some(done) = self.walk_retry_if_due(cx, &approach) {
            return done;
        }
        self.act_on_decision(cx, now, approach)
    }

    fn cancel(&mut self) {
        if let Some(reach) = self.reach.as_mut() {
            reach.cancel();
        }
        if let Some(modal) = self.modal.as_mut() {
            modal.cancel();
        }
    }

    const RESUMES_AFTER_HOLD: bool = true;

    /// The core already holds the right rule for an attempt the server took:
    /// it does not dispatch again while the attempt is pending, resolves it
    /// from the experience, item or chat it caused, or times it out and only
    /// then retries (`thieving_core.rs`, `ThieveCore::poll`), and it checks the
    /// item count against the goal before any dispatch. A guardian hold adds
    /// one case: the host dropped the attempt's request unsent, so no receipt
    /// will come and the core would end the action at its receipt deadline.
    /// That attempt did not happen: forget it, so the poll after this dispatches
    /// once, unless the goal count is already held.
    fn after_hold(&mut self, cx: &mut ActionContext<'_>) -> Result<HoldResume, ActionError> {
        if let Some(walk) = self.walk.as_mut() {
            return walk.after_hold(cx);
        }
        let Some(request_id) = self.core.pending_request_id() else {
            return Ok(HoldResume::Kept("no attempt is pending"));
        };
        let (unsent, queued) = match cx.interaction_dispatch(request_id) {
            InteractionDispatch::Unsent => (true, false),
            InteractionDispatch::Queued => (false, true),
            InteractionDispatch::Settled(_) => (false, false),
        };
        if unsent {
            cx.cancel_request(request_id);
            self.discard_reach();
            self.core.abandon_attempt(cx.active_now());
            self.clear_pending_target();
            self.last_attempt_stun_ticks = None;
        }
        let goal_met = cx
            .snapshot()
            .stock()
            .held(self.args.item_id)
            .is_some_and(|held| held >= self.args.goal_qty);
        Ok(if goal_met {
            HoldResume::Kept("the item count already meets the goal")
        } else if unsent {
            HoldResume::Reissued("thieving attempt")
        } else if queued {
            HoldResume::Kept("the host still holds the attempt's request")
        } else {
            HoldResume::Kept(
                "the server took the attempt; its own window resolves or times it out before any retry",
            )
        })
    }
}


mod support;
use support::*;
mod methods;
