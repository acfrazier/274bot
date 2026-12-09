//! Compact journal/progress evidence shared by the runner, host and nav provider.

use crate::game_data::Transmission;
use crate::prereq_knowledge::Observation;
use crate::quest_facts::{QuestCatalog, QuestFacts};
use crate::selected::{FactKey, InclusiveRange, Knowledge, QuestGate, RunKey, SignalRange, Truth};
use crate::snapshot::{Observed, QuestListStatus, QuestStatusView, SnapshotView};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvidenceStamp {
    pub run: RunKey,
    pub tick: u64,
    pub sequence: u64,
}

impl EvidenceStamp {
    /// Same run/session and at least the causal floor. Sequence orders same-tick
    /// observations; ordinary later ticks do not invalidate an older proof.
    pub fn meets(self, required_after: Self) -> bool {
        self.run == required_after.run
            && (self.tick, self.sequence) >= (required_after.tick, required_after.sequence)
    }
}

#[derive(Debug, Clone)]
pub struct QuestProgress {
    pub quest: FactKey,
    pub stage: Knowledge<FactKey>,
    pub complete: Truth,
    pub signals: Arc<[SignalRange]>,
    pub flags: Arc<[ProgressFlag]>,
    pub evidence: EvidenceStamp,
    pub binding: FactKey,
    pub role: Option<FactKey>,
    pub rule: Knowledge<FactKey>,
}

