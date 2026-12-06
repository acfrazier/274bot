//! Status text, its change logging and the status field formatting of a compiled run.

#[cfg(not(test))]
use super::*;

#[cfg(not(test))]
pub(super) struct StatusDetails<'a> {
    failure_message: Option<&'a str>,
    waiting_for: Option<&'a str>,
    action_state: Option<&'a str>,
    block_reason: Option<&'a str>,
    method: Option<&'a str>,
    area: Option<&'a str>,
    target: Option<&'a str>,
    last_event: Option<&'a str>,
    /// Show each text field cut to this many characters (`…` ends a cut
    /// one). `None` shows every field whole.
    cut: Option<usize>,
}

#[cfg(not(test))]
impl<'a> StatusDetails<'a> {
    pub(super) fn shown(&self, value: &'a str) -> std::borrow::Cow<'a, str> {
        match self.cut {
            Some(max) => api::hostlog::cut_chars(value, max),
            None => std::borrow::Cow::Borrowed(value),
        }
    }

    /// The fields the line shows cut, as `(key, whole text)`, each text once:
    /// the fields a log reader would otherwise lose the end of.
    pub(super) fn cut_fields(&self) -> Vec<(&'static str, &'a str)> {
        let Some(max) = self.cut else {
            return Vec::new();
        };
        let mut out: Vec<(&'static str, &'a str)> = Vec::new();
        for (key, value) in [
            ("failure_message", self.failure_message),
            ("waiting_for", self.waiting_for),
            ("action_state", self.action_state),
            ("block_reason", self.block_reason),
            ("method", self.method),
            ("area", self.area),
            ("target", self.target),
            ("last_event", self.last_event),
        ] {
            if let Some(value) = value.filter(|value| value.chars().nth(max).is_some()) {
                if out.iter().all(|(_, held)| *held != value) {
                    out.push((key, value));
                }
            }
        }
        out
    }
}

#[cfg(not(test))]
pub(super) fn distinct_status_field<'a>(
    value: Option<&'a str>,
    occupied: &[&str],
) -> Option<&'a str> {
    value.filter(|value| !value.is_empty() && *value != "—" && !is_occupied_by(occupied, value))
}

/// True when some text in `occupied` already holds `value` as a field.
#[cfg(not(test))]
fn is_occupied_by(occupied: &[&str], value: &str) -> bool {
    occupied
        .iter()
        .any(|text| status_text_has_field(text, value))
}

/// True when `value` is already a whole field or `key=value` token in `text`,
/// not merely a substring of some other word.
#[cfg(not(test))]
/// True when `value` is already a whole field or `key=value` token in `text`,
/// not merely a substring of some other word.
#[cfg(not(test))]
pub(super) fn status_text_has_field(text: &str, value: &str) -> bool {
    text == value
        || text
            .split(';')
            .any(|segment| is_field_segment(segment.trim(), value))
}

/// True when a trimmed `;`-segment is `value` itself or `key=value`.
#[cfg(not(test))]
fn is_field_segment(segment: &str, value: &str) -> bool {
    segment == value || is_key_value_of(segment, value)
}

/// True when `segment` is `key=value` with an identifier key and `value` as its right side.
#[cfg(not(test))]
fn is_key_value_of(segment: &str, value: &str) -> bool {
    let Some((key, rhs)) = segment.split_once('=') else {
        return false;
    };
    let key = key.trim();
    !key.is_empty() && key.chars().all(is_key_char) && rhs.trim() == value
}

#[cfg(not(test))]
fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

#[cfg(not(test))]
impl std::fmt::Display for StatusDetails<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(value) = self.failure_message {
            write!(f, " failure_message={}", self.shown(value))?;
        }
        if let Some(value) = self.waiting_for {
            write!(f, " waiting_for={}", self.shown(value))?;
        }
        if let Some(value) = self.action_state {
            write!(f, " action_state={}", self.shown(value))?;
        }
        if let Some(value) = self.block_reason {
            write!(f, " block_reason={}", self.shown(value))?;
        }
        let occupied = [
            self.failure_message.unwrap_or(""),
            self.last_event.unwrap_or(""),
        ];
        if let Some(value) = distinct_status_field(self.method, &occupied) {
            write!(f, " method={}", self.shown(value))?;
        }
        if let Some(value) = distinct_status_field(self.area, &occupied) {
            write!(f, " area={}", self.shown(value))?;
        }
        if let Some(value) = distinct_status_field(self.target, &occupied) {
            write!(f, " target={}", self.shown(value))?;
        }
        if let Some(value) = self.last_event {
            write!(f, " last_event={}", self.shown(value))?;
        }
        Ok(())
    }
}

#[cfg(not(test))]
pub(super) fn status_text<'a>(status: &'a ScriptStatus, key: &str) -> Option<&'a str> {
    status
        .fields
        .iter()
        .find_map(|field| keyed_text(field, key))
}

/// The non-empty text of a field with key `key`.
#[cfg(not(test))]
fn keyed_text<'a>(field: &'a crate::native::StatusField, key: &str) -> Option<&'a str> {
    if field.key != key {
        return None;
    }
    match &field.value {
        crate::native::StatusValue::Text(text) if !text.is_empty() => Some(text.as_ref()),
        _ => None,
    }
}

#[cfg(not(test))]
pub(super) fn status_text_changed(
    previous: Option<&ScriptStatus>,
    status: &ScriptStatus,
    key: &str,
) -> bool {
    let current = status_text(status, key);
    match previous {
        Some(previous) => status_text(previous, key) != current,
        None => current.is_some(),
    }
}

