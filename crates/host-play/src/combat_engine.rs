//! The persisted combat-engine choice (`combat_engine` in `panel-ui.json`): the legacy combat
//! state machine, or a neural policy (`RLG2` checkpoint) loaded from a path.

use serde::{Deserialize, Serialize};
use std::sync::RwLock;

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

impl CombatEnginePreference {
    /// Trimmed non-empty `.rlg` policy path when [`CombatEngineMode::NeuralPolicy`] is active.
    pub fn active_neural_policy_path(&self) -> Option<&str> {
        if self.mode != CombatEngineMode::NeuralPolicy {
            return None;
        }
        let trimmed = self.neural_policy_path.trim();
        (!trimmed.is_empty()).then_some(trimmed)
    }
}

/// Thread-safe leaf storage for [`CombatEnginePreference`] shared by [`crate::Play`] and its slot
/// worker threads. Never acquires any other lock while held.
#[derive(Default)]
pub(crate) struct CombatEngineRegistry {
    inner: RwLock<CombatEnginePreference>,
}

impl CombatEngineRegistry {
    pub(crate) fn set(&self, preference: CombatEnginePreference) {
        *self
            .inner
            .write()
            .expect("combat engine preference rwlock poisoned") = preference;
    }

    pub(crate) fn get(&self) -> CombatEnginePreference {
        self.inner
            .read()
            .expect("combat engine preference rwlock poisoned")
            .clone()
    }
}

impl crate::Play {
    /// Update the active [`CombatEnginePreference`] observed by slot threads on this `Play`.
    pub fn set_combat_engine_preference(&self, preference: CombatEnginePreference) {
        self.scripting.friendly.combat_engine.set(preference);
    }

    /// Read the active [`CombatEnginePreference`] for this `Play`.
    pub fn combat_engine_preference(&self) -> CombatEnginePreference {
        self.scripting.friendly.combat_engine.get()
    }
}
