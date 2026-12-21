//! Pure-Rust zero-allocation `MlpPolicy` inference over [`Obs2196`] and `RLP2` (`51`-logit v3) or
//! backward-compatible `RLP1` (`47`-logit legacy v2) binary weights.
//!
//! Evaluates `MaskedMultiDiscreteActorCritic` (`item_emb(16×4)` + `605`-dim feature encoder +
//! separate 2-layer `LayerNorm` + `tanh` actor and critic trunks) with zero external ML
//! dependencies, zero `unsafe`, zero per-tick heap allocations, and `< 1e-5` PyTorch parity.

use std::fs;
use std::path::Path;

use super::action::ACTION_MASK_LEN;
use super::obs::{Obs2196, OBS_F32_LEN};
pub(super) use super::policy_eval::finalize_policy_eval;
pub use super::policy_eval::{sanitize_pker_mask, MlpRng, PolicyEval};

/// 4-byte file header magic for 5-head `RLP2` (`51`-logit) policy checkpoints.
pub const RLP_MAGIC: [u8; 4] = *b"RLP2";

/// 4-byte file header magic for legacy 4-head `RLP1` (`47`-logit) policy checkpoints.
pub const RLP1_MAGIC: [u8; 4] = *b"RLP1";

/// Flattened action-logit count of legacy 4-head `RLP1`/`RLG1` checkpoints (`18 + 5 + 7 + 17 = 47`).
pub const LEGACY_V1_ACTION_MASK_LEN: usize = 47;

/// Binary format version (`1`).
pub const RLP_VERSION: u32 = 1;

/// Fixed `RLP` binary header byte width (`magic[4] + version_u32 + hidden_dim_u32`).
pub const RLP_HEADER_LEN: usize = 12;

/// Number of discrete backpack semantic classes embedded by `item_emb`.
pub const MLP_ITEM_CLASSES: usize = 16;

/// Embedding width per backpack slot (`28 * 4 = 112` features).
pub const MLP_ITEM_EMB_DIM: usize = 4;

/// Number of backpack item-class slots read from `Obs2196::i32_slice()[0..28]`.
pub const MLP_BACKPACK_SLOTS: usize = 28;

/// Number of `15x15` local walkability flags read from `Obs2196::i32_slice()[56..281]`.
pub const MLP_WALK_GRID_LEN: usize = 225;

/// Concatenated trunk input width (`268 + 28 * 4 + 225 = 605`).
pub const MLP_INPUT_DIM: usize =
    OBS_F32_LEN + MLP_BACKPACK_SLOTS * MLP_ITEM_EMB_DIM + MLP_WALK_GRID_LEN;

/// Default hidden layer width (`256`) used by `WildyPvP` checkpoints.
pub const MLP_DEFAULT_HIDDEN_DIM: usize = 256;

/// Maximum `hidden_dim` accepted by [`MlpPolicy::from_bytes`].
pub const MLP_MAX_HIDDEN_DIM: u32 = 4096;

/// Collision-flag mask (`0x0128_01FF`) tested to produce `1.0` (walkable) vs `0.0` (blocked).
pub const MLP_COLLISION_BLOCK_MASK: i32 = 0x0128_01FF;

/// Logit fill value applied to masked-out discrete actions (matches PyTorch `masked_fill(-1e9)`).
pub const MLP_ILLEGAL_LOGIT: f32 = -1.0e9;

/// `nn.LayerNorm` epsilon (`1e-5`) matching PyTorch default.
pub const MLP_LAYERNORM_EPS: f32 = 1.0e-5;

/// Half-open `[lo, hi)` slice ranges for v3 `MultiDiscrete([18, 5, 7, 5, 16])` (`51` bits).
pub const ACTION_HEAD_RANGES: [(usize, usize); 5] =
    [(0, 18), (18, 23), (23, 30), (30, 35), (35, 51)];

/// Half-open `[lo, hi)` slice ranges for legacy `MultiDiscrete([18, 5, 7, 17])` (`47` bits).
pub const LEGACY_V1_HEAD_RANGES: [(usize, usize); 4] = [(0, 18), (18, 23), (23, 30), (30, 47)];

