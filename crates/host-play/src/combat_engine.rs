//! The persisted combat-engine choice (`combat_engine` in `panel-ui.json`): the legacy combat
//! state machine, or a neural policy (`RLG2` checkpoint) loaded from a path.

use serde::{Deserialize, Serialize};

/// Top-level key in `panel-ui.json` holding [`CombatEnginePreference`].
pub const COMBAT_ENGINE_KEY: &str = "combat_engine";

/// Which engine plays fights.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CombatEngineMode {
    /// The scripted combat state machine.
    #[default]
    Legacy,
    /// A recurrent neural policy loaded from [`CombatEnginePreference::neural_policy_path`].
    NeuralPolicy,
}

/// The saved combat-engine choice. Absent members keep their defaults, so an older or empty
/// document reads as [`CombatEngineMode::Legacy`] with no policy path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CombatEnginePreference {
    /// The selected engine.
    pub mode: CombatEngineMode,
    /// The `.rlg` policy checkpoint used while `mode` is [`CombatEngineMode::NeuralPolicy`]. It
    /// is kept while the legacy engine is selected so switching back does not lose it.
    pub neural_policy_path: String,
}
