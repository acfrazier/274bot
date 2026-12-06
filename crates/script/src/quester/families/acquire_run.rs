//! The running `acquire` step: the child cursor, the settle windows and the restart rule.

use super::acquire::CompiledAcquireStep;
use super::common::MANUAL_MOVEMENT_MESSAGE;
use super::reach;
use crate::combat::{begin_clear_owned_prayers, ClearPrayers, Hygiene, RaisedPrayers};
use crate::native::{ActionError, ActionHandle, NativeActions};
use crate::quester::compile::{
    AcquisitionTraceOutcome, PredicateContext, StepContext, StepGoal, StepOutcome, StepRun,
    StepTraceEvent,
};
use api::selected::{FactKey, Truth};
use std::collections::VecDeque;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

/// What the cursor does once it walks off the recipe's last child.
pub(super) enum PassEnd {
    Done(StepOutcome),
    Restart,
    GaveUp(ActionError),
}

pub(super) struct AcquireRun {
    pub(super) recipe: Arc<str>,
    pub(super) steps: Arc<[CompiledAcquireStep]>,
    pub(super) goal: Option<StepGoal>,
    pub(super) max_restarts: u8,
    pub(super) restarts: u8,
    /// Whether the current pass began a child; a pass that only skipped made
    /// no progress, so it never restarts.
    pub(super) pass_began_child: bool,
    /// Chat floor for the goal: step start, then each restart.
    pub(super) goal_chat_since: i32,
    pub(super) current: Option<Box<dyn StepRun>>,
    pub(super) child_outcome: Option<StepOutcome>,
    pub(super) index: usize,
    pub(super) chat_since: i32,
    pub(super) settling: bool,
    pub(super) settle_deadline: Duration,
    pub(super) waiting_for_read: bool,
    pub(super) selection_since: Option<Duration>,
    pub(super) capacity_pending: bool,
    pub(super) prayer_cleanup_owned: RaisedPrayers,
    pub(super) clear_prayers: Option<ActionHandle<ClearPrayers>>,
    pub(super) trace_events: VecDeque<StepTraceEvent>,
}

impl AcquireRun {
    pub(super) fn trace_child(&mut self, outcome: AcquisitionTraceOutcome) {
        let Some(step) = self.steps.get(self.index) else {
            return;
        };
        self.trace_events.push_back(StepTraceEvent::Acquisition {
            recipe: Arc::clone(&self.recipe),
            child_step: Arc::clone(&step.id.0),
            outcome,
        });
    }

    /// The cursor is past the last child; restart at most `max_restarts` times while the step is
    /// still selected and its goal false, otherwise return to the runner's settle window.
    pub(super) fn end_pass(&mut self, cx: &StepContext<'_, '_>) -> PassEnd {
        let outcome = StepOutcome {
            progress: None,
            evidence: cx.tick.cx.evidence(),
            receipt: None,
        };
        let Some(goal) = self.goal.as_ref().filter(|_| self.pass_began_child) else {
            return PassEnd::Done(outcome);
        };
        let met = goal.settle.evaluate(&PredicateContext {
            cx: &cx.tick.cx,
            pairs: cx.tick.pairs,
            quests: cx.quests,
            progress: cx.progress,
            required_after: cx.required_after,
            chat_since: self.goal_chat_since,
            outcome: Some(&outcome),
        });
        if met != Truth::False {
            return PassEnd::Done(outcome);
        }
        let skip = goal.skip_if.evaluate(&PredicateContext {
            cx: &cx.tick.cx,
            pairs: cx.tick.pairs,
            quests: cx.quests,
            progress: cx.progress,
            required_after: cx.required_after,
            chat_since: reach::last_chat_seq(&cx.tick.cx),
            outcome: None,
        });
        if skip != Truth::False {
            return PassEnd::Done(outcome);
        }
        let last_child = self
            .steps
            .last()
            .map_or_else(|| Arc::clone(&self.recipe), |step| Arc::clone(&step.id.0));
        if self.restarts >= self.max_restarts {
            let reason: Arc<str> = Arc::from(format!(
                "{} gave up after {} attempts: {} is still false",
                self.recipe,
                u16::from(self.restarts) + 1,
                goal.summary
            ));
            self.trace_events.push_back(StepTraceEvent::Acquisition {
                recipe: Arc::clone(&self.recipe),
                child_step: last_child,
                outcome: AcquisitionTraceOutcome::Failed(Arc::clone(&reason)),
            });
            return PassEnd::GaveUp(ActionError::Blocked(reason));
        }
        self.restarts += 1;
        self.trace_events.push_back(StepTraceEvent::Acquisition {
            recipe: Arc::clone(&self.recipe),
            child_step: last_child,
            outcome: AcquisitionTraceOutcome::Restarted {
                restart: self.restarts,
                max: self.max_restarts,
                goal: Arc::clone(&goal.summary),
            },
        });
        self.index = 0;
        self.pass_began_child = false;
        self.goal_chat_since = reach::last_chat_seq(&cx.tick.cx);
        PassEnd::Restart
    }

