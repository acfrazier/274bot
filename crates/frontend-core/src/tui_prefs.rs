//! The TUI's own saved look: its colour theme and its simple (headless)
//! layout choice, as top-level members of the shared preferences document.
//!
//! The members are the TUI's alone. The panel saves its own `chrome`
//! colours and never reads these, so each front end is configured
//! separately. An absent, mistyped or unknown member reads as its default,
//! so a document written by an earlier release (or by a later one) loads
//! unchanged. Saving one of these members submits only that member
//! ([`crate::prefs::UiPreferences::begin_set`]), so no other member is touched.

use serde_json::{Map, Value};

use crate::prefs::{PreferenceError, UiPreferences, Update};
use crate::theme::ThemePreset;

/// Preferences member holding the TUI's [`ThemePreset`].
pub const TUI_THEME_KEY: &str = "tui_theme";

/// Preferences member holding whether the TUI shows the simple layout.
pub const TUI_SIMPLE_MODE_KEY: &str = "tui_simple_mode";

/// The TUI theme a preferences document holds ([`ThemePreset::Amber`] when
/// absent or unreadable).
pub fn tui_theme_in(document: &Map<String, Value>) -> ThemePreset {
    document
        .get(TUI_THEME_KEY)
        .and_then(Value::as_str)
        .and_then(ThemePreset::parse)
        .unwrap_or_default()
}

/// Whether a preferences document asks for the simple layout (`false` when
/// absent or unreadable).
pub fn tui_simple_mode_in(document: &Map<String, Value>) -> bool {
    document
        .get(TUI_SIMPLE_MODE_KEY)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The saved TUI theme. A cold or refused store reads as the default.
pub fn load_tui_theme(preferences: &UiPreferences) -> ThemePreset {
    preferences
        .document()
        .map(|document| tui_theme_in(&document))
        .unwrap_or_default()
}

/// The saved simple-layout choice. A cold or refused store reads as off.
pub fn load_tui_simple_mode(preferences: &UiPreferences) -> bool {
    preferences
        .document()
        .map(|document| tui_simple_mode_in(&document))
        .unwrap_or(false)
}

/// Submit the TUI theme without waiting; only this member changes.
pub fn persist_tui_theme(
    preferences: &UiPreferences,
    theme: ThemePreset,
) -> Result<Update, PreferenceError> {
    preferences.begin_set(TUI_THEME_KEY, Value::from(theme.as_str()))
}

/// Submit the simple-layout choice without waiting; only this member changes.
pub fn persist_tui_simple_mode(
    preferences: &UiPreferences,
    simple: bool,
) -> Result<Update, PreferenceError> {
    preferences.begin_set(TUI_SIMPLE_MODE_KEY, Value::Bool(simple))
}

#[cfg(test)]
#[path = "tui_prefs_tests.rs"]
mod tests;