/// Errors produced when loading or decoding a binary policy checkpoint.
#[derive(Debug, thiserror::Error)]
pub enum MlpPolicyError {
    /// Filesystem I/O failure reading a `.rlp` or `.rlg` file.
    #[error("failed to read RLP policy file: {0}")]
    Io(#[from] std::io::Error),
    /// Provided slice was shorter than [`RLP_HEADER_LEN`].
    #[error("RLP buffer too short: got {got} bytes, need at least {min}")]
    TooShort {
        /// Observed buffer byte length.
        got: usize,
        /// Required header byte length (`12`).
        min: usize,
    },
    /// Leading 4 bytes did not match expected checkpoint magic.
    #[error("invalid policy magic {got:?} (expected {expected:?})")]
    BadMagic {
        /// Expected 4-byte header magic (`RLP2` or `RLG2`).
        expected: [u8; 4],
        /// Observed 4-byte header magic.
        got: [u8; 4],
    },
    /// Header version did not match [`RLP_VERSION`].
    #[error("unsupported RLP format version {got} (expected {RLP_VERSION})")]
    UnsupportedVersion {
        /// Observed format version.
        got: u32,
    },
    /// Header `hidden_dim` was `0` or exceeded [`MLP_MAX_HIDDEN_DIM`].
    #[error("invalid RLP hidden_dim {got} (expected 1..={MLP_MAX_HIDDEN_DIM})")]
    InvalidHiddenDim {
        /// Observed `hidden_dim` header field.
        got: u32,
    },
    /// Total byte length did not match `12 + param_count * 4`.
    #[error(
        "RLP byte length mismatch for hidden_dim={hidden_dim}: expected {expected} bytes, got {got}"
    )]
    ByteLengthMismatch {
        /// Parsed hidden layer width.
        hidden_dim: usize,
        /// Expected exact file byte length.
        expected: usize,
        /// Observed buffer byte length.
        got: usize,
    },
    /// Decoded `f32` weight was `NaN` or infinite.
    #[error("non-finite f32 weight at parameter index {index}")]
    NonFiniteWeight {
        /// 0-based `f32` parameter index after the 12-byte header.
        index: usize,
    },
    /// Header `obs_f32_len` did not match the compiled v3 observation layout.
    #[error("unsupported RLG3 obs_f32_len {got} (expected {expected})")]
    InvalidObsDim {
        /// Expected `obs_f32_len` (`OBS_V3_F32_LEN`).
        expected: usize,
        /// Observed `obs_f32_len` header field.
        got: usize,
    },
}

/// Format-neutral alias for binary policy checkpoint decode errors (`RLP1`/`RLP2`/`RLG1`/`RLG2`).
pub type PolicyError = MlpPolicyError;

/// Reusable pre-allocated forward-pass workspace (`0` heap allocations per tick).
#[derive(Debug, Clone)]
pub struct MlpScratch {
    feat: [f32; MLP_INPUT_DIM],
    h0: Vec<f32>,
    h1: Vec<f32>,
}

impl Default for MlpScratch {
    fn default() -> Self {
        Self::new(MLP_DEFAULT_HIDDEN_DIM)
    }
}

impl MlpScratch {
    /// Pre-allocate scratch buffers for a policy of width `hidden_dim`.
    pub fn new(hidden_dim: usize) -> Self {
        Self {
            feat: [0.0; MLP_INPUT_DIM],
            h0: vec![0.0; hidden_dim],
            h1: vec![0.0; hidden_dim],
        }
    }

    fn ensure_dim(&mut self, hidden_dim: usize) {
        if self.h0.len() != hidden_dim {
            self.h0.resize(hidden_dim, 0.0);
        }
        if self.h1.len() != hidden_dim {
            self.h1.resize(hidden_dim, 0.0);
        }
    }
}

/// Exact `RLP2` (`51`-logit) parameter count for `hidden_dim` (`457,332` when `hidden_dim == 256`).
pub const fn expected_param_count(hidden_dim: usize) -> usize {
    expected_param_count_for_out(hidden_dim, ACTION_MASK_LEN)
}

/// Exact legacy `RLP1` (`47`-logit) parameter count for `hidden_dim` (`456,304` when `hidden_dim == 256`).
pub const fn expected_v1_param_count(hidden_dim: usize) -> usize {
    expected_param_count_for_out(hidden_dim, LEGACY_V1_ACTION_MASK_LEN)
}

