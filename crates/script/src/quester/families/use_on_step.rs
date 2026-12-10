//! One poll pass of the running `use_on` step: dialogue, walk, dispatch and the observed settle.

use super::approach::{begin_approach_walk, settle_wall_approach_walk};
use super::common::{completed_step, yielded, ACTION_ROUND_MS};
use super::dialogue;
use super::dialogue_plan::poll_dialogue_step;
use super::observe::{
    fresh_idle_after, inventory_count, npc_within_interaction_range, player_activity_after,
    primary_animation_active, until_reached, use_on_target_within_interaction_range,
};
use super::reach;
use super::use_on::{UseOnAction, UseOnDispatch};
use super::use_on_run::UseOnRun;
use crate::interact::InteractReq;
use crate::native::ActionError;
use crate::quester::compile::{PredicateContext, StepContext, StepOutcome};
use crate::quester::prereq::walk::PrereqWalk;
use api::selected::Truth;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

/// How long a missing source waits for the inventory to catch up (three game
/// ticks) before the round fails: a grant, craft or pickup of the previous step
/// can land one snapshot behind the settle that ended it.
const SOURCE_SETTLE_GRACE: Duration = Duration::from_millis(1_800);

/// Control-flow decision for one pass of [`UseOnRun::begin_use_on_interaction`].
pub(super) enum UseOnLoopStep {
    Continue,
    Return(Poll<Result<StepOutcome, ActionError>>),
}

/// Target location, scene/inventory handle, and resolved display name for `UseOn`.
pub(super) struct SelectedUseOnTarget {
    pub(super) tile: WorldTile,
    pub(super) index: Option<i32>,
    pub(super) target_item_slot: Option<i32>,
    pub(super) target_name: Option<String>,
    pub(super) dispatched: Option<reach::AvoidKey>,
}

impl UseOnRun {
    pub(super) fn poll_dialogue_phase(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.dialogue.is_some() {
            let deadline = self.deadline;
            let now = cx.tick.cx.active_now();
            let reached = until_reached(self.until, &cx.tick.cx);
            let reached_at_deadline = deadline == Some(now) && reached;
            if deadline.is_some_and(|deadline| now >= deadline) && !reached_at_deadline {
                return Some(Poll::Ready(Err(ActionError::Failed(Arc::from(
                    "use_on timeout",
                )))));
            }
            if self.default_dialogue && reached && (self.interaction.is_none() || self.accepted) {
                return Some(Poll::Ready(Ok(StepOutcome {
                    progress: None,
                    evidence: cx.tick.cx.evidence(),
                    receipt: None,
                })));
            }
        }
        if let Some(handle) = &self.dialogue {
            match poll_dialogue_step(handle, cx) {
                Poll::Pending => return Some(Poll::Pending),
                Poll::Ready(Err(error)) => return Some(Poll::Ready(Err(error))),
                Poll::Ready(Ok(_)) => {
                    let elapsed = cx.tick.cx.active_now().saturating_sub(
                        self.dialogue_started
                            .take()
                            .expect("active dialogue records its start time when begun"),
                    );
                    self.round_deadline = self
                        .round_deadline
                        .map(|deadline| deadline.saturating_add(elapsed));
                    self.dialogue = None;
                    self.dialogue_completed = true;
                }
            }
        }
        None
    }

    pub(super) fn poll_walk_phase(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        expired: bool,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.walk.is_some()
            && (self.chase_needs_repick(&cx.tick.cx) || self.retarget_anchor_walk(&cx.tick.cx))
        {
            self.walk = None;
            self.wall_fallback_tile = None;
            self.recovery.reset();
            self.chase = None;
            self.anchor_walk = false;
        }
        if let Some(poll) = self.drive_walk(cx, expired) {
            return Some(poll);
        }
        if expired {
            return Some(Poll::Ready(Err(ActionError::Failed(Arc::from(
                "use_on timeout",
            )))));
        }
        None
    }

