//! The running `use_on` step: its round state, the target-resume rule and the step's run surface.

use super::approach::ApproachRecovery;
use super::common::completed_step;
use super::dialogue;
use super::observe::{inventory_count, until_reached};
use super::reach;
use super::use_on::UseOnAction;
use super::use_on_step::UseOnLoopStep;
use crate::native::{ActionError, ActionHandle, NativeActions};
use crate::quester::compile::{PredicatePlan, StepContext, StepOutcome, StepRun};
use crate::quester::prereq::walk::PrereqWalk;
use crate::reach_rules::Target;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

pub(super) struct UseOnRun {
    pub(super) item: Arc<str>,
    pub(super) item_id: i32,
    pub(super) target_id: i32,
    pub(super) npc_ids: Option<Arc<[i32]>>,
    pub(super) product: Option<i32>,
    pub(super) until: Option<(i32, i32)>,
    pub(super) until_progress: Option<i32>,
    pub(super) no_product: Option<Arc<dyn PredicatePlan>>,
    pub(super) kind: Arc<str>,
    pub(super) target_name: Option<Arc<str>>,
    pub(super) tile: Option<WorldTile>,
    pub(super) radius: i32,
    pub(super) deadline: Option<Duration>,
    pub(super) settle_duration: Duration,
    pub(super) walk: Option<PrereqWalk>,
    pub(super) recovery: ApproachRecovery,
    /// The alternate wall-side tile selected for the approach, retained across retries.
    pub(super) wall_fallback_tile: Option<WorldTile>,
    pub(super) interaction: Option<ActionHandle<UseOnAction>>,
    pub(super) accepted: bool,
    pub(super) round_before: Option<i32>,
    pub(super) round_deadline: Option<Duration>,
    pub(super) chat_since: i32,
    pub(super) target_tile: Option<WorldTile>,
    /// Retained across retries so only the initial approach can defer the deadline.
    pub(super) anchored_stand_arrived: bool,
    pub(super) default_dialogue: bool,
    pub(super) dialogue_options: Option<dialogue::DialogueOptions>,
    /// The spell cast onto the target; `None` uses the held `item`.
    pub(super) cast: Option<Arc<crate::cast::CastSource>>,
    pub(super) dialogue: Option<ActionHandle<dialogue::Dialogue>>,
    pub(super) dialogue_started: Option<Duration>,
    pub(super) dialogue_completed: bool,
    pub(super) accepted_tick: Option<u64>,
    pub(super) scene_activity_observed: bool,
    pub(super) scene_in_range_at_dispatch: bool,
    pub(super) scene_in_range_at_acceptance: bool,
    /// Targets that answered "I can't reach that!", briefly skipped.
    pub(super) avoid: reach::Avoid,
    /// The chased NPC index and the walk goal.
    pub(super) chase: Option<(usize, WorldTile)>,
    pub(super) chase_rewalks: u8,
    /// The current walk is the fallback walk to the authored anchor.
    pub(super) anchor_walk: bool,
    pub(super) retargets_left: u8,
    /// The fungible target of the last dispatch, for "I can't reach that!".
    pub(super) dispatched: Option<reach::AvoidKey>,
    /// Whether the item use's approach trigger serves it from range.
    pub(super) approach: reach::ApproachMode,
    /// The last dispatch was inside the approach range with line of sight.
    pub(super) approach_dispatched: bool,
}

/// Re-picks and re-walks allowed before a chase walk must run to completion.
pub(super) const CHASE_REWALKS: u8 = 6;

