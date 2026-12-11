//! Friend-or-foe Wilderness PvP target lockout preferences (`friendly_targets` in `panel-ui.json`).
//!
//! Shared across Panel and TUI:
//! - `treat_vault_profiles_as_friendly` (`true` by default; unchecking permits sparring between
//!   unlocked vault accounts that are not in an active `TeamHub` party or `extra_friendly_names`).
//! - `extra_friendly_names` (normalized lowercase/trimmed external friendly player names).

pub use host_play::{
    canonical_friendly_key, normalize_config_name, FriendlyNameError, FriendlyTargetConfig,
    FRIENDLY_TARGETS_KEY, MAX_EXTRA_FRIENDLY_NAMES, MAX_FRIENDLY_NAME_CHARS,
};
use serde_json::Value;

use crate::prefs::{PreferenceError, PreferencePatch, UiPreferences, Update};

/// Shared checkbox label for vault-profile friendly lockout.
pub const TREAT_VAULT_FRIENDLY_LABEL: &str = "Treat vault profiles as friendly";

/// Shared help note for vault-profile friendly lockout.
pub const TREAT_VAULT_FRIENDLY_NOTE: &str = "Prevents combat from targeting your unlocked vault characters. Uncheck to allow sparring between your own accounts.";

/// Shared label for external friendly player names.
pub const EXTRA_FRIENDLY_LABEL: &str = "Extra friendly players";

/// Shared help note for external friendly player names.
pub const EXTRA_FRIENDLY_NOTE: &str =
    "External character names that combat never targets in the Wilderness.";

/// Read the worker-projected [`FriendlyTargetConfig`] from `preferences`.
pub fn friendly_target_config(
    preferences: &UiPreferences,
) -> Result<FriendlyTargetConfig, PreferenceError> {
    preferences.inner().friendly_targets()
}

/// Read the saved [`FriendlyTargetConfig`], falling back to safe defaults (`treat_vault_profiles_as_friendly = true`)
/// while the preferences store is cold, unbound, or malformed.
pub fn load_friendly_target_config(preferences: &UiPreferences) -> FriendlyTargetConfig {
    friendly_target_config(preferences).unwrap_or_default()
}

/// Persist `friendly_targets.treat_vault_profiles_as_friendly` without waiting for storage.
pub(crate) fn write_treat_vault_profiles_as_friendly(
    preferences: &UiPreferences,
    enabled: bool,
) -> Result<Update, PreferenceError> {
    preferences.begin_patch(PreferencePatch::member(
        &[FRIENDLY_TARGETS_KEY, "treat_vault_profiles_as_friendly"],
        Some(Value::Bool(enabled)),
    )?)
}

/// Persist `friendly_targets.extra_friendly_names` without waiting for storage.
pub(crate) fn write_extra_friendly_names(
    preferences: &UiPreferences,
    names: &[String],
) -> Result<Update, PreferenceError> {
    let arr = names
        .iter()
        .map(|name| Value::String(name.clone()))
        .collect();
    preferences.begin_patch(PreferencePatch::member(
        &[FRIENDLY_TARGETS_KEY, "extra_friendly_names"],
        Some(Value::Array(arr)),
    )?)
}

#[cfg(test)]
#[path = "friendly_prefs_tests.rs"]
mod tests;