pub(super) const fn expected_param_count_for_out(hidden_dim: usize, out_dim: usize) -> usize {
    let emb = MLP_ITEM_CLASSES * MLP_ITEM_EMB_DIM;
    let shared_trunk = hidden_dim * MLP_INPUT_DIM
        + hidden_dim
        + 2 * hidden_dim
        + hidden_dim * hidden_dim
        + hidden_dim
        + 2 * hidden_dim;
    let actor_out = out_dim * hidden_dim + out_dim;
    let critic_out = hidden_dim + 1;
    emb + (shared_trunk + actor_out) + (shared_trunk + critic_out)
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct LinearLayer {
    pub(super) in_dim: usize,
    pub(super) out_dim: usize,
    pub(super) weight: Vec<f32>,
    pub(super) bias: Vec<f32>,
}

/// Rows in a column-major weight tile. Partial tiles stay row-major.
const ROWS: usize = 64;

impl LinearLayer {
    pub(super) fn write_weight(&self, out: &mut Vec<u8>) {
        let mut tiles = self.weight.chunks_exact(ROWS * self.in_dim);
        for tile in &mut tiles {
            for row in 0..ROWS {
                for col in tile.as_chunks::<ROWS>().0 {
                    out.extend_from_slice(&col[row].to_le_bytes());
                }
            }
        }
        write_f32_slice(out, tiles.remainder());
    }

    pub(super) fn forward(&self, input: &[f32], out: &mut [f32]) {
        self.forward_tile::<1, ROWS>([(input, out)]);
    }

    pub(super) fn forward_four(&self, batch: [(&[f32], &mut [f32]); 4]) {
        self.forward_tile::<4, 16>(batch);
    }

    #[inline]
    fn accumulate<const N: usize, const LANES: usize>(
        &self,
        tile: &[f32],
        start: usize,
        batch: &[(&[f32], &mut [f32]); N],
    ) -> [[f32; LANES]; N] {
        let mut sums = [[0.0; LANES]; N];
        for (j, col) in tile.as_chunks::<ROWS>().0.iter().enumerate() {
            let weights = &col[start..start + LANES];
            for (sum, (input, _)) in sums.iter_mut().zip(batch) {
                let x = input[j];
                if N == 1 && self.in_dim == MLP_INPUT_DIM && x == 0.0 {
                    continue;
                }
                for (acc, &w) in sum.iter_mut().zip(weights) {
                    *acc = if cfg!(any(target_arch = "aarch64", target_feature = "fma")) {
                        w.mul_add(x, *acc)
                    } else {
                        *acc + w * x
                    };
                }
            }
        }
        sums
    }

    fn forward_tile<const N: usize, const LANES: usize>(
        &self,
        mut batch: [(&[f32], &mut [f32]); N],
    ) {
        let mut tiles = self.weight.chunks_exact(ROWS * self.in_dim);
        for (tile_idx, tile) in tiles.by_ref().enumerate() {
            for start in (0..ROWS).step_by(LANES) {
                let offset = tile_idx * ROWS + start;
                let sums = self.accumulate::<N, LANES>(tile, start, &batch);
                for ((_, output), sum) in batch.iter_mut().zip(sums) {
                    for ((dst, &bias), v) in output[offset..]
                        .iter_mut()
                        .zip(&self.bias[offset..])
                        .zip(sum)
                    {
                        *dst = bias + v;
                    }
                }
            }
        }
        let first = self.out_dim / ROWS * ROWS;
        for (input, output) in batch {
            for ((dst, &bias), row) in output[first..]
                .iter_mut()
                .zip(&self.bias[first..])
                .zip(tiles.remainder().chunks_exact(self.in_dim))
            {
                *dst = bias + dot_f32(row, input);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct LayerNorm1d {
    pub(super) dim: usize,
    pub(super) weight: Vec<f32>,
    pub(super) bias: Vec<f32>,
}

impl LayerNorm1d {
    pub(super) fn forward_in_place_tanh(&self, buf: &mut [f32]) {
        debug_assert_eq!(buf.len(), self.dim);
        let inv_n = 1.0 / (self.dim as f32);
        let mean = buf.iter().copied().sum::<f32>() * inv_n;
        let var = buf
            .iter()
            .map(|&v| {
                let diff = v - mean;
                diff * diff
            })
            .sum::<f32>()
            * inv_n;
        let inv_std = 1.0 / (var + MLP_LAYERNORM_EPS).sqrt();
        for ((val, &gamma), &beta) in buf.iter_mut().zip(&self.weight).zip(&self.bias) {
            let normed = (*val - mean) * inv_std * gamma + beta;
            *val = tanh_f32(normed);
        }
    }
}

/// Half-angle Padé `p/q` with `tanh(2x) = 2pq / (p² + q²)` and saturation at ±9.
#[inline]
pub(super) fn tanh_f32(value: f32) -> f32 {
    let x = value.clamp(-9.0, 9.0) * 0.5;
    let s = x * x;
    let p = x * (135_135.0 + s * (17_325.0 + s * (378.0 + s)));
    let q = 135_135.0 + s * (62_370.0 + s * (3_150.0 + s * 28.0));
    (2.0 * p * q / (p * p + q * q)).clamp(-1.0, 1.0)
}

#[derive(Debug, Clone, PartialEq)]
struct MlpTrunk {
    l0: LinearLayer,
    ln0: LayerNorm1d,
    l1: LinearLayer,
    ln1: LayerNorm1d,
    l2: LinearLayer,
}

impl MlpTrunk {
    fn forward(
        &self,
        feat: &[f32; MLP_INPUT_DIM],
        h0: &mut [f32],
        h1: &mut [f32],
        out: &mut [f32],
    ) {
        self.l0.forward(feat, h0);
        self.ln0.forward_in_place_tanh(h0);
        self.l1.forward(h0, h1);
        self.ln1.forward_in_place_tanh(h1);
        self.l2.forward(h1, out);
    }
}

/// Pure-Rust `MaskedMultiDiscreteActorCritic` policy loaded from an `RLP2` or `RLP1` binary file.
#[derive(Debug, Clone, PartialEq)]
pub struct MlpPolicy {
    hidden_dim: usize,
    action_dim: usize,
    item_emb: [[f32; MLP_ITEM_EMB_DIM]; MLP_ITEM_CLASSES],
    actor: MlpTrunk,
    critic: MlpTrunk,
}

impl MlpPolicy {
    /// Decode an `RLP2` (`51`-logit) or `RLP1` (`47`-logit) policy from an in-memory byte slice.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, MlpPolicyError> {
        let (hidden_dim, action_dim) = parse_policy_header(bytes, RLP_MAGIC, RLP1_MAGIC)?;
        let param_total = expected_param_count_for_out(hidden_dim, action_dim);
        let expected_bytes = RLP_HEADER_LEN + param_total * 4;
        if bytes.len() != expected_bytes {
            return Err(MlpPolicyError::ByteLengthMismatch {
                hidden_dim,
                expected: expected_bytes,
                got: bytes.len(),
            });
        }
        let mut cursor = FloatCursor::new(&bytes[RLP_HEADER_LEN..]);
        let item_emb = cursor.read_item_embeddings()?;
        let actor = cursor.read_trunk(hidden_dim, action_dim)?;
        let critic = cursor.read_trunk(hidden_dim, 1)?;
        Ok(Self {
            hidden_dim,
            action_dim,
            item_emb,
            actor,
            critic,
        })
    }

    /// Load and decode an `RLP2` or `RLP1` policy file from disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, MlpPolicyError> {
        let raw = fs::read(path)?;
        Self::from_bytes(&raw)
    }

    /// Serialize this policy back into canonical `RLP2` (or `RLP1` if 47-logit) little-endian bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let magic = if self.action_dim == LEGACY_V1_ACTION_MASK_LEN {
            RLP1_MAGIC
        } else {
            RLP_MAGIC
        };
        let mut out = Vec::with_capacity(RLP_HEADER_LEN + self.param_count() * 4);
        out.extend_from_slice(&magic);
        out.extend_from_slice(&RLP_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.hidden_dim as u32).to_le_bytes());
        for row in &self.item_emb {
            write_f32_slice(&mut out, row);
        }
        write_trunk(&mut out, &self.actor);
        write_trunk(&mut out, &self.critic);
        out
    }

    /// Hidden layer dimension (`256` for standard checkpoints).
    pub const fn hidden_dim(&self) -> usize {
        self.hidden_dim
    }

    /// Actor logit output dimensionality (`51` for `RLP2`, `47` for `RLP1`).
    pub const fn action_dim(&self) -> usize {
        self.action_dim
    }

    /// Binary checkpoint format magic tag (`"RLP2"` or `"RLP1"`).
    pub const fn format_tag(&self) -> &'static str {
        if self.action_dim == LEGACY_V1_ACTION_MASK_LEN {
            "RLP1"
        } else {
            "RLP2"
        }
    }

    /// Total `f32` parameter count across `item_emb`, `actor`, and `critic`.
    pub const fn param_count(&self) -> usize {
        expected_param_count_for_out(self.hidden_dim, self.action_dim)
    }

    /// Allocate a matching [`MlpScratch`] sized for [`Self::hidden_dim`].
    pub fn new_scratch(&self) -> MlpScratch {
        MlpScratch::new(self.hidden_dim)
    }

    /// Run a complete actor-critic forward pass + illegal-action masking with `0` heap allocations.
    pub fn eval(
        &self,
        obs: &Obs2196,
        mask: &[bool; ACTION_MASK_LEN],
        scratch: &mut MlpScratch,
    ) -> PolicyEval {
        scratch.ensure_dim(self.hidden_dim);
        encode_obs_features(obs, &self.item_emb, &mut scratch.feat);

        let mut raw_logits = [0.0f32; ACTION_MASK_LEN];
        self.actor.forward(
            &scratch.feat,
            &mut scratch.h0,
            &mut scratch.h1,
            &mut raw_logits[..self.action_dim],
        );

        let mut critic_out = [0.0f32; 1];
        self.critic.forward(
            &scratch.feat,
            &mut scratch.h0,
            &mut scratch.h1,
            &mut critic_out,
        );

        finalize_policy_eval(raw_logits, mask, self.action_dim, critic_out[0])
    }

    #[cfg(test)]
    pub(crate) fn actor_output_bias_mut_for_test(&mut self) -> &mut [f32] {
        &mut self.actor.l2.bias
    }
}