impl UseOnRun {
    pub(super) fn matches_npc(&self, npc: &api::snapshot::NpcView) -> bool {
        let Some(id) = npc.r#type else {
            return false;
        };
        match self.npc_ids.as_ref() {
            None => id == self.target_id as usize,
            Some(ids) => ids.contains(&(id as i32)),
        }
    }

    pub(super) fn choose_npc<'a>(
        &self,
        cx: &'a crate::native::ActionContext<'_>,
        avoid: &reach::Avoid,
    ) -> reach::Pick<&'a api::snapshot::NpcView> {
        reach::choose_npc_sticky(cx, self.area(), avoid, |npc| self.matches_npc(npc))
    }

    pub(super) fn clear_round(&mut self) {
        self.interaction = None;
        self.wall_fallback_tile = None;
        self.accepted = false;
        self.round_before = None;
        self.round_deadline = None;
        self.dialogue = None;
        self.dialogue_started = None;
        self.dialogue_completed = false;
        self.accepted_tick = None;
        self.scene_activity_observed = false;
        self.scene_in_range_at_dispatch = false;
        self.scene_in_range_at_acceptance = false;
        self.recovery.reset();
        self.dispatched = None;
        self.approach_dispatched = false;
    }

    /// The chooser's area; a loc pinned to an exact tile is chosen anywhere within the probe
    /// radius, not only within `radius` of the player.
    pub(super) fn area(&self) -> reach::Area {
        let radius = if self.kind.as_ref() == "loc" && self.target_tile.is_some() {
            self.radius.max(reach::PROBE_RADIUS)
        } else {
            self.radius
        };
        reach::Area::new(self.tile, radius)
    }

    /// Re-read a chased unreachable NPC each tick; when any match becomes reachable or the chased
    /// NPC leaves, end the walk so the chooser picks again. Re-picks spend `chase_rewalks`.
    pub(super) fn chase_needs_repick(&mut self, cx: &crate::native::ActionContext<'_>) -> bool {
        let Some((index, goal)) = self.chase else {
            return false;
        };
        let avoid = self.avoid.at(cx.evidence().tick);
        if self.choose_npc(cx, &avoid).reachable().is_some() {
            return true;
        }
        let Some(npcs) = cx.snapshot().npcs() else {
            return false;
        };
        let chased = npcs
            .value
            .iter()
            .find(|npc| npc.index == index && self.matches_npc(npc));
        let needs = match chased {
            None => true,
            Some(npc) => {
                !self
                    .area()
                    .contains(npc.network, reach::npc_distance(cx, npc))
                    || !reach::within(npc.network, goal, 1)
            }
        };
        needs && self.spend_rewalk()
    }

    /// Spends one of the chase's re-picks; false once they are all spent.
    fn spend_rewalk(&mut self) -> bool {
        if self.chase_rewalks == 0 {
            return false;
        }
        self.chase_rewalks -= 1;
        true
    }

    /// Refresh the settle deadline whenever an `until` loop makes strict
    /// high-water-mark progress toward its target item count.
    pub(super) fn note_until_progress(&mut self, cx: &crate::native::ActionContext<'_>) {
        let Some((id, _)) = self.until else {
            return;
        };
        let Some(count) = inventory_count(cx, id) else {
            return;
        };
        match self.until_progress {
            None => {
                self.until_progress = Some(count);
            }
            Some(best) if count > best => {
                self.until_progress = Some(count);
                let now = cx.active_now();
                if self.deadline.is_some_and(|deadline| now < deadline) {
                    self.deadline = Some(now + self.settle_duration);
                }
            }
            Some(_) => {}
        }
    }

    /// A reachable fungible match met during the anchor walk replaces it.
    pub(super) fn retarget_anchor_walk(&mut self, cx: &crate::native::ActionContext<'_>) -> bool {
        if !self.anchor_walk || self.retargets_left == 0 || self.target_tile.is_some() {
            return false;
        }
        let avoid = self.avoid.at(cx.evidence().tick);
        let steps = match self.kind.as_ref() {
            "npc" => self
                .choose_npc(cx, &avoid)
                .reachable()
                .and_then(|npc| Target::npc(npc).steps(cx.snapshot())),
            "obj" => reach::choose_ground(cx, self.target_id, None, self.area(), &avoid)
                .reachable()
                .and_then(|item| item.steps),
            _ => None,
        };
        if steps.is_some_and(|steps| steps <= reach::RETARGET_STEPS) {
            self.retargets_left -= 1;
            return true;
        }
        false
    }
}

impl UseOnRun {
    /// Whether the accepted round's own goal is met: the `until` count is
    /// reached, or the observed item count rose past the round's start.
    pub(super) fn round_goal_met(&self, cx: &crate::native::ActionContext<'_>) -> bool {
        if until_reached(self.until, cx) {
            return true;
        }
        let observed_id = self.until.map(|(id, _)| id).or(self.product);
        match (observed_id, self.round_before) {
            (Some(id), Some(before)) => inventory_count(cx, id).is_some_and(|count| count > before),
            // Nothing observable to wait for: the round ends on acceptance.
            _ => true,
        }
    }