    /// Drives the approach walk in flight. `None` means there is no walk, or its receipt settled
    /// and the step goes on.
    fn drive_walk(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        expired: bool,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let handle = self.walk.as_mut()?;
        match handle.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
            Poll::Ready(Ok(receipt)) if receipt.end == crate::native::WalkEnd::UserInput => {
                Some(Poll::Ready(Err(ActionError::UserInput)))
            }
            _ if expired => Some(Poll::Ready(Err(ActionError::Failed(Arc::from(
                "use_on timeout",
            ))))),
            Poll::Pending => Some(Poll::Pending),
            Poll::Ready(Err(error)) => Some(Poll::Ready(Err(error))),
            Poll::Ready(Ok(receipt)) => self.settle_walk_receipt(cx, receipt),
        }
    }

    /// Settles the receipt of the walk in flight: `None` once the approach ended for this pass
    /// and the step goes on, otherwise the pass's poll.
    fn settle_walk_receipt(
        &mut self,
        cx: &StepContext<'_, '_>,
        receipt: crate::native::WalkReceipt,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        self.walk = None;
        self.chase = None;
        self.anchor_walk = false;
        match settle_wall_approach_walk(
            &mut self.recovery,
            receipt,
            self.wall_fallback_tile,
            &cx.tick.cx,
        ) {
            Poll::Pending => Some(Poll::Pending),
            Poll::Ready(Err(error)) => Some(Poll::Ready(Err(error))),
            Poll::Ready(Ok(_)) => {
                self.wall_fallback_tile = None;
                None
            }
        }
    }

    pub(super) fn walk_to_anchor_if_needed(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let tile = self.tile?;
        let here = cx
            .tick
            .cx
            .snapshot()
            .local_player()
            .map(|player| player.value.player.network);
        let avoid = self.avoid.at(cx.tick.cx.evidence().tick);
        if !here.is_some_and(|here| reach::within(here, tile, self.radius))
            && !self.target_in_anchor_area(&cx.tick.cx, &avoid)
        {
            let mut request =
                reach::walk_request(tile, self.radius.max(1) as u16, None, cx.required_after);
            request.arrival = nav_planner::contract::ArrivalKind::Area;
            let begun = begin_approach_walk(&mut self.recovery, request, cx);
            return Some(self.keep_anchor_walk(begun));
        }
        if self.kind.as_ref() == "item" {
            self.tile = None;
        }
        None
    }

    /// Whether the target can already be chosen from here inside the anchor area, so no walk to
    /// the anchor is needed.
    fn target_in_anchor_area(
        &self,
        cx: &crate::native::ActionContext<'_>,
        avoid: &reach::Avoid,
    ) -> bool {
        match self.kind.as_ref() {
            "loc" => reach::choose_loc(
                cx,
                reach::LocQuery {
                    id: Some(self.target_id),
                    name: None,
                    op: None,
                    target_tile: self.target_tile,
                },
                self.area(),
                avoid,
            )
            .any()
            .is_some(),
            "npc" => {
                let pick = self.choose_npc(cx, avoid);
                if self.approach != reach::ApproachMode::Never {
                    pick.any().is_some()
                } else {
                    pick.usable().is_some()
                }
            }
            "obj" => reach::choose_ground(cx, self.target_id, self.target_tile, self.area(), avoid)
                .usable()
                .is_some(),
            _ => false,
        }
    }

    /// Keeps the anchor walk a begun approach started; a pending or failed begin ends the pass.
    fn keep_anchor_walk(
        &mut self,
        begun: Poll<Result<PrereqWalk, ActionError>>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match yielded(begun) {
            Ok(handle) => {
                self.walk = Some(handle);
                self.anchor_walk = true;
                Poll::Pending
            }
            Err(poll) => poll,
        }
    }
}

impl UseOnRun {
    pub(super) fn begin_use_on_interaction(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        adopt: &mut bool,
    ) -> UseOnLoopStep {
        match self.send_use_on(cx, adopt) {
            Ok(()) => UseOnLoopStep::Return(Poll::Pending),
            Err(step) => step,
        }
    }

    /// The start of a round: the goal check, the anchor walk, an open page, the source and target
    /// choice, then the dispatch. `Err` is the step the pass ends with.
    fn send_use_on(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        adopt: &mut bool,
    ) -> Result<(), UseOnLoopStep> {
        if until_reached(self.until, &cx.tick.cx) {
            return Err(UseOnLoopStep::Return(Poll::Ready(Ok(completed_step(
                &cx.tick.cx,
            )))));
        }
        if let Some(poll) = self.walk_to_anchor_if_needed(cx) {
            return Err(UseOnLoopStep::Return(poll));
        }
        self.deadline
            .get_or_insert(cx.tick.cx.active_now() + self.settle_duration);
        if self.until.is_some() && self.default_dialogue && dialogue::page_open(&cx.tick.cx) {
            return Err(self.begin_page_dialogue(
                cx,
                adopt,
                dialogue::DialogueOptions::continue_only(),
            ));
        }
        let source = self.observe_source(&cx.tick.cx)?;
        let avoid = self.avoid.at(cx.tick.cx.evidence().tick);
        let target = self
            .resolve_use_on_target(cx, &avoid)
            .map_err(UseOnLoopStep::Return)?;
        let dispatched = target.dispatched;
        let request = self.dispatch_request(target, source);
        let begun = crate::native::defer_budget(
            cx.tick
                .actions
                .begin::<UseOnAction>(request, &mut cx.tick.cx),
        );
        self.interaction = Some(yielded(begun).map_err(UseOnLoopStep::Return)?);
        self.dialogue_completed = false;
        self.dialogue_started = None;
        self.accepted_tick = None;
        self.scene_activity_observed = false;
        self.scene_in_range_at_dispatch = self.dispatch_in_range(&cx.tick.cx);
        self.scene_in_range_at_acceptance = false;
        if let Some(reach::AvoidKey::Npc(index)) = dispatched {
            cx.tick.cx.set_quester_npc_pin(index);
        }
        self.dispatched = dispatched;
        Ok(())
    }

