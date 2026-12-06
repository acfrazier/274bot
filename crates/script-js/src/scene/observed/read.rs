//! Reads of the scene's posted tables into owned rows.

use super::*;

pub(super) fn read_items<'a>(
    rows: TableVector<'a, Row<'a>>,
    strings: &mut Interner,
) -> Vec<ItemRow> {
    rows.into_iter()
        .flat_map(|rows| rows.iter())
        .map(|row| ItemRow::read(&row, strings))
        .collect()
}

pub(super) fn read_places<'a>(
    rows: TableVector<'a, SceneEntity<'a>>,
    strings: &mut Interner,
) -> Vec<SceneRow> {
    rows.into_iter()
        .flat_map(|rows| rows.iter())
        .map(|row| SceneRow::read(&row, strings))
        .collect()
}

pub(super) fn read_buttons<'a>(
    rows: TableVector<'a, CombatStyle<'a>>,
    strings: &mut Interner,
) -> Vec<ButtonRow> {
    rows.into_iter()
        .flat_map(|rows| rows.iter())
        .map(|row| ButtonRow::read(&row, strings))
        .collect()
}
pub(super) fn read_api_progress(page: ApiProgress<'_>) -> Option<ProgressPage> {
    let token = page.request_id();
    if token == 0 {
        return None;
    }
    match page.kind() {
        1 => Some(ProgressPage::Reading { token }),
        2 => page
            .row()
            .and_then(read_progress_row)
            .map(|row| ProgressPage::Done {
                token,
                row: Arc::new(row),
            }),
        3 => page.reason().map(|reason| ProgressPage::Refused {
            token,
            reason: Arc::from(reason),
        }),
        4 => {
            let result = match page.journal() {
                Some(row) => Some(Arc::new(read_journal_evidence(row)?)),
                None => None,
            };
            Some(ProgressPage::JournalDone { token, result })
        }
        _ => None,
    }
}

fn read_journal_evidence(row: JournalEvidenceWire<'_>) -> Option<ApiJournalEvidence> {
    let quest = row.quest()?;
    if quest.is_empty() || row.root() < 0 {
        return None;
    }
    let lines = row
        .lines()?
        .iter()
        .map(Arc::<str>::from)
        .collect::<Vec<_>>()
        .into();
    let acquired = EvidenceStamp {
        run: RunKey {
            slot: row.acquired_slot(),
            run: row.acquired_run(),
            session: row.acquired_session(),
        },
        tick: row.acquired_tick(),
        sequence: row.acquired_sequence(),
    };
    let closed = EvidenceStamp {
        run: RunKey {
            slot: row.closed_slot(),
            run: row.closed_run(),
            session: row.closed_session(),
        },
        tick: row.closed_tick(),
        sequence: row.closed_sequence(),
    };
    if !closed.meets(acquired) || closed == acquired {
        return None;
    }
    Some(ApiJournalEvidence {
        quest: Arc::from(quest),
        root: row.root(),
        lines,
        colour: row.has_colour().then_some(row.colour()),
        acquired,
        closed,
    })
}

fn read_progress_row(row: QuestProgressRow<'_>) -> Option<ApiQuestProgressRow> {
    let colour = match row.colour() {
        1 => QuestListStatus::NotStarted,
        2 => QuestListStatus::InProgress,
        3 => QuestListStatus::Complete,
        4 => QuestListStatus::Unknown,
        _ => return None,
    };
    let complete = progress_truth(row.complete())?;
    let stage = progress_knowledge(row.stage()?, row.stage_gap()?);
    let rule = progress_knowledge(row.rule()?, row.rule_gap()?);
    let flags = progress_flags(&row)?;
    Some(ApiQuestProgressRow {
        quest: Arc::from(row.quest()?),
        display: Arc::from(row.display()?),
        colour,
        stage,
        rule,
        complete,
        flags: flags.into(),
        evidence: progress_evidence(&row),
        journal_read: row.journal_read(),
        binding: Arc::from(row.binding()?),
        role: row.role().map(Arc::from),
    })
}

/// The row's flag list; `None` when any flag is malformed.
fn progress_flags(row: &QuestProgressRow<'_>) -> Option<Vec<ProgressFlag>> {
    let flags = row.flags()?;
    flags
        .iter()
        .map(|flag| {
            let name = flag.flag()?;
            let truth = progress_truth(flag.truth())?;
            let count = match flag.count() {
                -1 => None,
                count if (0..=crate::wire::MAX_PROGRESS_FLAG_COUNT as i32).contains(&count) => {
                    Some(count as u32)
                }
                _ => return None,
            };
            Some(ProgressFlag {
                flag: FactKey::new(name),
                truth,
                count,
            })
        })
        .collect::<Option<Vec<_>>>()
}

fn progress_evidence(row: &QuestProgressRow<'_>) -> EvidenceStamp {
    EvidenceStamp {
        run: RunKey {
            slot: 0,
            run: row.evidence_run(),
            session: row.evidence_session(),
        },
        tick: row.evidence_tick(),
        sequence: row.evidence_sequence(),
    }
}

fn progress_knowledge(value: &str, gap: &str) -> Knowledge<Arc<str>> {
    if gap.is_empty() {
        Knowledge::Known(Arc::from(value))
    } else {
        let gap = Gap {
            code: Arc::from(gap),
            sources: Arc::from([]),
        };
        if value.is_empty() {
            Knowledge::Unknown(gap)
        } else {
            Knowledge::Partial {
                known: Arc::from(value),
                gaps: Arc::from([gap]),
            }
        }
    }
}

fn progress_truth(code: u8) -> Option<Truth> {
    match code {
        1 => Some(Truth::True),
        2 => Some(Truth::False),
        3 => Some(Truth::Unknown),
        _ => None,
    }
}
