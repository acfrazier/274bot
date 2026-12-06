//! Step selection: the pick among a path's steps, the skips that must hold
//! first, the partner and hazard gates, and the begin of the picked step.
use super::*;
use crate::native::{ActionError, ScriptFailure};
use crate::quester::compile::PredicateContext;
use crate::quester::select::{select_with_skips, SelectionDecision};

impl Quester {
    pub(super) fn select_and_begin_step(
        &mut self,
        tick: &mut NativeTick<'_>,
    ) -> Result<Option<ScriptFlow>, ScriptFailure> {
        if let Some(flow) = self.upkeep_before_provision(tick) {
            return Ok(Some(flow));
        }
        if let Some(flow) = self.provision_gate(tick) {
            return Ok(Some(flow));
        }
        let (index, advances, prelude) = match self.select_next_step(tick) {
            StepSelectOutcome::Selected {
                index,
                advances,
                prelude,
            } => (index, advances, prelude),
            StepSelectOutcome::FinishQuest => return Ok(Some(self.finish_quest(tick))),
            StepSelectOutcome::Continue => return Ok(Some(self.idle(tick))),
        };
        self.advances = advances;
        self.enter_selected(tick, index, prelude)
    }

    /// Provisioning must have settled, and the tick must still allow a fresh
    /// selection. `Some` ends the tick with its flow.
    fn provision_gate(&mut self, tick: &mut NativeTick<'_>) -> Option<ScriptFlow> {
        if !self.poll_provision(tick) {
            return Some(self.idle(tick));
        }
        // A receipt may settle on a wake after this tick's event or on
        // scene entry. Fresh selection waits until both fences are clear.
        if !tick.cx.may_continue_this_tick() {
            return Some(self.idle(tick));
        }
        None
    }

    /// Enters the picked step: its scope, the partner-phase timeout, its
    /// hazard check, then its begin.
    fn enter_selected(
        &mut self,
        tick: &mut NativeTick<'_>,
        index: usize,
        prelude: bool,
    ) -> Result<Option<ScriptFlow>, ScriptFailure> {
        self.step_index = index;
        self.empty_reads = 0;
        self.move_scope(tick, self.seq_index, prelude);
        self.failed_acquisition_child = None;
        self.parked_step = None;
        if self.partner_begin_timed_out(tick) {
            return Ok(Some(self.fail_partner_begin(tick)));
        }
        let step_id = if prelude {
            self.path.prelude[index].id.clone()
        } else {
            self.path.sequences[self.seq_index].steps[index].id.clone()
        };
        self.reset_attempt_scope_if_needed(&step_id);
        if let Some(flow) = self.check_selected_hazard(tick, prelude, index) {
            self.publish(tick.output);
            return Ok(Some(flow));
        }
        self.begin_selected_step(tick, prelude, index);
        // A begun step is polled on its begin tick unless the begin already
        // spent the tick's event.
        if self.step.is_none() || !tick.cx.may_continue_this_tick() {
            return Ok(Some(self.idle(tick)));
        }
        Ok(None)
    }

    /// Whether the partner phase has waited past its active-time bound.
    fn partner_begin_timed_out(&self, tick: &NativeTick<'_>) -> bool {
        self.pair_begin_since.is_some_and(|since| {
            tick.cx.active_now().saturating_sub(since) >= PAIR_ADMISSION_TIMEOUT
        })
    }

    /// The partner phase begin timed out: the partner is invalidated and the
    /// quest parks on the failure.
    fn fail_partner_begin(&mut self, tick: &mut NativeTick<'_>) -> ScriptFlow {
        if let Some(port) = tick.pairs {
            port.invalidate(tick.cx.run());
        }
        self.pair_begin_since = None;
        self.waiting = None;
        self.record_failure(ActionError::Blocked(Arc::from(
            "partner phase begin timed out after 10 minutes of active time; Stop and Start both accounts",
        )));
        self.parked = true;
        self.idle(tick)
    }