    pub(super) fn trace_child_failure(&mut self, error: &ActionError) {
        let reason = match error {
            ActionError::Unavailable(reason)
            | ActionError::Failed(reason)
            | ActionError::Blocked(reason) => Arc::clone(reason),
            ActionError::BankDeposit(reason) => Arc::from(reason.message()),
            ActionError::NeedsEvidence(_) => Arc::from("needs evidence"),
            ActionError::CombatInterrupted => Arc::from("dialogue interrupted by combat"),
            ActionError::UserInput => Arc::from(MANUAL_MOVEMENT_MESSAGE),
            _ => Arc::from(format!("{error:?}")),
        };
        self.trace_child(AcquisitionTraceOutcome::Failed(reason));
    }

    pub(super) fn poll_prayer_cleanup(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<(), ActionError>> {
        if let Some(handle) = self.clear_prayers.as_ref() {
            match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(_)) => {
                    self.clear_prayers = None;
                    self.prayer_cleanup_owned = RaisedPrayers::empty();
                }
            }
        }
        if self.prayer_cleanup_owned.is_empty() {
            return Poll::Ready(Ok(()));
        }
        let selected = api::game_data::for_revision(cx.tick.cx.revision())
            .map_err(|_| ActionError::Unavailable(Arc::from("prayer facts unavailable")))?;
        match begin_clear_owned_prayers(&selected, self.prayer_cleanup_owned, cx.tick) {
            Hygiene::Clean => {
                self.prayer_cleanup_owned = RaisedPrayers::empty();
                Poll::Ready(Ok(()))
            }
            Hygiene::Started(handle) => {
                self.clear_prayers = Some(handle);
                Poll::Pending
            }
            Hygiene::Deferred => Poll::Pending,
            Hygiene::Failed(error) => Poll::Ready(Err(error)),
        }
    }
}

impl AcquireRun {
    /// One poll; `reentry` allows one same-poll pass after a child completes, using the proving
    /// snapshot.
    pub(super) fn poll_pass(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        reentry: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if let Some(poll) = self.cleanup_gate(cx) {
            return poll;
        }
        if let Some(poll) = self.settle_step(cx) {
            return poll;
        }
        if let Some(poll) = self.select_child(cx) {
            return poll;
        }
        self.poll_current(cx, reentry)
    }

    /// The prayer cleanup of the previous child, and the progress read a completed child waits on.
    /// Either holds the pass.
    fn cleanup_gate(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        match self.poll_prayer_cleanup(cx) {
            Poll::Pending => Some(Poll::Pending),
            Poll::Ready(Err(error)) => Some(Poll::Ready(Err(error))),
            Poll::Ready(Ok(())) if self.waiting_for_read => Some(Poll::Pending),
            Poll::Ready(Ok(())) => None,
        }
    }

    /// The settle window of the last child: its settle predicate decides whether the cursor moves
    /// on.
    fn settle_step(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if !self.settling {
            return None;
        }
        let truth = self.steps[self.index].settle.evaluate(&PredicateContext {
            cx: &cx.tick.cx,
            pairs: cx.tick.pairs,
            quests: cx.quests,
            progress: cx.progress,
            required_after: cx.required_after,
            chat_since: self.chat_since,
            outcome: self.child_outcome.as_ref(),
        });
        if truth != Truth::True {
            if cx.tick.cx.active_now() < self.settle_deadline {
                return Some(Poll::Pending);
            }
            let error = ActionError::Failed(Arc::from("acquire settle timeout"));
            self.trace_child_failure(&error);
            return Some(Poll::Ready(Err(error)));
        }
        self.trace_child(AcquisitionTraceOutcome::Settled);
        self.settling = false;
        self.index += 1;
        None
    }