/// One typed flag result from an examined quest journal.
///
/// Boolean flags use `truth` and leave `count` empty. Counted flags use the
/// optional count capture and set `truth` to `True` when a bounded capture was
/// found, `False` when the flag rule did not match, or `Unknown` when the
/// journal evidence was incomplete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressFlag {
    pub flag: FactKey,
    pub truth: Truth,
    pub count: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalRead {
    pub quest: FactKey,
    pub root: i32,
    pub lines: Arc<[Arc<str>]>,
    pub colour: Option<i32>,
    pub acquired: EvidenceStamp,
    pub closed: EvidenceStamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressError {
    WrongQuest,
    WrongRole,
    Stale,
    UnknownTemplate,
    Ambiguous,
    Contradiction,
}

pub trait EvidenceProvider: Send + Sync {
    fn observe_gate(&self, gate: &QuestGate, required_after: EvidenceStamp) -> Option<Observation>;

    fn test_gate(&self, gate: &QuestGate, required_after: EvidenceStamp) -> Truth {
        self.observe_gate(gate, required_after)
            .map_or(Truth::Unknown, |observation| observation.truth)
    }
}

/// A running guide retains its observed journal bounds until its next progress
/// read. These bounds concern only that guide's quest, never another quest.
impl EvidenceProvider for QuestProgress {
    fn observe_gate(&self, gate: &QuestGate, required_after: EvidenceStamp) -> Option<Observation> {
        let window = match gate {
            QuestGate::Window(window) | QuestGate::WindowOrComplete(window) => window,
            QuestGate::Complete(_) => return None,
        };
        if window.quest != self.quest {
            return None;
        }
        let truth =
            if self.evidence.meets(required_after) && matches!(self.stage, Knowledge::Known(_)) {
                self.signals
                    .iter()
                    .find(|signal| signal.signal == window.signal)
                    .map_or(Truth::Unknown, |signal| window.values.test(&signal.values))
            } else {
                Truth::Unknown
            };
        Some(Observation {
            truth,
            observed: Some(self.evidence),
        })
    }
}

/// Resolve one canonical quest identity against the observed quest-list rows.
///
/// A missing catalog identity, unavailable quest list, or missing row returns
/// `None`. An observed row with an unsupported colour returns `Unknown`.
pub fn quest_list_status(
    quests: &QuestCatalog,
    quest: &str,
    snapshot: SnapshotView<'_>,
) -> Option<Observed<QuestListStatus>> {
    let facts = quests.quest(quest).ok()?;
    let rows = snapshot.quest_statuses()?;
    let (_, status) = status_for_display(&facts.display, rows.value)?;
    Some(Observed {
        value: status,
        stamp: rows.stamp,
    })
}

fn status_for_display(display: &str, rows: &[QuestStatusView]) -> Option<(usize, QuestListStatus)> {
    rows.iter()
        .enumerate()
        .find(|(_, row)| row.name.eq_ignore_ascii_case(display))
        .map(|(index, row)| (index, row.status()))
}

/// Borrowed ordinary quest-list evaluation for a runner poll. The caller must
/// validate that the catalog family is the selected family before using it.
pub fn observe_quest_gate(
    quests: &QuestCatalog,
    gate: &QuestGate,
    snapshot: SnapshotView<'_>,
    required_after: EvidenceStamp,
) -> Option<Observation> {
    let rows = snapshot.quest_statuses()?;
    let quest_id = match gate {
        QuestGate::Complete(quest) => quest.0.as_ref(),
        QuestGate::Window(window) | QuestGate::WindowOrComplete(window) => window.quest.0.as_ref(),
    };
    let facts = quests.quest(quest_id).ok()?;
    let (index, status) = status_for_display(&facts.display, rows.value)
        .unwrap_or((usize::MAX, QuestListStatus::Unknown));
    let truth = if !rows.stamp.meets(required_after) {
        Truth::Unknown
    } else {
        match gate {
            QuestGate::Complete(_) => status_truth(status),
            QuestGate::WindowOrComplete(window)
                if window.signal == facts.varp && status == QuestListStatus::Complete =>
            {
                Truth::True
            }
            QuestGate::Window(window) | QuestGate::WindowOrComplete(window)
                if window.signal == facts.varp =>
            {
                stage_colour_range(status, facts, snapshot.quest_green_since_fresh_login(index))
                    .map_or(Truth::Unknown, |possible| window.values.test(&possible))
            }
            QuestGate::Window(_) | QuestGate::WindowOrComplete(_) => Truth::Unknown,
        }
    };
    Some(Observation {
        truth,
        observed: Some(rows.stamp),
    })
}

fn status_truth(status: QuestListStatus) -> Truth {
    match status {
        QuestListStatus::Complete => Truth::True,
        QuestListStatus::NotStarted | QuestListStatus::InProgress => Truth::False,
        QuestListStatus::Unknown => Truth::Unknown,
    }
}

/// The completed-quest colour range, preferring the after-login range when
/// the list went green after a fresh login.
fn completed_colour(facts: &QuestFacts, green_since_login: bool) -> Option<InclusiveRange> {
    if green_since_login {
        facts
            .completion_range_after_login
            .or(facts.completion_range)
    } else {
        facts.completion_range
    }
}

/// The stage-domain colour range for `status`, `None` when the colour is not
/// authoritative or the domain does not bound the completed constant.
fn stage_domain_colour(
    status: QuestListStatus,
    facts: &QuestFacts,
    complete: i32,
) -> Option<InclusiveRange> {
    if !facts.colour_authoritative
        && !(status == QuestListStatus::NotStarted && facts.completion_range.is_some())
    {
        return None;
    }
    let domain = facts.stage_domain?;
    let (Some(domain_min), Some(domain_max)) = (domain.min, domain.max) else {
        return None;
    };
    if domain_min != 0 || domain_max < complete {
        return None;
    }
    let colour_range = match status {
        QuestListStatus::NotStarted => InclusiveRange {
            min: Some(0),
            max: Some(0),
        },
        QuestListStatus::InProgress => InclusiveRange {
            min: Some(1),
            max: Some(complete - 1),
        },
        QuestListStatus::Complete => InclusiveRange {
            min: Some(complete),
            max: Some(i32::MAX),
        },
        QuestListStatus::Unknown => return None,
    };
    intersect_ranges(colour_range, domain)
}

fn stage_colour_range(
    status: QuestListStatus,
    facts: &QuestFacts,
    green_since_login: bool,
) -> Option<InclusiveRange> {
    let complete = facts.complete;
    if facts.transmission != Transmission::NotTransmitted || complete <= 0 {
        return None;
    }
    if status == QuestListStatus::Complete {
        if let Some(range) = completed_colour(facts, green_since_login) {
            return Some(range);
        }
    }
    stage_domain_colour(status, facts, complete)
}

fn intersect_ranges(left: InclusiveRange, right: InclusiveRange) -> Option<InclusiveRange> {
    let min = left
        .min
        .unwrap_or(i32::MIN)
        .max(right.min.unwrap_or(i32::MIN));
    let max = left
        .max
        .unwrap_or(i32::MAX)
        .min(right.max.unwrap_or(i32::MAX));
    (min <= max).then_some(InclusiveRange {
        min: Some(min),
        max: Some(max),
    })
}

#[derive(Debug, Clone)]
struct QuestListStatusEvidence {
    quest: FactKey,
    status: QuestListStatus,
    signal: FactKey,
    stage_range: Option<InclusiveRange>,
}
/// Evidence copied from one observed quest-list frame. It retains only
/// canonical quest facts needed for complete and stage-window evaluation.
///
/// This provider retains neither the snapshot nor the quest catalog.
#[derive(Debug, Clone)]
pub struct QuestListEvidenceProvider {
    stamp: Option<EvidenceStamp>,
    statuses: Vec<QuestListStatusEvidence>,
}

impl QuestListEvidenceProvider {
    /// Copy compact quest-list evidence from a frame.
    pub fn from_snapshot(quests: &QuestCatalog, snapshot: SnapshotView<'_>) -> Self {
        let Some(observed) = snapshot.quest_statuses() else {
            return Self {
                stamp: None,
                statuses: Vec::new(),
            };
        };
        let statuses = quests
            .iter()
            .map(|facts| {
                let (index, status) = status_for_display(&facts.display, observed.value)
                    .unwrap_or((usize::MAX, QuestListStatus::Unknown));
                QuestListStatusEvidence {
                    quest: facts.id.clone(),
                    status,
                    signal: facts.varp.clone(),
                    stage_range: stage_colour_range(
                        status,
                        facts,
                        snapshot.quest_green_since_fresh_login(index),
                    ),
                }
            })
            .collect();
        Self {
            stamp: Some(observed.stamp),
            statuses,
        }
    }

    /// Owned status storage; canonical quest-key strings are shared with the
    /// prepared catalog, whose owner already retains them.
    pub fn retained_status_bytes(&self) -> usize {
        self.statuses.capacity() * std::mem::size_of::<QuestListStatusEvidence>()
    }
}

impl EvidenceProvider for QuestListEvidenceProvider {
    fn observe_gate(&self, gate: &QuestGate, required_after: EvidenceStamp) -> Option<Observation> {
        let quest = match gate {
            QuestGate::Complete(quest) => quest,
            QuestGate::Window(window) | QuestGate::WindowOrComplete(window) => &window.quest,
        };
        let status = self.statuses.iter().find(|status| status.quest == *quest);
        let truth = if !self.stamp.is_some_and(|stamp| stamp.meets(required_after)) {
            Truth::Unknown
        } else {
            let Some(status) = status else {
                return Some(Observation {
                    truth: Truth::Unknown,
                    observed: self.stamp,
                });
            };
            match gate {
                QuestGate::Complete(_) => status_truth(status.status),
                QuestGate::WindowOrComplete(window)
                    if window.signal == status.signal
                        && status.status == QuestListStatus::Complete =>
                {
                    Truth::True
                }
                QuestGate::Window(window) | QuestGate::WindowOrComplete(window)
                    if window.signal == status.signal =>
                {
                    status
                        .stage_range
                        .map_or(Truth::Unknown, |possible| window.values.test(&possible))
                }
                QuestGate::Window(_) | QuestGate::WindowOrComplete(_) => Truth::Unknown,
            }
        };
        Some(Observation {
            truth,
            observed: self.stamp,
        })
    }
}
