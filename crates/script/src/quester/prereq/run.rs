//! Content-witnessed prerequisite execution under the existing native owners.
use self::admission::gate_matches_refusal;
use self::chat::ChatDrive;
use self::close::ClosePage;
use self::journal::JournalOwner;
use self::journal_trace::JournalTrace;
use self::outcome::{failed, journal_identity, step_identity};
use self::wait::TickWait;
use crate::local_state::SlotState;
use crate::native::walk::Walk;
use crate::native::{
    ActionContext, ActionError, ActionHandle, NativeActions, PrereqAllow, PrereqFailure,
    PrereqRefusal, PrereqStepIdentity,
};
use crate::quester::families::InteractRun;
use api::prereq_knowledge::RefusalObservation;
use api::prereq_steps::{ActionableGate, PrereqCatalog, PrereqStep};
use api::quest_progress::{EvidenceProvider, EvidenceStamp};
use std::sync::Arc;
use std::task::Poll;

pub use self::budget::PrereqBudget;
pub(super) use self::journal_refresh::{FreshJournal, JournalRefresh};
pub(crate) use self::repair::RepairWalk;

mod admission;
mod approach;
mod budget;
mod chat;
mod chat_poll;
mod close;
mod journal;
mod journal_refresh;
mod journal_trace;
mod outcome;
mod page;
mod probe;
mod repair;
mod talk;
mod wait;

// Engine: OpLocHandler.ts:52-56, Player.ts:1287-1295 (one stationary op cycle).
pub(crate) const OP_TICKS: u16 = 1;
// Content: chat.rs2:269-279,323-332; engine: ResumePauseButtonHandler.ts:7-13.
pub(crate) const PAGE_TICKS: u16 = 1;
// Engine: PathingEntity.ts:135-151, World.ts:367,378 (leash plus NPC movement).
pub(crate) const NPC_STEP_TICKS: u16 = 2;
pub(crate) const SEND_SLACK_TICKS: u16 = 2;
// One retry covers the host run-press race after a journal modal timeout.
// The host run-on latch remains set until energy reaches 0 or the session changes.
// quest_journal.rs2:1-55 has no delay. Retry only on the next observed tick
// after the reader's five-tick window, never again within that same tick.
const JOURNAL_TIMEOUT_RETRIES: u8 = 1;
// A Talk the engine cancels ("I can't reach that!", Player.ts:1292-1295) is not a
// slow page: the engine clears the interaction in the cycle after the send, so
// waiting longer cannot recover it. The runner reads both tiles again on a later
// observed tick (Drezel starts a wander on one tick in eight, Npc.ts:723, range 5,
// NpcType.ts:101,110; the wait of a cancelled Talk ends after one tick), walks to
// the NPC if it is more than two tiles away, and sends the Talk again. A
// re-approach that ends while the NPC is not ready to talk is a failed attempt
// of the same budget. The budget is per conversation (one `ChatDrive`): the
// first attempt and three more, so at most four Talks per conversation.
// `PrereqBudget::talks` counts the conversation once, so a later conversation of
// the same step starts a new count. An allowance, not a content guarantee. Then
// the step fails with the last failure's detail (`PrereqFailure::TalkUnreachable`).
const TALK_REACH_RETRIES: u8 = 3;

pub enum RunEntry {
    NeedsStep,
    GateRefused(Arc<RefusalObservation>),
}
pub struct Done {
    pub crossed: bool,
    /// The stamp of the journal read that witnessed the gate. A reissued walk
    /// tests the recorded fact at this floor: past it, the session memory only
    /// keeps the range preserved after the read, which may straddle the window.
    pub witnessed: Option<EvidenceStamp>,
}

/// A read-only view for live proof receipts; no history is retained by the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JournalAttempt {
    /// Journal owners that began, including an owner that timed out.
    pub attempts_started: u8,
    pub owner_active: bool,
    /// The observed tick of the retryable timeout, if one occurred.
    pub retry_after: Option<u64>,
}

enum Phase {
    Resolve,
    Journal(JournalOwner),
    ProbeApproach(Option<ActionHandle<Walk>>),
    Probe {
        run: Box<InteractRun>,
        wait: Option<TickWait>,
    },
    ProbeDrain(ChatDrive),
    Preconditions(usize),
    Child {
        run: Box<PrereqRun>,
        next: usize,
    },
    Approach(Option<ActionHandle<Walk>>),
    TalkStart,
    Talk(ChatDrive),
    CloseStart(CloseResult),
    Close {
        handle: ActionHandle<ClosePage>,
        result: CloseResult,
    },
    Complete,
}
pub(super) enum CloseResult {
    Done,
    Refusal(PrereqRefusal),
}

