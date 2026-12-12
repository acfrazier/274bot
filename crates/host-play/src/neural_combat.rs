//! Feature-flagged (`--features neural-combat`) pure-Rust recurrent GRU combat runtime, shared
//! weight cache ([`NeuralPolicyHandle`] / [`NeuralPolicyCache`]), per-slot driver
//! ([`NeuralCombatDriver`]), and [`crate::Play`] live-slot integration.

mod driver;
mod hub;
mod policy_cache;
#[cfg(test)]
pub(crate) mod tests;

pub use crate::friendly::{FriendlyNameError, FriendlySet, FriendlyTargetConfig};
pub use crate::lockstep_gym::{
    compute_action_mask, compute_action_mask_with_friendly, decode_and_dispatch_action,
    encode_obs2196, expected_gru_param_count, expected_param_count, expected_v1_gru_param_count,
    expected_v1_param_count, queue_no_timeout, refresh_watchdog_timestamps, sanitize_pker_mask,
    sanitize_pvp_duel_mask, ActionDispatchCtx, ActionDispatchReport, ActionSampling, GruPolicy,
    GruScratch, GruState, GymAction, ItemSemanticClass, LockstepGymError, MlpPolicy, MlpRng,
    MlpScratch, Obs2196, ObsEncodeInput, PolicyError, PolicyEval, SlotCooldowns, Xorshift64,
    ACTION_HEAD_RANGES, ACTION_HEAD_SIZES, ACTION_MASK_LEN, COMBAT_OP_CAST_COMBAT,
    COMBAT_OP_CAST_FREEZE, COMBAT_OP_CLEAN_LOGOUT, COMBAT_OP_ESCAPE_TELE, COMBAT_OP_RUB_GLORY,
    GRU_DEFAULT_HIDDEN_DIM, MAX_USER_EVENTS_PER_TICK, OBS_BYTE_LEN, OBS_F32_LEN, OBS_I32_LEN,
    RLG1_MAGIC, RLG_HEADER_LEN, RLG_MAGIC, RLG_VERSION, RLP1_MAGIC, RLP_HEADER_LEN, RLP_MAGIC,
    RLP_VERSION,
};
pub use driver::{NeuralCombatDriver, NeuralCombatStepOutcome};
pub(crate) use hub::NeuralSlotTickEnv;
pub use hub::{NeuralCombatHub, NeuralCombatSlotStatus};
pub use policy_cache::{NeuralPolicyCache, NeuralPolicyHandle};
pub use script::neural_combat::{
    NeuralCombatArgs, NeuralCombatConfig, NeuralCombatStopReason, NeuralOutcome, NeuralRipcord,
    NeuralRipcordReason, DEFAULT_NEURAL_COMBAT_SEED,
};

/// Errors produced when loading or stepping a [`NeuralCombatDriver`].
#[derive(Debug, thiserror::Error)]
pub enum NeuralCombatError {
    /// Failed to read or decode an `RLG2` / `RLG1` binary checkpoint.
    #[error("neural policy load error: {0}")]
    Policy(#[from] PolicyError),
    /// Outbound packet serialization or action validation error.
    #[error("neural combat dispatch error: {0}")]
    Dispatch(#[from] LockstepGymError),
    /// Requested slot has no selected game-data tables bound for combat inference.
    #[error("neural combat requires selected game data tables on this Play profile")]
    MissingGameData,
}

impl crate::Play {
    /// Start (or restart with zeroed GRU hidden state) pure-Rust neural combat on `account`.
    pub fn start_neural_combat_slot(
        &self,
        account: &str,
        config: NeuralCombatConfig,
    ) -> Result<(), NeuralCombatError> {
        if self.assets.game_data.is_none() {
            return Err(NeuralCombatError::MissingGameData);
        }
        self.scripting
            .neural_combat
            .start_slot(account, config, self.nav.world.clone())?;
        self.wake(account);
        Ok(())
    }

    /// Stop `account`'s active pure-Rust neural combat session.
    pub fn stop_neural_combat_slot(&self, account: &str) -> Option<NeuralCombatStopReason> {
        let stopped = self.scripting.neural_combat.stop_slot(account);
        if stopped.is_some() {
            self.wake(account);
        }
        stopped
    }

    /// Read-only status of `account`'s neural combat session (`None` if never started or removed).
    pub fn neural_combat_slot_status(&self, account: &str) -> Option<NeuralCombatSlotStatus> {
        self.scripting.neural_combat.slot_status(account)
    }

    /// Shared `Arc<GruPolicy>` checkpoint cache owned by this `Play`.
    pub fn neural_policy_cache(&self) -> &NeuralPolicyCache {
        self.scripting.neural_combat.policy_cache()
    }
}
