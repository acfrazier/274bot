//! Pure-Rust zero-allocation `MlpPolicy` inference over [`Obs2196`] and `RLP1` binary weights.
//!
//! Evaluates the 456,304-parameter `MaskedMultiDiscreteActorCritic` (`item_emb(16×4)` + `605`-dim
//! feature encoder + separate 2-layer `LayerNorm` + `tanh` actor and critic trunks) with zero
//! external ML dependencies, zero `unsafe`, and `< 1e-5` PyTorch parity.

use std::fs;
use std::path::Path;

use super::action::{GymAction, ACTION_MASK_LEN};
use super::obs::{Obs2196, OBS_F32_LEN};

/// 4-byte file header magic for `RLP1` policy checkpoints.
pub const RLP_MAGIC: [u8; 4] = *b"RLP1";

/// Binary format version (`1`).
pub const RLP_VERSION: u32 = 1;

/// Fixed `RLP1` binary header byte width (`magic[4] + version_u32 + hidden_dim_u32`).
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

/// Default hidden layer width (`256`) used by `WildyPvP-v1` checkpoints.
pub const MLP_DEFAULT_HIDDEN_DIM: usize = 256;

/// Maximum `hidden_dim` accepted by [`MlpPolicy::from_bytes`].
pub const MLP_MAX_HIDDEN_DIM: u32 = 4096;

/// Collision-flag mask (`0x0128_01FF`) tested to produce `1.0` (walkable) vs `0.0` (blocked).
pub const MLP_COLLISION_BLOCK_MASK: i32 = 0x0128_01FF;

/// Logit fill value applied to masked-out discrete actions (matches PyTorch `masked_fill(-1e9)`).
pub const MLP_ILLEGAL_LOGIT: f32 = -1.0e9;

/// `nn.LayerNorm` epsilon (`1e-5`) matching PyTorch default.
pub const MLP_LAYERNORM_EPS: f32 = 1.0e-5;

/// Half-open `[lo, hi)` slice ranges for `MultiDiscrete([18, 5, 7, 17])`.
pub const ACTION_HEAD_RANGES: [(usize, usize); 4] = [(0, 18), (18, 23), (23, 30), (30, 47)];

/// Errors produced when loading or decoding an `RLP1` binary policy checkpoint.
#[derive(Debug, thiserror::Error)]
pub enum MlpPolicyError {
    /// Filesystem I/O failure reading a `.rlp` file.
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
        /// Expected 4-byte header magic (`RLP1` or `RLG1`).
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
    /// Total byte length did not match `12 + expected_param_count(hidden_dim) * 4`.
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
}

/// Format-neutral alias for binary policy checkpoint decode errors (`RLP1` / `RLG1`).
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

/// Deterministic zero-dependency SplitMix64 PRNG for categorical policy sampling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MlpRng {
    state: u64,
}