pub(super) fn encode_obs_features(
    obs: &Obs2196,
    item_emb: &[[f32; MLP_ITEM_EMB_DIM]; MLP_ITEM_CLASSES],
    feat: &mut [f32; MLP_INPUT_DIM],
) {
    encode_obs_features_parts(
        obs.f32_slice(),
        obs.i32_slice(),
        item_emb,
        OBS_F32_LEN,
        feat,
    );
}

pub(super) fn encode_obs_features_parts(
    f32s: &[f32],
    i32s: &[i32],
    item_emb: &[[f32; MLP_ITEM_EMB_DIM]; MLP_ITEM_CLASSES],
    obs_f32_len: usize,
    feat: &mut [f32],
) {
    let copy_len = f32s.len().min(obs_f32_len);
    feat[..copy_len].copy_from_slice(&f32s[..copy_len]);
    if copy_len < obs_f32_len {
        feat[copy_len..obs_f32_len].fill(0.0);
    }

    let emb_base = obs_f32_len;
    for (slot, &tok) in i32s.iter().enumerate().take(MLP_BACKPACK_SLOTS) {
        let cls = tok.clamp(0, (MLP_ITEM_CLASSES as i32) - 1) as usize;
        let dst = emb_base + slot * MLP_ITEM_EMB_DIM;
        feat[dst..dst + MLP_ITEM_EMB_DIM].copy_from_slice(&item_emb[cls]);
    }

    let grid_base = emb_base + MLP_BACKPACK_SLOTS * MLP_ITEM_EMB_DIM;
    for k in 0..MLP_WALK_GRID_LEN {
        let walkable = (i32s[56 + k] & MLP_COLLISION_BLOCK_MASK) == 0;
        feat[grid_base + k] = if walkable { 1.0 } else { 0.0 };
    }
}

