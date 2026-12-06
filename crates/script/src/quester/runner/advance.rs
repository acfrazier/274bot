//! Per-tick advance: settle, select, begin and poll the active step.

use super::*;
use crate::native::{ActionError, ScriptFailure};
use crate::quester::compile::{CompiledStep, PredicateContext, StepContext};
use crate::quester::families::dialogue::page_open;
use crate::quester::provision::ProvisionPhase;
use api::selected::Truth;
use std::task::Poll;

mod select;

/// A selection's result: the pick, or `None` when the path is exhausted; or the
/// unknown skip that blocks the pick.
type Selection = Result<Option<(usize, bool, bool)>, UnknownSkip>;

/// A skip predicate whose evidence is not known yet.
struct UnknownSkip {
    index: usize,
    prelude: bool,
    id: Arc<str>,
    predicate: Arc<str>,
    requires_bank: bool,
}

impl Quester {
    /// The tick body after the prologue. A completing step re-enters once on the
    /// same tick ([`SAME_TICK_PASSES`]) while its interaction event is unspent,
    /// so settle, read, selection, begin and poll share the proving snapshot.
    pub(super) fn advance(
        &mut self,
        tick: &mut NativeTick<'_>,
        pass: u8,
    ) -> Result<ScriptFlow, ScriptFailure> {
        if let Some(flow) = self.advance_turn(tick, pass)? {
            return Ok(flow);
        }
        self.update_wait();
        self.publish(tick.output);
        Ok(ScriptFlow::Continue)
    }

    /// One turn before the active step is polled. `Some` ends the tick with
    /// that flow; `None` polls the active step.
    fn advance_turn(
        &mut self,
        tick: &mut NativeTick<'_>,
        pass: u8,
    ) -> Result<Option<ScriptFlow>, ScriptFailure> {
        self.scope_stage_cross(tick);
        if self.step.is_none() && !self.settling && !self.needs_read {
            self.request_contradicted_read(tick);
        }
        if !self.advance_progress_read(tick) {
            return Ok(Some(self.idle(tick)));
        }
        self.scope_stage_cross(tick);
        if self.current_sequence_empty_terminal() {
            return Ok(Some(self.finish_quest(tick)));
        }
        if !self.admit_pair(tick) {
            return Ok(Some(self.idle(tick)));
        }
        if self.settling {
            if let Some(flow) = self.settle_turn(tick, pass)? {
                return Ok(Some(flow));
            }
        }
        if self.step.is_none() {
            if let Some(flow) = self.select_and_begin_step(tick)? {
                return Ok(Some(flow));
            }
        }
        self.poll_turn(tick, pass)
    }

    /// The settle step's own turn. `Some` ends the tick with that flow.
    fn settle_turn(
        &mut self,
        tick: &mut NativeTick<'_>,
        pass: u8,
    ) -> Result<Option<ScriptFlow>, ScriptFailure> {
        match self.advance_settling(tick) {
            SettleAdvance::SelectNow => {
                if self.current_sequence_empty_terminal() {
                    return Ok(Some(self.finish_quest(tick)));
                }
                Ok(None)
            }
            SettleAdvance::RereadNow => {
                if pass < SAME_TICK_PASSES && !self.survival_deferred {
                    return self.advance(tick, pass + 1).map(Some);
                }
                Ok(Some(self.idle(tick)))
            }
            SettleAdvance::Continue => Ok(Some(self.idle(tick))),
        }
    }

    /// Polls the active step after it is provisioned, and settles its outcome.
    fn poll_turn(
        &mut self,
        tick: &mut NativeTick<'_>,
        pass: u8,
    ) -> Result<Option<ScriptFlow>, ScriptFailure> {
        if !self.ensure_step_provisioned(tick) {
            return Ok(Some(self.idle(tick)));
        }
        match self.poll_active_step(tick) {
            Poll::Pending => self.request_step_read(tick, pass),
            Poll::Ready(Ok(outcome)) => match self.handle_step_poll_ok(tick, outcome, pass) {
                PollOkOutcome::ContinueNoUpdate => Ok(Some(ScriptFlow::Continue)),
                PollOkOutcome::Reenter => self.advance(tick, pass + 1).map(Some),
                PollOkOutcome::Done => Ok(None),
            },
            Poll::Ready(Err(error)) => Ok(self.handle_step_poll_err(tick, error)),
        }
    }

