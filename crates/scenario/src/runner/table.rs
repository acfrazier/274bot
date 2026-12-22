//! Host-owned table (script) execution lineage: trace merging, retirement ticket validation, slot-frontier observation, and proof-witness capture.

use crate::evidence::{
    TableExecutionEvidence, TableExecutionTrace, TableNaturalStopEvidence, TableRetirement,
    TableRetirementEvidence, TableSlotObservation,
};
use crate::StepKind;

use super::host_script::TableExecutionLineage;
use super::receipt::terminal_state_name;
use super::types::Phase;
use super::ScenarioRunner;
use crate::evidence::TableProofWitness;
use crate::proof::Proof;

impl ScenarioRunner {
    /// Merge host-observed execution lineage for one owned slot. A replacement
    /// Start is admitted only after its predecessor's exact Stop ticket joined.
    pub fn observe_table_slot(
        &mut self,
        slot: &str,
        traces: &[TableExecutionTrace],
        current: TableSlotObservation,
    ) {
        if matches!(self.phase, Phase::Done) {
            self.observe_late_table_end(slot, &current);
            return;
        }
        if slot != self.profile_name()
            && !self
                .scenario
                .companions
                .iter()
                .any(|companion| self.seed_name(companion.profile) == slot)
        {
            return;
        }
        for trace in traces {
            if trace.slot != slot || trace.plan_id != self.host_script.table_plan_id {
                self.finish_fail("table execution trace belongs to another slot or plan");
                return;
            }
            if let Err(reason) = self.merge_table_trace(trace) {
                self.finish_fail(&reason);
                return;
            }
        }
        if let Err(reason) = self.observe_table_slot_frontier(slot, current) {
            self.finish_fail(&reason);
        }
    }

    /// Whether the latest execution for `slot` ended naturally with `needle`.
    /// Authorized Stop tickets and matching text cannot prove a self-stop.
    pub fn table_self_stop_observed(&self, slot: &str, needle: &str) -> bool {
        if matches!(self.phase, Phase::Done) && !self.host_script.pass_authorized {
            return false;
        }
        self.host_script
            .table_executions
            .iter()
            .rev()
            .find(|lineage| lineage.trace.slot == slot)
            .is_some_and(|lineage| Self::lineage_self_stopped(lineage, needle))
    }

    /// A lineage self-stopped when it carries no retirement ticket and its
    /// natural end is a Completed receipt for this exact execution whose
    /// reason names `needle`.
    fn lineage_self_stopped(lineage: &TableExecutionLineage, needle: &str) -> bool {
        lineage.trace.retirement.is_none()
            && lineage.natural_end.as_ref().is_some_and(|receipt| {
                matches!(
                    receipt.state,
                    script::ScriptTerminalState::Completed | script::ScriptTerminalState::Stopped
                ) && receipt.runtime_generation == lineage.trace.execution.runtime_generation
                    && receipt.reason.contains(needle)
            })
    }

    fn merge_table_trace(&mut self, trace: &TableExecutionTrace) -> Result<(), String> {
        Self::validate_start_step(trace, &self.scenario.steps)?;
        if let Some(index) = self.existing_lineage_index(trace) {
            return self.join_existing_lineage(index, trace);
        }
        self.validate_step_admission(trace)?;
        self.validate_predecessor(trace)?;
        if let Some(retirement) = trace.retirement.as_ref() {
            Self::validate_table_retirement(
                trace.plan_id,
                trace.execution,
                retirement,
                &self.scenario.steps,
            )?;
        }
        self.host_script
            .table_executions
            .push(TableExecutionLineage {
                trace: trace.clone(),
                natural_end: None,
            });
        Ok(())
    }

    /// The 0-based step the trace's one-based Start ordinal names; it must
    /// be a StartScript step.
    fn validate_start_step(
        trace: &TableExecutionTrace,
        steps: &[crate::Step],
    ) -> Result<(), String> {
        let ordinal = usize::try_from(trace.start_step_ordinal)
            .ok()
            .and_then(|ordinal| ordinal.checked_sub(1))
            .filter(|ordinal| *ordinal < steps.len())
            .ok_or_else(|| "table Start trace has an invalid step ordinal".to_owned())?;
        if !matches!(steps[ordinal].kind, StepKind::StartScript) {
            return Err("table Start trace does not name a StartScript step".into());
        }
        Ok(())
    }

