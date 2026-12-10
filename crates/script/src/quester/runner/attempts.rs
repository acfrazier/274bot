//! Attempt budgets, step success/failure records and boundary watchdog.

use super::*;
use crate::native::ActionError;
use crate::quester::compile::{PredicateContext, StepAttemptBudget, StepAttemptReceipt};
use crate::quester::progress::quest_colour;
use crate::quester::watchdog::WatchdogAction;
use api::selected::Truth;
use api::snapshot::QuestListStatus;

impl Quester {
    pub(super) fn current_attempt_budget(&self) -> Option<StepAttemptBudget> {
        let budget = self.current_step()?.attempt_budget.as_ref()?;
        Some(StepAttemptBudget {
            max_attempts: budget.max_attempts,
            stop: Arc::clone(&budget.stop),
        })
    }

    pub(super) fn reset_attempt_scope_if_needed(&mut self, step: &FactKey) {
        if self.attempt_step.as_ref() != Some(step) {
            self.attempt_step = Some(step.clone());
            self.step_attempts = 0;
            self.last_attempt_receipt = None;
        }
    }

    pub(super) fn record_budgeted_attempt(
        &mut self,
        budget: &StepAttemptBudget,
        include_outcome: bool,
    ) {
        self.step_attempts = self.step_attempts.saturating_add(1);
        let inner = if include_outcome {
            self.last_outcome
                .as_mut()
                .and_then(|outcome| outcome.receipt.take())
        } else {
            None
        };
        let receipt: Arc<dyn super::super::compile::FamilyReceipt> = Arc::new(
            StepAttemptReceipt::new(inner, self.step_attempts, Arc::clone(&budget.stop)),
        );
        if include_outcome {
            if let Some(outcome) = self.last_outcome.as_mut() {
                outcome.receipt = Some(Arc::clone(&receipt));
            }
        }
        self.last_attempt_receipt = Some(receipt);
    }

    pub(super) fn park_at_attempt_budget(&mut self, budget: &StepAttemptBudget) {
        self.park_at_attempt_limit(budget, budget.max_attempts);
    }

    /// Parks once the step's attempts reach `limit`, the budget's own count or
    /// the chance-obstacle floor above it.
    fn park_at_attempt_limit(&mut self, budget: &StepAttemptBudget, limit: u32) {
        if self.step_attempts < limit {
            return;
        }
        let Some((sequence_index, step_index, in_prelude, step_id)) =
            self.current_step().map(|step| {
                (
                    self.seq_index,
                    self.step_index,
                    self.in_prelude,
                    Arc::clone(&step.id.0),
                )
            })
        else {
            return;
        };
        let reason = self
            .last_error
            .as_deref()
            .map(Arc::<str>::from)
            .unwrap_or_else(|| Arc::from("step failed"));
        self.parked_step = Some(ParkedStep {
            sequence_index,
            step_index,
            in_prelude,
            id: Arc::clone(&step_id),
        });
        self.parked = true;
        self.last_error = Some(Arc::from(format!(
            "{}: step {} stopped after {} attempts: {}",
            budget.stop, step_id, self.step_attempts, reason
        )));
        self.dirty = true;
    }

    fn park_at_run_retry_limit(&mut self) {
        let Some((sequence_index, step_index, in_prelude, step_id)) =
            self.current_step().map(|step| {
                (
                    self.seq_index,
                    self.step_index,
                    self.in_prelude,
                    Arc::clone(&step.id.0),
                )
            })
        else {
            return;
        };
        let reason = self
            .last_error
            .as_deref()
            .map(Arc::<str>::from)
            .unwrap_or_else(|| Arc::from("step failed"));
        self.parked_step = Some(ParkedStep {
            sequence_index,
            step_index,
            in_prelude,
            id: step_id,
        });
        self.parked = true;
        self.last_error = Some(Arc::from(format!(
            "run retry limit reached after {} consecutive failures: {}",
            self.fail_streak, reason
        )));
        self.dirty = true;
    }

    pub(super) fn record_step_begin_failure(&mut self, error: ActionError) {
        if matches!(&error, ActionError::UserInput) {
            self.record_failure(error);
            self.parked = true;
            return;
        }
        self.attempts = self.attempts.saturating_add(1);
        self.record_failure(error);
        if let Some(budget) = self.current_attempt_budget() {
            self.fail_streak = self.fail_streak.saturating_add(1);
            self.record_budgeted_attempt(&budget, false);
            self.park_at_attempt_budget(&budget);
            if !self.parked && u32::from(self.fail_streak) >= super::super::path::MAX_STEP_ATTEMPTS
            {
                self.park_at_run_retry_limit();
            }
        } else if self.attempts >= UNBUDGETED_STEP_FAILURES {
            self.parked = true;
        }
    }

