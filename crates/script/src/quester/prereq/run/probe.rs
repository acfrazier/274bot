//! The crossing probe: approach a crossing's op, click it, and read the pass or refusal it leaves.
use super::chat::{ChatDone, ChatDrive};
use super::outcome::{action_failure, action_refusal, approach_refusal, failed, record};
use super::page::chat_open;
use super::wait::{wait_log, TickWait};
use super::{
    Done, Phase, PrereqBudget, PrereqRun, RepairWalk, StepOutcome, OP_TICKS, SEND_SLACK_TICKS,
};
use crate::local_state::SlotState;
use crate::native::walk::Walk;
use crate::native::{
    ActionContext, ActionError, ActionHandle, NativeActions, PrereqFailure, PrereqMissing,
    PrereqRefusal, PrereqWaitName, WalkEnd, WalkGoals, WalkRequest,
};
use crate::quester::families::{reach, InteractRun};
use api::prereq_knowledge::FactSource;
use api::prereq_steps::{CrossingId, PrereqCrossing, PrereqStep, RefusalThen};
use api::selected::InclusiveRange;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;

/// What the probe's reply decided for the step loop.
enum ProbeReply {
    Finish(StepOutcome),
    Page,
    Keep(TickWait),
}

/// Which crossings a probe approach may settle on, from its takeoff candidates.
#[derive(Clone, Copy)]
enum Candidates {
    /// One bound takeoff, with no alternatives.
    Single,
    /// Authored alternatives, with no candidate walk in flight yet.
    Unwalked,
    /// Authored alternatives, with a candidate walk in flight.
    Walking,
}

impl Candidates {
    /// The candidate set of a probe approach: alternatives settle only before a walk is in flight.
    fn of(alternatives: bool, handle: &Option<ActionHandle<Walk>>) -> Self {
        match (alternatives, handle.is_none()) {
            (false, _) => Self::Single,
            (true, true) => Self::Unwalked,
            (true, false) => Self::Walking,
        }
    }
}

impl PrereqRun {
    pub(super) fn step_probe_approach(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        budget: &mut PrereqBudget,
        repair: RepairWalk<'_>,
        row: &PrereqStep,
        mut handle: Option<ActionHandle<Walk>>,
    ) -> StepOutcome {
        if budget.probes >= 2 {
            return self.unacknowledged(row);
        }
        let alternatives = self.depth > 0
            && row
                .crossings
                .iter()
                .any(|entry| entry.crossing.takeoff != self.gate.crossing.takeoff);
        let here = cx.snapshot().here().map(|here| here.value);
        // Settle an in-flight candidate walk before binding its receipt goal.
        let candidates = Candidates::of(alternatives, &handle);
        let settled = self.settled_crossing(row, here, candidates);
        if let Some(crossing) = settled {
            drop(handle);
            return self.enter_probe(cx, budget, row, crossing);
        }
        if handle.is_none() {
            handle = match self.begin_probe_walk(actions, cx, repair, row, alternatives) {
                Ok(walk) => Some(walk),
                Err(outcome) => return outcome,
            };
        }
        match actions.poll(handle.as_ref().expect("probe approach owner"), cx) {
            Poll::Pending => {
                self.phase = Phase::ProbeApproach(handle);
                StepOutcome::Pending
            }
            Poll::Ready(Ok(receipt)) if receipt.end == WalkEnd::Arrived => {
                self.arrived_probe(row, alternatives, receipt.goal)
            }
            Poll::Ready(Ok(receipt)) => {
                StepOutcome::Ready(Err(approach_refusal(self.step(row), receipt.end)))
            }
            Poll::Ready(Err(error)) => {
                StepOutcome::Ready(Err(action_refusal(self.step(row), error)))
            }
        }
    }