    /// The lineage this exact execution (slot + execution ref) already joined.
    fn existing_lineage_index(&self, trace: &TableExecutionTrace) -> Option<usize> {
        self.host_script
            .table_executions
            .iter()
            .position(|lineage| {
                lineage.trace.slot == trace.slot && lineage.trace.execution == trace.execution
            })
    }

    /// Fold an already-joined execution's incoming retirement into its lineage.
    fn join_existing_lineage(
        &mut self,
        index: usize,
        trace: &TableExecutionTrace,
    ) -> Result<(), String> {
        let lineage = &mut self.host_script.table_executions[index];
        if lineage.trace.plan_id != trace.plan_id
            || lineage.trace.start_step_ordinal != trace.start_step_ordinal
        {
            return Err("table execution identity changed its plan or Start step".into());
        }
        if let Some(incoming) = trace.retirement.as_ref() {
            Self::validate_table_retirement(
                trace.plan_id,
                trace.execution,
                incoming,
                &self.scenario.steps,
            )?;
            if lineage.natural_end.is_some() {
                return Err("table retirement conflicts with an observed natural end".into());
            }
            Self::join_retirement(lineage, incoming)?;
        }
        Ok(())
    }

    /// Join `incoming` into the lineage's retirement slot, rejecting ticket,
    /// end, or lifecycle-receipt changes after the first join.
    fn join_retirement(
        lineage: &mut TableExecutionLineage,
        incoming: &TableRetirement,
    ) -> Result<(), String> {
        match lineage.trace.retirement.as_mut() {
            None => lineage.trace.retirement = Some(incoming.clone()),
            Some(existing) => {
                if existing.ticket != incoming.ticket {
                    return Err("table execution received conflicting retirement tickets".into());
                }
                Self::join_retirement_field(
                    &mut existing.end,
                    &incoming.end,
                    "table retirement end changed after it joined",
                )?;
                Self::join_retirement_field(
                    &mut existing.lifecycle,
                    &incoming.lifecycle,
                    "table retirement lifecycle receipt changed",
                )?;
            }
        }
        Ok(())
    }

    /// First-join-or-equal check for one retirement field: the first value
    /// joins, a later different value fails with `conflict`.
    fn join_retirement_field<T>(
        existing: &mut Option<T>,
        incoming: &Option<T>,
        conflict: &str,
    ) -> Result<(), String>
    where
        T: PartialEq + Clone,
    {
        if let (Some(previous), Some(next)) = (existing.as_ref(), incoming.as_ref()) {
            if previous != next {
                return Err(conflict.into());
            }
        } else if incoming.is_some() {
            existing.clone_from(incoming);
        }
        Ok(())
    }

    /// A new execution may only start inside its active StartScript step, as
    /// the step right after the last observed one.
    fn validate_step_admission(&self, trace: &TableExecutionTrace) -> Result<(), String> {
        let expected_step = u64::try_from(self.step)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        if trace.start_step_ordinal != expected_step || !matches!(self.phase, Phase::Running) {
            return Err("table Start was admitted outside its active StartScript step".into());
        }
        Ok(())
    }

    /// A successor Start must follow its slot's exact predecessor retirement:
    /// joined idle end, validated ticket, unchanged incarnation, next serial
    /// and generation, a later Stop ordinal, and no unplanned natural end.
    fn validate_predecessor(&self, trace: &TableExecutionTrace) -> Result<(), String> {
        let Some(previous) = self
            .host_script
            .table_executions
            .iter()
            .rev()
            .find(|lineage| lineage.trace.slot == trace.slot)
        else {
            return Ok(());
        };
        let retirement =
            previous.trace.retirement.as_ref().ok_or_else(|| {
                "successor table Start is missing predecessor retirement".to_owned()
            })?;
        let end = retirement
            .end
            .as_ref()
            .filter(|end| retirement.ticket.matches_idle(end))
            .ok_or_else(|| {
                "successor table Start preceded joined predecessor retirement".to_owned()
            })?;
        Self::validate_table_retirement(
            previous.trace.plan_id,
            previous.trace.execution,
            retirement,
            &self.scenario.steps,
        )?;
        if end.slot_incarnation != trace.execution.slot_incarnation
            || previous.trace.execution.slot_incarnation != trace.execution.slot_incarnation
        {
            return Err("successor table Start changed slot incarnation".into());
        }
        let expected_serial = previous
            .trace
            .execution
            .start_serial
            .checked_add(1)
            .ok_or_else(|| "table Start serial exhausted".to_owned())?;
        let expected_generation = retirement
            .ticket
            .after_generation
            .checked_add(1)
            .ok_or_else(|| "table runtime generation exhausted".to_owned())?;
        if trace.execution.start_serial != expected_serial
            || trace.execution.runtime_generation != expected_generation
            || trace.start_step_ordinal <= retirement.ticket.authorization.step_ordinal
        {
            return Err("successor table Start does not follow its exact retirement".into());
        }
        if previous.natural_end.is_some() {
            return Err("successor table Start followed an unplanned natural end".into());
        }
        Ok(())
    }