    /// With no child running, selects and begins the next one. A recipe whose children run out
    /// restarts or ends.
    fn select_child(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.current.is_some() {
            return None;
        }
        loop {
            match self.begin_next(cx) {
                Pick::Begun => return None,
                Pick::Yield(poll) => return Some(poll),
                Pick::Exhausted => {}
            }
            match self.end_pass(cx) {
                PassEnd::Done(outcome) => return Some(Poll::Ready(Ok(outcome))),
                PassEnd::GaveUp(error) => return Some(Poll::Ready(Err(error))),
                PassEnd::Restart => {}
            }
        }
    }

    /// Moves the cursor past skipped children and begins the first child that is not skipped.
    fn begin_next(&mut self, cx: &mut StepContext<'_, '_>) -> Pick {
        while self.index < self.steps.len() {
            let skip = self.steps[self.index].skip_if.evaluate(&PredicateContext {
                cx: &cx.tick.cx,
                pairs: cx.tick.pairs,
                quests: cx.quests,
                progress: cx.progress,
                required_after: cx.required_after,
                chat_since: reach::last_chat_seq(&cx.tick.cx),
                outcome: None,
            });
            if skip == Truth::Unknown {
                return Pick::Yield(self.skip_unknown(cx));
            }
            self.selection_since = None;
            if skip == Truth::True {
                self.trace_child(AcquisitionTraceOutcome::Skipped(Arc::clone(
                    &self.steps[self.index].skip_if_summary,
                )));
                self.index += 1;
                continue;
            }
            if !self.capacity_fits(cx) {
                self.capacity_pending = true;
                return Pick::Yield(Poll::Pending);
            }
            self.capacity_pending = false;
            return self.begin_child(cx);
        }
        Pick::Exhausted
    }

    /// A skip predicate with no observed evidence holds the cursor; after 16 s the child fails.
    fn skip_unknown(&mut self, cx: &StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let since = self.selection_since.get_or_insert(cx.tick.cx.active_now());
        if cx.tick.cx.active_now().saturating_sub(*since) < Duration::from_secs(16) {
            return Poll::Pending;
        }
        let error = ActionError::Failed(Arc::from("acquire skip predicate evidence unavailable"));
        self.trace_child_failure(&error);
        Poll::Ready(Err(error))
    }

    /// Whether the inventory has the slots the child's incoming items need.
    fn capacity_fits(&self, cx: &StepContext<'_, '_>) -> bool {
        let Some(incoming) = self.steps[self.index].incoming.as_ref() else {
            return true;
        };
        let snapshot = cx.tick.cx.snapshot();
        let (Some(inventory), Some(capacity)) =
            (snapshot.inventory(), snapshot.inventory_capacity())
        else {
            return false;
        };
        incoming.required_slots(
            cx,
            inventory.value,
            crate::bank::ops::occupied(inventory.value),
            |id| crate::bank::ops::count_id(inventory.value, id),
        ) <= i32::from(capacity.value)
    }

    /// Begins the child at the cursor; it becomes the current child, or its failure ends the pass.
    fn begin_child(&mut self, cx: &mut StepContext<'_, '_>) -> Pick {
        self.chat_since = reach::last_chat_seq(&cx.tick.cx);
        let child_index = self.index;
        let result = self.steps[child_index].plan.begin(cx);
        self.trace_child(AcquisitionTraceOutcome::Begin);
        match result {
            Ok(run) => {
                self.current = Some(run);
                self.child_outcome = None;
                self.pass_began_child = true;
                Pick::Begun
            }
            Err(error) => {
                self.trace_child_failure(&error);
                Pick::Yield(Poll::Ready(Err(error)))
            }
        }
    }

