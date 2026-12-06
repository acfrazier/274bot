//! Refreshing a stale journal proof under the native journal owner.
use crate::native::{ActionContext, ActionError, ActionHandle, NativeActions};
use crate::quest_journal::{JournalMachine, JournalRequest};
use api::game_data::JournalStageKeyProof;
use api::prereq_knowledge::Observation;
use api::quest_facts::{QuestCatalog, QuestFacts};
use api::quest_progress::{EvidenceProvider, EvidenceStamp, JournalRead, QuestProgress};
use api::selected::{FactKey, InclusiveRange, Knowledge, QuestGate, SignalRange, Truth};
use std::sync::Arc;
use std::task::Poll;

/// A stale walk proof is acquired again by the same native journal owner as
/// prerequisite rows. The walk spends one existing reissue, never an extra
/// unbounded retry or a new stamp on its retained page.
pub(in crate::quester::prereq) struct JournalRefresh {
    gate: QuestGate,
    request: JournalRequest,
    floor: EvidenceStamp,
    previous: Arc<dyn EvidenceProvider>,
    handle: Option<ActionHandle<JournalMachine>>,
    ready: Option<FreshJournal>,
}

#[derive(Clone)]
pub(in crate::quester::prereq) struct FreshJournal {
    pub evidence: Arc<dyn EvidenceProvider>,
    pub observed: EvidenceStamp,
}

struct RefreshedJournalEvidence {
    progress: QuestProgress,
    previous: Arc<dyn EvidenceProvider>,
}

impl EvidenceProvider for RefreshedJournalEvidence {
    fn observe_gate(&self, gate: &QuestGate, floor: EvidenceStamp) -> Option<Observation> {
        self.progress
            .observe_gate(gate, floor)
            .or_else(|| self.previous.observe_gate(gate, floor))
    }
}

impl JournalRefresh {
    pub(in crate::quester::prereq) fn for_stale(
        gates: &[QuestGate],
        previous: &Arc<dyn EvidenceProvider>,
        cx: &ActionContext<'_>,
    ) -> Option<Self> {
        let floor = cx.evidence();
        let facts = api::game_data::for_revision(cx.revision())
            .ok()?
            .try_quests()?;
        let gate = gates
            .iter()
            .find(|gate| stale_window_gate(gate, previous, floor, &facts))?;
        let (QuestGate::Window(window) | QuestGate::WindowOrComplete(window)) = gate else {
            unreachable!("only window gates can refresh a journal");
        };
        Some(Self {
            gate: gate.clone(),
            request: JournalRequest {
                quest: window.quest.clone(),
                facts,
                modal_close: crate::interact::ModalCloseCapability::none(),
            },
            floor,
            previous: Arc::clone(previous),
            handle: None,
            ready: None,
        })
    }

    pub(in crate::quester::prereq) fn revoker(&self) -> Option<crate::native::ActionRevoker> {
        self.handle.as_ref().map(ActionHandle::revoker)
    }

    pub(in crate::quester::prereq) fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<FreshJournal, Arc<str>>> {
        if let Some(ready) = &self.ready {
            return Poll::Ready(Ok(ready.clone()));
        }
        if self.handle.is_none() {
            if let Some(stop) = self.begin(actions, cx) {
                return stop;
            }
        }
        let read = match std::task::ready!(
            actions.poll(self.handle.as_ref().expect("journal refresh owner"), cx)
        ) {
            Ok(read) => read,
            Err(error) => return Poll::Ready(Err(refresh_failure(error))),
        };
        match self.accept(&read, cx) {
            Ok(ready) => {
                self.ready = Some(ready.clone());
                Poll::Ready(Ok(ready))
            }
            Err(message) => Poll::Ready(Err(message)),
        }
    }

