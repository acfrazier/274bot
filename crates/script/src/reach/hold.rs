use super::args::{Phase, ReachKind};
use super::ground::held_count;
use super::machine::Reach;
use super::DOOR_ATTEMPTS;
use crate::ground_take::TakeOutcome;
use crate::native::{ActionContext, ActionError, HoldResume, InteractionDispatch, NativeMachine};

impl Reach {
    pub(super) fn inventory_goal_after_hold(&self, cx: &ActionContext<'_>) -> Option<i32> {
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

    pub(super) fn resume_after_hold(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Result<HoldResume, ActionError> {
        if matches!(self.phase, Phase::Click)
            && self.request_id != 0
            && matches!(
                self.args.kind,
                ReachKind::Ground { .. } | ReachKind::Held { .. }
            )
        {
            if let Some(stop) = self.hold_stop(cx) {
                return Ok(stop);
            }
            return self.reissue_after_hold(cx);
        }
        if let Some(walk) = self.walk.as_mut() {
            return walk.after_hold(cx);
        }
        Ok(HoldResume::Kept("no Reach request needs resuming"))
    }

    /// The reasons a held click need not be re-issued: its receipt is in, the
    /// host still holds it, its goal is already met, or attempts ran out.
    fn hold_stop(&mut self, cx: &ActionContext<'_>) -> Option<HoldResume> {
        if cx.interaction_receipt(self.request_id).is_some() {
            return Some(HoldResume::Kept("the interaction already has its receipt"));
        }
        if !matches!(
            cx.interaction_dispatch(self.request_id),
            InteractionDispatch::Unsent
        ) {
            return Some(HoldResume::Kept("the host still holds the interaction"));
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
            return Some(HoldResume::Kept("the inventory goal is already met"));
        }
        if self.attempts >= DOOR_ATTEMPTS && self.ground_attempt.is_none() {
            self.phase = Phase::HoldAttemptsExhausted;
            return Some(HoldResume::Kept("the reach attempt limit is reached"));
        }
        None
    }

    fn reissue_after_hold(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Result<HoldResume, ActionError> {
        self.phase = Phase::Seek;
        self.request_id = 0;
        self.clicked_loc = None;
        self.clicked = None;
        self.in_range_at_click = false;
        self.ground_attempt = None;
        self.ground_outcome = None;
        match self.click(cx) {
            Ok(true) => Ok(HoldResume::Reissued("reach target request")),
            Ok(false) => Ok(HoldResume::Kept("no matching target after the hold")),
            Err(error) => Err(error),
        }
    }
}