    /// The held source item the round uses, with its observed slot. A refusal ends the round.
    fn observe_source(
        &mut self,
        cx: &crate::native::ActionContext<'_>,
    ) -> Result<(Option<i32>, Option<i32>), UseOnLoopStep> {
        let snapshot = cx.snapshot();
        let Some(inventory) = snapshot.inventory() else {
            return Err(UseOnLoopStep::Return(Poll::Pending));
        };
        self.round_before = self.observed_id().and_then(|id| inventory_count(cx, id));
        let source = inventory
            .value
            .iter()
            .find(|row| row.def.id == self.item_id && row.count > 0);
        if let Some(cast) = &self.cast {
            match cast.readiness(cx) {
                crate::cast::Readiness::Ready => {}
                crate::cast::Readiness::Unobserved => {
                    return Err(UseOnLoopStep::Return(Poll::Pending))
                }
                crate::cast::Readiness::Blocked(reason) => {
                    return Err(UseOnLoopStep::Return(Poll::Ready(Err(
                        ActionError::Failed(reason),
                    ))))
                }
            }
        } else if source.is_none() {
            return Err(UseOnLoopStep::Return(Poll::Ready(Err(
                ActionError::Failed(Arc::from("use_on source missing")),
            ))));
        }
        Ok((source.map(|row| row.def.id), source.map(|row| row.slot)))
    }

    /// A missing source waits out the inventory-settle grace, then fails naming the item.
    fn source_missing(&self, cx: &crate::native::ActionContext<'_>) -> UseOnLoopStep {
        let started = self.deadline.map_or(Duration::ZERO, |deadline| {
            deadline.saturating_sub(self.settle_duration)
        });
        if cx.active_now() < started + SOURCE_SETTLE_GRACE {
            return UseOnLoopStep::Return(Poll::Pending);
        }
        UseOnLoopStep::Return(Poll::Ready(Err(ActionError::Failed(Arc::from(format!(
            "use_on source missing: {} ({})",
            self.item, self.item_id
        ))))))
    }

    /// The request this round sends: a cast on the target, or the held item used on it.
    fn dispatch_request(
        &self,
        target: SelectedUseOnTarget,
        source: (Option<i32>, Option<i32>),
    ) -> InteractReq {
        let (source_item_id, source_item_slot) = source;
        let target_item_id =
            matches!(self.kind.as_ref(), "item" | "obj" | "loc").then_some(self.target_id);
        if let Some(cast) = &self.cast {
            return cast.on_target(&crate::cast::CastTarget {
                kind: self.kind.as_ref(),
                name: target.target_name.as_deref(),
                tile: target.tile,
                index: target.index,
                item_id: target_item_id,
                item_slot: target.target_item_slot,
            });
        }
        InteractReq::UseOn {
            name: self.item.to_string(),
            kind: match self.kind.as_ref() {
                "item" => "inv",
                kind => kind,
            }
            .to_string(),
            target_name: target.target_name,
            x: target.tile.x,
            z: target.tile.z,
            level: target.tile.level,
            index: target.index,
            source_item_id,
            source_item_slot,
            target_item_id,
            target_item_slot: target.target_item_slot,
        }
    }

    /// Begins a dialogue continuation on the open page. The same pass drives it when the event
    /// allows.
    fn begin_page_dialogue(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        adopt: &mut bool,
        options: dialogue::DialogueOptions,
    ) -> UseOnLoopStep {
        let begun = crate::native::defer_budget(cx.tick.actions.begin::<dialogue::Dialogue>(
            dialogue::DialogueArgs {
                target: dialogue::DialogueTarget::Continuation,
                options,
            },
            &mut cx.tick.cx,
        ));
        let handle = match yielded(begun) {
            Ok(handle) => handle,
            Err(poll) => return UseOnLoopStep::Return(poll),
        };
        self.dialogue = Some(handle);
        self.dialogue_started = Some(cx.tick.cx.active_now());
        if !std::mem::take(adopt) || !cx.tick.cx.may_continue_this_tick() {
            return UseOnLoopStep::Return(Poll::Pending);
        }
        UseOnLoopStep::Continue
    }

