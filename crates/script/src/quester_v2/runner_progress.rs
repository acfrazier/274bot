//! Pure quest progress, journal matching, and snapshot hydration helpers for [`super::runner::QuesterV2`].

use super::schema::QuestDoc;
use api::game_data::{QuestIdentityRow, SelectedGameData, Transmission};
use api::snapshot::{QuestListStatus, SnapshotView};
use std::sync::Arc;

#[derive(PartialEq, Eq)]
pub(super) enum ProgressRead {
    Waiting,
    Complete,
    Transmitted(i32),
    NotStarted,
    InProgressLocal,
}

pub(super) fn match_journal_sequence(doc: &QuestDoc, lines: &[Arc<str>]) -> usize {
    for (idx, seq) in doc.sequences.iter().enumerate().rev() {
        for marker in &seq.journal_markers {
            if journal_contains(lines, marker) {
                return idx;
            }
        }
    }
    usize::from(doc.sequences.len() > 1)
}

fn journal_contains(lines: &[Arc<str>], marker: &str) -> bool {
    let needle = marker.to_ascii_lowercase();
    lines
        .iter()
        .any(|l| l.to_ascii_lowercase().contains(&needle))
}

pub(super) fn find_quest_row<'a>(
    selected: &'a SelectedGameData,
    doc: &QuestDoc,
) -> Option<&'a QuestIdentityRow> {
    selected
        .quest_identity()?
        .rows
        .iter()
        .find(|r| r.id.eq_ignore_ascii_case(&doc.id) || r.varp.eq_ignore_ascii_case(&doc.varp))
}

pub(super) fn read_list_status(
    row: &QuestIdentityRow,
    snapshot: &SnapshotView<'_>,
) -> Option<ProgressRead> {
    let statuses = snapshot.quest_statuses()?;
    let st = statuses
        .value
        .iter()
        .find(|s| s.name.trim().eq_ignore_ascii_case(row.display.trim()))?;
    if st.status() == QuestListStatus::Complete {
        return Some(ProgressRead::Complete);
    }
    if row.transmission == Transmission::PostedByContent {
        return None;
    }
    Some(match st.status() {
        QuestListStatus::NotStarted => ProgressRead::NotStarted,
        QuestListStatus::InProgress => ProgressRead::InProgressLocal,
        QuestListStatus::Complete => ProgressRead::Complete,
        QuestListStatus::Unknown => ProgressRead::Waiting,
    })
}

pub(super) fn snapshot_hydrated(snapshot: &SnapshotView<'_>) -> bool {
    snapshot.world().is_some()
        && snapshot.stats().is_some()
        && snapshot.inventory().is_some()
        && snapshot.quest_statuses().is_some()
        && snapshot.varps().is_some()
}

pub(super) fn read_varp_progress(
    doc: &QuestDoc,
    varp_id: i32,
    snapshot: &SnapshotView<'_>,
) -> ProgressRead {
    let Some(rows) = snapshot.varps() else {
        return ProgressRead::Waiting;
    };
    match rows.value.iter().find(|v| v.index == varp_id) {
        Some(v) if doc.is_complete_varp(v.value) => ProgressRead::Complete,
        Some(v) => ProgressRead::Transmitted(v.value),
        None => ProgressRead::Waiting,
    }
}

pub(super) fn read_quest_points(snapshot: &SnapshotView<'_>) -> Option<i32> {
    let rows = snapshot.varps()?;
    rows.value.iter().find(|v| v.index == 101).map(|v| v.value)
}