    /// A settle timeout that closes a completed attempt: the step ran to its
    /// end, queued at least one game event, and its declared `failure_signal`
    /// holds on the chat since it began.
    fn completed_attempt_observed(&self, tick: &NativeTick<'_>) -> bool {
        if self.last_outcome.is_none() || !self.attempt_sent {
            return false;
        }
        let Some(signal) = self
            .current_step()
            .and_then(|step| step.failure_signal.as_ref())
        else {
            return false;
        };
        let pred = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests: &self.quests,
            progress: self.progress_slice(),
            required_after: tick.cx.evidence(),
            chat_since: self.chat_since,
            outcome: self.last_outcome.as_ref(),
        };
        signal.evaluate(&pred) == Truth::True
    }
    fn current_slot(&self) -> Option<StepSlot> {
        self.current_step().map(|_| StepSlot {
            in_prelude: self.in_prelude,
            seq_index: self.seq_index,
            step_index: self.step_index,
        })
    }

    /// Count a real attack that interrupted the step's conversation and return
    /// whether it may run again. The step's `max_attempts` (or
    /// `DIALOGUE_COMBAT_ATTEMPTS`) bounds it; the count ends when it settles.
    pub(super) fn absorb_combat_interrupt(&mut self) -> bool {
        let Some(slot) = self.current_slot() else {
            return false;
        };
        let bound = self
            .current_step()
            .and_then(|step| step.attempt_budget.as_ref())
            .map_or(DIALOGUE_COMBAT_ATTEMPTS, |budget| {
                u8::try_from(budget.max_attempts).unwrap_or(u8::MAX)
            });
        let count = match self.combat_interrupts {
            Some(held) if held.is(slot) => held.count.saturating_add(1),
            _ => 1,
        };
        self.combat_interrupts = Some(InterruptedStep::new(slot, count));
        let message = format!("dialogue interrupted by combat (attempt {count} of {bound})");
        self.set_last_error(QuesterFailureKind::Other, Arc::from(message));
        count < bound
    }

    pub(super) fn record_step_success(&mut self) {
        let interrupted_here = match (self.combat_interrupts, self.current_slot()) {
            (Some(held), Some(slot)) => held.is(slot),
            _ => false,
        };
        if interrupted_here {
            self.combat_interrupts = None;
        }
        if let Some(budget) = self.current_attempt_budget() {
            self.record_budgeted_attempt(&budget, true);
        }
        self.attempt_step = None;
        self.step_attempts = 0;
        if !self.in_prelude {
            self.relocations = 0;
        }
    }

    pub(super) fn record_step_failure(&mut self, error: ActionError, tick: &NativeTick<'_>) {
        self.record_step_failure_with_outcome(error, tick, false);
    }

    /// `include_outcome` marks a settle timeout: the server accepted the operation and its roll
    /// failed, so it gets the chance-obstacle floor.
    pub(super) fn record_step_failure_with_outcome(
        &mut self,
        error: ActionError,
        tick: &NativeTick<'_>,
        include_outcome: bool,
    ) {
        let user_input = matches!(&error, ActionError::UserInput);
        let chance_floor = if include_outcome {
            CHANCE_RETRY_FLOOR
        } else {
            0
        };
        if !user_input {
            self.fail_streak = self.fail_streak.saturating_add(1);
        }
        if include_outcome && !user_input && self.completed_attempt_observed(tick) {
            self.watchdog.attempt_completed();
        }
        self.record_failure(error);
        let budget = self.current_attempt_budget();
        if !user_input {
            if let Some(budget) = &budget {
                self.record_budgeted_attempt(budget, include_outcome);
                self.park_at_attempt_limit(budget, budget.max_attempts.max(chance_floor));
                if !self.parked
                    && u32::from(self.fail_streak) >= super::super::path::MAX_STEP_ATTEMPTS
                {
                    self.park_at_run_retry_limit();
                }
            } else if u32::from(self.fail_streak)
                >= u32::from(UNBUDGETED_STEP_FAILURES).max(chance_floor)
            {
                self.parked = true;
            }
        }
        self.on_step_boundary_with_watchdog(tick, true);
    }

    pub(super) fn on_step_boundary(&mut self, tick: &NativeTick<'_>) {
        self.on_step_boundary_with_watchdog(tick, true);
    }

    fn on_step_boundary_with_watchdog(&mut self, tick: &NativeTick<'_>, observe_watchdog: bool) {
        let mut inv = [(0, 0); 28];
        let mut inv_len = 0usize;
        if let Some(rows) = tick.cx.snapshot().inventory() {
            for item in rows.value.iter().take(28) {
                inv[inv_len] = (item.def.id, item.count);
                inv_len += 1;
            }
        }
        let mut worn = [0; 14];
        let mut worn_len = 0usize;
        if let Some(rows) = tick.cx.snapshot().equipment() {
            for item in rows.value.iter().take(14) {
                worn[worn_len] = item.def.id;
                worn_len += 1;
            }
        }
        let tile = tick.cx.snapshot().here().map(|obs| obs.value);
        if tile.is_some() {
            self.anchor = tile;
        }
        let mut xp = 0;
        if let Some(stats) = tick.cx.snapshot().stats() {
            for row in stats.value.iter() {
                xp += row.xp;
            }
        }
        if observe_watchdog
            && matches!(
                self.watchdog.observe(
                    self.stage.as_ref(),
                    tile,
                    &inv[..inv_len],
                    &worn[..worn_len],
                    xp,
                ),
                WatchdogAction::Park
            )
        {
            self.parked = true;
            self.dirty = true;
        }
    }

    /// An explicit read request, or a quest-list colour that contradicts the
    /// held stage, rereads progress before the next selection.
    pub(super) fn request_contradicted_read(&mut self, tick: &NativeTick<'_>) {
        let colour = quest_colour(&self.path, &self.quests, tick.cx.snapshot());
        let contradicted = colour.is_some_and(|colour| self.contradicts(colour));
        if self.read_requested || contradicted {
            self.needs_read = true;
            self.dirty = true;
        }
    }

    /// Whether a quest-list colour disagrees with the held stage.
    fn contradicts(&self, colour: QuestListStatus) -> bool {
        match colour {
            QuestListStatus::Complete => self.stage.as_ref() != Some(&self.path.colour_complete),
            QuestListStatus::NotStarted => {
                self.stage.as_ref() != Some(&self.path.colour_not_started)
            }
            QuestListStatus::InProgress => self.stage.as_ref().is_some_and(|stage| {
                stage == &self.path.colour_not_started || stage == &self.path.colour_complete
            }),
            QuestListStatus::Unknown => false,
        }
    }
}