    /// The item id the round observes: the until target, else the product.
    fn observed_id(&self) -> Option<i32> {
        self.until.map(|(id, _)| id).or(self.product)
    }

    /// Whether the chosen target is within interaction range now.
    fn dispatch_in_range(&self, cx: &crate::native::ActionContext<'_>) -> bool {
        if self.kind.as_ref() == "npc" {
            return self.npc_in_range(cx);
        }
        use_on_target_within_interaction_range(
            cx,
            &self.kind,
            self.target_id,
            self.radius,
            self.target_tile,
        )
    }

    /// Whether an NPC the step may use is within interaction range now.
    fn npc_in_range(&self, cx: &crate::native::ActionContext<'_>) -> bool {
        match self.npc_ids.as_ref() {
            None => npc_within_interaction_range(cx, self.target_id, None, self.radius),
            Some(ids) => ids
                .iter()
                .any(|id| npc_within_interaction_range(cx, *id, None, self.radius)),
        }
    }

    pub(super) fn poll_use_on_dispatch(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<UseOnLoopStep> {
        let poll = {
            let handle = self.interaction.as_ref().filter(|_| !self.accepted)?;
            cx.tick.actions.poll(handle, &mut cx.tick.cx)
        };
        match poll {
            Poll::Pending => Some(UseOnLoopStep::Return(Poll::Pending)),
            Poll::Ready(Err(error)) => Some(UseOnLoopStep::Return(Poll::Ready(Err(error)))),
            Poll::Ready(Ok(UseOnDispatch::Unsent)) => Some(self.dispatch_unsent(&cx.tick.cx)),
            Poll::Ready(Ok(UseOnDispatch::Accepted { chat_since })) => {
                self.dispatch_accepted(&cx.tick.cx, chat_since)
            }
        }
    }

    /// The host dropped the request unsent: the step's goal decides, not the dropped request. A
    /// met goal ends the step; otherwise dispatch chooses again.
    fn dispatch_unsent(&mut self, cx: &crate::native::ActionContext<'_>) -> UseOnLoopStep {
        self.interaction = None;
        let met = self.goal_met_without_a_use(cx);
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "use-on step: the host dropped the use-on request unsent; {}",
            if met {
                "the step's goal is already met, so nothing is sent again"
            } else {
                "the step's goal is not met, so it sends one new request"
            }
        );
        if met {
            return UseOnLoopStep::Return(Poll::Ready(Ok(completed_step(cx))));
        }
        UseOnLoopStep::Continue
    }

    /// The server accepted the request: the round's clocks start, and a goal already met ends the
    /// step.
    fn dispatch_accepted(
        &mut self,
        cx: &crate::native::ActionContext<'_>,
        chat_since: i32,
    ) -> Option<UseOnLoopStep> {
        self.accepted = true;
        self.accepted_tick = Some(cx.evidence().tick);
        self.scene_in_range_at_acceptance = self.approach_dispatched
            || self.scene_in_range_at_dispatch
            || self.dispatch_in_range(cx);
        self.chat_since = chat_since;
        if self.until.is_some() && self.round_before.is_some() {
            self.round_deadline = Some(cx.active_now() + Duration::from_millis(ACTION_ROUND_MS));
        }
        if self.default_dialogue && until_reached(self.until, cx) {
            return Some(UseOnLoopStep::Return(Poll::Ready(Ok(completed_step(cx)))));
        }
        None
    }

    pub(super) fn poll_use_on_settle(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        adopt: &mut bool,
    ) -> UseOnLoopStep {
        if self.accepted && reach::saw_game_message(&cx.tick.cx, self.chat_since, reach::CANT_REACH)
        {
            return self.refuse_attempt(&cx.tick.cx);
        }
        if self.accepted && !self.dialogue_completed && dialogue::page_open(&cx.tick.cx) {
            let page = self
                .dialogue_options
                .clone()
                .or_else(|| self.default_page_options(&cx.tick.cx));
            if let Some(options) = page {
                return self.begin_page_dialogue(cx, adopt, options);
            }
        }
        if self.accepted && until_reached(self.until, &cx.tick.cx) {
            return UseOnLoopStep::Return(Poll::Ready(Ok(completed_step(&cx.tick.cx))));
        }
        if let Some(step) = self.settle_no_product(cx) {
            return step;
        }
        if let Some(step) = self.settle_waiting(cx) {
            return step;
        }
        self.settle_goal(&cx.tick.cx)
    }

