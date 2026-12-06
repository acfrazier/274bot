//! Chat and modal refusals read from the snapshot while a gather runs.

use api::snapshot::SnapshotView;

use super::GatherEnd;

/// The newest chat sequence number, if any chat line is visible.
pub(super) fn latest_chat(snapshot: SnapshotView<'_>) -> Option<i32> {
    let lines = snapshot.chat_lines(0)?;
    lines.value.iter().map(|line| line.sequence).max()
}

/// A refusal a modal or a new chat line reports, advancing `chat_since` past
/// every line read.
pub(super) fn refusal(snapshot: SnapshotView<'_>, chat_since: &mut i32) -> Option<GatherEnd> {
    if let Some(modal) = snapshot.main_modal() {
        if modal.value.root >= 0 {
            return Some(GatherEnd::Refused);
        }
    }
    if let Some(modal) = snapshot.chat_modal() {
        if modal.value.root >= 0 {
            return Some(GatherEnd::Refused);
        }
    }
    let lines = snapshot.chat_lines(*chat_since)?;
    let mut newest = *chat_since;
    for line in lines.value.iter() {
        if line.sequence <= *chat_since {
            continue;
        }
        newest = newest.max(line.sequence);
        if contains_any(
            &line.text,
            &[
                "too full",
                "inventory is full",
                "need a higher",
                "not members",
                "can't use",
                "cannot use",
                "need more",
                "no bait",
            ],
        ) {
            *chat_since = newest;
            return Some(GatherEnd::Refused);
        }
    }
    *chat_since = newest;
    None
}

pub(super) fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles
        .iter()
        .any(|needle| contains_ignore_case(text, needle))
}

fn contains_ignore_case(text: &str, needle: &str) -> bool {
    text.as_bytes()
        .windows(needle.len())
        .any(|part| part.eq_ignore_ascii_case(needle.as_bytes()))
}