    fn validate_table_retirement(
        plan_id: u64,
        execution: script::SlotExecutionRef,
        retirement: &TableRetirement,
        steps: &[crate::Step],
    ) -> Result<(), String> {
        let ticket = retirement.ticket;
        let step_index = usize::try_from(ticket.authorization.step_ordinal)
            .ok()
            .and_then(|ordinal| ordinal.checked_sub(1))
            .filter(|index| *index < steps.len())
            .ok_or_else(|| "table retirement has an invalid Stop step ordinal".to_owned())?;
        let stop_ordinal = steps[..=step_index]
            .iter()
            .filter(|step| matches!(step.kind, StepKind::StopScript))
            .count();
        if ticket.execution != execution
            || ticket.authorization.plan_id != plan_id
            || !matches!(steps[step_index].kind, StepKind::StopScript)
            || ticket.authorization.stop_ordinal != u64::try_from(stop_ordinal).unwrap_or(u64::MAX)
            || ticket.after_generation <= execution.runtime_generation
        {
            return Err("table retirement ticket does not match its planned Stop".into());
        }
        if let Some(end) = retirement.end.as_ref() {
            if !ticket.matches_idle(end) {
                return Err("table retirement end does not join its expected ticket".into());
            }
            if let Some(extension_end) = end.extension_end.as_ref() {
                let clean = extension_end.is_clean_end(
                    extension_end.binding,
                    script::surface::extension::ExtensionEndCause::Stopped,
                );
                if extension_end.binding.slot_incarnation != execution.slot_incarnation
                    || extension_end.binding.run_key != execution.runtime_generation
                    || !clean
                {
                    return Err(
                        "table retirement extension end is not clean for its execution".into(),
                    );
                }
            }
        }
        if let Some(receipt) = retirement.lifecycle.as_ref() {
            if receipt.runtime_generation != execution.runtime_generation
                || !matches!(
                    receipt.state,
                    script::ScriptTerminalState::Stopped | script::ScriptTerminalState::Cancelled
                )
            {
                return Err("table retirement lifecycle receipt is not a forced Stop".into());
            }
        }
        Ok(())
    }

    fn observe_table_slot_frontier(
        &mut self,
        slot: &str,
        current: TableSlotObservation,
    ) -> Result<(), String> {
        let Some(index) = self
            .host_script
            .table_executions
            .iter()
            .rposition(|lineage| lineage.trace.slot == slot)
        else {
            return Ok(());
        };
        let lineage = &mut self.host_script.table_executions[index];
        let execution = lineage.trace.execution;
        let observation = &current.execution;
        if observation.slot_incarnation != execution.slot_incarnation
            || observation.start_serial != execution.start_serial
        {
            return Err(
                "table slot observation changed execution incarnation or Start serial".into(),
            );
        }
        match observation.execution {
            Some(active) => {
                if active == execution {
                    Self::check_active_failure(current.lifecycle.as_ref(), execution)?;
                }
                Self::check_active_frontier(
                    lineage,
                    observation,
                    current.lifecycle.as_ref(),
                    active,
                    execution,
                )
            }
            None => Self::check_idle_frontier(lineage, observation, &current, &self.scenario.steps),
        }
    }

