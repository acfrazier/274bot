//! Lockstep Lost City 289 RL-Gym bridge over persistent headless [`client_adapter::Client`] slots
//! and [`api::snapshot::GameSnapshot`].
//!
//! Coordinates a co-located Unix-socket lockstep control loop (`LOCKSTEP_SOCK`) with exact
//! outbound ISAAC wire-byte observation, `NO_TIMEOUT` tick terminators, inbound TCP byte-barrier
//! synchronization, `MultiDiscrete([18, 5, 7, 5, 16])` action decoding (`v3`, `51` mask bits), flat
//! `2,196`-byte [`Obs2196`] observation encoding, and zero-sum / dense escape reward helpers.

mod action;
mod action_combat;
mod action_items;
mod action_mask;
mod action_spells;
#[cfg(any(feature = "live-harness", test))]
mod driver;
mod freeze_track;
mod gru_codec;
mod gru_policy;
#[cfg(any(feature = "live-harness", test))]
mod login;
mod mlp_policy;
mod obs;
mod obs_actors;
mod obs_supplies;
mod obs_v3;
#[cfg(any(feature = "live-harness", test))]
mod observer;
mod policy_eval;
#[cfg(any(feature = "live-harness", test))]
mod reward;
#[cfg(any(feature = "live-harness", test))]
mod rpc;
mod top_refs;

pub use action::{
    compute_action_mask, compute_action_mask_with_friendly, compute_action_mask_with_scope,
    decode_and_dispatch_action, decode_and_dispatch_action_with_target, queue_no_timeout,
    refresh_watchdog_timestamps, ActionDispatchCtx, ActionDispatchReport, CombatMaskScope,
    GymAction, SlotCooldowns, ACTION_HEAD_SIZES, ACTION_MASK_LEN, COMBAT_OP_CAST_COMBAT,
    COMBAT_OP_CAST_FREEZE, COMBAT_OP_CLEAN_LOGOUT, COMBAT_OP_ESCAPE_TELE, COMBAT_OP_RUB_GLORY,
    MAX_USER_EVENTS_PER_TICK,
};
#[cfg(feature = "neural-combat")]
pub(crate) use action_items::potion_doses_of;
pub use action_items::ItemSemanticClass;
#[cfg(feature = "neural-combat")]
pub(crate) use action_mask::active_protect_varp;
#[cfg(any(feature = "live-harness", test))]
pub use driver::{
    LockstepGymEnv, LockstepSlot, LockstepSlotConfig, ResetBatch, SlotObservation, StepBatch,
};
pub use gru_policy::{
    expected_gru_param_count, expected_gru_v3_param_count, expected_v1_gru_param_count,
    sanitize_pvp_duel_mask, sanitize_pvp_duel_mask_v3, GruPolicy, GruScratch, GruState,
    GRU_DEFAULT_HIDDEN_DIM, GRU_MAX_HIDDEN_DIM, GRU_V3_INPUT_DIM, RLG1_MAGIC, RLG3_HEADER_LEN,
    RLG3_MAGIC, RLG_HEADER_LEN, RLG_MAGIC, RLG_VERSION,
};
pub use mlp_policy::{
    expected_param_count, expected_v1_param_count, sanitize_pker_mask, MlpPolicy, MlpPolicyError,
    MlpRng, MlpScratch, PolicyError, PolicyEval, ACTION_HEAD_RANGES, LEGACY_V1_ACTION_MASK_LEN,
    LEGACY_V1_HEAD_RANGES, MLP_BACKPACK_SLOTS, MLP_COLLISION_BLOCK_MASK, MLP_DEFAULT_HIDDEN_DIM,
    MLP_ILLEGAL_LOGIT, MLP_INPUT_DIM, MLP_ITEM_CLASSES, MLP_ITEM_EMB_DIM, MLP_LAYERNORM_EPS,
    MLP_MAX_HIDDEN_DIM, MLP_WALK_GRID_LEN, RLP1_MAGIC, RLP_HEADER_LEN, RLP_MAGIC, RLP_VERSION,
};
pub use obs::{
    encode_obs2196, encode_obs2196_with_target, snapshot_wilderness_level, Obs2196, ObsEncodeInput,
    OBS_BYTE_LEN, OBS_F32_LEN, OBS_I32_LEN,
};
pub use obs_v3::{
    encode_obs_v3, encode_obs_v3_with_target, ObsV3, OBS_V3_BYTE_LEN, OBS_V3_EXTRA_F32_LEN,
    OBS_V3_F32_LEN,
};
#[cfg(any(feature = "live-harness", test))]
pub use observer::{
    bind_lockstep_observer, flush_outbound_wire, poll_client_until_logged_out,
    poll_client_until_synced, poll_network, scrub_client_for_reset, LockstepWireObserver,
    SyncTarget,
};
pub use policy_eval::{ActionSampling, Xorshift64};
#[cfg(any(feature = "live-harness", test))]
pub use reward::{
    compute_escape_reward, compute_zero_sum_pvp_rewards, EscapeOutcome, EscapeRewardConfig,
    EscapeStepMetrics, PvpRewardOutcome, PvpStepMetrics, ZeroSumPvpRewardConfig,
};
#[cfg(any(feature = "live-harness", test))]
pub use rpc::{
    out_bytes_for_slot, ArenaNpcInfo, InspectReply, LockstepRpcClient, ResetReply, StepReply,
    TracedStepReply, WaitLoginReply,
};