    /// Whether the step's goal is met with no use of ours behind it; checked when the host dropped
    /// the request unsent. An `until` step needs its count, a product step a count rise.
    pub(super) fn goal_met_without_a_use(&self, cx: &crate::native::ActionContext<'_>) -> bool {
        if self.until.is_some() {
            return until_reached(self.until, cx);
        }
        match (self.product, self.round_before) {
            (Some(id), Some(before)) => inventory_count(cx, id).is_some_and(|count| count > before),
            _ => false,
        }
    }

    /// An accepted round with no live handle that a guardian hold interrupted: after one observed
    /// tick, and only if the goal is still unmet, the round starts over once (`clear_round`).
    pub(super) fn resume_after_hold(
        &mut self,
        cx: &mut crate::native::ActionContext<'_>,
    ) -> Poll<()> {
        use crate::native::{log_hold_resume, AfterHold, HoldResume};
        if !self.accepted || self.dialogue.is_some() {
            return Poll::Ready(());
        }
        match cx.after_hold() {
            AfterHold::Settling => return Poll::Pending,
            AfterHold::Resume => {}
            AfterHold::None => return Poll::Ready(()),
        }
        if !cx.take_hold_resume() {
            return Poll::Ready(());
        }
        if self.round_goal_met(cx) {
            log_hold_resume(
                "use-on step",
                HoldResume::Kept("the round's goal is already met"),
            );
        } else {
            self.clear_round();
            log_hold_resume("use-on step", HoldResume::Reissued("use-on request"));
        }
        Poll::Ready(())
    }
}

impl UseOnRun {
    /// One pass of the step's loop. Each phase either ends the pass with its poll or lets the next
    /// phase run; `Continue` asks the loop for another pass.
    fn poll_pass(&mut self, cx: &mut StepContext<'_, '_>, adopt: &mut bool) -> UseOnLoopStep {
        self.refresh_anchored_stand(&cx.tick.cx);
        self.note_until_progress(&cx.tick.cx);
        if let Some(poll) = self.poll_dialogue_phase(cx) {
            return UseOnLoopStep::Return(poll);
        }
        let deadline = self.deadline;
        let now = cx.tick.cx.active_now();
        let timed_out = deadline.is_some_and(|deadline| now >= deadline);
        let reached_at_deadline = deadline == Some(now) && until_reached(self.until, &cx.tick.cx);
        if let Some(poll) = self.poll_walk_phase(cx, timed_out && !reached_at_deadline) {
            return UseOnLoopStep::Return(poll);
        }
        if self.default_dialogue && self.accepted && until_reached(self.until, &cx.tick.cx) {
            return UseOnLoopStep::Return(Poll::Ready(Ok(completed_step(&cx.tick.cx))));
        }
        if self.interaction.is_none() {
            return self.begin_use_on_interaction(cx, adopt);
        }
        if let Some(step) = self.poll_use_on_dispatch(cx) {
            return step;
        }
        self.poll_use_on_settle(cx, adopt)
    }

    /// Records that the anchored loc's stand has arrived, once per run.
    fn refresh_anchored_stand(&mut self, cx: &crate::native::ActionContext<'_>) {
        if self.tile.is_some() && !self.anchored_stand_arrived && self.kind.as_ref() == "loc" {
            self.anchored_stand_arrived = self.anchored_loc_operable(cx);
        }
    }

    fn anchored_loc_operable(&self, cx: &crate::native::ActionContext<'_>) -> bool {
        let Some(locs) = cx.snapshot().locs() else {
            return false;
        };
        locs.value.iter().any(|loc| {
            loc.id == self.target_id
                && Some(loc.tile) == self.target_tile
                && Target::loc(loc).operable(cx.snapshot())
        })
    }
}

impl StepRun for UseOnRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        if self.resume_after_hold(&mut cx.tick.cx).is_pending() {
            return Poll::Pending;
        }
        // One same-poll reentry after a Dialogue is begun on a live page; the loop top polls it.
        let mut adopt = true;
        loop {
            match self.poll_pass(cx, &mut adopt) {
                UseOnLoopStep::Continue => continue,
                UseOnLoopStep::Return(poll) => return poll,
            }
        }
    }

    fn cancel(&mut self, _actions: &mut NativeActions) {
        self.walk = None;
        self.dialogue = None;
        self.interaction = None;
    }
}