    /// The active-execution frontier: the observed execution must be the
    /// planned one; a Stop ticket must match the planned retirement; without
    /// a ticket the lifecycle state must stay compatible with the generation.
    fn check_active_frontier(
        lineage: &TableExecutionLineage,
        observation: &script::SlotExecutionObservation,
        lifecycle: Option<&script::ScriptLifecycleReceipt>,
        active: script::SlotExecutionRef,
        execution: script::SlotExecutionRef,
    ) -> Result<(), String> {
        if active != execution {
            return Err("table slot observed an unplanned execution replacement".into());
        }
        if let Some(ticket) = observation.retirement_ticket {
            let expected = lineage
                .trace
                .retirement
                .as_ref()
                .map(|retirement| retirement.ticket);
            if expected != Some(ticket)
                || ticket.execution != active
                || observation.runtime_generation != ticket.after_generation
                || observation.state != script::RunState::Stopping
            {
                return Err("table slot observed an unplanned Stop transition".into());
            }
        } else if !Self::lifecycle_state_compatible(observation, lifecycle, execution) {
            return Err("table slot execution has an incompatible lifecycle state".into());
        }
        Ok(())
    }

    /// Whether the observed lifecycle state may still belong to this
    /// execution's generation.
    fn lifecycle_state_compatible(
        observation: &script::SlotExecutionObservation,
        lifecycle: Option<&script::ScriptLifecycleReceipt>,
        execution: script::SlotExecutionRef,
    ) -> bool {
        match observation.state {
            script::RunState::Starting => {
                observation.runtime_generation <= execution.runtime_generation
            }
            script::RunState::Running | script::RunState::Paused => {
                observation.runtime_generation == execution.runtime_generation
            }
            script::RunState::Stopping => {
                observation.runtime_generation == execution.runtime_generation
                    && lifecycle.is_some_and(|receipt| {
                        receipt.runtime_generation == execution.runtime_generation
                            && matches!(
                                receipt.state,
                                script::ScriptTerminalState::Completed
                                    | script::ScriptTerminalState::Stopped
                            )
                    })
            }
            script::RunState::Idle | script::RunState::Error => false,
        }
    }

    /// A Failed receipt for this execution before its planned end fails it.
    fn check_active_failure(
        lifecycle: Option<&script::ScriptLifecycleReceipt>,
        execution: script::SlotExecutionRef,
    ) -> Result<(), String> {
        if let Some(receipt) = lifecycle.filter(|receipt| {
            receipt.state == script::ScriptTerminalState::Failed
                && receipt.runtime_generation == execution.runtime_generation
        }) {
            return Err(if receipt.reason.trim().is_empty() {
                "table execution failed before its planned end".into()
            } else {
                format!(
                    "table execution failed before its planned end: {}",
                    receipt.reason
                )
            });
        }
        Ok(())
    }

    /// The idle frontier: a retirement ticket joins the planned retirement's
    /// end and lifecycle; without one only a natural-completion receipt may
    /// close the lineage; Stopping needs its expected ticket; Error or a lost
    /// identity fails.
    fn check_idle_frontier(
        lineage: &mut TableExecutionLineage,
        observation: &script::SlotExecutionObservation,
        current: &TableSlotObservation,
        steps: &[crate::Step],
    ) -> Result<(), String> {
        match observation.state {
            script::RunState::Idle => {
                Self::join_idle_frontier(lineage, observation, current, steps)
            }
            script::RunState::Stopping => Self::check_stopping_frontier(lineage, observation),
            script::RunState::Error => {
                Err("table slot entered Error before its planned end".into())
            }
            _ => Err("table slot lost execution identity while still active".into()),
        }
    }