impl MlpRng {
    /// Seed a deterministic PRNG instance.
    pub const fn from_seed(seed: u64) -> Self {
        Self {
            state: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    /// Advance state and return a `u64`.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform `f32` in `[0.0, 1.0)` with 24-bit mantissa precision.
    pub fn next_f32(&mut self) -> f32 {
        const SCALE: f32 = 1.0 / ((1u32 << 24) as f32);
        ((self.next_u64() >> 40) as u32) as f32 * SCALE
    }
}

/// Result of one [`MlpPolicy::eval`] forward pass.
#[derive(Debug, Clone, PartialEq)]
pub struct PolicyEval {
    /// Unmasked actor head output (`47` logits).
    pub raw_logits: [f32; ACTION_MASK_LEN],
    /// Masked actor logits (`-1e9` on illegal actions, with per-head index-0 NOOP fallback).
    pub logits: [f32; ACTION_MASK_LEN],
    /// Effective legality mask after applying per-head index-0 NOOP fallback.
    pub effective_mask: [bool; ACTION_MASK_LEN],
    /// Critic scalar state-value estimate $V(s)$.
    pub value: f32,
    /// Greedy `argmax` joint action across `MultiDiscrete([18, 5, 7, 17])`.
    pub greedy_action: GymAction,
}

impl PolicyEval {
    /// Sample a legal joint action from the masked per-head categorical distributions (`0` heap allocs).
    pub fn sample_action(&self, rng: &mut MlpRng) -> GymAction {
        let mut chosen = [0u8; 4];
        for (head_idx, &(lo, hi)) in ACTION_HEAD_RANGES.iter().enumerate() {
            chosen[head_idx] = sample_masked_head(
                &self.logits[lo..hi],
                &self.effective_mask[lo..hi],
                rng.next_f32(),
            );
        }
        GymAction {
            move_op: chosen[0],
            consume_op: chosen[1],
            pray_op: chosen[2],
            combat_op: chosen[3],
        }
    }

    /// Return `greedy_action` when `stochastic == false`, else draw via [`Self::sample_action`].
    pub fn select_action(&self, stochastic: bool, rng: &mut MlpRng) -> GymAction {
        if stochastic {
            self.sample_action(rng)
        } else {
            self.greedy_action
        }
    }
}

/// Apply PKer Bob's 1v1 PvP legality mask filter (`mask[35..41] = false`, `mask[46] = false`).
pub const fn sanitize_pker_mask(raw: &[bool; ACTION_MASK_LEN]) -> [bool; ACTION_MASK_LEN] {
    let mut out = *raw;
    let mut idx = 35;
    while idx < 41 {
        out[idx] = false;
        idx += 1;
    }
    out[46] = false;
    out
}

/// Exact parameter count for a given `hidden_dim` (`456,304` when `hidden_dim == 256`).
pub const fn expected_param_count(hidden_dim: usize) -> usize {
    let emb = MLP_ITEM_CLASSES * MLP_ITEM_EMB_DIM;
    let shared_trunk = hidden_dim * MLP_INPUT_DIM
        + hidden_dim
        + 2 * hidden_dim
        + hidden_dim * hidden_dim
        + hidden_dim
        + 2 * hidden_dim;
    let actor_out = ACTION_MASK_LEN * hidden_dim + ACTION_MASK_LEN;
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

impl LinearLayer {
    pub(super) fn forward(&self, input: &[f32], out: &mut [f32]) {
        debug_assert_eq!(input.len(), self.in_dim);
        debug_assert_eq!(out.len(), self.out_dim);
        for (row_idx, (dst, &b)) in out.iter_mut().zip(&self.bias).enumerate() {
            let row_start = row_idx * self.in_dim;
            let w_row = &self.weight[row_start..row_start + self.in_dim];
            *dst = b + dot_f32(w_row, input);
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
            *val = normed.tanh();
        }
    }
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

/// Pure-Rust `MaskedMultiDiscreteActorCritic` policy loaded from an `RLP1` binary file.
#[derive(Debug, Clone, PartialEq)]
pub struct MlpPolicy {
    hidden_dim: usize,
    item_emb: [[f32; MLP_ITEM_EMB_DIM]; MLP_ITEM_CLASSES],
    actor: MlpTrunk,
    critic: MlpTrunk,
}

impl MlpPolicy {
    /// Decode an `RLP1` policy from an in-memory byte slice.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, MlpPolicyError> {
        let hidden_dim = parse_policy_header(bytes, RLP_MAGIC)?;
        let param_total = expected_param_count(hidden_dim);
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
        let actor = cursor.read_trunk(hidden_dim, ACTION_MASK_LEN)?;
        let critic = cursor.read_trunk(hidden_dim, 1)?;
        Ok(Self {
            hidden_dim,
            item_emb,
            actor,
            critic,
        })
    }

    /// Load and decode an `RLP1` policy file from disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, MlpPolicyError> {
        let raw = fs::read(path)?;
        Self::from_bytes(&raw)
    }

    /// Serialize this policy back into canonical `RLP1` little-endian binary bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(RLP_HEADER_LEN + self.param_count() * 4);
        out.extend_from_slice(&RLP_MAGIC);
        out.extend_from_slice(&RLP_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.hidden_dim as u32).to_le_bytes());
        for row in &self.item_emb {
            write_f32_slice(&mut out, row);
        }
        write_trunk(&mut out, &self.actor);
        write_trunk(&mut out, &self.critic);
        out
    }

    /// Hidden layer dimension (`256` for `WildyPvP-v1`).
    pub const fn hidden_dim(&self) -> usize {
        self.hidden_dim
    }

    /// Total `f32` parameter count across `item_emb`, `actor`, and `critic`.
    pub const fn param_count(&self) -> usize {
        expected_param_count(self.hidden_dim)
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
            &mut raw_logits,
        );