pub(super) fn parse_policy_header(
    bytes: &[u8],
    v2_magic: [u8; 4],
    v1_magic: [u8; 4],
) -> Result<(usize, usize), MlpPolicyError> {
    if bytes.len() < RLP_HEADER_LEN {
        return Err(MlpPolicyError::TooShort {
            got: bytes.len(),
            min: RLP_HEADER_LEN,
        });
    }
    let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
    let action_dim = if magic == v2_magic {
        ACTION_MASK_LEN
    } else if magic == v1_magic {
        LEGACY_V1_ACTION_MASK_LEN
    } else {
        return Err(MlpPolicyError::BadMagic {
            expected: v2_magic,
            got: magic,
        });
    };
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if version != RLP_VERSION {
        return Err(MlpPolicyError::UnsupportedVersion { got: version });
    }
    let hidden_raw = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if hidden_raw == 0 || hidden_raw > MLP_MAX_HIDDEN_DIM {
        return Err(MlpPolicyError::InvalidHiddenDim { got: hidden_raw });
    }
    Ok((hidden_raw as usize, action_dim))
}

pub(super) struct FloatCursor<'a> {
    bytes: &'a [u8],
    float_idx: usize,
}

impl<'a> FloatCursor<'a> {
    pub(super) const fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            float_idx: 0,
        }
    }

    fn next_f32(&mut self) -> Result<f32, MlpPolicyError> {
        let off = self.float_idx * 4;
        let val = f32::from_le_bytes([
            self.bytes[off],
            self.bytes[off + 1],
            self.bytes[off + 2],
            self.bytes[off + 3],
        ]);
        let idx = self.float_idx;
        self.float_idx += 1;
        if !val.is_finite() {
            return Err(MlpPolicyError::NonFiniteWeight { index: idx });
        }
        Ok(val)
    }

    pub(super) fn read_vec(&mut self, len: usize) -> Result<Vec<f32>, MlpPolicyError> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.next_f32()?);
        }
        Ok(out)
    }

    pub(super) fn read_item_embeddings(
        &mut self,
    ) -> Result<[[f32; MLP_ITEM_EMB_DIM]; MLP_ITEM_CLASSES], MlpPolicyError> {
        let mut table = [[0.0f32; MLP_ITEM_EMB_DIM]; MLP_ITEM_CLASSES];
        for row in &mut table {
            for cell in row.iter_mut() {
                *cell = self.next_f32()?;
            }
        }
        Ok(table)
    }

    pub(super) fn read_weight(
        &mut self,
        in_dim: usize,
        out_dim: usize,
    ) -> Result<Vec<f32>, MlpPolicyError> {
        let mut weight = vec![0.0; in_dim * out_dim];
        let mut tiles = weight.chunks_exact_mut(ROWS * in_dim);
        for tile in &mut tiles {
            for row in 0..ROWS {
                for col in tile.as_chunks_mut::<ROWS>().0 {
                    col[row] = self.next_f32()?;
                }
            }
        }
        for val in tiles.into_remainder() {
            *val = self.next_f32()?;
        }
        Ok(weight)
    }

    pub(super) fn read_linear(
        &mut self,
        in_dim: usize,
        out_dim: usize,
    ) -> Result<LinearLayer, MlpPolicyError> {
        let weight = self.read_weight(in_dim, out_dim)?;
        let bias = self.read_vec(out_dim)?;
        Ok(LinearLayer {
            in_dim,
            out_dim,
            weight,
            bias,
        })
    }

    pub(super) fn read_layernorm(&mut self, dim: usize) -> Result<LayerNorm1d, MlpPolicyError> {
        let weight = self.read_vec(dim)?;
        let bias = self.read_vec(dim)?;
        Ok(LayerNorm1d { dim, weight, bias })
    }

    fn read_trunk(
        &mut self,
        hidden_dim: usize,
        out_dim: usize,
    ) -> Result<MlpTrunk, MlpPolicyError> {
        let l0 = self.read_linear(MLP_INPUT_DIM, hidden_dim)?;
        let ln0 = self.read_layernorm(hidden_dim)?;
        let l1 = self.read_linear(hidden_dim, hidden_dim)?;
        let ln1 = self.read_layernorm(hidden_dim)?;
        let l2 = self.read_linear(hidden_dim, out_dim)?;
        Ok(MlpTrunk {
            l0,
            ln0,
            l1,
            ln1,
            l2,
        })
    }
}

