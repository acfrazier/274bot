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
    walk_retry: super::WalkRetryState,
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
            .or_else(|| snapshot.here().map(|here| here.value));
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
            walk_retry: super::WalkRetryState::default(),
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
        if let Some(request_id) = self.core.pending_request_id() {
            if let Some(receipt) = cx.interaction_receipt(request_id).copied() {
                self.core
                    .receipt(receipt.request_id, receipt.accepted, receipt.chat_since);
            }
        }

        let snapshot = cx.snapshot();
        let mut core_polled_for_modal = false;
        if self.modal.is_some() {
            if let Err(error) = self.poll_core_during_modal(now, cx.evidence().tick) {
                self.cancel_walk(cx);
                self.discard_reach();
                self.modal = None;
                return Poll::Ready(Err(error));
            }
            core_polled_for_modal = true;
        }

        if let Some(result) = self.modal.as_mut().map(|modal| modal.poll(cx)) {
            match result {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => {
                    self.modal = None;
                    return Poll::Ready(Err(error));
                }
                Poll::Ready(Ok(true)) => self.modal = None,
                Poll::Ready(Ok(false)) => {
                    self.modal = None;
                    return Poll::Pending;
                }
            }
        }
        if let Some(args) = OneOpArgs::stray_modal(snapshot) {
            self.cancel_walk(cx);
            if !core_polled_for_modal {
                if let Err(error) = self.poll_core_during_modal(now, cx.evidence().tick) {
                    self.discard_reach();
                    return Poll::Ready(Err(error));
                }
            }
            if self.reach.is_some() {
                // Reach::WaitWalk can click again on arrival. Discard it
                // immediately rather than polling it while a modal is pending.
                self.discard_reach();
            }
            self.modal = Some(std::task::ready!(super::defer_budget(OneOp::begin(
                args, cx
            )))?);
            return Poll::Pending;
        }

        let (chat_dialog_open, chat_dialog_fingerprint) = chat_dialog(snapshot);
        if chat_dialog_open {
            self.cancel_walk(cx);
        }
        let walk_pending = if chat_dialog_open {
            false
        } else {
            match self.poll_walk(cx) {
                Ok(pending) => pending,
                Err(error) => return Poll::Ready(Err(error)),
            }
        };

        let skills = snapshot.stats();
        let skill = skills.and_then(|stats| thieving_stat(stats.value));
        let inventory = snapshot.inventory();
        let stock = snapshot.stock();
        let target_count = stock.held(self.args.item_id);
        let inventory_used = stock.occupied();
        let here = snapshot.here().map(|tile| tile.value);
        if self.area_anchor.is_none() {
            self.area_anchor = here;
        }
        let picked = select_target(
            &*cx,
            &self.args.targets,
            self.area_anchor,
            self.args.radius,
            skill.map(|(effective, _)| effective),
        );
        // The wall-clock deadline stays out of the empty-anchor wait and the
        // one attempt that wait produces: the wait is a content wait, bounded
        // by the selected spawns' own `respawn_ticks`
        // (`self.args.no_target_wait_ticks`).
        let entered_waiting = self.no_target_since.is_some();
        if picked.is_some() {
            self.no_target_since = None;
        }
        // The compiled target already carries the selected content's pickpocket
        // level (`api::game_data::SelectedGameData::required_thieving_npc`,
        // `api/src/game_data.rs:2357-2366`, resolved by
        // `quester/families/thieve.rs:122-125`). With no live match, the least
        // demanding configured type is the gate: any configured spawn the
        // account can attempt keeps the approach valid, and a visible NPC still
        // gates on its own selected level below. A below-level account therefore
        // refuses before the walk and before any click.
        let required_level = picked
            .map(|target| target.required_level)
            .or_else(|| static_required_level(&self.args.targets));
        let pending_action = if self.core.pending_request_id().is_some() {
            self.pending_action.unwrap_or(PICKPOCKET)
        } else {
            picked
                .map(|target| action_name(&target.action))
                .unwrap_or(PICKPOCKET)
        };
        // Own the dispatch target before any mutable borrow.
        let dispatch = picked.map(|target| {
            (
                target.id,
                Arc::clone(&target.display),
                Arc::clone(&target.action),
            )
        });
        let chat = if self.core.waiting_for_receipt() {
            ChatEvidence::default()
        } else {
            observe_chat(snapshot, self.core.chat_since(), pending_action)
        };
        let observation = Observation {
            tick: cx.evidence().tick,
            stun_ticks: self.observed_stun_ticks(picked),
            effective_thieving: skill.map(|(effective, _)| effective),
            required_level,
            experience: skill.map(|(_, xp)| xp),
            inventory_used,
            target_count,
            inventory_ready: inventory.is_some(),
            chat,
            chat_dialog_open,
            chat_dialog_fingerprint,
        };
        let mut core_observation = observation;
        core_observation.inventory_ready &=
            !walk_pending && self.reach.is_none() && !chat_dialog_open;
        if !walk_pending
            && self.area_anchor.is_some_and(|center| {
                here.is_some_and(|here| reach::within(here, center, i32::from(self.args.radius)))
            })
        {
            self.walk_retry.reset();
        }
        let suspend_deadline =
            entered_waiting || (self.anchor_spawn_attempt && self.core.has_pending_attempt());
        let decision = if suspend_deadline {
            self.core.poll_without_deadline(now, core_observation)
        } else {
            self.core.poll(now, core_observation)
        };
        if self.anchor_spawn_attempt && !self.core.has_pending_attempt() {
            self.anchor_spawn_attempt = false;
        }

        if decision == Decision::Dispatch
            && !walk_pending
            && self.reach.is_none()
            && self.area_anchor.is_some_and(|center| {
                here.is_none_or(|here| !reach::within(here, center, i32::from(self.args.radius)))
            })
        {
            let center = self.area_anchor.expect("approach anchor was checked");
            let tick = cx.evidence().tick;
            if self.walk_retry.waiting_for_next_tick(tick) {
                return Poll::Pending;
            }
            match super::defer_budget(self.begin_walk(center, u16::from(self.args.radius), cx)) {
                Poll::Pending => {
                    self.walk_retry.defer_until_next_tick(tick);
                    return Poll::Pending;
                }
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(())) => self.walk_retry.action_submitted(),
            }
            return Poll::Pending;
        }

        match decision {
            Decision::Wait => {
                if !chat_dialog_open && !self.core.stun_active(observation.tick) {
                    if let Err(error) = self.poll_reach(cx, now, Some(&observation)) {
                        return Poll::Ready(Err(error));
                    }
                }
                Poll::Pending
            }
            Decision::AttemptResolved
            | Decision::AttemptFailed
            | Decision::AttemptTimedOut
            | Decision::Dialogue => {
                if decision == Decision::AttemptFailed
                    && self.pending_target_id.is_some_and(is_troll_guard)
                {
                    self.clear_pending_target();
                    self.cancel_walk(cx);
                    return Poll::Ready(Err(failed(
                        "troll prison guard attacked after failed pickpocket",
                    )));
                }
                self.clear_pending_target();
                if !chat_dialog_open && !self.core.stun_active(observation.tick) {
                    if let Err(error) = self.poll_reach(cx, now, Some(&observation)) {
                        return Poll::Ready(Err(error));
                    }
                }
                Poll::Pending
            }
            Decision::Stunned => {
                self.clear_pending_target();
                self.last_attempt_stun_ticks = None;
                Poll::Pending
            }
            Decision::Complete { held } => {
                self.cancel_walk(cx);
                Poll::Ready(Ok(held))
            }
            Decision::Dispatch => {
                if walk_pending || chat_dialog_open || self.reach.is_some() {
                    return Poll::Pending;
                }
                let Some((target_id, display, op)) = dispatch else {
                    // The approach walk ran above whenever the player was
                    // outside the anchor. Inside it, wait one full content
                    // respawn window for a spawn before failing by name.
                    let inside = self.area_anchor.is_some_and(|center| {
                        here.is_some_and(|here| {
                            reach::within(here, center, i32::from(self.args.radius))
                        })
                    });
                    if !inside {
                        self.no_target_since = None;
                        return Poll::Pending;
                    }
                    let since = *self.no_target_since.get_or_insert(cx.evidence().tick);
                    if cx.evidence().tick.saturating_sub(since) >= self.args.no_target_wait_ticks {
                        return Poll::Ready(Err(failed(NO_TARGET_FAILURE)));
                    }
                    return Poll::Pending;
                };
                // The attempt this wait produced began after the action's
                // deadline may have elapsed; keep it alive to its resolution.
                self.anchor_spawn_attempt = entered_waiting;
                let action = action_name(&op);
                let reach = std::task::ready!(super::defer_budget(Reach::begin(
                    ReachArgs {
                        kind: ReachKind::Npc {
                            id: target_id,
                            name: display,
                        },
                        op,
                        anchor: self.area_anchor,
                        radius: i32::from(self.args.radius),
                        wait_if_missing: true,
                        target_tile: None,
                        reachable_only: false,
                        approach: Default::default(),
                    },
                    cx,
                )))?;
                self.reach_target = Some((target_id, action));
                self.reach_request_id = None;
                let request_id = reach.interaction_request_id();
                self.reach = Some(reach);
                if let Some(request_id) = request_id {
                    if let Err(error) = self.track_reach_request(request_id, now, &observation) {
                        cx.cancel_request(request_id);
                        if let Some(reach) = self.reach.as_mut() {
                            reach.cancel();
                        }
                        self.reach = None;
                        self.reach_target = None;
                        self.reach_request_id = None;
                        return Poll::Ready(Err(error));
                    }
                }
                Poll::Pending
            }
            Decision::Failed(reason) => {
                self.cancel_walk(cx);
                Poll::Ready(Err(action_failure(reason)))
            }
        }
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