    fn select_next_step(&mut self, tick: &mut NativeTick<'_>) -> StepSelectOutcome {
        let (selected, skipped_to) = self.run_selector(tick);
        // Every sequence step the selector passed over had a proven-true
        // skip_if, so those skips commit to the ordered cursor whether the
        // selection then started a step, blocked on Unknown evidence, or
        // ran out of steps: a skipped prefix never re-runs without a
        // reset. Prelude skips never move it.
        if let Some(cursor) = skipped_to {
            self.cursor = cursor;
        }
        match selected {
            Ok(selected) => self.commit_selection(tick, selected),
            Err(unknown) => self.wait_for_skip_evidence(tick, unknown),
        }
    }

    /// Runs the selector over the path at the cursor. The result is the pick
    /// (or `None` when the path is exhausted), or the unknown skip that blocks
    /// it; the second value is the cursor a proven skip prefix moves to.
    fn run_selector(&mut self, tick: &mut NativeTick<'_>) -> (Selection, Option<usize>) {
        let path = &self.path;
        let seq_index = self.seq_index;
        let cursor = self.cursor;
        let quests = &self.quests;
        let progress = self
            .progress
            .as_deref()
            .map(std::slice::from_ref)
            .unwrap_or(&[]);
        let outcome = self.last_combat.as_ref().or(self.last_outcome.as_ref());
        let stage = self
            .stage
            .as_ref()
            .map_or("unknown", |stage| stage.0.as_ref());
        let trace = &mut self.trace;
        let output = &mut *tick.output;
        let pred = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests,
            progress,
            required_after: tick.cx.evidence(),
            chat_since: crate::quester::families::reach::last_chat_seq(&tick.cx),
            outcome,
        };
        match select_with_skips(path, seq_index, cursor, &pred, |step| {
            trace.record(
                output,
                api::hostlog::Level::Info,
                format_args!(
                    "quester {}: stage {stage} step {} skipped: {} evaluated true",
                    path.id.0, step.id.0, step.skip_if_summary
                ),
            );
        }) {
            SelectionDecision::Selected(sel) => (
                Ok(Some((sel.index, sel.step.advances, sel.prelude))),
                (!sel.prelude).then_some(sel.index),
            ),
            SelectionDecision::Exhausted => (
                Ok(None),
                path.sequences.get(seq_index).map(|seq| seq.steps.len()),
            ),
            SelectionDecision::Unknown(sel) => (
                Err(UnknownSkip {
                    index: sel.index,
                    prelude: sel.prelude,
                    id: Arc::clone(&sel.step.id.0),
                    predicate: Arc::clone(&sel.step.skip_if_summary),
                    requires_bank: sel.step.skip_if.requires_bank(),
                }),
                (!sel.prelude).then_some(sel.index),
            ),
        }
    }

    /// Commits the selector's pick, or the exhausted path's outcome.
    fn commit_selection(
        &mut self,
        tick: &mut NativeTick<'_>,
        selected: Option<(usize, bool, bool)>,
    ) -> StepSelectOutcome {
        self.selection_since = None;
        let Some((index, advances, prelude)) = selected else {
            return self.exhausted_selection(tick);
        };
        StepSelectOutcome::Selected {
            index,
            advances,
            prelude,
        }
    }

    /// The path has no step left at the cursor: the quest finishes at a
    /// terminal sequence, else the progress is read again.
    fn exhausted_selection(&mut self, tick: &mut NativeTick<'_>) -> StepSelectOutcome {
        self.selected_hazard.clear();
        if self
            .path
            .sequences
            .get(self.seq_index)
            .is_some_and(|seq| seq.terminal)
        {
            return StepSelectOutcome::FinishQuest;
        }
        self.last_outcome = None;
        if self
            .path
            .sequences
            .get(self.seq_index)
            .is_some_and(|seq| seq.order == crate::quester::path::SequenceOrder::Ordered)
        {
            let stage = self
                .stage
                .as_ref()
                .map_or("unknown", |stage| stage.0.as_ref());
            self.trace.record(
                tick.output,
                api::hostlog::Level::Info,
                format_args!(
                    "quester {}: stage {stage} ordered sequence has no step left at cursor {}; rereading progress",
                    self.path.id.0, self.cursor
                ),
            );
        }
        self.empty_reads += 1;
        if self.empty_reads >= 2 {
            self.move_scope(tick, self.seq_index, false);
            self.step_index = self
                .path
                .sequences
                .get(self.seq_index)
                .map_or(0, |sequence| sequence.steps.len());
            self.parked_step = None;
            self.parked = true;
            self.park_reason = "no step for stage";
            self.clear_last_error();
            self.dirty = true;
        }
        self.needs_read = true;
        StepSelectOutcome::Continue
    }

    /// A skip predicate needs evidence that is not known yet: wait for it, bank
    /// for it when a bank scan settles it, or park the step once the wait runs out.
    fn wait_for_skip_evidence(
        &mut self,
        tick: &mut NativeTick<'_>,
        unknown: UnknownSkip,
    ) -> StepSelectOutcome {
        let UnknownSkip {
            index,
            prelude,
            id,
            predicate,
            requires_bank,
        } = unknown;
        let stage = self
            .stage
            .as_ref()
            .map_or("unknown", |stage| stage.0.as_ref());
        self.trace.record(
            tick.output,
            api::hostlog::Level::Info,
            format_args!(
                "quester {}: stage {stage} step {id} skip predicate waiting: {predicate}",
                self.path.id.0
            ),
        );
        if requires_bank && !bank_known(tick) {
            self.start_predicate_bank_scan(tick);
            self.selection_since = None;
            // The scan trip starts on this tick.
            if tick.cx.may_continue_this_tick() {
                self.poll_provision(tick);
            }
            return StepSelectOutcome::Continue;
        }
        let since = self.selection_since.get_or_insert(tick.cx.active_now());
        if tick.cx.active_now().saturating_sub(*since) >= Duration::from_secs(16) {
            self.parked = true;
            self.park_reason = "skip predicate evidence unavailable";
            self.clear_last_error();
            self.parked_step = Some(ParkedStep {
                sequence_index: self.seq_index,
                step_index: index,
                in_prelude: prelude,
                id,
            });
            self.dirty = true;
        }
        StepSelectOutcome::Continue
    }

    fn check_selected_hazard(
        &mut self,
        tick: &mut NativeTick<'_>,
        prelude: bool,
        index: usize,
    ) -> Option<ScriptFlow> {
        let step = if prelude {
            &self.path.prelude[index]
        } else {
            &self.path.sequences[self.seq_index].steps[index]
        };
        self.selected_hazard.select(
            StepSlot {
                in_prelude: prelude,
                seq_index: self.seq_index,
                step_index: index,
            },
            step.hazard,
        );
        let hazard = step.hazard.filter(|_| !self.selected_hazard.handled)?;
        let mut hp_base = None;
        if let Some(stats) = tick.cx.snapshot().stats() {
            for stat in stats.value.iter() {
                if stat.index == 3 {
                    hp_base = Some(stat.base);
                    break;
                }
            }
        }
        let Some(hp_max) = hp_base else {
            return Some(ScriptFlow::Continue);
        };
        let max = hazard.max_damage(hp_max, hp_max);
        let line = crate::combat::select::lines(Some(max), hp_max).eat;
        tick.output.log(
            api::hostlog::Level::Info,
            &format!(
                "quester hazard step={} max={max} source={} line={line}",
                step.id.0,
                step.hazard_source.as_deref().unwrap_or("")
            ),
        );
        self.selected_hazard.handled = true;
        if line >= hp_max {
            let id = Arc::clone(&step.id.0);
            self.parked_step = Some(ParkedStep {
                sequence_index: self.seq_index,
                step_index: index,
                in_prelude: prelude,
                id: Arc::clone(&id),
            });
            self.set_last_error(
                QuesterFailureKind::HazardUnsurvivable,
                Arc::from(format!(
                    "step {id}: its damage {max} needs more than {hp_max} Hitpoints to clear the eat line {line}"
                )),
            );
            self.parked = true;
            self.dirty = true;
            self.trace_parked(tick.output);
            return Some(ScriptFlow::Blocked(self.blocked_failure()));
        }
        self.survival_deferred = true;
        self.dirty = true;
        Some(ScriptFlow::Continue)
    }
}
