//! The `combat` step's run: polls the live action, settles its outcome and ends the step.
use super::super::super::compile::{StepContext, StepOutcome, StepRun};
use super::super::reach;
use super::*;
use crate::combat::WalkGuard;
use crate::native::NativeActions;
use api::selected::Truth;
use std::task::Poll;

/// Maps one native poll of a live action into its settlement variant.
fn map_poll<T>(polled: Poll<Result<T, ActionError>>, settled: fn(T) -> ActionPoll) -> ActionPoll {
    match polled {
        Poll::Pending => ActionPoll::Pending,
        Poll::Ready(Ok(value)) => settled(value),
        Poll::Ready(Err(error)) => ActionPoll::Failed(error),
    }
}

impl CombatRun {
    fn prayer_cleanup(&self) -> RaisedPrayers {
        match self.action.as_ref() {
            Some(Action::Combat(handle)) => handle.prayer_cleanup(),
            Some(Action::AbortHold(handle)) => {
                let mut owned = self.raised_prayers;
                owned.merge(handle.machine_prayer_cleanup());
                owned
            }
            _ => self.raised_prayers,
        }
    }
    pub(super) fn evaluate_predicate(
        &self,
        predicate: &Arc<dyn PredicatePlan>,
        cx: &StepContext<'_, '_>,
    ) -> Truth {
        let chat_since = reach::last_chat_seq(&cx.tick.cx);
        let context = PredicateContext {
            cx: &cx.tick.cx,
            pairs: cx.tick.pairs,
            quests: cx.quests,
            progress: cx.progress,
            required_after: cx.required_after,
            chat_since,
            outcome: self.last_outcome.as_ref(),
        };
        predicate.evaluate(&context)
    }

    pub(super) fn until_drop_item_held(&self, cx: &StepContext<'_, '_>) -> bool {
        let Some(required) = self.until_drop.as_ref() else {
            return false;
        };
        cx.tick
            .cx
            .snapshot()
            .inventory()
            .is_some_and(|inventory| held_count(inventory.value, required.item_id) > 0)
    }

    pub(super) fn should_stop(&self, cx: &StepContext<'_, '_>) -> bool {
        self.until_drop_item_held(cx)
            || self
                .until
                .as_ref()
                .is_some_and(|predicate| self.evaluate_predicate(predicate, cx) == Truth::True)
            || self
                .win
                .as_ref()
                .is_some_and(|predicate| self.evaluate_predicate(predicate, cx) == Truth::True)
    }

    pub(super) fn finish(
        &mut self,
        cx: &StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.action = None;
        Poll::Ready(Ok(StepOutcome {
            progress: None,
            evidence: cx.tick.cx.evidence(),
            receipt: self
                .last_outcome
                .as_ref()
                .and_then(|outcome| outcome.receipt.as_ref().map(Arc::clone)),
        }))
    }

    /// Gates that hold the step before any live action is polled. `Some` ends this poll.
    fn poll_gate(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.manual_takeover_watch.interrupted(&cx.tick.cx) {
            self.action = None;
            return Some(Poll::Ready(Err(ActionError::UserInput)));
        }
        if matches!(self.phase, Phase::FinishWait | Phase::FinishDialogue)
            && !self.spend_finish_tick_budget(cx.tick.cx.evidence().tick)
        {
            self.action = None;
            return Some(Poll::Ready(Err(ActionError::Blocked(Arc::clone(
                &COMBAT_FINISH_TIMEOUT,
            )))));
        }
        if matches!(self.phase, Phase::FinishWait) {
            return Some(self.wait_for_finish_dialogue(cx));
        }
        if matches!(self.phase, Phase::Combat)
            && matches!(self.action.as_ref(), Some(Action::Combat(_)))
            && self.observe_finish_transform(cx)
        {
            self.capture_prayer_cleanup();
            self.action = None;
            self.enter_finish_wait(cx.tick.cx.evidence().tick);
            return Some(Poll::Pending);
        }
        if matches!(self.phase, Phase::Loot) && self.action.is_none() {
            return Some(self.poll_loot_gate(cx));
        }
        self.poll_idle_gate(cx)
    }

    /// The loot pass with no take in flight: a row that was just retaken waits one more tick.
    fn poll_loot_gate(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if self
            .loot_retake_tick
            .is_some_and(|failed_at| cx.tick.cx.evidence().tick <= failed_at)
        {
            return Poll::Pending;
        }
        self.next_loot_or_reengage(cx)
    }

