//! The journal owner step: one native journal read that must witness a prerequisite row.
use super::journal_trace::JournalTrace;
use super::outcome::{action_failure, failed, journal_identity};
use super::{Done, JournalAttempt, Phase, PrereqBudget, PrereqRun, JOURNAL_TIMEOUT_RETRIES};
use crate::local_state::SlotState;
use crate::native::{
    ActionContext, ActionError, ActionHandle, NativeActions, PrereqFailure, PrereqRefusal,
    PrereqStepIdentity,
};
use crate::quest_journal::{JournalMachine, JournalRequest};
use api::prereq_knowledge::{Fact, FactSource};
use api::prereq_steps::PrereqJournal;
use api::quest_progress::{EvidenceStamp, JournalRead};
use api::selected::{QuestGate, Truth};
use std::sync::Arc;
use std::task::Poll;

/// The owner of one journal read: its handle and the retry budget left.
pub(super) struct JournalOwner {
    handle: Option<ActionHandle<JournalMachine>>,
    retries_left: u8,
    retry_after: Option<u64>,
}

impl JournalOwner {
    pub(super) fn new() -> Self {
        Self {
            handle: None,
            retries_left: JOURNAL_TIMEOUT_RETRIES,
            retry_after: None,
        }
    }
    pub(super) fn revoker(&self) -> Option<crate::native::ActionRevoker> {
        self.handle.as_ref().map(ActionHandle::revoker)
    }
    pub(super) fn attempt(&self) -> JournalAttempt {
        JournalAttempt {
            attempts_started: JOURNAL_TIMEOUT_RETRIES - self.retries_left
                + u8::from(self.handle.is_some()),
            owner_active: self.handle.as_ref().is_some_and(journal_owner_active),
            retry_after: self.retry_after,
        }
    }
}

/// What one turn of the journal owner decided before the read completed.
enum JournalTurn {
    Pending,
    /// The owner never began: the phase stays a journal owner, as before.
    Unbegun(PrereqRefusal),
    Finished(Result<JournalRead, PrereqRefusal>),
}

impl PrereqRun {
    pub(super) fn poll_journal(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        state: Option<&SlotState>,
        budget: &mut PrereqBudget,
        ordinal: u16,
        journal: &PrereqJournal,
    ) -> Poll<Result<Done, PrereqRefusal>> {
        let step = journal_identity(journal);
        let floor = *self.required_after.get_or_insert(cx.evidence());
        if matches!(self.phase, Phase::Resolve) {
            if !budget.row(ordinal) {
                return Poll::Ready(Err(PrereqRefusal::StepRepeated {
                    gate: self.gate.gate.clone(),
                }));
            }
            self.phase = Phase::Journal(JournalOwner::new());
        }
        let Phase::Journal(owner) = &mut self.phase else {
            return Poll::Ready(Err(PrereqRefusal::StepUnwitnessed { step }));
        };
        match journal_turn(
            actions,
            cx,
            journal,
            step.clone(),
            owner,
            &mut self.journal_trace,
        ) {
            JournalTurn::Pending => Poll::Pending,
            JournalTurn::Unbegun(refusal) => Poll::Ready(Err(refusal)),
            JournalTurn::Finished(result) => {
                self.phase = Phase::Complete;
                match result {
                    Ok(read) if !journal_meets_floor(&read, journal, floor, cx.evidence()) => {
                        Poll::Ready(Err(PrereqRefusal::StepUnwitnessed { step }))
                    }
                    Ok(read) => {
                        Poll::Ready(self.witness_journal(state, ordinal, journal, step, &read))
                    }
                    Err(refusal) => Poll::Ready(Err(refusal)),
                }
            }
        }
    }

