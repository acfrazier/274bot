//! The script pane's button and key vocabulary: the button labels, the
//! key table every button shows, and the badge labels the Browse rows use.
//! Kept apart from the card rows and the pane widget in [`super`].

use frontend_core::scripts::{CardRuntime, CardSource, ScriptRunState};

/// The script button labels, left to right (Pause slot is dynamic — see
/// [`pause_button_label`]).
#[cfg(any(feature = "js", feature = "luau"))]
pub const SCRIPT_BUTTONS: [&str; 5] = ["Browse", "Start", "Pause", "Stop", "Load"];
#[cfg(not(any(feature = "js", feature = "luau")))]
pub const SCRIPT_BUTTONS: [&str; 4] = ["Browse", "Start", "Pause", "Stop"];

/// The bulk row under the buttons (after `[Params]` when a schema exists).
#[cfg(feature = "js")]
pub const SCRIPT_BULK_BUTTONS: [&str; 3] = ["Reload", "Start fleet", "Stop fleet"];
#[cfg(not(feature = "js"))]
/// Native fleet actions under the script buttons.
pub const SCRIPT_BULK_BUTTONS: [&str; 2] = ["Start fleet", "Stop fleet"];

/// Every script command's key (shown in its button as `[Label k]`): the
/// same commands the buttons emit, reachable when the pane is clipped.
/// Pause also toggles Resume.
#[cfg(feature = "js")]
pub const SCRIPT_KEYS: [(&str, char); 11] = [
    ("Browse", 'b'),
    ("Start", 't'),
    ("Pause", 'P'),
    ("Stop", 'e'),
    ("Load", 'f'),
    ("Params", 'v'),
    ("Reload", 'R'),
    ("Cancel", 'C'),
    ("Start fleet", 'T'),
    ("Stop fleet", 'E'),
    ("Failures", 'F'),
];
#[cfg(all(feature = "luau", not(feature = "js")))]
pub const SCRIPT_KEYS: [(&str, char); 8] = [
    ("Browse", 'b'),
    ("Start", 't'),
    ("Pause", 'P'),
    ("Stop", 'e'),
    ("Load", 'f'),
    ("Params", 'v'),
    ("Start fleet", 'T'),
    ("Stop fleet", 'E'),
];
#[cfg(not(any(feature = "js", feature = "luau")))]
pub const SCRIPT_KEYS: [(&str, char); 7] = [
    ("Browse", 'b'),
    ("Start", 't'),
    ("Pause", 'P'),
    ("Stop", 'e'),
    ("Params", 'v'),
    ("Start fleet", 'T'),
    ("Stop fleet", 'E'),
];

/// The key associated with a script-pane button label.
pub fn script_key(label: &str) -> char {
    let command = match label {
        "Resume" => "Pause",
        "Confirm" => "Reload",
        other if other.starts_with("Failed ") => "Failures",
        other => other,
    };
    SCRIPT_KEYS
        .iter()
        .find(|(name, _)| *name == command)
        .map_or(' ', |(_, key)| *key)
}

/// The script command a key names, if any.
pub fn script_command_for_key(key: char) -> Option<&'static str> {
    SCRIPT_KEYS
        .iter()
        .find(|(_, k)| *k == key)
        .map(|(name, _)| *name)
}

/// Columns a `[Label k]` button takes, without the gap after it.
pub(super) fn button_width(label: &str) -> u16 {
    label.len() as u16 + 4
}

/// The load-failure button's label: `Failed 7`.
pub fn failures_label(count: usize) -> String {
    format!("Failed {count}")
}

pub(super) fn push_button(row: &mut String, label: &str) {
    if !row.is_empty() {
        row.push(' ');
    }
    row.push('[');
    row.push_str(label);
    row.push(' ');
    row.push(script_key(label));
    row.push(']');
}

/// Pause/Resume label for the third button (matches panel `script_section`).
pub fn pause_button_label(state: ScriptRunState) -> &'static str {
    if state == ScriptRunState::Paused {
        "Resume"
    } else {
        "Pause"
    }
}

pub fn kind_badge(kind: CardRuntime) -> &'static str {
    match kind {
        CardRuntime::Compat => "Compat",
        CardRuntime::Compiled => "Compiled",
        CardRuntime::Luau => "Luau",
    }
}

pub fn source_badge(source: CardSource) -> &'static str {
    match source {
        CardSource::Catalog => "Catalog",
        CardSource::File => "File",
        CardSource::Builtin => "Builtin",
    }
}
