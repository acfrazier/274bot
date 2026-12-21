use super::action::ACTION_MASK_LEN;
use super::mlp_policy::{
    parse_policy_header, PolicyError, LEGACY_V1_ACTION_MASK_LEN, MLP_BACKPACK_SLOTS, MLP_INPUT_DIM,
    MLP_ITEM_CLASSES, MLP_ITEM_EMB_DIM, MLP_MAX_HIDDEN_DIM, MLP_WALK_GRID_LEN, RLP_HEADER_LEN,
    RLP_VERSION,
};
use super::obs::{Obs2196, OBS_F32_LEN};
use super::obs_v3::{ObsV3, OBS_V3_F32_LEN};

/// 4-byte file header magic for 5-head `RLG3` (`51`-logit, `ObsV3` `288`-float) GRU checkpoints.
pub const RLG3_MAGIC: [u8; 4] = *b"RLG3";

/// 4-byte file header magic for 5-head `RLG2` (`51`-logit) recurrent GRU policy checkpoints.
pub const RLG_MAGIC: [u8; 4] = *b"RLG2";

/// 4-byte file header magic for legacy 4-head `RLG1` (`47`-logit) recurrent GRU policy checkpoints.
pub const RLG1_MAGIC: [u8; 4] = *b"RLG1";

/// Binary format version (`1`) for `RLG3` / `RLG2` / `RLG1` checkpoints.
pub const RLG_VERSION: u32 = RLP_VERSION;

/// Fixed `RLG1`/`RLG2` binary header byte width (`magic[4] + version_u32 + hidden_dim_u32`).
pub const RLG_HEADER_LEN: usize = RLP_HEADER_LEN;

/// Fixed `RLG3` binary header byte width (`magic[4] + version_u32 + hidden_dim_u32 + obs_f32_len_u32`).
pub const RLG3_HEADER_LEN: usize = 16;

/// Concatenated trunk input width for `RLG3` checkpoints (`288 + 28 * 4 + 225 = 625`).
pub const GRU_V3_INPUT_DIM: usize =
    OBS_V3_F32_LEN + MLP_BACKPACK_SLOTS * MLP_ITEM_EMB_DIM + MLP_WALK_GRID_LEN;

/// Default hidden state width (`256`) used by `WildyPvP` checkpoints.
pub const GRU_DEFAULT_HIDDEN_DIM: usize = 256;

/// Maximum `hidden_dim` accepted by [`super::GruPolicy::from_bytes`].
pub const GRU_MAX_HIDDEN_DIM: u32 = MLP_MAX_HIDDEN_DIM;

/// Exact `RLG3` (`51`-logit, `ObsV3` `288`-float) `f32` parameter count (`701,556` when `H == 256`).
pub const fn expected_gru_v3_param_count(hidden_dim: usize) -> usize {
    expected_gru_param_count_for_dims(hidden_dim, GRU_V3_INPUT_DIM, ACTION_MASK_LEN)
}

/// Exact `RLG2` (`51`-logit) `f32` parameter count for `hidden_dim` (`696,436` when `hidden_dim == 256`).
pub const fn expected_gru_param_count(hidden_dim: usize) -> usize {
    expected_gru_param_count_for_dims(hidden_dim, MLP_INPUT_DIM, ACTION_MASK_LEN)
}

/// Exact legacy `RLG1` (`47`-logit) `f32` parameter count for `hidden_dim` (`695,408` when `hidden_dim == 256`).
pub const fn expected_v1_gru_param_count(hidden_dim: usize) -> usize {
    expected_gru_param_count_for_dims(hidden_dim, MLP_INPUT_DIM, LEGACY_V1_ACTION_MASK_LEN)
}

pub(super) const fn expected_gru_param_count_for_dims(
    hidden_dim: usize,
    input_dim: usize,
    out_dim: usize,
) -> usize {
    let emb = MLP_ITEM_CLASSES * MLP_ITEM_EMB_DIM;
    let enc = hidden_dim * input_dim + hidden_dim + 2 * hidden_dim;
    let gru = 2 * (3 * hidden_dim * hidden_dim) + 2 * (3 * hidden_dim);
    let actor =
        hidden_dim * hidden_dim + hidden_dim + 2 * hidden_dim + out_dim * hidden_dim + out_dim;
    let critic = hidden_dim * hidden_dim + hidden_dim + 2 * hidden_dim + hidden_dim + 1;
    emb + enc + gru + actor + critic
}

pub(super) struct GruHeaderSpec {
    pub(super) header_len: usize,
    pub(super) hidden_dim: usize,
    pub(super) action_dim: usize,
    pub(super) obs_f32_len: usize,
    pub(super) input_dim: usize,
}