    /// The crossing this turn settles without a walk: the one under the tile, or the bound one.
    fn settled_crossing<'r>(
        &self,
        row: &'r PrereqStep,
        here: Option<WorldTile>,
        candidates: Candidates,
    ) -> Option<&'r PrereqCrossing> {
        match (candidates, here) {
            (Candidates::Unwalked, Some(here)) => row
                .crossings
                .iter()
                .find(|entry| entry.crossing.takeoff == here),
            (Candidates::Unwalked | Candidates::Walking, _) => None,
            (Candidates::Single, Some(here)) if here == self.gate.crossing.takeoff => row
                .crossing(&self.gate.crossing)
                .map(|(_, crossing)| crossing),
            (Candidates::Single, _) => None,
        }
    }

    /// Bind the chosen crossing and start the probe on it.
    fn enter_probe(
        &mut self,
        cx: &ActionContext<'_>,
        budget: &mut PrereqBudget,
        row: &PrereqStep,
        crossing: &PrereqCrossing,
    ) -> StepOutcome {
        self.gate.crossing = crossing.crossing;
        let Some((tile, op)) = probe_target(cx, &self.gate.crossing) else {
            return StepOutcome::Ready(Err(failed(
                self.step(row),
                PrereqFailure::Action(
                    "the crossing loc or its authored option was not observed".into(),
                ),
            )));
        };
        budget.probes += 1;
        self.phase = Phase::Probe {
            run: Box::new(InteractRun::prereq_probe(&self.gate.crossing, tile, op)),
            wait: None,
        };
        StepOutcome::Continue
    }

    /// Start the walk to the probe's takeoff, or to any authored takeoff when there are alternatives.
    fn begin_probe_walk(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        repair: RepairWalk<'_>,
        row: &PrereqStep,
        alternatives: bool,
    ) -> Result<ActionHandle<Walk>, StepOutcome> {
        if !cx.may_begin_this_tick() {
            self.phase = Phase::ProbeApproach(None);
            return Err(StepOutcome::Pending);
        }
        let request = match self.probe_walk_request(repair, row, alternatives, cx) {
            Ok(request) => request,
            Err(refusal) => return Err(StepOutcome::Ready(Err(refusal))),
        };
        match actions.begin::<Walk>(request, cx) {
            Ok(walk) => Ok(walk),
            Err(ActionError::BudgetExhausted) => {
                self.phase = Phase::ProbeApproach(None);
                Err(StepOutcome::Pending)
            }
            Err(error) => Err(StepOutcome::Ready(Err(action_refusal(
                self.step(row),
                error,
            )))),
        }
    }

    fn probe_walk_request(
        &self,
        repair: RepairWalk<'_>,
        row: &PrereqStep,
        alternatives: bool,
        cx: &ActionContext<'_>,
    ) -> Result<WalkRequest, PrereqRefusal> {
        if !alternatives {
            return Ok(repair.request(self.gate.crossing.takeoff, 0, cx.evidence()));
        }
        let mut goals = Vec::with_capacity(row.crossings.len());
        goals.extend(
            row.crossings
                .iter()
                .map(|crossing| crossing.crossing.takeoff),
        );
        let goals = WalkGoals::new(goals).map_err(|error| {
            failed(
                self.step(row),
                action_failure(ActionError::WalkGoals(error)),
            )
        })?;
        Ok(repair.request_goals(self.gate.crossing.takeoff, goals, cx.evidence()))
    }

    /// A candidate walk that arrived fixes the crossing to the goal it reported.
    fn arrived_probe(
        &mut self,
        row: &PrereqStep,
        alternatives: bool,
        goal: Option<WorldTile>,
    ) -> StepOutcome {
        if alternatives {
            let Some(goal) = goal else {
                return StepOutcome::Ready(Err(failed(
                    self.step(row),
                    PrereqFailure::Action(
                        "candidate walk arrived without reporting its chosen goal".into(),
                    ),
                )));
            };
            let Some(crossing) = row
                .crossings
                .iter()
                .find(|entry| entry.crossing.takeoff == goal)
            else {
                return StepOutcome::Ready(Err(failed(
                    self.step(row),
                    PrereqFailure::Action(
                        "candidate walk selected a tile outside the prerequisite row".into(),
                    ),
                )));
            };
            self.gate.crossing = crossing.crossing;
        }
        self.phase = Phase::ProbeApproach(None);
        StepOutcome::Continue
    }

    pub(super) fn step_probe(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        state: Option<&SlotState>,
        row: &PrereqStep,
        mut run: Box<InteractRun>,
        wait: Option<TickWait>,
    ) -> StepOutcome {
        let (_, crossing) = row
            .crossing(&self.gate.crossing)
            .expect("resolved crossing");
        let current = match wait {
            Some(wait) => wait,
            None => match self.click_probe(actions, cx, row, &mut run, crossing) {
                Poll::Ready(Ok(wait)) => wait,
                Poll::Ready(Err(refusal)) => return StepOutcome::Ready(Err(refusal)),
                Poll::Pending => {
                    self.phase = Phase::Probe { run, wait: None };
                    return StepOutcome::Pending;
                }
            },
        };
        let sent = match self.probe_send(cx, row, &run, current) {
            Ok(sent) => sent,
            Err(outcome) => return outcome,
        };
        match self.probe_reply(cx, state, row, crossing, sent) {
            ProbeReply::Finish(outcome) => outcome,
            ProbeReply::Page => {
                drop(run);
                self.begin_probe_page(actions, cx, row)
            }
            // Movement alone is not pass evidence; retain its initial tile watermark.
            ProbeReply::Keep(current) => {
                self.phase = Phase::Probe {
                    run,
                    wait: Some(current),
                };
                StepOutcome::Pending
            }
        }
    }

    fn click_probe(
        &self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        row: &PrereqStep,
        run: &mut InteractRun,
        crossing: &PrereqCrossing,
    ) -> Poll<Result<TickWait, PrereqRefusal>> {
        match run.poll_prereq_click(actions, cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(action_refusal(self.step(row), error))),
            Poll::Ready(Ok(())) => Poll::Ready(Ok(TickWait::new(
                cx,
                OP_TICKS
                    .saturating_add(crossing.delay.ticks)
                    .saturating_add(SEND_SLACK_TICKS),
            )
            .started(PrereqWaitName::W2))),
        }
    }

    /// Read the probe's send receipt; the bool says whether the send was accepted and observed.
    fn probe_send(
        &self,
        cx: &mut ActionContext<'_>,
        row: &PrereqStep,
        run: &InteractRun,
        mut current: TickWait,
    ) -> Result<(TickWait, bool), StepOutcome> {
        let Some((_, receipt)) = run.prereq_send(cx) else {
            return Err(self.unacknowledged(row));
        };
        let Some(receipt) = receipt else {
            return Ok((current, false));
        };
        if !receipt.accepted {
            return Err(self.unacknowledged(row));
        }
        current.since = receipt.evidence.tick;
        current.chat_mark = receipt.chat_since;
        Ok((current, cx.evidence().tick > receipt.evidence.tick))
    }

    fn probe_reply(
        &self,
        cx: &ActionContext<'_>,
        state: Option<&SlotState>,
        row: &PrereqStep,
        crossing: &PrereqCrossing,
        (current, accepted): (TickWait, bool),
    ) -> ProbeReply {
        if accepted {
            if let Some(reply) = self.probe_acknowledged(cx, state, row, crossing, current) {
                return reply;
            }
        }
        if current.spent(cx.evidence().tick) {
            wait_log(
                PrereqWaitName::W2,
                current,
                cx.evidence().tick,
                "unacknowledged",
            );
            return ProbeReply::Finish(self.unacknowledged(row));
        }
        ProbeReply::Keep(current)
    }

    /// An accepted probe that shows its pass, a wrong direction, a refusal or a page.
    fn probe_acknowledged(
        &self,
        cx: &ActionContext<'_>,
        state: Option<&SlotState>,
        row: &PrereqStep,
        crossing: &PrereqCrossing,
        current: TickWait,
    ) -> Option<ProbeReply> {
        let message = |text: &str| reach::saw_game_message(cx, current.chat_mark, text);
        if message(&crossing.pass.message)
            && cx
                .snapshot()
                .here()
                .is_some_and(|here| here.value == crossing.pass.landing)
        {
            return Some(ProbeReply::Finish(self.pass_reply(
                state,
                row,
                crossing.pass.proves,
                cx,
                current,
            )));
        }
        if let Some(other) = row.crossings.iter().find(|other| {
            other.pass.message != crossing.pass.message && message(&other.pass.message)
        }) {
            return Some(ProbeReply::Finish(
                self.direction_refusal(state, row, crossing, other, cx),
            ));
        }
        if reach::saw_cant_reach(cx, current.chat_mark) {
            return Some(ProbeReply::Finish(self.unacknowledged(row)));
        }
        if current.changed(cx) && chat_open(cx) {
            wait_log(PrereqWaitName::W2, current, cx.evidence().tick, "page");
            return Some(ProbeReply::Page);
        }
        None
    }

    /// The probe landed on its pass: record the crossing as passed and finish the step.
    fn pass_reply(
        &self,
        state: Option<&SlotState>,
        row: &PrereqStep,
        proves: InclusiveRange,
        cx: &ActionContext<'_>,
        current: TickWait,
    ) -> StepOutcome {
        self.record_crossing(state, row, proves, cx);
        wait_log(PrereqWaitName::W2, current, cx.evidence().tick, "pass");
        StepOutcome::Ready(Ok(Done { crossed: true }))
    }

    /// The probe reached another authored crossing's pass: record it and refuse this direction.
    fn direction_refusal(
        &self,
        state: Option<&SlotState>,
        row: &PrereqStep,
        crossing: &PrereqCrossing,
        other: &PrereqCrossing,
        cx: &ActionContext<'_>,
    ) -> StepOutcome {
        self.record_crossing(state, row, other.pass.proves, cx);
        StepOutcome::Ready(Err(failed(
            self.step(row),
            PrereqFailure::ProbeDirection {
                expected: Arc::clone(&crossing.pass.message),
                seen: Arc::clone(&other.pass.message),
            },
        )))
    }

    /// A pass witnessed on this crossing's op, recorded as a crossing fact.
    fn record_crossing(
        &self,
        state: Option<&SlotState>,
        row: &PrereqStep,
        proves: InclusiveRange,
        cx: &ActionContext<'_>,
    ) {
        record(
            state,
            row,
            proves,
            None,
            FactSource::Crossing {
                loc_id: self.gate.crossing.loc_id,
                option: self.gate.crossing.option,
                passed: true,
            },
            cx.evidence(),
        );
    }

    fn begin_probe_page(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        row: &PrereqStep,
    ) -> StepOutcome {
        match ChatDrive::begin(actions, cx, row, true) {
            Ok(drive) => {
                self.phase = Phase::ProbeDrain(drive);
                StepOutcome::Continue
            }
            Err(ActionError::BudgetExhausted) => {
                // The op was accepted; never click it again on a transition limit.
                self.phase = Phase::ProbeDrain(ChatDrive::unstarted(true));
                StepOutcome::Pending
            }
            Err(error) => StepOutcome::Ready(Err(action_refusal(self.step(row), error))),
        }
    }

    fn unacknowledged(&self, row: &PrereqStep) -> StepOutcome {
        StepOutcome::Ready(Err(failed(
            self.step(row),
            PrereqFailure::ProbeUnacknowledged,
        )))
    }

    pub(super) fn step_probe_drain(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        state: Option<&SlotState>,
        row: &PrereqStep,
        ordinal: u16,
        mut drive: ChatDrive,
    ) -> StepOutcome {
        match drive.poll(actions, cx, state, row, ordinal, &self.gate.gate) {
            Poll::Pending => {
                self.phase = Phase::ProbeDrain(drive);
                StepOutcome::Pending
            }
            Poll::Ready(Err(why)) => StepOutcome::Ready(Err(failed(self.step(row), why))),
            Poll::Ready(Ok(ChatDone::Drained {
                refusal: Some(index),
                ..
            })) => match &row.probe.refuse[index].then {
                RefusalThen::Talk => {
                    self.phase = Phase::Preconditions(0);
                    StepOutcome::Continue
                }
                RefusalThen::Precondition(gate) => {
                    StepOutcome::Ready(Err(PrereqRefusal::PreconditionMissing {
                        step: self.step(row),
                        missing: PrereqMissing::Quest(gate.clone()),
                    }))
                }
            },
            Poll::Ready(Ok(_)) => StepOutcome::Ready(Err(PrereqRefusal::StepUnwitnessed {
                step: self.step(row),
            })),
        }
    }
}

fn probe_target(cx: &ActionContext<'_>, crossing: &CrossingId) -> Option<(WorldTile, Arc<str>)> {
    let option = usize::from(crossing.option.checked_sub(1)?);
    let locs = cx.snapshot().locs()?;
    locs.value
        .iter()
        .find(|loc| loc.id == crossing.loc_id && loc.tile == crossing.at)
        .and_then(|loc| Some((loc.tile, Arc::from(loc.actions.get(option)?.as_deref()?))))
}
