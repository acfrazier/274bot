//! Provisioning polls for the active step.

use super::*;
use crate::native::ActionError;
use crate::quester::compile::{CompiledStep, PredicateContext, StepContext};
use crate::quester::provision::{ProvisionEvent, ProvisionPhase};
use crate::quester::select::SelectionDecision;
use std::task::Poll;

impl Quester {
    /// Poll provisioning; `true` once Ready. A bank receipt or finished
    /// acquisition re-plans on the tick it lands while the tick's event is
    /// unspent: a waiting step is polled, an idle runner plans the next trip.
    pub(super) fn poll_provision(&mut self, tick: &mut NativeTick<'_>) -> bool {
        for _ in 0..PROVISION_REPLANS {
            let provisioned = self.poll_provision_once(tick);
            if self.survival_interrupting {
                return false;
            }
            match provisioned {
                Provisioned::Ready => return true,
                Provisioned::Wait => return false,
                Provisioned::Landed => {
                    if !tick.cx.may_continue_this_tick() {
                        return false;
                    }
                    if self.step.is_some() && !self.provisioner.session_open() {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// The step provisioning prepares for: the running step, or the one
    /// selection would begin now.
    fn provisioning_step(&self, tick: &NativeTick<'_>) -> Option<&CompiledStep> {
        if self.provisioner.has_run() {
            return None;
        }
        if self.step.is_some() {
            return self.current_step();
        }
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
        match select(&self.path, self.seq_index, self.cursor, &pred) {
            SelectionDecision::Selected(selected) | SelectionDecision::Unknown(selected) => {
                Some(selected.step)
            }
            SelectionDecision::Exhausted => None,
        }
    }

    /// The incoming item plan of the step in flight, or of the next step when
    /// none runs.
    fn incoming_for(
        &self,
        next: Option<&CompiledStep>,
    ) -> Option<Arc<crate::quester::compile::incoming::StepIncoming>> {
        match self.step.as_ref() {
            Some(run) => run.incoming_capacity(),
            None => next.and_then(|step| step.incoming.as_ref()),
        }
        .map(Arc::clone)
    }

    fn poll_provision_once(&mut self, tick: &mut NativeTick<'_>) -> Provisioned {
        let next = self.provisioning_step(tick);
        let next_step_banks = next.is_some_and(|step| step.kind.as_ref() == "bank");
        let incoming = self.incoming_for(next);
        let food_plan = next.map(|step| Arc::clone(&step.plan));
        if food_plan.is_none() && !self.provisioner.has_run() && !self.provisioner.session_open() {
            return Provisioned::Ready;
        }
        let bank_phase = self.provisioner.bank_phase();
        let bank_starts = self.provisioner.bank_starts();
        let revision = self.provisioner.status_revision();
        let result = self.poll_provisioner(tick, food_plan, next_step_banks, incoming.as_deref());
        while let Some(event) = self.provisioner.take_trace_event() {
            self.trace_step_event(tick.output, event);
        }
        let started = (self.provisioner.bank_starts() != bank_starts)
            .then(|| self.provisioner.status().phase);
        let ended = bank_phase.or(started);
        self.trace_bank_events(tick, bank_trace(started, ended, &result));
        self.dirty |= self.provisioner.status_revision() != revision;
        let refused = self
            .provisioner
            .survival_supply()
            .filter(|need| food_fetch_refused(*need, &result));
        match refused {
            Some(need) => self.fall_back_to_regeneration(tick, need, &result),
            None => self.settle_provision(tick, result),
        }
    }

    /// Plans the food route and polls the provisioner once with the step's
    /// incoming items.
    fn poll_provisioner(
        &mut self,
        tick: &mut NativeTick<'_>,
        food_plan: Option<Arc<dyn crate::quester::compile::StepPlan>>,
        next_step_banks: bool,
        incoming: Option<&crate::quester::compile::incoming::StepIncoming>,
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        let return_to = food_plan
            .as_ref()
            .and_then(|plan| plan.provisioning_anchor());
        if !self.provisioner.has_run() {
            self.provisioner.set_food_plan(food_plan);
        }
        self.provisioner.set_next_step_banks(next_step_banks);
        let required_after = tick.cx.evidence();
        let mut cx = StepContext {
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
        self.provisioner.poll_with_incoming(
            &mut cx,
            &self.path.provisioning,
            self.active_loadout.as_deref(),
            self.stage.as_ref(),
            return_to,
            incoming,
        )
    }

    /// Traces the bank trip's begin and its settle or failure.
    fn trace_bank_events(
        &mut self,
        tick: &mut NativeTick<'_>,
        bank_events: [Option<(ProvisionPhase, &str)>; 2],
    ) {
        for (phase, event) in bank_events.into_iter().flatten() {
            let action = match phase {
                ProvisionPhase::Scanning => "scan",
                ProvisionPhase::Spillover => "deposit-capacity",
                ProvisionPhase::Withdrawing => "withdraw",
                ProvisionPhase::Closing => "close",
                _ => "other",
            };
            self.trace.record(
                tick.output,
                api::hostlog::Level::Info,
                format_args!(
                    "quester {}: provision bank {action} {event}",
                    self.path.id.0
                ),
            );
        }
    }

    /// Turns one provisioning poll's result into the tick's outcome.
    fn settle_provision(
        &mut self,
        tick: &mut NativeTick<'_>,
        result: Poll<Result<ProvisionEvent, ActionError>>,
    ) -> Provisioned {
        match result {
            Poll::Pending => {
                if self.provisioner.needs_progress_read() {
                    self.needs_read = true;
                    self.dirty = true;
                }
                Provisioned::Wait
            }
            Poll::Ready(Ok(ProvisionEvent::Ready)) => Provisioned::Ready,
            Poll::Ready(Ok(ProvisionEvent::BankReceipt(_))) => {
                if let Some(step) = self.step.as_mut() {
                    step.bank_scan_completed();
                }
                self.dirty = true;
                Provisioned::Landed
            }
            Poll::Ready(Ok(ProvisionEvent::Acquired)) => {
                self.dirty = true;
                Provisioned::Landed
            }
            Poll::Ready(Ok(ProvisionEvent::Blocked { item })) => {
                self.parked = true;
                let item = if self.provisioner.survival_supply_wanted() {
                    self.provisioner.want_survival_supply(None);
                    Arc::from(format!("survival supply unavailable: {item}"))
                } else {
                    item
                };
                self.record_failure(ActionError::Blocked(item));
                Provisioned::Wait
            }
            Poll::Ready(Err(
                error @ (ActionError::Blocked(_)
                | ActionError::CombatInterrupted
                | ActionError::NeedsEvidence(_)
                | ActionError::UserInput),
            )) => {
                self.parked = true;
                self.record_failure(error);
                Provisioned::Wait
            }
            Poll::Ready(Err(error)) => {
                self.provisioner.cancel();
                self.record_step_failure(error, tick);
                Provisioned::Wait
            }
        }
    }

    /// A food fetch that cannot be served (no reachable bank, shop or
    /// source, or no pack room for it) is not terminal: hit points regenerate
    /// on their own, so the park keeps waiting for them. The fetch is spent
    /// for this park so the shrinking food count does not start it again.
    fn fall_back_to_regeneration(
        &mut self,
        tick: &mut NativeTick<'_>,
        need: crate::survival::math::SurvivalNeed,
        result: &Poll<Result<ProvisionEvent, ActionError>>,
    ) -> Provisioned {
        let why = match result {
            Poll::Ready(Ok(ProvisionEvent::Blocked { item })) => item.to_string(),
            Poll::Ready(Err(error)) => error.to_string(),
            _ => String::new(),
        };
        self.provisioner.want_survival_supply(None);
        self.cancel_provisioner_for_survival();
        self.supply_settled = Some(std::mem::discriminant(&need));
        self.needs_read = true;
        self.dirty = true;
        tick.output.log(
            api::hostlog::Level::Info,
            &format!("quester survival food fetch unavailable; waiting on regeneration: {why}"),
        );
        Provisioned::Wait
    }

    pub(super) fn start_predicate_bank_scan(&mut self, tick: &mut NativeTick<'_>) {
        let required_after = tick.cx.evidence();
        {
            let mut cx = StepContext {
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
            self.provisioner
                .start_predicate_scan(&mut cx, &self.path.provisioning);
        }
        self.dirty = true;
        self.trace.record(
            tick.output,
            api::hostlog::Level::Info,
            format_args!("quester {}: provision bank scan begin", self.path.id.0),
        );
    }
}

/// The bank trip's trace lines this poll: its begin, and its settle or failure.
fn bank_trace(
    started: Option<ProvisionPhase>,
    ended: Option<ProvisionPhase>,
    result: &Poll<Result<ProvisionEvent, ActionError>>,
) -> [Option<(ProvisionPhase, &'static str)>; 2] {
    let begin = started.map(|phase| (phase, "begin"));
    let outcome = match (result, ended) {
        (Poll::Ready(Ok(ProvisionEvent::BankReceipt(_))), Some(phase)) => Some((phase, "settled")),
        (Poll::Ready(Err(_)), Some(phase)) => Some((phase, "failed")),
        _ => None,
    };
    [begin, outcome]
}

/// A survival food fetch the provisioner refused or failed. A cure fetch is
/// never here: poison outlasts regeneration, so a refused cure stays terminal.
/// Transient owner errors and the fetch's own interruptions keep their usual
/// handling.
fn food_fetch_refused(
    need: crate::survival::math::SurvivalNeed,
    result: &Poll<Result<ProvisionEvent, ActionError>>,
) -> bool {
    matches!(need, crate::survival::math::SurvivalNeed::Food { .. })
        && match result {
            Poll::Ready(Ok(ProvisionEvent::Blocked { .. })) => true,
            Poll::Ready(Err(error)) => !matches!(
                error,
                ActionError::Busy
                    | ActionError::Held
                    | ActionError::Stale
                    | ActionError::Cancelled
                    | ActionError::BudgetExhausted
                    | ActionError::CombatInterrupted
                    | ActionError::UserInput
            ),
            _ => false,
        }
}

#[cfg(test)]
#[path = "provision_tests.rs"]
mod tests;