    /// A pending step that reads progress asks for the read, and re-enters the
    /// same tick while the pass budget allows.
    fn request_step_read(
        &mut self,
        tick: &mut NativeTick<'_>,
        pass: u8,
    ) -> Result<Option<ScriptFlow>, ScriptFailure> {
        if !self.needs_read
            && self
                .step
                .as_ref()
                .is_some_and(|step| step.needs_progress_read())
        {
            self.needs_read = true;
            self.dirty = true;
            // An advancing acquire child reads on its completion tick,
            // like an advancing root step.
            if pass < SAME_TICK_PASSES
                && tick.cx.may_continue_this_tick()
                && !self.survival_deferred
            {
                return self.advance(tick, pass + 1).map(Some);
            }
        }
        Ok(None)
    }

    /// The tick ends here without a step update: the state is published as it stands.
    fn idle(&mut self, tick: &mut NativeTick<'_>) -> ScriptFlow {
        self.publish(tick.output);
        ScriptFlow::Continue
    }

    fn current_sequence_empty_terminal(&self) -> bool {
        self.path
            .sequences
            .get(self.seq_index)
            .is_some_and(|seq| seq.terminal && seq.steps.is_empty())
    }

    fn trace_current_root_event(
        &mut self,
        output: &mut dyn NativeOutput,
        level: api::hostlog::Level,
        event: fmt::Arguments<'_>,
    ) {
        let step = if self.in_prelude {
            self.path.prelude.get(self.step_index)
        } else {
            self.path
                .sequences
                .get(self.seq_index)
                .and_then(|sequence| sequence.steps.get(self.step_index))
        };
        if let Some(step) = step {
            let stage = self
                .stage
                .as_ref()
                .map_or("unknown", |stage| stage.0.as_ref());
            trace_root_event(
                &mut self.trace,
                output,
                level,
                RootSite {
                    quest: self.path.id.0.as_ref(),
                    stage,
                    step,
                },
                event,
            );
        }
    }

    fn advance_progress_read(&mut self, tick: &mut NativeTick<'_>) -> bool {
        if !self.needs_read {
            return true;
        }
        if let Some((index, until)) = self.read_after_kill {
            // The quest progress lands with the killed NPC's removal.
            if tick.cx.evidence().tick < until && npc_in_scene(tick, index) {
                return false;
            }
            self.read_after_kill = None;
        }
        let retarget =
            !self.settling && self.step.is_none() && !self.provisioner.needs_progress_read();
        if !self.read_stage(tick, retarget) {
            return false;
        }
        if let Some(step) = self.step.as_mut() {
            step.progress_read_completed(tick.cx.active_now());
        }
        self.provisioner
            .progress_read_completed(tick.cx.active_now());
        true
    }

    fn advance_settling(&mut self, tick: &mut NativeTick<'_>) -> SettleAdvance {
        if self.settle_truth(tick) == Truth::True {
            return self.complete_settle(tick);
        }
        if tick.cx.active_now() >= self.settle_deadline {
            self.time_out_settle(tick);
        }
        SettleAdvance::Continue
    }