/// Errors produced by the lockstep RL-Gym bridge.
#[derive(Debug, thiserror::Error)]
pub enum LockstepGymError {
    /// I/O error on the lockstep Unix domain socket or client TCP stream.
    #[error("lockstep I/O failure: {0}")]
    Io(#[from] std::io::Error),
    /// Malformed JSON payload on the lockstep control channel.
    #[error("lockstep JSON decode failure: {0}")]
    Json(#[from] serde_json::Error),
    /// Engine lockstep controller returned `{"ok": false, "error": ...}`.
    #[error("lockstep RPC rejected `{cmd}`: {error}")]
    RpcRejected {
        /// Command name sent on `LOCKSTEP_SOCK`.
        cmd: String,
        /// Engine error payload.
        error: String,
    },
    /// Engine closed `LOCKSTEP_SOCK` without writing a newline-delimited reply.
    #[error("lockstep control socket closed unexpectedly during `{cmd}`")]
    UnexpectedEof {
        /// Command awaiting a reply when EOF occurred.
        cmd: &'static str,
    },
    /// Engine reply omitted `outBytes` for an active connected player slot.
    #[error("lockstep reply missing outBytes entry for server slot {server_slot}")]
    MissingSlotOutBytes {
        /// 1-based server player slot index.
        server_slot: i32,
    },
    /// Out-of-range discrete action index in `MultiDiscrete([18, 5, 7, 5, 16])`.
    #[error("invalid GymAction head `{head}` value {value} (arity {arity})")]
    InvalidActionHead {
        /// Head name (`move`, `consume`, `pray`, `equip`, or `combat`).
        head: &'static str,
        /// Provided index.
        value: usize,
        /// Exclusive upper bound for that head.
        arity: usize,
    },
    /// Action slice passed to `LockstepGymEnv::step` did not match the connected slot count.
    #[error("action batch length {got} does not match connected slot count {expected}")]
    SlotCountMismatch {
        /// Connected slot count.
        expected: usize,
        /// Provided action slice length.
        got: usize,
    },
    /// Outbound packet encoding or stream write failed.
    #[error("outbound packet error: {0}")]
    Packet(String),
    /// Client setup, login, or game-data table initialization failed.
    #[error("client setup failure: {0}")]
    Setup(String),
    /// Client disconnected or failed to reach the inbound TCP byte/generation barrier in time.
    #[error(
        "slot `{username}` sync timeout (bytes_in={bytes_in}/{target_bytes}, pi={pi}/{target_pi}, ni={ni}/{target_ni}, scene={scene_state})"
    )]
    SyncTimeout {
        /// Slot account label.
        username: String,
        /// Observed cumulative inbound TCP bytes.
        bytes_in: u64,
        /// Target `outBytes[slot]` from the lockstep engine.
        target_bytes: u64,
        /// Observed `PLAYER_INFO` generation.
        pi: u64,
        /// Target `PLAYER_INFO` generation.
        target_pi: u64,
        /// Observed `NPC_INFO` generation.
        ni: u64,
        /// Target `NPC_INFO` generation.
        target_ni: u64,
        /// Observed `Client.scene_state`.
        scene_state: i32,
    },
}

#[cfg(test)]
mod attack_gate_tests;
#[cfg(test)]
mod friendly_tests;
#[cfg(test)]
mod pvm_tests;
#[cfg(test)]
mod tests;