pub(super) fn write_f32_slice(out: &mut Vec<u8>, vals: &[f32]) {
    for &v in vals {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

pub(super) fn write_linear(out: &mut Vec<u8>, layer: &LinearLayer) {
    layer.write_weight(out);
    write_f32_slice(out, &layer.bias);
}

pub(super) fn write_layernorm(out: &mut Vec<u8>, ln: &LayerNorm1d) {
    write_f32_slice(out, &ln.weight);
    write_f32_slice(out, &ln.bias);
}

fn write_trunk(out: &mut Vec<u8>, trunk: &MlpTrunk) {
    write_linear(out, &trunk.l0);
    write_layernorm(out, &trunk.ln0);
    write_linear(out, &trunk.l1);
    write_layernorm(out, &trunk.ln1);
    write_linear(out, &trunk.l2);
}

fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let (a_chunks, a_rem) = a.as_chunks::<4>();
    let (b_chunks, b_rem) = b.as_chunks::<4>();
    for (&[a0, a1, a2, a3], &[b0, b1, b2, b3]) in a_chunks.iter().zip(b_chunks) {
        s0 += a0 * b0;
        s1 += a1 * b1;
        s2 += a2 * b2;
        s3 += a3 * b3;
    }
    let mut tail = 0.0f32;
    for (&x, &y) in a_rem.iter().zip(b_rem) {
        tail += x * y;
    }
    (s0 + s1) + (s2 + s3) + tail
}

#[cfg(test)]
#[path = "mlp_policy_tests.rs"]
mod tests;