    /// Polls the running child and settles what it reports.
    fn poll_current(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        reentry: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let current = self
            .current
            .as_mut()
            .expect("acquire selects and begins a child before polling");
        let child_poll = current.poll(cx);
        while let Some(event) = current.take_trace_event() {
            self.trace_events.push_back(event);
        }
        match child_poll {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => {
                self.trace_child_failure(&error);
                Poll::Ready(Err(error))
            }
            Poll::Ready(Ok(outcome)) => {
                let cleanup = current.prayer_cleanup();
                self.child_finished(cx, outcome, cleanup, reentry)
            }
        }
    }

    /// The running child completed: its prayers join the cleanup set and its settle window opens.
    /// One same-pass re-entry follows when the event allows it.
    fn child_finished(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        outcome: StepOutcome,
        cleanup: RaisedPrayers,
        reentry: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.prayer_cleanup_owned.merge(cleanup);
        self.current = None;
        self.child_outcome = Some(outcome);
        self.settling = true;
        self.settle_deadline =
            cx.tick.cx.active_now() + self.steps[self.index].plan.settle_timeout();
        if self.steps[self.index].advances {
            self.waiting_for_read = true;
        }
        // The child's trace events are already queued for the caller to drain this tick, ahead
        // of the settle's own events.
        if reentry && !self.waiting_for_read && cx.tick.cx.may_continue_this_tick() {
            return self.poll_pass(cx, false);
        }
        Poll::Pending
    }
}

/// What selecting the next child of a pass found.
enum Pick {
    /// A child began and is now the current one.
    Begun,
    /// The pass ends with this poll before any child began.
    Yield(Poll<Result<StepOutcome, ActionError>>),
    /// The cursor walked past the last child.
    Exhausted,
}

impl StepRun for AcquireRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        self.poll_pass(cx, true)
    }

    fn needs_progress_read(&self) -> bool {
        self.waiting_for_read
    }

    fn progress_read_completed(&mut self, now: Duration) {
        self.waiting_for_read = false;
        self.settle_deadline = now + self.steps[self.index].plan.settle_timeout();
    }

    fn needs_bank_scan(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|run| run.needs_bank_scan())
            || (self.current.is_none()
                && !self.settling
                && self.selection_since.is_some()
                && self
                    .steps
                    .get(self.index)
                    .is_some_and(|step| step.skip_if.requires_bank()))
    }

    fn bank_scan_completed(&mut self) {
        self.selection_since = None;
        if let Some(run) = self.current.as_mut() {
            run.bank_scan_completed();
        }
    }

    fn incoming_capacity(&self) -> Option<&Arc<crate::quester::compile::incoming::StepIncoming>> {
        if let Some(incoming) = self
            .current
            .as_ref()
            .and_then(|run| run.incoming_capacity())
        {
            return Some(incoming);
        }
        // Capacity belongs to the boundary before begin, not to receipts
        // already delivered by a running child.
        if self.capacity_pending {
            self.steps.get(self.index)?.incoming.as_ref()
        } else {
            None
        }
    }

    fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(run) = &mut self.current {
            run.cancel(actions);
        }
        self.clear_prayers = None;
    }

    /// The child step owns the bank transfer, so the survival interrupt reaches its boundary
    /// through the child.
    fn transfer_in_flight(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|run| run.transfer_in_flight())
    }

    fn interrupt_transfer(&mut self, actions: &mut NativeActions) {
        if let Some(run) = &mut self.current {
            run.interrupt_transfer(actions);
        }
    }

    fn prayer_cleanup(&self) -> RaisedPrayers {
        let mut owned = self.prayer_cleanup_owned;
        if let Some(run) = self.current.as_ref() {
            owned.merge(run.prayer_cleanup());
        }
        owned
    }

    fn waiting_for(&self) -> Option<(&'static str, &Arc<str>)> {
        self.current.as_ref()?.waiting_for()
    }

    fn in_flight_outcome(&self) -> Option<&StepOutcome> {
        self.current
            .as_ref()
            .and_then(|run| run.in_flight_outcome())
            .or(self.child_outcome.as_ref())
    }

    fn take_trace_event(&mut self) -> Option<StepTraceEvent> {
        self.trace_events.pop_front()
    }

    fn child_recipe_id(&self) -> Option<&Arc<str>> {
        self.steps.get(self.index)?;
        Some(&self.recipe)
    }

    fn child_step_id(&self) -> Option<&FactKey> {
        self.steps.get(self.index).map(|step| &step.id)
    }
}