    /// Idle with a ticket: the ticket must match the planned retirement and
    /// join its idle end; the retirement's end and lifecycle then join, and
    /// the ticket revalidates. Idle without a ticket: only a natural
    /// completion receipt for this execution may close the lineage.
    fn join_idle_frontier(
        lineage: &mut TableExecutionLineage,
        observation: &script::SlotExecutionObservation,
        current: &TableSlotObservation,
        steps: &[crate::Step],
    ) -> Result<(), String> {
        if let Some(ticket) = observation.retirement_ticket {
            let expected = lineage
                .trace
                .retirement
                .as_ref()
                .map(|retirement| retirement.ticket);
            if expected != Some(ticket) || !ticket.matches_idle(observation) {
                return Err("table slot idle frontier has an unplanned retirement".into());
            }
            let plan_id = lineage.trace.plan_id;
            let execution = lineage.trace.execution;
            let Some(retirement) = lineage.trace.retirement.as_mut() else {
                return Err("table slot idle frontier has an unplanned retirement".into());
            };
            if retirement.end.is_none() {
                retirement.end = Some(observation.clone());
            }
            if retirement.lifecycle.is_none() {
                retirement.lifecycle.clone_from(&current.lifecycle);
            }
            Self::validate_table_retirement(plan_id, execution, retirement, steps)?;
            Ok(())
        } else if let Some(receipt) = current.lifecycle.as_ref() {
            Self::check_active_failure(Some(receipt), lineage.trace.execution)?;
            Self::join_natural_end(lineage, observation, receipt)
        } else {
            Err("table slot became idle without a joined retirement or natural receipt".into())
        }
    }

    /// Latch the natural-completion receipt as the lineage's natural end,
    /// rejecting a receipt that is not a natural completion of this
    /// execution or that changes an already-latched one.
    fn join_natural_end(
        lineage: &mut TableExecutionLineage,
        observation: &script::SlotExecutionObservation,
        receipt: &script::ScriptLifecycleReceipt,
    ) -> Result<(), String> {
        if lineage.trace.retirement.is_some()
            || !observation.matches_natural_completion(lineage.trace.execution, Some(receipt), None)
        {
            return Err(
                "table slot idle receipt is not a natural completion of this execution".into(),
            );
        }
        if lineage
            .natural_end
            .as_ref()
            .is_some_and(|previous| previous != receipt)
        {
            return Err("table natural completion receipt changed".into());
        }
        lineage.natural_end = Some(receipt.clone());
        Ok(())
    }

    /// Stopping without the planned retirement ticket fails the frontier.
    fn check_stopping_frontier(
        lineage: &TableExecutionLineage,
        observation: &script::SlotExecutionObservation,
    ) -> Result<(), String> {
        let expected = lineage
            .trace
            .retirement
            .as_ref()
            .map(|retirement| retirement.ticket);
        if observation.retirement_ticket.is_none() || observation.retirement_ticket != expected {
            return Err("table slot is stopping without its expected ticket".into());
        }
        Ok(())
    }

    fn observe_late_table_end(&mut self, slot: &str, current: &TableSlotObservation) {
        if current.execution.state != script::RunState::Idle
            || current.execution.execution.is_some()
            || current.execution.retirement_ticket.is_some()
        {
            return;
        }
        let Some(lineage) = self
            .host_script
            .table_executions
            .iter_mut()
            .rev()
            .find(|lineage| lineage.trace.slot == slot)
        else {
            return;
        };
        let Some(receipt) = current.lifecycle.as_ref().filter(|receipt| {
            matches!(
                receipt.state,
                script::ScriptTerminalState::Completed | script::ScriptTerminalState::Stopped
            ) && receipt.runtime_generation == lineage.trace.execution.runtime_generation
                && current.execution.runtime_generation
                    == lineage.trace.execution.runtime_generation
        }) else {
            return;
        };
        if lineage.trace.retirement.is_none() {
            lineage.natural_end = Some(receipt.clone());
            if let Some(evidence) = self.evidence.as_mut() {
                if let Some(row) = evidence.table_executions.iter_mut().find(|row| {
                    row.slot == lineage.trace.slot
                        && row.start_serial == lineage.trace.execution.start_serial
                }) {
                    row.natural_end = Some(TableNaturalStopEvidence {
                        runtime_generation: receipt.runtime_generation,
                        state: super::receipt::terminal_state_name(receipt.state),
                        tick: receipt.tick,
                        reason: receipt.reason.clone(),
                    });
                }
            }
        }
    }

    pub(super) fn table_execution_evidence(&self) -> Vec<TableExecutionEvidence> {
        self.host_script
            .table_executions
            .iter()
            .map(Self::lineage_execution_evidence)
            .collect()
    }