    /// Stops and walk retries that run only when no action is in flight. `Some` ends this poll.
    fn poll_idle_gate(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if !matches!(
            self.phase,
            Phase::Loot
                | Phase::HoldingAfterAbort
                | Phase::EscapingAfterAbortHold
                | Phase::FinishWait
                | Phase::FinishDialogue
        ) && self.should_stop(cx)
        {
            return Some(self.finish(cx));
        }
        if matches!(self.phase, Phase::ReturningToStand) && self.action.is_none() {
            return Some(self.retry_return_to_stand(cx));
        }
        if matches!(self.phase, Phase::WalkingOutAfterAbort) && self.action.is_none() {
            return Some(self.retry_abort_walk(cx));
        }
        None
    }

    /// Polls the live action once and returns what it produced.
    fn poll_current_action(&self, cx: &mut StepContext<'_, '_>) -> ActionPoll {
        match self.action.as_ref() {
            Some(Action::Combat(handle)) => map_poll(
                cx.tick.actions.poll(handle, &mut cx.tick.cx),
                ActionPoll::Combat,
            ),
            Some(Action::Walk(handle)) => map_poll(
                cx.tick.actions.poll(handle, &mut cx.tick.cx),
                ActionPoll::Walk,
            ),
            Some(Action::AbortHold(handle)) => map_poll(
                cx.tick.actions.poll(handle, &mut cx.tick.cx),
                ActionPoll::AbortHold,
            ),
            Some(Action::Loot(handle)) => map_poll(
                cx.tick.actions.poll(handle, &mut cx.tick.cx),
                ActionPoll::Loot,
            ),
            Some(Action::Dialogue(handle)) => map_poll(
                cx.tick.actions.poll(handle, &mut cx.tick.cx),
                ActionPoll::Dialogue,
            ),
            None => ActionPoll::Pending,
        }
    }

    fn poll_action(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match self.poll_current_action(cx) {
            ActionPoll::Pending => self.expire_escape_walk(cx),
            ActionPoll::Failed(error) => self.settle_failure(error, cx),
            ActionPoll::AbortHold(outcome) => self.settle_abort_hold(outcome, cx),
            ActionPoll::Combat(report) => self.on_combat_report(report, cx),
            ActionPoll::Walk(receipt) => self.settle_walk(receipt, cx),
            ActionPoll::Loot(taken) => self.settle_loot_taken(taken, cx),
            ActionPoll::Dialogue(outcome) => self.settle_dialogue(outcome, cx),
        }
    }

    /// A failed action settles by the phase it ran in; the first matching rule wins.
    fn settle_failure(
        &mut self,
        error: ActionError,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match error {
            error if matches!(self.phase, Phase::WalkingOutAfterAbort) => {
                self.abort_walk_failed(error, cx)
            }
            ActionError::Blocked(_) if matches!(self.phase, Phase::Loot) => {
                self.loot_row_missed(cx)
            }
            ActionError::Stale if matches!(self.phase, Phase::Loot) => self.loot_row_stale(cx),
            ActionError::Failed(reason) if matches!(self.phase, Phase::FinishDialogue) => {
                self.action = None;
                Poll::Ready(Err(ActionError::Blocked(Arc::from(format!(
                    "{}: {reason}",
                    COMBAT_FINISH_FAILED.as_ref()
                )))))
            }
            error => {
                self.action = None;
                Poll::Ready(Err(error))
            }
        }
    }

    /// A settled walk belongs to the abort episode or the return to the stand, by phase.
    fn settle_walk(
        &mut self,
        receipt: WalkReceipt,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match self.phase {
            Phase::WalkingOutAfterAbort => self.on_abort_walk(receipt, cx),
            Phase::EscapingAfterAbortHold => self.on_abort_escape_walk(receipt, cx),
            _ => self.on_return_walk(receipt, cx),
        }
    }
}

impl StepRun for CombatRun {
    fn survival_action(&self) -> Option<crate::survival::SurvivalReport> {
        match self.action.as_ref()? {
            Action::Combat(handle) => handle
                .inspect(|machine| machine.survival_report())
                .flatten(),
            Action::AbortHold(handle) => handle
                .inspect(|machine| machine.guard.as_ref().and_then(WalkGuard::survival_report))
                .flatten(),
            _ => None,
        }
    }

    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        self.capture_prayer_cleanup();
        self.observe_stand_walks();
        self.observe_engaged_tile(cx);
        if let Some(gated) = self.poll_gate(cx) {
            return gated;
        }
        self.poll_action(cx)
    }

    fn cancel(&mut self, _actions: &mut NativeActions) {
        self.capture_prayer_cleanup();
        self.action = None;
    }
    fn prayer_cleanup(&self) -> RaisedPrayers {
        CombatRun::prayer_cleanup(self)
    }

    fn take_trace_event(&mut self) -> Option<StepTraceEvent> {
        self.trace_event.take()
    }
    fn in_flight_outcome(&self) -> Option<&StepOutcome> {
        self.last_outcome.as_ref()
    }
}