    /// Whether the step's settle predicate holds on the current snapshot.
    fn settle_truth(&self, tick: &NativeTick<'_>) -> Truth {
        let pred = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests: &self.quests,
            progress: self.progress_slice(),
            required_after: tick.cx.evidence(),
            chat_since: self.chat_since,
            outcome: self.last_outcome.as_ref(),
        };
        self.current_step()
            .map(|step| step.settle.evaluate(&pred))
            .unwrap_or(Truth::False)
    }

    /// The step has settled: its success is recorded and the next selection is
    /// chosen from this snapshot.
    fn complete_settle(&mut self, tick: &mut NativeTick<'_>) -> SettleAdvance {
        self.trace_current_root_event(
            tick.output,
            api::hostlog::Level::Info,
            format_args!("settled"),
        );
        self.settling = false;
        self.settle_deadline = Duration::ZERO;
        self.fail_streak = 0;
        self.record_step_success();
        self.retarget_after_settle(tick, true);
        self.on_step_boundary(tick);
        // Select on the snapshot that proved the settle instead of a
        // tick later. Anything the next tick's prologue would do first
        // (park, prayer cleanup, a reread) keeps the old order, and a
        // tick whose single interaction event is spent, or that first
        // shows a new scene, waits.
        if !self.parked && !self.prayer_cleanup_pending {
            self.request_contradicted_read(tick);
        }
        let may_continue =
            !self.parked && !self.prayer_cleanup_pending && tick.cx.may_continue_this_tick();
        match (may_continue, self.needs_read) {
            (true, false) => SettleAdvance::SelectNow,
            (true, true) => SettleAdvance::RereadNow,
            (false, _) => SettleAdvance::Continue,
        }
    }

    /// The step did not settle before its deadline: its failure is recorded.
    fn time_out_settle(&mut self, tick: &mut NativeTick<'_>) {
        self.settling = false;
        let error = ActionError::Failed(Arc::from("step settle timeout"));
        let step = if self.in_prelude {
            self.path.prelude.get(self.step_index)
        } else {
            self.path
                .sequences
                .get(self.seq_index)
                .and_then(|sequence| sequence.steps.get(self.step_index))
        };
        let failed_step = step.map(|step| ParkedStep {
            sequence_index: self.seq_index,
            step_index: self.step_index,
            in_prelude: self.in_prelude,
            id: Arc::clone(&step.id.0),
        });
        self.trace_current_root_event(
            tick.output,
            api::hostlog::Level::Warn,
            format_args!("failed: step settle timeout"),
        );
        self.record_step_failure_with_outcome(error, tick, true);
        // Progress may land after the earlier read while an advancing step settles.
        self.needs_read = !self.parked && (self.needs_read || self.advances);
        self.dirty = true;
        if self.parked {
            self.parked_step = failed_step;
        }
        self.retarget_after_settle(tick, false);
    }

    /// The step began: it is the running step, polled on this tick.
    fn begin_running(
        &mut self,
        run: Box<dyn StepRun>,
        required_after: EvidenceStamp,
        begin_sent: bool,
    ) {
        self.pair_begin_since = None;
        self.waiting = None;
        self.step = Some(run);
        self.step_after = required_after;
        self.last_outcome = None;
        self.attempt_sent = begin_sent;
        self.dirty = true;
        self.clear_last_error();
    }

    /// The partner phase has not begun yet: the quest waits on it.
    fn await_partner_begin(&mut self, tick: &NativeTick<'_>) {
        self.pair_begin_since.get_or_insert(tick.cx.active_now());
        self.waiting = Some(("Partner phase begin", Arc::clone(&self.path.id.0)));
        self.clear_last_error();
        self.dirty = true;
    }

    fn begin_selected_step(&mut self, tick: &mut NativeTick<'_>, prelude: bool, index: usize) {
        let path = Arc::clone(&self.path);
        let step = if prelude {
            &path.prelude[index]
        } else {
            &path.sequences[self.seq_index].steps[index]
        };
        let pair_step = step.kind.as_ref() == "partner";
        let lent_bank = step.kind.as_ref() == "bank" && self.provisioner.bank_lent();
        self.chat_since = super::super::families::reach::last_chat_seq(&tick.cx);
        let required_after = tick.cx.evidence();
        if step.kind.as_ref() == "combat" {
            self.last_combat = None;
        }
        let stage = self
            .stage
            .as_ref()
            .map_or(Arc::from("unknown"), |stage| Arc::clone(&stage.0));
        trace_begin(&mut self.trace, tick, path.id.0.as_ref(), &stage, step);
        let resume_page = self.open_page_retry.take() == Some((prelude, self.seq_index, index));
        let spent_before_begin = tick.cx.interaction_event_spent();
        let result = {
            let mut step_cx = StepContext {
                tick,
                quests: &self.quests,
                progress: self.progress_slice(),
                required_after,
                banks: &self.banks,
                choices: &self.choices,
            };
            if resume_page {
                step.plan.begin_open_page(&mut step_cx)
            } else {
                step.plan.begin(&mut step_cx)
            }
        };
        let begin_sent = !spent_before_begin && tick.cx.interaction_event_spent();
        self.bank_lent_to_step = lent_bank && result.is_ok();
        match result {
            Ok(run) => self.begin_running(run, required_after, begin_sent),
            Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted)
                if pair_step =>
            {
                self.await_partner_begin(tick);
            }
            Err(ActionError::BudgetExhausted) => {
                // A composed begin can exhaust the transition allowance
                // too. Retry without counting a failed step attempt.
                self.retry_begin();
            }
            Err(error) => self.fail_begin(tick, &stage, step, error),
        }
    }

    /// A begin spent its transition allowance: it is retried on a later tick,
    /// without counting a failed step attempt.
    fn retry_begin(&mut self) {
        self.pair_begin_since = None;
        self.waiting = None;
        self.clear_last_error();
        self.dirty = true;
    }

    /// The begin failed: the failure is traced, then recorded against the step.
    fn fail_begin(
        &mut self,
        tick: &mut NativeTick<'_>,
        stage: &str,
        step: &CompiledStep,
        error: ActionError,
    ) {
        let reason = trace_error_reason(&error);
        self.trace.record(
            tick.output,
            api::hostlog::Level::Warn,
            format_args!(
                "quester {}: stage {stage} step {} ({}) begin failed: {reason}",
                self.path.id.0, step.id.0, step.kind
            ),
        );
        self.pair_begin_since = None;
        self.waiting = None;
        self.record_step_begin_failure(error);
    }

    fn ensure_step_provisioned(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let needs_bank_scan = self
            .step
            .as_ref()
            .is_some_and(|step| step.needs_bank_scan());
        let capacity_pending = self
            .step
            .as_ref()
            .is_some_and(|step| step.incoming_capacity().is_some());
        let bank_scan_active = self.provisioner.bank_phase().is_some();
        let bank_scan_status =
            self.step.is_some() && self.provisioner.status().phase == ProvisionPhase::Scanning;
        let bank_known = bank_known(tick);
        if capacity_pending
            || (needs_bank_scan && !bank_known)
            || bank_scan_active
            || bank_scan_status
        {
            if needs_bank_scan && !bank_known && !bank_scan_active {
                self.start_predicate_bank_scan(tick);
            }
            return self.poll_provision(tick);
        }
        true
    }

    fn poll_active_step(
        &mut self,
        tick: &mut NativeTick<'_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let required_after = tick.cx.evidence();
        let spent_before_poll = tick.cx.interaction_event_spent();
        let poll = {
            let mut step_cx = StepContext {
                tick,
                quests: &self.quests,
                progress: self
                    .progress
                    .as_deref()
                    .map(std::slice::from_ref)
                    .unwrap_or(&[]),
                required_after,
                banks: &self.banks,
                choices: &self.choices,
            };
            self.step
                .as_mut()
                .map(|step| step.poll(&mut step_cx))
                .unwrap_or(Poll::Pending)
        };
        if !spent_before_poll && tick.cx.interaction_event_spent() {
            self.attempt_sent = true;
        }
        loop {
            let event = self.step.as_mut().and_then(|step| step.take_trace_event());
            let Some(event) = event else {
                break;
            };
            self.trace_step_event(tick.output, event);
        }
        poll
    }

    fn handle_step_poll_ok(
        &mut self,
        tick: &mut NativeTick<'_>,
        outcome: StepOutcome,
        pass: u8,
    ) -> PollOkOutcome {
        if let Some(progress) = &outcome.progress {
            if outcome.evidence != progress.evidence
                || !self.valid_progress(tick, progress, self.step_after)
            {
                self.record_step_failure(ActionError::Stale, tick);
                self.step = None;
                return PollOkOutcome::ContinueNoUpdate;
            }
            self.adopt_progress(tick, Arc::clone(progress), false);
        }
        if let Some(loadout) = self.current_step().and_then(|step| step.loadout.clone()) {
            self.active_loadout = Some(loadout);
        }
        // The bank's rows are the host's to observe; a receipt adds nothing.
        if outcome
            .receipt
            .as_ref()
            .is_some_and(|receipt| receipt.as_any().downcast_ref::<CombatReceipt>().is_some())
        {
            self.last_combat = Some(StepOutcome {
                progress: outcome.progress.clone(),
                evidence: outcome.evidence,
                receipt: outcome.receipt.clone(),
            });
        }
        self.last_outcome = Some(outcome);
        self.capture_prayer_cleanup();
        self.dirty = true;
        if self.advances {
            self.needs_read = true;
            self.read_after_kill = killed_npc_in_scene(tick, self.last_outcome.as_ref())
                .map(|index| (index, tick.cx.evidence().tick + KILL_READ_BOUND_TICKS));
        }
        self.step = None;
        self.settling = true;
        self.settle_deadline = tick.cx.active_now()
            + self
                .current_step()
                .map(|step| step.plan.settle_timeout())
                .unwrap_or_default();
        // Settle, reread and select on the snapshot that proved the completion
        // instead of a tick later.
        if pass < SAME_TICK_PASSES && tick.cx.may_continue_this_tick() && !self.survival_deferred {
            return PollOkOutcome::Reenter;
        }
        PollOkOutcome::Done
    }

    fn handle_step_poll_err(
        &mut self,
        tick: &mut NativeTick<'_>,
        error: ActionError,
    ) -> Option<ScriptFlow> {
        match error {
            ActionError::CombatInterrupted if self.absorb_combat_interrupt() => {
                self.retry_interrupted_step(tick);
                None
            }
            error @ (ActionError::Blocked(_)
            | ActionError::CombatInterrupted
            | ActionError::NeedsEvidence(_)
            | ActionError::UserInput) => Some(self.block_step(tick, error)),
            ActionError::Relocated(relocation) if !self.pair_step_active() => {
                Some(self.step_relocated(relocation, tick))
            }
            error => {
                self.fail_step(tick, error);
                None
            }
        }
    }

    /// A real attack ended the conversation. The step is not terminal: drop it
    /// and select again. The fight is the Path's own combat step (`in_combat`
    /// selects it), as after an `expect_combat` handoff; the step is still
    /// unsettled, so selection begins it again and its approach walks back.
    fn retry_interrupted_step(&mut self, tick: &mut NativeTick<'_>) {
        let root_step = if self.in_prelude {
            self.path.prelude.get(self.step_index)
        } else {
            self.path
                .sequences
                .get(self.seq_index)
                .and_then(|sequence| sequence.steps.get(self.step_index))
        };
        if let Some(step) = root_step {
            let stage = self
                .stage
                .as_ref()
                .map_or("unknown", |stage| stage.0.as_ref());
            trace_root_event(
                &mut self.trace,
                tick.output,
                api::hostlog::Level::Warn,
                RootSite {
                    quest: self.path.id.0.as_ref(),
                    stage,
                    step,
                },
                format_args!(
                    "interrupted, retrying: {}",
                    self.last_error.as_deref().unwrap_or("")
                ),
            );
            api::host_log!(
                api::hostlog::Category::ScriptTrace,
                api::hostlog::Level::Info,
                "quester {}: stage {stage} step {} ({}) interrupted by combat; selecting again: {}",
                self.path.id.0,
                step.id.0,
                step.kind,
                self.last_error.as_deref().unwrap_or("")
            );
        }
        self.capture_prayer_cleanup();
        self.step = None;
        self.last_outcome = None;
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
        self.on_step_boundary(tick);
    }

    /// Keeps the combat receipt of the step in flight as the last combat.
    fn capture_combat_status(&mut self) {
        if let Some(outcome) = self
            .step
            .as_ref()
            .and_then(|step| step.in_flight_outcome())
            .filter(|outcome| outcome.receipt.as_ref().is_some_and(is_combat_receipt))
        {
            self.last_combat = Some(StepOutcome {
                progress: outcome.progress.clone(),
                evidence: outcome.evidence,
                receipt: outcome.receipt.clone(),
            });
        }
    }

    /// The step is blocked: the attempt is recorded, the step is dropped, and the
    /// quest waits for the block to clear.
    fn block_step(&mut self, tick: &mut NativeTick<'_>, error: ActionError) -> ScriptFlow {
        self.capture_combat_status();
        let reason = trace_error_reason(&error);
        self.trace_current_root_event(
            tick.output,
            api::hostlog::Level::Warn,
            format_args!("failed: {reason}"),
        );
        self.capture_prayer_cleanup();
        self.capture_failed_acquisition_child();
        let budget = self.current_attempt_budget();
        if let Some(budget) = &budget {
            if !matches!(&error, ActionError::UserInput) {
                self.record_budgeted_attempt(budget, false);
            }
        }
        // The interrupted conversation's last detail already names the
        // attempt count (`absorb_combat_interrupt`).
        if !matches!(error, ActionError::CombatInterrupted) {
            self.record_failure(error);
        }
        self.step = None;
        self.last_outcome = None;
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
        self.parked = true;
        if let Some(budget) = &budget {
            self.park_at_attempt_budget(budget);
        }
        self.update_wait();
        self.publish(tick.output);
        ScriptFlow::Blocked(self.blocked_failure())
    }

    /// A failure the step does not recover from: it is traced and recorded
    /// against the step, and the step is dropped.
    fn fail_step(&mut self, tick: &mut NativeTick<'_>, error: ActionError) {
        let reason = trace_error_reason(&error);
        self.trace_current_root_event(
            tick.output,
            api::hostlog::Level::Warn,
            format_args!("failed: {reason}"),
        );
        self.capture_prayer_cleanup();
        self.capture_failed_acquisition_child();
        self.step = None;
        self.last_outcome = None;
        // A page that is still open belongs to this step: its retry
        // continues the page where the content left the player.
        self.open_page_retry =
            page_open(&tick.cx).then_some((self.in_prelude, self.seq_index, self.step_index));
        self.record_step_failure(error, tick);
    }
}

/// Whether a step outcome's receipt is a combat receipt.
fn is_combat_receipt(receipt: &Arc<dyn super::super::compile::FamilyReceipt>) -> bool {
    receipt.as_any().downcast_ref::<CombatReceipt>().is_some()
}

/// The begin's trace lines: the root begin line, and the host's detail when
/// the script trace is on.
fn trace_begin(
    trace: &mut RunTrace,
    tick: &mut NativeTick<'_>,
    quest: &str,
    stage: &str,
    step: &CompiledStep,
) {
    let trace_snapshot = api::hostlog::enabled(api::hostlog::Category::ScriptTrace)
        .then(|| tick.frame().snapshot())
        .flatten();
    trace_root_event(
        trace,
        tick.output,
        api::hostlog::Level::Info,
        RootSite { quest, stage, step },
        format_args!("begin"),
    );
    if let Some(snapshot) = trace_snapshot {
        api::host_log!(
            api::hostlog::Category::ScriptTrace,
            api::hostlog::Level::Info,
            "quester {quest}: stage {stage} step {} ({}) player_info={}",
            step.id.0,
            step.kind,
            snapshot.gens().player_info
        );
    }
}