        let mut critic_out = [0.0f32; 1];
        self.critic.forward(
            &scratch.feat,
            &mut scratch.h0,
            &mut scratch.h1,
            &mut critic_out,
        );

        let (logits, effective_mask, greedy_action) = apply_action_mask(&raw_logits, mask);
        PolicyEval {
            raw_logits,
            logits,
            effective_mask,
            value: critic_out[0],
            greedy_action,
        }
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
    let f32s = obs.f32_slice();
    let i32s = obs.i32_slice();
    feat[0..OBS_F32_LEN].copy_from_slice(f32s);

    let emb_base = OBS_F32_LEN;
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
    expected_magic: [u8; 4],
) -> Result<usize, MlpPolicyError> {
    if bytes.len() < RLP_HEADER_LEN {
        return Err(MlpPolicyError::TooShort {
            got: bytes.len(),
            min: RLP_HEADER_LEN,
        });
    }
    let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if magic != expected_magic {
        return Err(MlpPolicyError::BadMagic {
            expected: expected_magic,
            got: magic,
        });
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if version != RLP_VERSION {
        return Err(MlpPolicyError::UnsupportedVersion { got: version });
    }
    let hidden_raw = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if hidden_raw == 0 || hidden_raw > MLP_MAX_HIDDEN_DIM {
        return Err(MlpPolicyError::InvalidHiddenDim { got: hidden_raw });
    }
    Ok(hidden_raw as usize)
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

    pub(super) fn read_linear(
        &mut self,
        in_dim: usize,
        out_dim: usize,
    ) -> Result<LinearLayer, MlpPolicyError> {
        let weight = self.read_vec(out_dim * in_dim)?;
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
    write_f32_slice(out, &layer.weight);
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

pub(super) fn apply_action_mask(
    raw_logits: &[f32; ACTION_MASK_LEN],
    mask: &[bool; ACTION_MASK_LEN],
) -> ([f32; ACTION_MASK_LEN], [bool; ACTION_MASK_LEN], GymAction) {
    let mut masked = *raw_logits;
    let mut effective = *mask;
    let mut argmax = [0u8; 4];

    for (head_idx, &(lo, hi)) in ACTION_HEAD_RANGES.iter().enumerate() {
        if !effective[lo..hi].iter().any(|&ok| ok) {
            effective[lo] = true;
        }
        let mut best_rel = 0usize;
        let mut best_val = f32::NEG_INFINITY;
        for rel in 0..(hi - lo) {
            let idx = lo + rel;
            let logit = if effective[idx] {
                raw_logits[idx]
            } else {
                MLP_ILLEGAL_LOGIT
            };
            masked[idx] = logit;
            if logit > best_val {
                best_val = logit;
                best_rel = rel;
            }
        }
        argmax[head_idx] = best_rel as u8;
    }

    let action = GymAction {
        move_op: argmax[0],
        consume_op: argmax[1],
        pray_op: argmax[2],
        combat_op: argmax[3],
    };
    (masked, effective, action)
}

fn sample_masked_head(logits: &[f32], legal: &[bool], u_unit: f32) -> u8 {
    let mut max_logit = f32::NEG_INFINITY;
    let mut last_legal = 0u8;
    for (idx, (&logit, &ok)) in logits.iter().zip(legal).enumerate() {
        if ok {
            last_legal = idx as u8;
            if logit > max_logit {
                max_logit = logit;
            }
        }
    }
    let mut weights = [0.0f32; 18];
    let mut sum = 0.0f32;
    for (idx, (&logit, &ok)) in logits.iter().zip(legal).enumerate() {
        if ok {
            let w = (logit - max_logit).exp();
            weights[idx] = w;
            sum += w;
        }
    }
    if !sum.is_finite() || sum <= 0.0 {
        return last_legal;
    }
    let threshold = u_unit.clamp(0.0, 0.999_999_94) * sum;
    let mut acc = 0.0f32;
    for (idx, &ok) in legal.iter().enumerate() {
        if ok {
            acc += weights[idx];
            if threshold < acc {
                return idx as u8;
            }
        }
    }
    last_legal
}

#[cfg(test)]
#[path = "mlp_policy_tests.rs"]
mod tests;