pub(super) fn parse_gru_header(bytes: &[u8]) -> Result<GruHeaderSpec, PolicyError> {
    if bytes.len() >= 4 && bytes[..4] == RLG3_MAGIC {
        if bytes.len() < RLG3_HEADER_LEN {
            return Err(PolicyError::TooShort {
                got: bytes.len(),
                min: RLG3_HEADER_LEN,
            });
        }
        let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if version != RLG_VERSION {
            return Err(PolicyError::UnsupportedVersion { got: version });
        }
        let hidden_raw = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        if hidden_raw == 0 || hidden_raw > GRU_MAX_HIDDEN_DIM {
            return Err(PolicyError::InvalidHiddenDim { got: hidden_raw });
        }
        let obs_f32_raw = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
        if obs_f32_raw != OBS_V3_F32_LEN {
            return Err(PolicyError::InvalidObsDim {
                expected: OBS_V3_F32_LEN,
                got: obs_f32_raw,
            });
        }
        return Ok(GruHeaderSpec {
            header_len: RLG3_HEADER_LEN,
            hidden_dim: hidden_raw as usize,
            action_dim: ACTION_MASK_LEN,
            obs_f32_len: OBS_V3_F32_LEN,
            input_dim: GRU_V3_INPUT_DIM,
        });
    }
    let (hidden_dim, action_dim) = parse_policy_header(bytes, RLG_MAGIC, RLG1_MAGIC)?;
    Ok(GruHeaderSpec {
        header_len: RLG_HEADER_LEN,
        hidden_dim,
        action_dim,
        obs_f32_len: OBS_F32_LEN,
        input_dim: MLP_INPUT_DIM,
    })
}

/// Apply the symmetric 1v1 PvP duel legality mask filter in place across the 51-bit v3 mask:
/// clears PvM NPC targets (`40..46`), escape teleports/glory/logout (`48..51`), and already-active
/// overhead protection prayers (`obs_f32[20..23] > 0.5 -> mask[24..27] = false`).
pub fn sanitize_pvp_duel_mask(obs: &Obs2196, mask: &mut [bool; ACTION_MASK_LEN]) {
    sanitize_pvp_duel_mask_f32(obs.f32_slice(), mask);
}

/// [`ObsV3`]-compatible variant of [`sanitize_pvp_duel_mask`].
pub fn sanitize_pvp_duel_mask_v3(obs: &ObsV3, mask: &mut [bool; ACTION_MASK_LEN]) {
    sanitize_pvp_duel_mask_f32(obs.f32_slice(), mask);
}

fn sanitize_pvp_duel_mask_f32(f: &[f32], mask: &mut [bool; ACTION_MASK_LEN]) {
    for bit in &mut mask[40..46] {
        *bit = false;
    }
    for bit in &mut mask[48..51] {
        *bit = false;
    }
    if f[20] > 0.5 {
        mask[24] = false;
    }
    if f[21] > 0.5 {
        mask[25] = false;
    }
    if f[22] > 0.5 {
        mask[26] = false;
    }
}

/// Pre-allocated recurrent GRU hidden state vector $h_t \in \mathbb{R}^H$ (`0` allocs/tick).
#[derive(Debug, Clone, PartialEq)]
pub struct GruState {
    pub(super) h: Vec<f32>,
}

impl Default for GruState {
    fn default() -> Self {
        Self::new(GRU_DEFAULT_HIDDEN_DIM)
    }
}

impl GruState {
    /// Allocate a zero-initialized hidden state vector of width `hidden_dim`.
    pub fn new(hidden_dim: usize) -> Self {
        Self {
            h: vec![0.0; hidden_dim],
        }
    }

    /// Zero out the recurrent hidden state at an episode boundary (`0` heap allocations).
    pub fn reset(&mut self) {
        self.h.fill(0.0);
    }

    /// Hidden dimension of this state buffer.
    pub fn hidden_dim(&self) -> usize {
        self.h.len()
    }

    /// Read-only view of the current hidden state vector $h_t$.
    pub fn as_slice(&self) -> &[f32] {
        &self.h
    }

    /// Mutable view of the current hidden state vector $h_t$.
    pub fn as_mut_slice(&mut self) -> &mut [f32] {
        &mut self.h
    }

    pub(super) fn ensure_dim(&mut self, hidden_dim: usize) {
        if self.h.len() != hidden_dim {
            self.h.clear();
            self.h.resize(hidden_dim, 0.0);
        }
    }
}
