//! The script-status projections: [`ScriptPhase`], [`ReasonLine`], the
//! lifecycle labels and the status rows both front ends show.

use crate::scripts::{ScriptRunState as RunState, StatusView};

/// The script line the Status card shows: the lifecycle label, the phase
/// the script is in and why it waits or parked. Borrowed from the retained
/// status, so a front end renders it without allocating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptPhase<'a> {
    pub(crate) label: &'static str,
    pub(crate) phase: Option<&'a str>,
    pub(crate) reason: Option<ReasonLine<'a>>,
}

impl<'a> ScriptPhase<'a> {
    /// The lifecycle label: `working`, `blocked`, `stopped (blocked)`, ….
    pub fn label(&self) -> &'static str {
        self.label
    }

    /// The phase text: the quest's action (`walking`, `banking`), `blocked`
    /// while parked, or the script's own phase line.
    pub fn phase(&self) -> Option<&'a str> {
        self.phase
    }

    /// Why the script is parked or waiting.
    pub fn reason(&self) -> Option<ReasonLine<'a>> {
        self.reason
    }
}

/// A script's park or wait reason as the panes show it: one short line, with
/// the whole text kept for a detail view. A walk refusal that names 99 danger
/// zones is one line of at most [`crate::SUMMARY_MAX`] characters here; its
/// full text stays in the retained status and in the log. Both front ends
/// read this one type, so they cannot drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReasonLine<'a> {
    full: &'a str,
}

impl<'a> ReasonLine<'a> {
    pub(crate) fn new(full: &'a str) -> Self {
        Self { full }
    }

    /// The whole reason, as the script published it.
    pub fn full(&self) -> &'a str {
        self.full
    }

    /// The line a pane shows: the first line, at most [`crate::SUMMARY_MAX`]
    /// characters, ending with `…` when it was cut. Borrowed (no allocation)
    /// when the reason is already one short line, the normal case.
    pub fn as_str(&self) -> std::borrow::Cow<'a, str> {
        crate::brief::one_line(self.full, crate::SUMMARY_MAX)
    }

    /// Whether [`Self::as_str`] leaves text out, so a pane offers the whole
    /// reason.
    pub fn is_cut(&self) -> bool {
        self.as_str() != self.full.trim_end_matches(['\n', '\r'])
    }
}

/// The script lifecycle label for a state.
pub const fn run_state_label(state: RunState) -> &'static str {
    match state {
        RunState::Idle => "idle",
        RunState::Starting => "starting",
        RunState::Running => "running",
        RunState::Paused => "paused",
        RunState::Stopping => "stopping",
        RunState::Error => "error",
    }
}

/// Terminal native failures remain visible after the lifecycle stops.
/// Waiting is a live phase; it does not retire the run.
pub fn script_status_label(state: RunState, status: Option<StatusView<'_>>) -> &'static str {
    let status = status.map(|status| status.status());
    if state == RunState::Idle
        && status.is_some_and(|status| {
            status.phase == script::native::NativePhase::Blocked && status.failure.is_some()
        })
    {
        return "stopped (blocked)";
    }
    if state != RunState::Running {
        return run_state_label(state);
    }
    let Some(status) = status else {
        return "running";
    };
    if parked(status) {
        return "blocked";
    }
    match status.phase {
        script::native::NativePhase::Preparing => "preparing",
        script::native::NativePhase::Working => "working",
        script::native::NativePhase::Waiting => "waiting",
        script::native::NativePhase::Blocked => "blocked",
        script::native::NativePhase::Complete => "complete",
    }
}

/// The current refusal or wait takes priority over a normal action caption.
pub fn script_status_reason(status: StatusView<'_>) -> Option<ReasonLine<'_>> {
    let status = status.status();
    park_reason(status)
        .or_else(|| text_field(status, "waiting_for"))
        .or_else(|| text_field(status, "action_state"))
        .map(ReasonLine::new)
}

/// The park reason: the terminal failure, or while parked the script's own
/// `block_reason`. A queue wait parks without a failure, so it needs the field.
///
/// A status can carry several `block_reason` fields. The queue copies a reason
/// from whichever quest it picked, earlier quests included, and the runner
/// appends the current quest's own park line after those, so the last one is
/// this park's reason. The first one can belong to an earlier quest.
pub(crate) fn park_reason(status: &script::native::ScriptStatus) -> Option<&str> {
    if let Some(failure) = status.failure.as_ref() {
        return Some(failure.message.as_ref());
    }
    if parked(status) {
        return last_text_field(status, "block_reason");
    }
    None
}

/// Whether the script is parked. A Quester queue wait parks while its phase
/// stays `Working`, so the published `action_state` is checked as well.
pub(crate) fn parked(status: &script::native::ScriptStatus) -> bool {
    status.phase == script::native::NativePhase::Blocked
        || text_field(status, "action_state") == Some("blocked")
}

/// The non-empty text of a status field, borrowed from the status.
pub(crate) fn text_field<'a>(
    status: &'a script::native::ScriptStatus,
    key: &str,
) -> Option<&'a str> {
    status
        .fields
        .iter()
        .find_map(|field| field_text(field, key))
}

/// The last non-empty text of a status field. The runner appends the current
/// park's own reason after any reason the queue copied from another quest.
fn last_text_field<'a>(status: &'a script::native::ScriptStatus, key: &str) -> Option<&'a str> {
    status
        .fields
        .iter()
        .rev()
        .find_map(|field| field_text(field, key))
}

/// The text of one status field, when it has the key and is non-empty.
fn field_text<'a>(field: &'a script::native::StatusField, key: &str) -> Option<&'a str> {
    match &field.value {
        script::native::StatusValue::Text(text) if field.key == key && !text.is_empty() => {
            Some(text.as_ref())
        }
        _ => None,
    }
}

/// The short text rows both front ends show under the status line, as
/// `(label, value)`. Folder Path comments are shown only with a source marker.
pub fn script_status_rows(status: StatusView<'_>) -> impl Iterator<Item = (&str, &str)> {
    let status = status.status();
    let has_path_source = status.fields.iter().any(|field| field.key == "path_source");
    status
        .fields
        .iter()
        .filter_map(move |field| match &field.value {
            script::native::StatusValue::Text(value)
                if (matches!(
                    field.key,
                    "display" | "queue" | "path_source" | "draft_status" | "bank_seen"
                ) || (field.key == "step_comment" && has_path_source))
                    && !value.is_empty() =>
            {
                Some((field.label, value.as_ref()))
            }
            _ => None,
        })
}