    /// "I can't reach that!" fails this attempt now: the target is avoided briefly and the round
    /// starts over.
    fn refuse_attempt(&mut self, cx: &crate::native::ActionContext<'_>) -> UseOnLoopStep {
        if let Some(key) = self.dispatched {
            self.avoid.add(key, cx.evidence().tick);
        }
        self.clear_round();
        UseOnLoopStep::Continue
    }

    /// The continuation of an open page, for a step that drives its default dialogue.
    fn default_page_options(
        &self,
        cx: &crate::native::ActionContext<'_>,
    ) -> Option<dialogue::DialogueOptions> {
        if !self.default_dialogue {
            return None;
        }
        dialogue::page_open(cx).then(dialogue::DialogueOptions::continue_only)
    }

    /// Authored negative feedback (the `no_product` predicate) ends the round. A bounded `until`
    /// loop starts it again; a single-use step fails.
    fn settle_no_product(&mut self, cx: &mut StepContext<'_, '_>) -> Option<UseOnLoopStep> {
        let pred = PredicateContext {
            cx: &cx.tick.cx,
            pairs: cx.tick.pairs,
            quests: cx.quests,
            progress: cx.progress,
            required_after: cx.required_after,
            chat_since: self.chat_since,
            outcome: None,
        };
        let refused = self
            .no_product
            .as_ref()
            .is_some_and(|predicate| predicate.evaluate(&pred) == Truth::True);
        if !refused {
            return None;
        }
        if self.until.is_some() {
            self.clear_round();
            return Some(UseOnLoopStep::Continue);
        }
        Some(UseOnLoopStep::Return(Poll::Ready(Err(
            ActionError::Failed(Arc::from("use_on attempt failed")),
        ))))
    }

    /// The round waits for its observed effect: the item count to rise, or a fresh idle tick
    /// after the accepted click (with scene activity for a scene target).
    fn settle_waiting(&mut self, cx: &StepContext<'_, '_>) -> Option<UseOnLoopStep> {
        let progressed = self.round_progressed(&cx.tick.cx);
        let scene_target = matches!(self.kind.as_ref(), "loc" | "npc");
        self.scene_activity_observed |=
            scene_target && player_activity_after(&cx.tick.cx, self.accepted_tick);
        if self.dialogue_options.is_some() && !self.dialogue_completed {
            return Some(UseOnLoopStep::Return(Poll::Pending));
        }
        if !progressed
            && self.default_dialogue
            && !self.dialogue_completed
            && (!fresh_idle_after(&cx.tick.cx, self.accepted_tick)
                || (scene_target
                    && !self.scene_activity_observed
                    && !self.scene_in_range_at_acceptance))
        {
            return Some(UseOnLoopStep::Return(Poll::Pending));
        }
        let before = self.round_before?;
        let rose = self
            .observed_id()
            .and_then(|id| inventory_count(&cx.tick.cx, id))
            .is_some_and(|count| count > before);
        if rose {
            return None;
        }
        if self.until.is_some()
            && self
                .round_deadline
                .is_some_and(|d| cx.tick.cx.active_now() >= d)
            && !primary_animation_active(&cx.tick.cx)
        {
            self.clear_round();
            return Some(UseOnLoopStep::Continue);
        }
        Some(UseOnLoopStep::Return(Poll::Pending))
    }

    /// Whether the observed item count rose past the round's start.
    fn round_progressed(&self, cx: &crate::native::ActionContext<'_>) -> bool {
        let Some(before) = self.round_before else {
            return false;
        };
        self.observed_id()
            .and_then(|id| inventory_count(cx, id))
            .is_some_and(|count| count > before)
    }

    /// The round is settled: the `until` count is reached, or the product is held. Otherwise the
    /// round starts over.
    fn settle_goal(&mut self, cx: &crate::native::ActionContext<'_>) -> UseOnLoopStep {
        if let Some((id, qty)) = self.until {
            if !inventory_count(cx, id).is_some_and(|count| count >= qty) {
                self.clear_round();
                return UseOnLoopStep::Continue;
            }
        } else if self.product_missing(cx) {
            return UseOnLoopStep::Return(Poll::Pending);
        }
        UseOnLoopStep::Return(Poll::Ready(Ok(completed_step(cx))))
    }

    /// Whether the step names a product and none is held yet.
    fn product_missing(&self, cx: &crate::native::ActionContext<'_>) -> bool {
        let Some(id) = self.product else {
            return false;
        };
        !inventory_count(cx, id).is_some_and(|count| count > 0)
    }
}