    /// Begin the refresh owner; `None` once it is owned, otherwise the poll to report.
    fn begin(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Option<Poll<Result<FreshJournal, Arc<str>>>> {
        if !cx.may_begin_this_tick() {
            return Some(Poll::Pending);
        }
        let request = JournalRequest {
            quest: self.request.quest.clone(),
            facts: Arc::clone(&self.request.facts),
            modal_close: self.request.modal_close.clone(),
        };
        match actions.begin::<JournalMachine>(request, cx) {
            Ok(handle) => {
                self.handle = Some(handle);
                None
            }
            Err(ActionError::BudgetExhausted) => Some(Poll::Pending),
            Err(error) => Some(Poll::Ready(Err(refresh_failure(error)))),
        }
    }

    /// Accept the refreshed read only if it meets the walk's causal floor and decides the window.
    fn accept(&self, read: &JournalRead, cx: &ActionContext<'_>) -> Result<FreshJournal, Arc<str>> {
        if read.quest != self.request.quest
            || !read.acquired.meets(self.floor)
            || !read.closed.meets(read.acquired)
            || !cx.evidence().meets(read.closed)
        {
            return Err(Arc::from(
                "journal refresh does not meet the walk's causal floor",
            ));
        }
        let Some(progress) = refreshed_progress(&self.request.facts, read) else {
            return Err(Arc::from(
                "journal refresh page has no content-proved stage bound",
            ));
        };
        if progress.test_gate(&self.gate, self.floor) == Truth::Unknown {
            return Err(Arc::from(
                "journal refresh stage bound does not decide the crossing window",
            ));
        }
        Ok(FreshJournal {
            observed: read.closed,
            evidence: Arc::new(RefreshedJournalEvidence {
                progress,
                previous: Arc::clone(&self.previous),
            }),
        })
    }
}

fn refresh_failure(error: ActionError) -> Arc<str> {
    Arc::from(format!("journal refresh failed: {error}"))
}

fn stale_window_gate(
    gate: &QuestGate,
    previous: &Arc<dyn EvidenceProvider>,
    floor: EvidenceStamp,
    facts: &QuestCatalog,
) -> bool {
    let (QuestGate::Window(window) | QuestGate::WindowOrComplete(window)) = gate else {
        return false;
    };
    let Some(observation) = previous.observe_gate(gate, floor) else {
        return false;
    };
    observation.truth == Truth::Unknown
        && observation
            .observed
            .is_some_and(|observed| observed.run == floor.run && !observed.meets(floor))
        && facts
            .quest(window.quest.0.as_ref())
            .is_ok_and(|quest| quest.varp == window.signal && !quest.journal_stage_keys.is_empty())
}

fn refreshed_progress(quests: &QuestCatalog, read: &JournalRead) -> Option<QuestProgress> {
    let facts = quests.quest(read.quest.0.as_ref()).ok()?;
    let domain = facts.stage_domain?;
    let (Some(minimum), Some(maximum)) = (domain.min, domain.max) else {
        return None;
    };
    let Knowledge::Known(binding) = &facts.progress_binding else {
        return None;
    };
    let text = crate::quester::progress::normalize_journal(&read.lines);
    let proof = facts
        .journal_stage_keys
        .iter()
        .filter(|proof| stage_proof_applies(proof, facts, (minimum, maximum), &text))
        .max_by_key(|proof| proof.minimum)?;
    let stage = FactKey::new(proof.stage.as_str());
    Some(QuestProgress {
        quest: facts.id.clone(),
        stage: Knowledge::Known(stage.clone()),
        complete: Truth::Unknown,
        signals: Arc::from([SignalRange {
            signal: facts.varp.clone(),
            values: InclusiveRange {
                min: Some(proof.minimum),
                max: Some(maximum),
            },
        }]),
        flags: Arc::from([]),
        evidence: read.closed,
        binding: binding.clone(),
        role: None,
        rule: Knowledge::Known(stage),
    })
}

/// A stage proof applies when its minimum and stage key sit inside the quest's stage domain and its text needles match.
fn stage_proof_applies(
    proof: &JournalStageKeyProof,
    facts: &QuestFacts,
    bounds: (i32, i32),
    text: &str,
) -> bool {
    (bounds.0..=bounds.1).contains(&proof.minimum)
        && stage_key_in_bounds(
            proof.stage.as_str(),
            facts.id.0.as_ref(),
            bounds,
            proof.minimum,
        )
        && (!proof.all.is_empty() || !proof.any.is_empty())
        && proof_text_matches(proof, text)
}

/// The stage key names this quest and its value lies inside the bounds, not past the proof's minimum.
fn stage_key_in_bounds(
    stage: &str,
    quest: &str,
    (minimum, maximum): (i32, i32),
    proof_minimum: i32,
) -> bool {
    let Some((name, value)) = stage.rsplit_once(':') else {
        return false;
    };
    let Ok(value) = value.parse::<i32>() else {
        return false;
    };
    name == quest && (minimum..=maximum).contains(&value) && value <= proof_minimum
}

fn proof_text_matches(proof: &JournalStageKeyProof, text: &str) -> bool {
    proof
        .all
        .iter()
        .all(|needle| !needle.is_empty() && text.contains(needle.as_str()))
        && (proof.any.is_empty()
            || proof
                .any
                .iter()
                .any(|needle| !needle.is_empty() && text.contains(needle.as_str())))
}