pub struct PrereqRun {
    gate: ActionableGate,
    entry: RunEntry,
    allow: PrereqAllow,
    catalog: Option<Arc<PrereqCatalog>>,
    phase: Phase,
    depth: u8,
    repeats_left: Option<u8>,
    required_after: Option<EvidenceStamp>,
    explicit: Option<Arc<dyn EvidenceProvider>>,
    journal_trace: JournalTrace,
}
/// Control-flow decision for one phase of [`PrereqRun::poll_with_walk`].
pub(super) enum StepOutcome {
    Continue,
    Pending,
    Ready(Result<Done, PrereqRefusal>),
}

/// The catalog row a step poll works on, with the catalog that owns it.
#[derive(Clone, Copy)]
struct RowAt<'a> {
    catalog: &'a Arc<PrereqCatalog>,
    ordinal: u16,
    row: &'a PrereqStep,
}

impl PrereqRun {
    pub fn begin(gate: ActionableGate, entry: RunEntry, allow: PrereqAllow) -> Self {
        Self {
            gate,
            entry,
            allow,
            catalog: None,
            phase: Phase::Resolve,
            depth: 0,
            repeats_left: None,
            required_after: None,
            explicit: None,
            journal_trace: JournalTrace::default(),
        }
    }
    pub fn with_evidence(mut self, evidence: Option<Arc<dyn EvidenceProvider>>) -> Self {
        self.explicit = evidence;
        self
    }

