//! The combat-engine preference (`combat_engine` in `panel-ui.json`), shared by the panel and
//! the TUI: the legacy combat state machine, or a neural policy (`RLG2`) loaded from a path.

pub use host_play::{
    CombatEngineMode, CombatEnginePreference, BUNDLED_PVE_POLICY, BUNDLED_PVP_POLICY,
    COMBAT_ENGINE_KEY,
};

use crate::prefs::{PreferenceError, UiPreferences, Update};

/// Row label for the engine selector.
pub const COMBAT_ENGINE_LABEL: &str = "Combat engine";
/// What the selector means, shown beside it.
pub const COMBAT_ENGINE_NOTE: &str = "Legacy: the built-in combat state machine. Neural policy: a trained RLG2 policy plays the fights; it ships with a PvE model and a PvP model.";
/// Selector entry for [`CombatEngineMode::Legacy`].
pub const LEGACY_ENGINE_LABEL: &str = "Legacy state machine";
/// Selector entry for [`CombatEngineMode::NeuralPolicy`].
pub const NEURAL_ENGINE_LABEL: &str = "Neural policy (RLG2)";
/// Label for the policy path field.
pub const NEURAL_POLICY_PATH_LABEL: &str = "Policy";
/// Placeholder shown in an empty policy path field.
pub const NEURAL_POLICY_PATH_HINT: &str = "blank = bundled PvE; pve, pvp, or a .rlg path";
/// Quick-pick label for the bundled PvE model.
pub const BUNDLED_PVE_LABEL: &str = "Bundled PvE";
/// Quick-pick label for the bundled PvP model.
pub const BUNDLED_PVP_LABEL: &str = "Bundled PvP";
/// Why the neural entry cannot be picked in this build.
pub const NEURAL_UNAVAILABLE_NOTE: &str =
    "This build has no neural combat. Rebuild with --features neural-combat to select it.";

/// The selector entry label for `mode`.
pub const fn engine_mode_label(mode: CombatEngineMode) -> &'static str {
    match mode {
        CombatEngineMode::Legacy => LEGACY_ENGINE_LABEL,
        CombatEngineMode::NeuralPolicy => NEURAL_ENGINE_LABEL,
    }
}

/// Whether this build can run the neural engine.
pub const fn neural_combat_available() -> bool {
    cfg!(feature = "neural-combat")
}

/// Read the saved [`CombatEnginePreference`] from `preferences`.
pub fn combat_engine_preference(
    preferences: &UiPreferences,
) -> Result<CombatEnginePreference, PreferenceError> {
    preferences.inner().combat_engine()
}

/// Read the saved [`CombatEnginePreference`], falling back to the legacy engine while the
/// preferences store is cold, unbound, or malformed. A stored neural choice reads as the
/// legacy engine in a build without the neural engine; the stored member is left as saved.
pub fn load_combat_engine_preference(preferences: &UiPreferences) -> CombatEnginePreference {
    let mut preference = combat_engine_preference(preferences).unwrap_or_default();
    if !neural_combat_available() && preference.mode == CombatEngineMode::NeuralPolicy {
        preference.mode = CombatEngineMode::Legacy;
    }
    preference
}

/// Persist the whole `combat_engine` member without waiting for storage.
pub(crate) fn write_combat_engine_preference(
    preferences: &UiPreferences,
    preference: &CombatEnginePreference,
) -> Result<Update, PreferenceError> {
    let value = serde_json::json!({
        "mode": preference.mode,
        "neural_policy_path": preference.neural_policy_path,
    });
    preferences.begin_set(COMBAT_ENGINE_KEY, value)
}

#[cfg(test)]
#[path = "combat_engine_prefs_tests.rs"]
mod tests;