    /// The evidence rows for one execution lineage.
    fn lineage_execution_evidence(lineage: &TableExecutionLineage) -> TableExecutionEvidence {
        let trace = &lineage.trace;
        let retirement = trace.retirement.as_ref().map(Self::retirement_evidence);
        let natural_end = lineage
            .natural_end
            .as_ref()
            .map(Self::natural_stop_evidence);
        TableExecutionEvidence {
            slot: trace.slot.clone(),
            plan_id: trace.plan_id,
            start_step_ordinal: trace.start_step_ordinal,
            slot_incarnation: trace.execution.slot_incarnation,
            runtime_generation: trace.execution.runtime_generation,
            start_serial: trace.execution.start_serial,
            retirement,
            natural_end,
        }
    }

    /// Retirement-ticket evidence for one joined retirement.
    fn retirement_evidence(retirement: &TableRetirement) -> TableRetirementEvidence {
        TableRetirementEvidence {
            plan_id: retirement.ticket.authorization.plan_id,
            step_ordinal: retirement.ticket.authorization.step_ordinal,
            stop_ordinal: retirement.ticket.authorization.stop_ordinal,
            after_generation: retirement.ticket.after_generation,
            joined: retirement
                .end
                .as_ref()
                .is_some_and(|end| retirement.ticket.matches_idle(end)),
            end_generation: retirement.end.as_ref().map(|end| end.runtime_generation),
            lifecycle_state: retirement
                .lifecycle
                .as_ref()
                .map(|receipt| terminal_state_name(receipt.state)),
            lifecycle_tick: retirement.lifecycle.as_ref().map(|receipt| receipt.tick),
            lifecycle_reason: retirement
                .lifecycle
                .as_ref()
                .map(|receipt| receipt.reason.clone()),
        }
    }

    /// Natural-stop evidence for one completed receipt.
    fn natural_stop_evidence(receipt: &script::ScriptLifecycleReceipt) -> TableNaturalStopEvidence {
        TableNaturalStopEvidence {
            runtime_generation: receipt.runtime_generation,
            state: terminal_state_name(receipt.state),
            tick: receipt.tick,
            reason: receipt.reason.clone(),
        }
    }

    /// One observation of the table Retiring phase. A ticketed Stop whose
    /// end has not joined keeps the run Retiring until the whole deadline.
    pub(super) fn tick_table_retirement(&mut self) {
        let joining = self
            .host_script
            .table_executions
            .iter()
            .any(Self::retirement_end_pending);
        if !joining {
            self.record_pass();
        } else if self.whole_deadline_expired() {
            self.deadline_exceeded = true;
            let message = self.whole_deadline_message();
            self.record_fail(&message);
        }
    }

    /// True while a ticketed Stop's end has not joined yet.
    fn retirement_end_pending(lineage: &TableExecutionLineage) -> bool {
        lineage
            .trace
            .retirement
            .as_ref()
            .is_some_and(|retirement| retirement.end.is_none())
    }

    pub(super) fn capture_table_proof_witness(&mut self) {
        if self.host_script.table_proof_witness.is_some() {
            return;
        }
        let proof = self.scenario.proof;
        let observed_value = match proof {
            Proof::Varp { id, .. } | Proof::VarpExact { id, .. } => self
                .snapshot
                .varps()
                .iter()
                .find(|varp| varp.index == id)
                .map(|varp| varp.value),
            Proof::Stat { id, .. } | Proof::StatAtMost { id, .. } if id == 16 => {
                Some(self.snapshot.runenergy())
            }
            Proof::Stat { id, .. } | Proof::StatAtMost { id, .. } => self
                .snapshot
                .stats()
                .iter()
                .find(|stat| stat.index == id)
                .map(|stat| stat.effective),
            _ => None,
        };
        self.host_script.table_proof_witness = Some(TableProofWitness {
            predicate: proof.name(),
            step_ordinal: u64::try_from(self.step)
                .unwrap_or(u64::MAX)
                .saturating_add(1),
            game_tick: self.snapshot.tick(),
            elapsed_ms: self
                .current_time()
                .saturating_duration_since(self.started)
                .as_millis()
                .min(u128::from(u64::MAX)) as u64,
            observed_value,
            tile: self.snapshot.tile().map(|(x, z, level)| [x, z, level]),
            scene_state: self.snapshot.scene_state(),
        });
    }
}
