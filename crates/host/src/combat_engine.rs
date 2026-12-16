//! The persisted combat-engine choice (`combat_engine` in `panel-ui.json`): the legacy combat
//! state machine, or a neural policy (`RLG2` checkpoint) loaded from a path.

use serde::{Deserialize, Serialize};
use std::sync::RwLock;

/// Top-level key in `panel-ui.json` holding [`CombatEnginePreference`].
pub const COMBAT_ENGINE_KEY: &str = "combat_engine";

/// Policy key naming the bundled general PvE `RLG2` model (`pve_general_gru.rlg`).
pub const BUNDLED_PVE_POLICY: &str = "pve";
/// Policy key naming the bundled Wilderness swarm PvP `RLG2` model (`pvp_wildy_swarm_gru.rlg`).
pub const BUNDLED_PVP_POLICY: &str = "pvp";

/// Which engine plays fights.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CombatEngineMode {
    /// The scripted combat state machine.
    #[default]
    Legacy,
    /// A recurrent neural policy: the bundled PvE model, or the one named by
    /// [`CombatEnginePreference::neural_policy_path`].
    NeuralPolicy,
}

/// The saved combat-engine choice. Absent members keep their defaults, so an older or empty
/// document reads as [`CombatEngineMode::Legacy`] with no policy path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CombatEnginePreference {
    /// The selected engine.
    pub mode: CombatEngineMode,
    /// The policy used while `mode` is [`CombatEngineMode::NeuralPolicy`]: blank for the bundled
    /// PvE model, [`BUNDLED_PVE_POLICY`] / [`BUNDLED_PVP_POLICY`], or a `.rlg` file path. It is
    /// kept while the legacy engine is selected so switching back does not lose it.
    pub neural_policy_path: String,
}

impl CombatEnginePreference {
    /// Policy key to load when [`CombatEngineMode::NeuralPolicy`] is active: the trimmed
    /// `neural_policy_path`, or [`BUNDLED_PVE_POLICY`] while it is blank.
    pub fn active_neural_policy_path(&self) -> Option<&str> {
        if self.mode != CombatEngineMode::NeuralPolicy {
            return None;
        }
        let trimmed = self.neural_policy_path.trim();
        Some(if trimmed.is_empty() {
            BUNDLED_PVE_POLICY
        } else {
            trimmed
        })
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