    /// Return the bounded journal-attempt trace used by test receipts.
    #[cfg(feature = "test-hooks")]
    pub fn journal_attempts(
        &self,
    ) -> impl Iterator<Item = (u8, u64, Option<u64>, Option<&str>)> + '_ {
        self.journal_trace.receipts()
    }
    pub fn first_supported(
        gates: &[ActionableGate],
        entry: &RunEntry,
        cx: &ActionContext<'_>,
    ) -> Option<ActionableGate> {
        let catalog = catalog(cx)?;
        match entry {
            RunEntry::NeedsStep => gates
                .iter()
                .find(|gate| {
                    catalog.for_journal(&gate.gate).is_some()
                        || catalog.for_gate(&gate.gate, &gate.crossing).is_some()
                })
                .cloned(),
            RunEntry::GateRefused(observation) => {
                let (_, crossing) =
                    catalog.reference(observation.matched.row, observation.matched.entry)?;
                if crossing.crossing != observation.crossing {
                    return None;
                }
                gates
                    .iter()
                    .find(|gate| gate_matches_refusal(gate, observation, &catalog))
                    .cloned()
            }
        }
    }
    pub fn identity(
        gate: &ActionableGate,
        cx: &ActionContext<'_>,
    ) -> Result<PrereqStepIdentity, ActionError> {
        let catalog = catalog(cx).ok_or_else(|| {
            ActionError::Unavailable("prerequisite facts are not prepared".into())
        })?;
        if let Some((_, journal)) = catalog.for_journal(&gate.gate) {
            return Ok(journal_identity(journal));
        }
        let (_, row) = catalog
            .for_gate(&gate.gate, &gate.crossing)
            .ok_or_else(|| ActionError::Unavailable("no matching prerequisite row".into()))?;
        Ok(step_identity(row))
    }
    pub fn walk_handle(&self) -> Option<&ActionHandle<Walk>> {
        match &self.phase {
            Phase::ProbeApproach(handle) | Phase::Approach(handle) => handle.as_ref(),
            Phase::Child { run, .. } => run.walk_handle(),
            _ => None,
        }
    }
    /// Observe this run's journal attempt without changing its owner or budget.
    pub fn journal_attempt(&self) -> Option<JournalAttempt> {
        let Phase::Journal(owner) = &self.phase else {
            return None;
        };
        Some(owner.attempt())
    }
    fn step(&self, row: &PrereqStep) -> PrereqStepIdentity {
        step_identity(row)
    }

    pub(crate) fn revoker(&self) -> Option<crate::native::ActionRevoker> {
        match &self.phase {
            Phase::ProbeApproach(handle) | Phase::Approach(handle) => {
                handle.as_ref().map(ActionHandle::revoker)
            }
            Phase::Probe { run, .. } => run.prereq_revoker(),
            Phase::ProbeDrain(drive) | Phase::Talk(drive) => {
                drive.handle.as_ref().map(ActionHandle::revoker)
            }
            Phase::Child { run, .. } => run.revoker(),
            Phase::Close { handle, .. } => Some(handle.revoker()),
            Phase::Journal(owner) => owner.revoker(),
            _ => None,
        }
    }

    pub fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        state: Option<&SlotState>,
        budget: &mut PrereqBudget,
    ) -> Poll<Result<Done, PrereqRefusal>> {
        self.poll_with_walk(actions, cx, state, budget, RepairWalk::default())
    }

    pub(crate) fn poll_with_walk(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        state: Option<&SlotState>,
        budget: &mut PrereqBudget,
        repair: RepairWalk<'_>,
    ) -> Poll<Result<Done, PrereqRefusal>> {
        if !cx.eligible() {
            return Poll::Pending;
        }
        if self.catalog.is_none() {
            self.catalog = catalog(cx);
        }
        let Some(catalog) = self.catalog.as_ref().cloned() else {
            return Poll::Ready(Err(self.no_row()));
        };
        if let Some((ordinal, journal)) = catalog.for_journal(&self.gate.gate) {
            return self.poll_journal(actions, cx, state, budget, ordinal, journal);
        }
        let Some((ordinal, row)) = catalog.for_gate(&self.gate.gate, &self.gate.crossing) else {
            return Poll::Ready(Err(self.no_row()));
        };
        self.required_after.get_or_insert(cx.evidence());
        self.run_steps(
            actions,
            cx,
            state,
            budget,
            repair,
            RowAt {
                catalog: &catalog,
                ordinal,
                row,
            },
        )
    }

    fn no_row(&self) -> PrereqRefusal {
        PrereqRefusal::NoRow {
            gate: self.gate.gate.clone(),
        }
    }

    fn run_steps(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        state: Option<&SlotState>,
        budget: &mut PrereqBudget,
        repair: RepairWalk<'_>,
        at: RowAt<'_>,
    ) -> Poll<Result<Done, PrereqRefusal>> {
        loop {
            match self.step_next(actions, cx, state, budget, repair, at) {
                StepOutcome::Continue => continue,
                StepOutcome::Pending => return Poll::Pending,
                StepOutcome::Ready(result) => return Poll::Ready(result),
            }
        }
    }

    fn step_next(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        state: Option<&SlotState>,
        budget: &mut PrereqBudget,
        repair: RepairWalk<'_>,
        at: RowAt<'_>,
    ) -> StepOutcome {
        let RowAt {
            catalog,
            ordinal,
            row,
        } = at;
        let phase = std::mem::replace(&mut self.phase, Phase::Complete);
        match phase {
            Phase::Resolve => self.step_resolve(budget, ordinal, row),
            Phase::ProbeApproach(handle) => {
                self.step_probe_approach(actions, cx, budget, repair, row, handle)
            }
            Phase::Probe { run, wait } => self.step_probe(actions, cx, state, row, run, wait),
            Phase::ProbeDrain(drive) => {
                self.step_probe_drain(actions, cx, state, row, ordinal, drive)
            }
            Phase::Preconditions(index) => self.step_preconditions(cx, state, catalog, row, index),
            Phase::Child { mut run, next } => {
                let polled = run.poll_with_walk(actions, cx, state, budget, repair);
                self.child_outcome(run, next, polled)
            }
            Phase::Approach(handle) => self.step_approach(actions, cx, repair, row, handle),
            other => self.step_late(
                actions,
                cx,
                state,
                budget,
                RowAt {
                    catalog,
                    ordinal,
                    row,
                },
                other,
            ),
        }
    }

    /// The phases after the approach: talking, closing and the terminal states.
    fn step_late(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        state: Option<&SlotState>,
        budget: &mut PrereqBudget,
        at: RowAt<'_>,
        phase: Phase,
    ) -> StepOutcome {
        let RowAt { ordinal, row, .. } = at;
        match phase {
            Phase::TalkStart => self.step_talk_start(actions, cx, budget, row),
            Phase::Talk(drive) => self.step_talk(actions, cx, state, row, ordinal, drive),
            Phase::CloseStart(result) => self.step_close_start(actions, cx, row, result),
            Phase::Close { handle, result } => self.step_close(actions, cx, row, handle, result),
            Phase::Journal(_) => StepOutcome::Ready(Err(PrereqRefusal::StepUnwitnessed {
                step: self.step(row),
            })),
            _ => StepOutcome::Ready(Err(failed(
                self.step(row),
                PrereqFailure::Action("prerequisite was already completed".into()),
            ))),
        }
    }

    fn child_outcome(
        &mut self,
        run: Box<PrereqRun>,
        next: usize,
        polled: Poll<Result<Done, PrereqRefusal>>,
    ) -> StepOutcome {
        match polled {
            Poll::Pending => {
                self.phase = Phase::Child { run, next };
                StepOutcome::Pending
            }
            Poll::Ready(Err(refusal)) => StepOutcome::Ready(Err(refusal)),
            Poll::Ready(Ok(_)) => {
                self.phase = Phase::Preconditions(next);
                StepOutcome::Continue
            }
        }
    }
}

fn catalog(cx: &ActionContext<'_>) -> Option<Arc<PrereqCatalog>> {
    api::game_data::for_revision(cx.revision())
        .ok()?
        .try_prereq_steps()
}
