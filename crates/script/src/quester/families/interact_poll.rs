//! One poll of the running `interact` step: its dialogue, walk, approach and click round.

use super::approach::{
    begin_approach_walk, begin_wall_approach_walk, loc_needs_approach, settle_wall_approach_walk,
};
use super::common::{completed_step, yielded, ACTION_ROUND_MS};
use super::dialogue;
use super::dialogue_plan::poll_dialogue_step;
use super::interact_run::InteractRun;
use super::observe::{
    fresh_idle_after, inventory_count, player_activity_after, primary_animation_active,
    scene_target_within_interaction_range, until_reached,
};
use super::reach;
use crate::native::ActionError;
use crate::quester::compile::{PredicateContext, StepContext, StepOutcome, StepRun};
use crate::quester::prereq::reach::PrereqReach;
use crate::quester::prereq::walk::PrereqWalk;
use crate::reach_rules::{Approach, Serve, Target};
use api::selected::Truth;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

impl InteractRun {
    /// One poll; `adopt` allows one same-poll reentry after a Dialogue begins on a live page.
    pub(super) fn poll_round(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        adopt: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.note_dialogue_progress(&cx.tick.cx);
        self.note_until_progress(&cx.tick.cx);
        if let Some(poll) = self.poll_settled_round(cx, adopt) {
            return poll;
        }
        let available = self.target_available(&cx.tick.cx);
        if let Some(poll) = self.poll_walking(cx, available) {
            return poll;
        }
        if let Some(poll) = self.wait_for_target(&cx.tick.cx, available) {
            return poll;
        }
        if let Some(poll) = self.begin_reach(cx) {
            return poll;
        }
        self.poll_reach(cx, adopt)
    }

    /// The phases that settle the round or drive its open dialogue. `Some` ends the poll; `None`
    /// hands the pass to the approach phases.
    fn poll_settled_round(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        adopt: bool,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        self.early_settle(&cx.tick.cx)
            .or_else(|| self.poll_open_dialogue(cx))
            .or_else(|| self.continue_round(cx, adopt))
            .or_else(|| self.late_settle(&cx.tick.cx))
            .or_else(|| self.accepted_settle(&cx.tick.cx))
    }

