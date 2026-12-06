//! Step cancellation, teleport/relocation handling and scope moves.

use super::*;
use crate::native::ActionError;
use crate::quester::compile::{CompiledStep, PredicateContext};
use crate::quester::select::{sequence_for_stage, SelectionDecision};
use api::selected::Knowledge;

impl Quester {
    pub(super) fn cancel_step(&mut self, tick: &mut NativeTick<'_>) {
        self.capture_prayer_cleanup();
        if let Some(mut step) = self.step.take() {
            step.cancel(tick.actions);
        }
        self.provisioner.cancel();
        self.clear_prayers = None;
        self.last_outcome = None;
        self.journal = None;
        self.journal_drain = None;
        self.custom_reader = None;
        self.custom_read_after = None;
        self.pair_admission = None;
        self.pair_begin_since = None;
        self.gang_reader.cancel();
        self.advances = false;
        self.attempts = 0;
        self.combat_interrupts = None;
        self.step_attempts = 0;
        self.attempt_step = None;
        self.relocations = 0;
        self.last_attempt_receipt = None;
        self.settling = false;
        self.settle_deadline = Duration::ZERO;
        if self.waiting.take().is_some() {
            self.dirty = true;
        }
        self.clear_last_error();
    }

    /// The guardian hold teleported the player: drop the step handle and its
    /// native owners, and read the journal again. Progress and the ordered
    /// cursor stay; a settling step keeps its settle state. Partner work
    /// pending keeps the step.
    pub(super) fn drop_step_for_teleport(&mut self) {
        if self.pair_work_pending() {
            api::host_log!(
                api::hostlog::Category::ScriptLifecycle,
                api::hostlog::Level::Info,
                "quester {}: the player was teleported during a guardian hold; partner work is pending, so the step stays (cursor {})",
                self.path.id.0,
                self.cursor
            );
            return;
        }
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "quester {}: the player was teleported during a guardian hold; dropping the in-flight step, keeping progress and cursor {} (settling: {})",
            self.path.id.0,
            self.cursor,
            self.settling
        );
        self.drop_in_flight_step();
    }

    /// Drop the step handle and everything that belongs to the position it
    /// planned from, and read progress again, so selection picks the step
    /// from what the player now has and where it now stands. Shared by the
    /// hold teleport ([`Self::drop_step_for_teleport`]) and a server
    /// relocation during a walk ([`Self::step_relocated`]).
    fn drop_in_flight_step(&mut self) {
        let settling = self.settling;
        self.pair_admission = None;
        self.pair_admission_since = None;
        // Dropping these guards revokes their native owners before the host can dispatch them.
        self.capture_prayer_cleanup();
        self.step = None;
        self.provisioner.cancel();
        self.clear_prayers = None;
        self.journal = None;
        self.journal_drain = None;
        self.needs_read = true;
        self.last_combat = None;
        self.attempts = 0;
        if !settling {
            self.last_outcome = None;
            self.advances = false;
            self.settle_deadline = Duration::ZERO;
        }
        self.unreadable_since = None;
        self.journal_attempts = 0;
        self.journal_drains = 0;
        self.journal_drain_since = None;
        self.journal_retry_pending = false;
        self.journal_quiet_since = None;
        self.selection_since = None;
        self.waiting = None;
        self.dirty = true;
    }

    /// Check a proven next hazard without selecting or beginning its step.
    /// Regular upkeep already handled current threats. A future supply need
    /// can still reach preparation; an available bite takes priority over it.
    pub(super) fn upkeep_before_provision(
        &mut self,
        tick: &mut NativeTick<'_>,
    ) -> Option<ScriptFlow> {
        let pred = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests: &self.quests,
            progress: self
                .progress
                .as_deref()
                .map(std::slice::from_ref)
                .unwrap_or(&[]),
            required_after: tick.cx.evidence(),
            chat_since: super::super::families::reach::last_chat_seq(&tick.cx),
            outcome: self.last_combat.as_ref().or(self.last_outcome.as_ref()),
        };
        let SelectionDecision::Selected(selected) =
            select(&self.path, self.seq_index, self.cursor, &pred)
        else {
            return None;
        };
        let hazard = selected.step.hazard?;
        let hp_max = tick
            .cx
            .snapshot()
            .stats()?
            .value
            .iter()
            .find(|stat| stat.index == 3)?
            .base;
        let max = hazard.max_damage(hp_max, hp_max);
        if crate::combat::select::lines(Some(max), hp_max).eat >= hp_max {
            // Actual selection owns the impossible-hazard stop, not a bite.
            return None;
        }
        let before = self.survival.report();
        let want = self.survival.want(
            &tick.cx,
            crate::survival::step::Upkeep {
                eat_floor: 0,
                hazard: Some(hazard),
            },
        );
        if self.survival.report() != before {
            self.dirty = true;
        }
        if !matches!(
            want,
            crate::survival::step::SurvivalWant::Click(_)
                | crate::survival::step::SurvivalWant::Hold
        ) {
            return None;
        }
        self.apply_survival_want(want, tick);
        if self.survival_interrupting {
            // The transfer keeps its owner until the provisioner drains it.
            return None;
        }
        self.publish(tick.output);
        Some(ScriptFlow::Continue)
    }

    /// The server moved the player while this step's walk or approach was in
    /// flight. Drop the step handle and read progress again; selection restarts
    /// from the top (an `Ordered` sequence keeps its cursor). Relocations count
    /// in one streak against the moved step's attempt budget.
    pub(super) fn step_relocated(
        &mut self,
        relocation: Arc<crate::native::WalkRelocation>,
        tick: &mut NativeTick<'_>,
    ) -> ScriptFlow {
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
                format_args!("failed: relocated: {relocation}"),
            );
        }
        self.capture_prayer_cleanup();
        self.capture_failed_acquisition_child();
        self.record_failure(ActionError::Relocated(relocation));
        let count = self.count_relocation();
        let (limit, stop) = match self.current_attempt_budget() {
            Some(budget) => (budget.max_attempts, Some(budget.stop)),
            None => (u32::from(UNBUDGETED_STEP_FAILURES), None),
        };
        if count >= limit {
            self.step = None;
            self.last_outcome = None;
            self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
            self.park_at_relocation_limit(count, stop);
            self.update_wait();
            self.publish(tick.output);
            return ScriptFlow::Blocked(self.blocked_failure());
        }
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "quester {}: the server moved the player during a walk; relocation {count} of {limit} for this step, dropping it and selecting again from progress (cursor {})",
            self.path.id.0,
            self.cursor
        );
        self.drop_in_flight_step();
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
        self.on_step_boundary(tick);
        self.update_wait();
        self.publish(tick.output);
        ScriptFlow::Continue
    }

    /// Count one server relocation in the run's streak.
    fn count_relocation(&mut self) -> u32 {
        self.relocations = self.relocations.saturating_add(1);
        u32::from(self.relocations)
    }

    fn park_at_relocation_limit(&mut self, count: u32, stop: Option<Arc<str>>) {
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
            .unwrap_or_else(|| Arc::from("the server moved the player"));
        self.parked_step = Some(ParkedStep {
            sequence_index,
            step_index,
            in_prelude,
            id: Arc::clone(&step_id),
        });
        self.parked = true;
        self.last_error = Some(Arc::from(match stop {
            Some(stop) => {
                format!("{stop}: step {step_id} stopped after {count} server relocations: {reason}")
            }
            None => format!("step {step_id} stopped after {count} server relocations: {reason}"),
        }));
        self.dirty = true;
    }

    /// Moves the Quester to sequence `seq_index`, or to its prelude. Every
    /// change of the active sequence or prelude goes through here, so a
    /// change starts a new NPC-pin scope before any step of the new scope can
    /// begin or read the pin. Staying in the same sequence keeps the scope:
    /// the repeated clicks of one loop keep their NPC.
    pub(super) fn move_scope(
        &mut self,
        tick: &mut NativeTick<'_>,
        seq_index: usize,
        in_prelude: bool,
    ) {
        let changed = seq_index != self.seq_index || in_prelude != self.in_prelude;
        self.seq_index = seq_index;
        self.in_prelude = in_prelude;
        if changed {
            self.new_npc_scope(tick);
        }
    }

    /// Starts a new NPC-pin scope ([`super::super::npc_pin`]): the next generation,
    /// published to this frame, and the pin cleared. The only writer of
    /// `npc_scope`. Called at every sequence or prelude change
    /// ([`Self::move_scope`]), at a relog, and when a queued Path starts.
    pub(super) fn new_npc_scope(&mut self, tick: &mut NativeTick<'_>) {
        self.npc_scope = self.npc_scope.next();
        tick.cx.quester_npc_scope = self.npc_scope;
        tick.cx.retained().quester().npc_pin.clear();
    }

    pub(super) fn current_step(&self) -> Option<&CompiledStep> {
        if self.in_prelude {
            self.path.prelude.get(self.step_index)
        } else {
            self.path
                .sequences
                .get(self.seq_index)?
                .steps
                .get(self.step_index)
        }
    }

    pub(super) fn scope_stage_cross(&self, tick: &mut NativeTick<'_>) {
        static EMPTY: std::sync::LazyLock<Arc<[Arc<str>]>> =
            std::sync::LazyLock::new(|| Arc::from([]));
        let cross = self
            .stage
            .as_ref()
            .and_then(|stage| sequence_for_stage(&self.path, &stage.0))
            .map_or(&*EMPTY, |index| &self.path.sequences[index].cross);
        tick.cx.stage_cross = Some(Arc::clone(cross));
        tick.cx.stage_progress = self
            .progress
            .as_ref()
            .filter(|progress| {
                !self.needs_read
                    && matches!(&progress.stage, Knowledge::Known(stage) if self.stage.as_ref() == Some(stage))
            })
            .cloned();
    }

    /// Re-targets the sequence after a settle outcome. The ordered cursor moves
    /// past a settled sequence step, holds on a failed one, and starts over
    /// when the stage now names another sequence.
    pub(super) fn retarget_after_settle(&mut self, tick: &mut NativeTick<'_>, settled: bool) {
        let Some(stage) = self.stage.as_ref() else {
            return;
        };
        let sequence = sequence_for_stage(&self.path, &stage.0).unwrap_or(self.seq_index);
        if sequence != self.seq_index {
            self.cursor = 0;
        } else if settled && !self.in_prelude {
            self.cursor = self.step_index + 1;
        }
        self.move_scope(tick, sequence, self.in_prelude);
        self.step_index = 0;
    }
}