#[cfg(not(test))]
pub(super) fn phase_label(phase: NativePhase) -> &'static str {
    match phase {
        NativePhase::Preparing => "preparing",
        NativePhase::Working => "working",
        NativePhase::Waiting => "waiting",
        NativePhase::Blocked => "blocked",
        NativePhase::Complete => "complete",
    }
}

#[cfg(not(test))]
pub(super) fn log_status_change(
    slot: &str,
    previous: Option<&ScriptStatus>,
    status: &ScriptStatus,
) {
    let changes = StatusChanges::between(previous, status);
    if !changes.any() {
        return;
    }
    let gatherer = status.card.0 == "Gatherer";
    let level = if changes.phase || changes.failure || changes.waiting_or_blocked_event(status) {
        api::hostlog::Level::Info
    } else {
        api::hostlog::Level::Debug
    };
    let mut details = status_details(status, gatherer);
    if !api::hostlog::enabled(api::hostlog::Category::ScriptLifecycle) {
        return;
    }
    let to = api::hostlog::Emit {
        category: api::hostlog::Category::ScriptLifecycle,
        level,
        slot: Some(slot),
        always_stderr: false,
    };
    let whole = status_line(status, &details);
    if whole.len() <= api::hostlog::LINE_BYTES {
        // One line the log store keeps whole: unchanged.
        api::hostlog::emit(to, format_args!("{whole}"));
        return;
    }
    // A reason too long for one line (a walk refusal naming every danger zone
    // on the route). The head line keeps its shape, with each long text field
    // cut to `SUMMARY_CHARS` characters (a tighter cut when even that
    // overflows); the whole of each cut field follows as packed lines, once,
    // so the log store never cuts it. This runs on a change of status only.
    details.cut = Some(api::hostlog::SUMMARY_CHARS);
    let mut head = status_line(status, &details);
    if head.len() > api::hostlog::LINE_BYTES {
        details.cut = Some(40);
        head = status_line(status, &details);
    }
    api::hostlog::emit(to, format_args!("{head}"));
    for (key, text) in details.cut_fields() {
        let prefix = format!("native {} run={} {key}: ", status.card.0, status.run.run);
        api::hostlog::emit_packed(to, &prefix, &[text]);
    }
}

/// Which status parts changed since the previous status.
#[cfg(not(test))]
struct StatusChanges {
    phase: bool,
    failure: bool,
    waiting_for: bool,
    action_state: bool,
    block_reason: bool,
    last_event: bool,
}

#[cfg(not(test))]
impl StatusChanges {
    fn between(previous: Option<&ScriptStatus>, status: &ScriptStatus) -> Self {
        let gatherer = status.card.0 == "Gatherer";
        Self {
            phase: previous.is_none_or(|previous| previous.phase != status.phase),
            failure: match previous.and_then(|previous| previous.failure.as_ref()) {
                Some(previous) => status.failure.as_ref() != Some(previous),
                None => status.failure.is_some(),
            },
            waiting_for: status_text_changed(previous, status, "waiting_for"),
            action_state: status_text_changed(previous, status, "action_state"),
            block_reason: status_text_changed(previous, status, "block_reason"),
            last_event: gatherer && status_text_changed(previous, status, "last_event"),
        }
    }

    fn any(&self) -> bool {
        self.phase
            || self.failure
            || self.waiting_for
            || self.action_state
            || self.block_reason
            || self.last_event
    }

    /// A changed Gatherer event that reads as a wait or a block.
    fn waiting_or_blocked_event(&self, status: &ScriptStatus) -> bool {
        let last_event = gatherer_text(status, "last_event");
        self.last_event
            && (matches!(status.phase, NativePhase::Waiting | NativePhase::Blocked)
                || last_event.is_some_and(|event| event.starts_with("waiting")))
    }
}

/// The text of a status field, for a Gatherer card only.
#[cfg(not(test))]
fn gatherer_text<'a>(status: &'a ScriptStatus, key: &str) -> Option<&'a str> {
    if status.card.0 == "Gatherer" {
        status_text(status, key)
    } else {
        None
    }
}

/// The detail fields of a status line; the Gatherer-only fields are shown for
/// a Gatherer card alone.
#[cfg(not(test))]
fn status_details(status: &ScriptStatus, gatherer: bool) -> StatusDetails<'_> {
    StatusDetails {
        failure_message: status
            .failure
            .as_ref()
            .map(|failure| failure.message.as_ref()),
        waiting_for: status_text(status, "waiting_for"),
        action_state: status_text(status, "action_state"),
        block_reason: status_text(status, "block_reason"),
        method: gatherer.then(|| status_text(status, "method")).flatten(),
        area: gatherer.then(|| status_text(status, "area")).flatten(),
        target: gatherer.then(|| status_text(status, "target")).flatten(),
        last_event: gatherer_text(status, "last_event"),
        cut: None,
    }
}

/// The head of a status log line: card, run, phase, failure code and details.
#[cfg(not(test))]
fn status_line(status: &ScriptStatus, details: &StatusDetails<'_>) -> String {
    format!(
        "native {} run={} phase={} failure={}{}",
        status.card.0,
        status.run.run,
        phase_label(status.phase),
        status
            .failure
            .as_ref()
            .map_or("none", |failure| failure.code.as_ref()),
        details,
    )
}