impl Thieve {
    fn clear_pending_target(&mut self) {
        self.pending_action = None;
        self.pending_target_id = None;
    }

    fn observed_stun_ticks(&self, picked: Option<&Target>) -> u64 {
        let pending = self.pending_target_id.and_then(|target_id| {
            self.args.targets.iter().find(|target| {
                target.id == target_id
                    && self
                        .pending_action
                        .is_some_and(|action| target.action.eq_ignore_ascii_case(action))
            })
        });
        pending
            .map(Target::stun_ticks)
            .or(self.last_attempt_stun_ticks)
            .or_else(|| picked.map(Target::stun_ticks))
            .unwrap_or(STANDARD_STUN_TICKS)
    }

    fn poll_core_during_modal(&mut self, now: Duration, tick: u64) -> Result<(), ActionError> {
        // Keep action and receipt deadlines live without advancing the attempt
        // observation while OneOp owns the modal. The one attempt the
        // empty-anchor wait produced keeps its deadline suspension.
        let observation = Observation {
            tick,
            stun_ticks: self.observed_stun_ticks(None),
            effective_thieving: None,
            required_level: None,
            experience: None,
            inventory_used: None,
            target_count: None,
            inventory_ready: false,
            chat: ChatEvidence::default(),
            chat_dialog_open: false,
            chat_dialog_fingerprint: None,
        };
        let decision = if self.anchor_spawn_attempt && self.core.has_pending_attempt() {
            self.core.poll_without_deadline(now, observation)
        } else {
            self.core.poll(now, observation)
        };
        if self.anchor_spawn_attempt && !self.core.has_pending_attempt() {
            self.anchor_spawn_attempt = false;
        }
        match decision {
            Decision::Failed(reason) => Err(action_failure(reason)),
            Decision::AttemptFailed if self.pending_target_id.is_some_and(is_troll_guard) => Err(
                failed("troll prison guard attacked after failed pickpocket"),
            ),
            Decision::AttemptResolved
            | Decision::AttemptFailed
            | Decision::AttemptTimedOut
            | Decision::Dialogue
            | Decision::Stunned => {
                self.clear_pending_target();
                if decision == Decision::Stunned {
                    self.last_attempt_stun_ticks = None;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn discard_reach(&mut self) {
        if let Some(mut reach) = self.reach.take() {
            reach.cancel();
        }
        self.reach_request_id = None;
        self.reach_target = None;
    }

    fn begin_walk(
        &mut self,
        target: WorldTile,
        radius: u16,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        let mut request = reach::walk_request(target, radius, None, cx.evidence());
        // The action's own gate is the Chebyshev radius (`reach::within`):
        // any standable tile inside it is enough to look for a workman, so
        // the anchor walk must not demand a path onto the anchor tile. A
        // visible workman still uses the reach machine's `Reach` arrival.
        request.arrival = nav_planner::contract::ArrivalKind::Area;
        // An area route ends in a plain host `RouteEnded`, so the receipt
        // must be settled by the shared walk adapter: it accepts a walkable
        // tile inside the area and waits one tick on a scene entry. Reading
        // the raw receipt here failed the live Digsite run on `[3347,3395,0]`,
        // twelve tiles from the anchor, with "walk route ended before
        // arrival".
        self.walk = Some(Walk::begin(request, cx)?);
        Ok(())
    }

    fn poll_walk(&mut self, cx: &mut ActionContext<'_>) -> Result<bool, ActionError> {
        let Some(walk) = self.walk.as_mut() else {
            return Ok(false);
        };
        let polled = walk.poll(cx);
        let receipt = match polled {
            Poll::Pending => return Ok(true),
            Poll::Ready(Ok(receipt)) => receipt,
            Poll::Ready(Err(error)) => {
                self.walk = None;
                return Err(error);
            }
        };
        self.walk = None;
        // Manual takeover, revocation and pending evidence remain terminal.
        if self
            .walk_retry
            .observe_approach_failure(&receipt, cx.evidence().tick)
        {
            return Ok(false);
        }
        match receipt.into_arrival() {
            Ok(_) => {
                self.walk_retry.reset();
                Ok(false)
            }
            // Non-retryable and exhausted failures retain this receipt's detail.
            Err(error) => Err(error),
        }
    }

    fn cancel_walk(&mut self, cx: &mut ActionContext<'_>) {
        if let Some(walk) = self.walk.take() {
            cx.cancel_request(walk.request_id());
        }
    }

    fn track_reach_request(
        &mut self,
        request_id: u64,
        now: Duration,
        observation: &Observation,
    ) -> Result<(), ActionError> {
        if self.reach_request_id == Some(request_id) || self.core.pending_request_id().is_some() {
            return Ok(());
        }
        let Some((target_id, action)) = self.reach_target else {
            return Err(failed("invalid thieving reach state"));
        };
        let stun_ticks = self
            .args
            .targets
            .iter()
            .find(|target| target.id == target_id && target.action.eq_ignore_ascii_case(action))
            .map(Target::stun_ticks)
            .unwrap_or(STANDARD_STUN_TICKS);
        self.core
            .start_attempt(now, Some(request_id), observation, self.core.chat_since())
            .map_err(|_| failed("invalid thieving attempt state"))?;
        self.last_attempt_stun_ticks = Some(stun_ticks);
        self.reach_request_id = Some(request_id);
        self.pending_action = Some(action);
        self.pending_target_id = Some(target_id);
        Ok(())
    }

    fn poll_reach(
        &mut self,
        cx: &mut ActionContext<'_>,
        now: Duration,
        observation: Option<&Observation>,
    ) -> Result<(), ActionError> {
        let Some(mut reach) = self.reach.take() else {
            return Ok(());
        };
        if let (Some(request_id), Some(observation)) = (reach.interaction_request_id(), observation)
        {
            if let Err(error) = self.track_reach_request(request_id, now, observation) {
                self.reach = Some(reach);
                return Err(error);
            }
        }
        let result = reach.poll(cx);
        if let (Some(request_id), Some(observation)) = (reach.interaction_request_id(), observation)
        {
            if let Err(error) = self.track_reach_request(request_id, now, observation) {
                self.reach = Some(reach);
                return Err(error);
            }
        }
        match result {
            Poll::Pending => self.reach = Some(reach),
            Poll::Ready(Ok(_)) => {
                self.reach_request_id = None;
                self.reach_target = None;
            }
            Poll::Ready(Err(error)) => {
                self.reach = Some(reach);
                return Err(error);
            }
        }
        Ok(())
    }
}

fn failed(message: &'static str) -> ActionError {
    ActionError::Failed(Arc::from(message))
}

fn action_failure(failure: Failure) -> ActionError {
    failed(match failure {
        Failure::InvalidConfiguration => "invalid thieving action configuration",
        Failure::Level => "effective Thieving is below the selected NPC requirement",
        Failure::Deadline => "thieving overall deadline elapsed",
        Failure::Attempts => "thieving attempt limit reached",
        Failure::DispatchRejected => "thieving interaction was rejected by the host",
        Failure::ReceiptTimeout => "thieving interaction receipt was not observed",
    })
}

fn is_thieving_action(action: &str) -> bool {
    action.eq_ignore_ascii_case(PICKPOCKET) || action.eq_ignore_ascii_case(STEAL_FROM)
}

fn action_name(action: &str) -> &'static str {
    if action.eq_ignore_ascii_case(STEAL_FROM) {
        STEAL_FROM
    } else {
        PICKPOCKET
    }
}

fn is_troll_guard(target_id: i32) -> bool {
    matches!(target_id, 1_128 | 1_129)
}

fn thieving_stat(stats: &[StatView]) -> Option<(i32, i32)> {
    stats
        .iter()
        .find(|stat| stat.name.eq_ignore_ascii_case("thieving"))
        .map(|stat| (stat.effective, stat.xp))
}

fn observe_chat(snapshot: SnapshotView<'_>, since: i32, action: &str) -> ChatEvidence {
    let mut evidence = ChatEvidence::default();
    if let Some(lines) = snapshot.chat_lines(since) {
        for line in lines.value.iter() {
            evidence.observe(action, &line.text, line.sequence);
        }
    }
    evidence
}

fn chat_dialog(snapshot: SnapshotView<'_>) -> (bool, Option<u64>) {
    let Some(modal) = snapshot.chat_modal() else {
        return (false, None);
    };
    if modal.value.root < 0 {
        return (false, None);
    }
    let fingerprint = api::snapshot::chat_page_fingerprint(
        modal.value.texts,
        modal
            .value
            .options
            .iter()
            .map(|option| (option.component_id, option.text.as_str())),
    );
    (true, Some(fingerprint))
}

fn matches_target(npc: &NpcView, target: &Target) -> bool {
    i32::try_from(npc.index).is_ok()
        && npc.r#type.and_then(|id| i32::try_from(id).ok()) == Some(target.id)
        && npc
            .name
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case(target.display.as_ref()))
        && npc
            .actions
            .iter()
            .flatten()
            .any(|action| action.eq_ignore_ascii_case(target.action.as_ref()))
}

/// Least demanding configured target type. The action cannot know which
/// configured spawn will appear, so any of them the account can attempt keeps
/// the approach valid; a visible NPC still gates on its own selected level in
/// `select_target` and in the core.
fn static_required_level(targets: &[Target]) -> Option<i32> {
    targets.iter().map(|target| target.required_level).min()
}

fn select_target<'a>(
    cx: &ActionContext<'_>,
    targets: &'a [Target],
    anchor: Option<WorldTile>,
    radius: u8,
    effective_level: Option<i32>,
) -> Option<&'a Target> {
    let area = reach::Area::new(anchor, i32::from(radius));
    let avoid = reach::Avoid::default().at(cx.evidence().tick);
    // The thieving type, level gate and radius are chooser inputs: the
    // shared chooser ranks eligible matches by walking distance inside the
    // same anchor area. Fall back to any match so a level refusal still
    // surfaces through the core's required-level gate.
    if let Some(npc) = reach::choose_npc_matching(cx, area, &avoid, |npc| {
        targets.iter().any(|target| {
            matches_target(npc, target)
                && level_ready(effective_level, target.required_level) == Some(true)
        })
    })
    .any()
    {
        return targets.iter().find(|target| {
            matches_target(npc, target)
                && level_ready(effective_level, target.required_level) == Some(true)
        });
    }
    let npc = reach::choose_npc_matching(cx, area, &avoid, |npc| {
        targets.iter().any(|target| matches_target(npc, target))
    })
    .any()?;
    targets.iter().find(|target| matches_target(npc, target))
}