    /// The read's rule must be the one unique match, and the window must decide.
    fn witness_journal(
        &self,
        state: Option<&SlotState>,
        ordinal: u16,
        journal: &PrereqJournal,
        step: PrereqStepIdentity,
        read: &JournalRead,
    ) -> Result<Done, PrereqRefusal> {
        let text = crate::quester::progress::normalize_journal(&read.lines);
        let mut matched = journal
            .rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| rule.matches(&text));
        let Some((line, rule)) = matched.next() else {
            return Err(PrereqRefusal::StepUnwitnessed { step });
        };
        if matched.next().is_some() {
            return Err(PrereqRefusal::StepUnwitnessed { step });
        }
        let after = journal
            .after
            .iter()
            .find(|after| after.proves == rule.proves)
            .expect("journal preservation was validated")
            .after;
        if let Some(state) = state {
            state.record_prereq_fact(Fact {
                quest: journal.establishes.quest.clone(),
                signal: journal.establishes.signal.clone(),
                possible: rule.proves,
                after,
                refused: None,
                source: FactSource::Page {
                    row: ordinal,
                    line: u16::try_from(line).expect("journal rule count was checked"),
                },
                observed: read.acquired,
            });
        }
        let (QuestGate::Window(window) | QuestGate::WindowOrComplete(window)) = &self.gate.gate
        else {
            return Err(PrereqRefusal::StepUnwitnessed { step });
        };
        if window.values.test(&rule.proves) == Truth::True {
            Ok(Done {
                crossed: false,
                witnessed: Some(read.acquired),
            })
        } else {
            Err(PrereqRefusal::PreconditionMissing {
                step,
                missing: crate::native::PrereqMissing::Quest(self.gate.gate.clone()),
            })
        }
    }
}

/// One turn of the owner: honour the retry tick, begin the read if needed, then poll it.
fn journal_turn(
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
    journal: &PrereqJournal,
    step: PrereqStepIdentity,
    owner: &mut JournalOwner,
    trace: &mut JournalTrace,
) -> JournalTurn {
    if owner
        .retry_after
        .is_some_and(|tick| cx.evidence().tick <= tick)
    {
        return JournalTurn::Pending;
    }
    if owner.handle.is_none() {
        if let Some(turn) = begin_journal(actions, cx, journal, step.clone(), owner, trace) {
            return turn;
        }
    }
    match actions.poll(owner.handle.as_ref().expect("journal owner"), cx) {
        Poll::Pending => JournalTurn::Pending,
        Poll::Ready(Err(ActionError::Failed(reason)))
            if reason.as_ref() == "journal modal timeout" && owner.retries_left > 0 =>
        {
            trace.failed(cx.evidence().tick, || {
                Arc::<str>::from(ActionError::Failed(Arc::clone(&reason)).to_string())
            });
            owner.retries_left -= 1;
            owner.handle = None;
            owner.retry_after = Some(cx.evidence().tick);
            JournalTurn::Pending
        }
        Poll::Ready(Err(error)) => {
            trace.failed(cx.evidence().tick, || Arc::from(error.to_string()));
            JournalTurn::Finished(Err(failed(step, action_failure(error))))
        }
        Poll::Ready(Ok(read)) => {
            trace.succeeded(cx.evidence().tick);
            JournalTurn::Finished(Ok(read))
        }
    }
}

/// Begin the owner's read; `None` once it is owned, otherwise the turn to report.
fn begin_journal(
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
    journal: &PrereqJournal,
    step: PrereqStepIdentity,
    owner: &mut JournalOwner,
    trace: &mut JournalTrace,
) -> Option<JournalTurn> {
    if !cx.may_begin_this_tick() {
        return Some(JournalTurn::Pending);
    }
    let data = api::game_data::for_revision(cx.revision()).expect("catalog revision was validated");
    let Some(facts) = data.try_quests() else {
        return Some(JournalTurn::Unbegun(failed(
            step,
            PrereqFailure::Action(Arc::from("journal facts are not prepared")),
        )));
    };
    match actions.begin::<JournalMachine>(
        JournalRequest {
            quest: journal.quest.clone(),
            facts,
            modal_close: crate::interact::ModalCloseCapability::none(),
        },
        cx,
    ) {
        Ok(read) => {
            trace.started(cx.evidence().tick);
            owner.handle = Some(read);
            None
        }
        Err(ActionError::BudgetExhausted) => Some(JournalTurn::Pending),
        Err(error) => {
            trace.started(cx.evidence().tick);
            trace.failed(cx.evidence().tick, || Arc::from(error.to_string()));
            Some(JournalTurn::Unbegun(failed(step, action_failure(error))))
        }
    }
}

/// The read must answer this quest, after the walk's floor, and be causally observed now.
fn journal_meets_floor(
    read: &JournalRead,
    journal: &PrereqJournal,
    floor: EvidenceStamp,
    now: EvidenceStamp,
) -> bool {
    read.quest == journal.quest
        && read.acquired.meets(floor)
        && read.closed.meets(read.acquired)
        && now.meets(read.closed)
}

fn journal_owner_active(handle: &ActionHandle<JournalMachine>) -> bool {
    handle.inspect(|_| ()).is_some()
}