    /// The settle deadline has passed without the goal landing on it.
    fn settle_expired(&self, now: Duration, reached: bool) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
            && !(self.deadline == Some(now) && reached)
    }

    /// The settle timeout, and a default dialogue whose goal is already met.
    fn early_settle(
        &self,
        cx: &crate::native::ActionContext<'_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let now = cx.active_now();
        let reached = self.reach.is_none() && until_reached(self.until, cx);
        if self.settle_expired(now, reached) {
            return Some(Poll::Ready(Err(ActionError::Failed(Arc::from(
                "interact settle timeout",
            )))));
        }
        if self.default_dialogue && reached {
            return Some(Poll::Ready(Ok(completed_step(cx))));
        }
        None
    }

    /// The open dialogue, driven once. Its completion ends the round when no `until` remains.
    fn poll_open_dialogue(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let handle = self.dialogue.as_ref()?;
        let outcome = match poll_dialogue_step(handle, cx) {
            Poll::Pending => return Some(Poll::Pending),
            Poll::Ready(Err(error)) => return Some(Poll::Ready(Err(error))),
            Poll::Ready(Ok(outcome)) => outcome,
        };
        self.dialogue = None;
        self.dialogue_completed = true;
        if self.until.is_none() {
            return Some(Poll::Ready(Ok(outcome)));
        }
        let elapsed = cx.tick.cx.active_now().saturating_sub(
            self.dialogue_started
                .take()
                .expect("active dialogue records its start time when begun"),
        );
        self.round_deadline = self
            .round_deadline
            .map(|deadline| deadline.saturating_add(elapsed));
        None
    }

    /// A retry whose dialogue page is still open takes the step as accepted. The page is driven
    /// below, and the walk or click follows only if the round continues.
    fn accept_open_page(&mut self, cx: &crate::native::ActionContext<'_>) {
        if !std::mem::take(&mut self.open_page) {
            return;
        }
        // The retry's page is still open after content teleported the player; take the step as
        // accepted, drive the page below, and walk or click only if the round continues.
        let now = cx.active_now();
        self.deadline = Some(now + self.settle_duration);
        self.dialogue_cap =
            Some(now.saturating_add(self.settle_duration.max(Duration::from_secs(120))));
        self.round_accepted = true;
        self.accepted_tick = Some(cx.evidence().tick);
        if let Some((id, _)) = self.until {
            self.round_before = inventory_count(cx, id);
            self.round_deadline = Some(now + Duration::from_millis(ACTION_ROUND_MS));
        }
    }

    /// An accepted round opens its continuation dialogue on the page that is up. A page
    /// retried from the open-page case is accepted first, so this phase runs for it too.
    fn continue_round(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        adopt: bool,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        self.accept_open_page(&cx.tick.cx);
        if !(self.round_accepted && !self.dialogue_completed) {
            return None;
        }
        let options = self.dialogue_options.clone().or_else(|| {
            (self.default_dialogue && dialogue::page_open(&cx.tick.cx))
                .then(dialogue::DialogueOptions::continue_only)
        })?;
        let begun = crate::native::defer_budget(cx.tick.actions.begin::<dialogue::Dialogue>(
            dialogue::DialogueArgs {
                target: dialogue::DialogueTarget::Continuation,
                options,
            },
            &mut cx.tick.cx,
        ));
        let handle = match yielded(begun) {
            Ok(handle) => handle,
            Err(poll) => return Some(poll),
        };
        self.dialogue = Some(handle);
        self.dialogue_started = Some(cx.tick.cx.active_now());
        Some(self.poll_adopted(cx, adopt))
    }

    /// The settle timeout once more, after the dialogue phases, and the goal reached on this pass.
    fn late_settle(
        &self,
        cx: &crate::native::ActionContext<'_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let now = cx.active_now();
        let reached = self.reach.is_none() && until_reached(self.until, cx);
        if self.settle_expired(now, reached) {
            return Some(Poll::Ready(Err(ActionError::Failed(Arc::from(
                "interact settle timeout",
            )))));
        }
        if reached {
            return Some(Poll::Ready(Ok(completed_step(cx))));
        }
        None
    }

    /// An accepted default-dialogue click waits for its observed effect. An accepted click with no
    /// `until` ends the round.
    fn accepted_settle(
        &mut self,
        cx: &crate::native::ActionContext<'_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.round_accepted && !self.dialogue_completed && self.default_dialogue {
            let scene_target = matches!(
                &self.kind,
                reach::ReachKind::Loc { .. }
                    | reach::ReachKind::Npc { .. }
                    | reach::ReachKind::Name { .. }
            );
            self.scene_activity_observed |=
                scene_target && player_activity_after(cx, self.accepted_tick);
            if !fresh_idle_after(cx, self.accepted_tick)
                || (scene_target
                    && !self.scene_activity_observed
                    && !self.scene_in_range_at_acceptance)
            {
                return Some(Poll::Pending);
            }
        }
        if self.round_accepted && self.until.is_none() {
            return Some(Poll::Ready(Ok(completed_step(cx))));
        }
        None
    }

    /// Whether the target can be used from here: the reach view finds it, and a ground item needs
    /// the inventory observed.
    fn target_available(&self, cx: &crate::native::ActionContext<'_>) -> bool {
        reach::target_available(
            cx,
            reach::AvailabilityQuery {
                kind: &self.kind,
                op: &self.op,
                radius: self.radius,
                anchor: self.tile,
                target_tile: self.target_tile,
                approach: self.approach,
            },
        ) && (!matches!(self.kind, reach::ReachKind::Ground { .. })
            || cx.snapshot().inventory().is_some())
    }

    /// The accepted-round wait, the approach walk in flight, and, before the first dispatch, the
    /// wait predicate and the first approach.
    fn poll_walking(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        available: bool,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        self.accepted_wait(cx)
            .or_else(|| self.drive_walk(cx))
            .or_else(|| self.poll_start(cx, available))
    }

    /// An accepted round holds until its item count rose and no animation runs, or until its
    /// settle window closes.
    fn accepted_wait(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if !self.round_accepted {
            return None;
        }
        let (id, _) = self
            .until
            .expect("accepted round without an until condition returns above");
        let Some(count) = inventory_count(&cx.tick.cx, id) else {
            return Some(Poll::Pending);
        };
        let grew = self.round_before.is_some_and(|before| count > before);
        if grew {
            self.round_deadline =
                Some(cx.tick.cx.active_now() + Duration::from_millis(ACTION_ROUND_MS));
        }
        if primary_animation_active(&cx.tick.cx) {
            return Some(Poll::Pending);
        }
        if !grew
            && self
                .round_deadline
                .is_none_or(|deadline| cx.tick.cx.active_now() < deadline)
        {
            return Some(Poll::Pending);
        }
        self.clear_round();
        None
    }

    /// The approach walk in flight. A pending walk re-chooses when a nearer match is reachable;
    /// a settled receipt sends the next attempt on a later observed tick.
    fn drive_walk(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let handle = self.walk.as_mut()?;
        match handle.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
            Poll::Pending => {
                if !self.retarget_while_walking(&cx.tick.cx) {
                    return Some(Poll::Pending);
                }
                // Dropping the handle revokes the approach walk.
                self.walk = None;
                self.wall_fallback_tile = None;
                self.recovery.reset();
                None
            }
            Poll::Ready(Err(error)) => Some(Poll::Ready(Err(error))),
            Poll::Ready(Ok(receipt)) => {
                self.walk = None;
                // A recoverable end sends the next attempt, a fresh plan or the wall tile's
                // probe, from the approach on a later observed tick.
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
        }
    }

    /// Before the first dispatch: the wait predicate holds the round back until it is true, then
    /// the first approach begins.
    fn poll_start(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        available: bool,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.started {
            return None;
        }
        self.wait_predicate(cx)
            .or_else(|| self.approach_start(cx, available))
    }

    /// The `wait_until` predicate: `Some(Pending)` while it is not yet true.
    fn wait_predicate(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let predicate = self.wait_until.as_ref()?;
        let deadline = *self
            .deadline
            .get_or_insert(cx.tick.cx.active_now() + self.settle_duration);
        self.dialogue_cap.get_or_insert(deadline);
        let pred = PredicateContext {
            cx: &cx.tick.cx,
            pairs: cx.tick.pairs,
            quests: cx.quests,
            progress: cx.progress,
            required_after: cx.required_after,
            chat_since: 0,
            outcome: None,
        };
        (predicate.evaluate(&pred) != Truth::True).then_some(Poll::Pending)
    }

    /// The approach to the target: a trigger loc served from range, else a stand beside the chosen
    /// loc, else the anchor area when the target is out of reach.
    fn approach_start(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        available: bool,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        self.approach_trigger(cx)
            .or_else(|| self.anchored_walk(cx, available))
    }

    /// The approach for a trigger loc or a stand beside the chosen loc, when either applies.
    fn approach_trigger(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        match self.trigger_pick(cx) {
            Some((tile, approach)) => self.trigger_approach(cx, tile, approach),
            None => self.stand_approach(cx),
        }
    }

    /// The loc an approach trigger serves from range, with the walk that reaches its range.
    fn trigger_pick(&self, cx: &StepContext<'_, '_>) -> Option<(WorldTile, Option<Approach>)> {
        if self.approach == reach::ApproachMode::Never {
            return None;
        }
        let (id, name, radius) = self.loc_selector()?;
        let none = reach::Avoid::default();
        let area = reach::loc_area(self.tile, radius, self.pinned_tile(), self.approach);
        let choose = |pinned| {
            reach::choose_loc(
                &cx.tick.cx,
                reach::LocQuery {
                    id,
                    name,
                    op: Some(&self.op),
                    target_tile: pinned,
                },
                area,
                &none,
            )
        };
        let mut pick = choose(self.pinned_tile());
        if matches!(pick, reach::Pick::None) && self.target_tile.is_none() {
            pick = choose(None);
        }
        let serve = Serve::of(self.approach, !matches!(pick, reach::Pick::Unreachable(_)));
        pick.any()
            .filter(|_| matches!(serve, Serve::Range(_)))
            .map(|loc| {
                (
                    loc.tile,
                    Target::loc(loc).walk(cx.tick.cx.snapshot(), serve, cx.required_after),
                )
            })
    }

    /// Starts the walk of a trigger loc's approach, or leaves the round to click from range.
    fn trigger_approach(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        tile: WorldTile,
        approach: Option<Approach>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.target_tile.is_none() {
            self.round_pick = Some(tile);
        }
        self.wall_fallback_tile = None;
        let Some(approach) = approach else {
            self.recovery.reset();
            return None;
        };
        let begun = begin_approach_walk(&mut self.recovery, approach.request, cx);
        Some(self.keep_walk(begun))
    }

    /// Keeps the walk a begun approach started. A pending or failed begin ends the pass.
    fn keep_walk(
        &mut self,
        begun: Poll<Result<PrereqWalk, ActionError>>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match yielded(begun) {
            Ok(handle) => {
                self.walk = Some(handle);
                Poll::Pending
            }
            Err(poll) => poll,
        }
    }

    /// A stand beside the chosen loc, when the loc is not already operable from here.
    fn stand_approach(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let (Some(anchor), Some((id, name, radius))) = (self.tile, self.loc_selector()) else {
            return None;
        };
        let none = reach::Avoid::default();
        let area = reach::Area::new(Some(anchor), radius);
        let choose = |pinned| {
            reach::choose_loc(
                &cx.tick.cx,
                reach::LocQuery {
                    id,
                    name,
                    op: Some(&self.op),
                    target_tile: pinned,
                },
                area,
                &none,
            )
        };
        let mut pick = choose(self.pinned_tile());
        if matches!(pick, reach::Pick::None) && self.target_tile.is_none() {
            // The round's fungible pick is gone: choose again.
            pick = choose(None);
        }
        let locally_reachable = pick.reachable().is_some();
        let chosen = pick
            .select(self.reachable_only)
            .map(|loc| (loc.tile, self.stand_walk(cx, loc, locally_reachable)));
        let (tile, approach) = chosen?;
        if self.target_tile.is_none() {
            self.round_pick = Some(tile);
        }
        let Some(approach) = approach else {
            self.wall_fallback_tile = None;
            self.recovery.reset();
            return None;
        };
        self.wall_fallback_tile = approach.wall_fallback;
        let begun = begin_wall_approach_walk(
            &mut self.recovery,
            approach.request,
            approach.wall_fallback,
            cx,
        );
        Some(self.keep_walk(begun))
    }

    /// The stand walk toward `loc`, when the loc is not operable from here yet.
    fn stand_walk(
        &self,
        cx: &StepContext<'_, '_>,
        loc: &api::snapshot::LocView,
        reachable: bool,
    ) -> Option<Approach> {
        loc_needs_approach(&cx.tick.cx, loc, reachable, self.settle_duration)
            .then(|| {
                Target::loc(loc).walk(
                    cx.tick.cx.snapshot(),
                    Serve::Stand { reachable },
                    cx.required_after,
                )
            })
            .flatten()
    }

    /// The anchor area: walk into it when the target is not available from here.
    fn anchored_walk(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        available: bool,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let tile = self
            .tile
            .filter(|_| !available || matches!(self.kind, reach::ReachKind::Held { .. }))?;
        let here = cx
            .tick
            .cx
            .snapshot()
            .local_player()
            .map(|player| player.value.player.network);
        if here.is_some_and(|here| reach::within(here, tile, self.radius)) {
            return None;
        }
        let mut request =
            reach::walk_request(tile, self.radius.max(1) as u16, None, cx.required_after);
        if self.loc_selector().is_some() {
            // The unseen loc has no interaction geometry yet, so accept any standable tile in its
            // anchor area before the live approach.
            request.arrival = nav_planner::contract::ArrivalKind::Area;
        }
        self.wall_fallback_tile = None;
        let begun = begin_approach_walk(&mut self.recovery, request, cx);
        Some(self.keep_walk(begun))
    }

    /// The target's wait: a missing target holds the round until it appears, for at most 120 s.
    fn wait_for_target(
        &mut self,
        cx: &crate::native::ActionContext<'_>,
        available: bool,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.deadline.is_some() {
            return None;
        }
        if available || !self.wait_if_missing {
            self.deadline = Some(cx.active_now() + self.settle_duration);
            self.dialogue_cap = Some(
                cx.active_now()
                    .saturating_add(self.settle_duration.max(Duration::from_secs(120))),
            );
            self.missing_deadline = None;
            self.waiting = None;
            return None;
        }
        self.waiting = Some(self.waiting_reason(cx));
        let deadline = self
            .missing_deadline
            .get_or_insert(cx.active_now() + Duration::from_secs(120));
        if cx.active_now() < *deadline {
            return None;
        }
        let (reason, name) = self
            .waiting_for()
            .map(|(reason, name)| (reason, name.as_ref()))
            .unwrap_or(("Waiting for target", "target"));
        Some(Poll::Ready(Err(ActionError::Unavailable(Arc::from(
            format!("{reason}: {name} (120s limit)"),
        )))))
    }

    /// The reason an interaction gives while its ground target is missing.
    fn waiting_reason(&self, cx: &crate::native::ActionContext<'_>) -> &'static str {
        match &self.kind {
            reach::ReachKind::Ground { id, .. } => {
                match (cx.snapshot().ground_items(), cx.snapshot().inventory()) {
                    (Some(rows), Some(_)) if !rows.value.iter().any(|row| row.def.id == *id) => {
                        "Waiting for ground spawn"
                    }
                    (Some(_), Some(_)) => "Waiting for ground target in reach",
                    _ => "Waiting for ground observation",
                }
            }
            _ => "Waiting for target",
        }
    }

    /// The first pass of a round starts its prerequisite reach owner; the click follows later.
    fn begin_reach(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.started {
            return None;
        }
        if let Some((id, _)) = self.until {
            let Some(count) = inventory_count(&cx.tick.cx, id) else {
                return Some(Poll::Pending);
            };
            self.round_before = Some(count);
        }
        let begun = crate::native::defer_budget(PrereqReach::begin(
            reach::ReachArgs {
                kind: self.kind.clone(),
                op: Arc::clone(&self.op),
                anchor: self.tile,
                radius: self.radius,
                wait_if_missing: self.wait_if_missing,
                target_tile: self.pinned_tile(),
                reachable_only: self.strict(),
                approach: self.approach,
            },
            cx.tick.actions,
            &mut cx.tick.cx,
        ));
        let handle = match yielded(begun) {
            Ok(handle) => handle,
            Err(poll) => return Some(poll),
        };
        self.reach = Some(handle);
        self.started = true;
        Some(Poll::Pending)
    }

    /// Whether the reach owner holds a request the host has not sent, once the until count is met.
    fn reach_unsent(&mut self, cx: &mut StepContext<'_, '_>) -> bool {
        if !until_reached(self.until, &cx.tick.cx) {
            return false;
        }
        let Some(handle) = self.reach.as_mut() else {
            return false;
        };
        handle
            .inspect_in(&mut cx.tick.cx, |reach, cx| {
                let id = reach.request_id();
                id != 0
                    && matches!(
                        cx.interaction_dispatch(id),
                        crate::native::InteractionDispatch::Unsent
                    )
            })
            .unwrap_or(false)
    }

    /// The click of the round: its reach owner's receipt settles the round, and a click that
    /// landed starts the dialogue or ends the round.
    fn poll_reach(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        adopt: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if self.reach_unsent(cx) {
            if cx.tick.cx.after_hold() == crate::native::AfterHold::Settling {
                return Poll::Pending;
            }
            self.reach = None;
            return Poll::Ready(Ok(completed_step(&cx.tick.cx)));
        }
        let Some(handle) = self.reach.as_mut() else {
            return Poll::Ready(Ok(completed_step(&cx.tick.cx)));
        };
        // An adjacent instant op can transform or teleport before the receipt, so range is also
        // proven on the snapshot that chose the click.
        let in_range_at_click = handle
            .inspect(reach::Reach::in_range_at_click)
            .unwrap_or(false);
        match handle.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(false)) => Poll::Ready(Err(ActionError::Failed(Arc::from(
                "interact target not reached",
            )))),
            Poll::Ready(Ok(true)) => match self.reach_accepted(cx, in_range_at_click) {
                Ok(()) => self.poll_adopted(cx, adopt),
                Err(poll) => poll,
            },
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }

    /// A click the host accepted: the round's clocks start, and its dialogue (if any) begins. `Err`
    /// ends the pass with its poll; `Ok` means a dialogue began on the open page, which the pass
    /// drives next.
    fn reach_accepted(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        in_range_at_click: bool,
    ) -> Result<(), Poll<Result<StepOutcome, ActionError>>> {
        self.reach = None;
        self.round_accepted = true;
        self.accepted_tick = Some(cx.tick.cx.evidence().tick);
        self.scene_in_range_at_acceptance = in_range_at_click
            || scene_target_within_interaction_range(
                &cx.tick.cx,
                &self.kind,
                Some(&self.op),
                self.radius,
                self.pinned_tile(),
                self.strict(),
            );
        if self.until.is_some() {
            self.round_deadline =
                Some(cx.tick.cx.active_now() + Duration::from_millis(ACTION_ROUND_MS));
        }
        if self.default_dialogue && until_reached(self.until, &cx.tick.cx) {
            return Err(Poll::Ready(Ok(completed_step(&cx.tick.cx))));
        }
        let Some(options) = &self.dialogue_options else {
            return Err(if self.until.is_some() || self.default_dialogue {
                Poll::Pending
            } else {
                Poll::Ready(Ok(completed_step(&cx.tick.cx)))
            });
        };
        let begun = crate::native::defer_budget(cx.tick.actions.begin::<dialogue::Dialogue>(
            dialogue::DialogueArgs {
                target: dialogue::DialogueTarget::Continuation,
                options: options.clone(),
            },
            &mut cx.tick.cx,
        ));
        let handle = yielded(begun)?;
        self.dialogue = Some(handle);
        self.dialogue_started = Some(cx.tick.cx.active_now());
        Ok(())
    }

    /// A Dialogue just begun on this poll drives a page that is already up
    /// on the same tick unless its begin spent the event.
    pub(super) fn poll_adopted(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        adopt: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if adopt && cx.tick.cx.may_continue_this_tick() {
            return self.poll_round(cx, false);
        }
        Poll::Pending
    }
}
