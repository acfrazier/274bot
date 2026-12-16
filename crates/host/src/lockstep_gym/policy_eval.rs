//! Shared zero-allocation masked MultiDiscrete evaluation, legacy `47`-logit -> `v3` `51`-logit
//! projection, and SplitMix64 categorical sampling for [`super::MlpPolicy`] and [`super::GruPolicy`].

use super::action::{GymAction, ACTION_MASK_LEN};
use super::mlp_policy::{
    ACTION_HEAD_RANGES, LEGACY_V1_ACTION_MASK_LEN, LEGACY_V1_HEAD_RANGES, MLP_ILLEGAL_LOGIT,
};

/// Deterministic zero-dependency `xorshift64` PRNG for categorical policy sampling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Xorshift64 {
    state: u64,
}

impl Default for Xorshift64 {
    fn default() -> Self {
        Self::from_seed(0x274B_07C0_4BA7_0001)
    }
}

impl Xorshift64 {
    /// Seed a deterministic `xorshift64` PRNG (`seed == 0` maps to a fixed non-zero state).
    pub const fn from_seed(seed: u64) -> Self {
        let state = if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        };
        Self { state }
    }

    /// Advance state via `[13, 7, 17]` xorshift64 and return a non-zero `u64`.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// Uniform `f32` in `[0.0, 1.0)` with 24-bit mantissa precision.
    pub fn next_f32(&mut self) -> f32 {
        u64_to_unit_f32(self.next_u64())
    }
}

const fn u64_to_unit_f32(bits: u64) -> f32 {
    const SCALE: f32 = 1.0 / ((1u32 << 24) as f32);
    ((bits >> 40) as u32) as f32 * SCALE
}

/// Action selection strategy (`Greedy` argmax or temperature-scaled `Stochastic`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum ActionSampling {
    /// Deterministic `argmax` over masked legal logits.
    #[default]
    Greedy,
    /// Softmax categorical sampling scaled by `temperature` (`<= 1e-4` falls back to greedy).
    Stochastic {
        /// Softmax sampling temperature (`1.0` = standard softmax; `< 1.0` = low-temperature).
        temperature: f32,
    },
}

impl ActionSampling {
    /// Construct from `(stochastic, temperature)` config flags.
    pub fn from_config(stochastic: bool, temperature: f32) -> Self {
        if stochastic && temperature.is_finite() && temperature > 1e-4 {
            Self::Stochastic { temperature }
        } else {
            Self::Greedy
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
        u64_to_unit_f32(self.next_u64())
    }
}

/// Result of one [`super::MlpPolicy::eval`] or [`super::GruPolicy::eval`] forward pass.
#[derive(Debug, Clone, PartialEq)]
pub struct PolicyEval {
    /// Unmasked actor head output (`[0..action_dim]` populated; `51` for `RLP2`/`RLG2`, `47` for `RLP1`/`RLG1`).
    pub raw_logits: [f32; ACTION_MASK_LEN],
    /// Masked actor logits (`-1e9` on illegal actions, with per-head index-0 NOOP fallback).
    pub logits: [f32; ACTION_MASK_LEN],
    /// Effective legality mask after applying per-head index-0 NOOP fallback.
    pub effective_mask: [bool; ACTION_MASK_LEN],
    /// Active logit dimensionality (`51` for `RLP2`/`RLG2`, `47` for legacy `RLP1`/`RLG1`).
    pub action_dim: usize,
    /// Critic scalar state-value estimate $V(s)$.
    pub value: f32,
    /// Greedy `argmax` joint action projected into 5-head `MultiDiscrete([18, 5, 7, 5, 16])`.
    pub greedy_action: GymAction,
}

impl PolicyEval {
    /// Sample a legal joint action from the masked per-head categorical distributions (`0` heap allocs).
    pub fn sample_action(&self, rng: &mut MlpRng) -> GymAction {
        if self.action_dim == LEGACY_V1_ACTION_MASK_LEN {
            let mut chosen = [0u8; 4];
            for (head_idx, &(lo, hi)) in LEGACY_V1_HEAD_RANGES.iter().enumerate() {
                chosen[head_idx] = sample_masked_head(
                    &self.logits[lo..hi],
                    &self.effective_mask[lo..hi],
                    rng.next_f32(),
                );
            }
            return GymAction::from_legacy_v2_unchecked(chosen[0], chosen[1], chosen[2], chosen[3]);
        }
        let mut chosen = [0u8; 5];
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
            equip_op: chosen[3],
            combat_op: chosen[4],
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

    /// Select a legal joint action under `sampling` (`Greedy` or temperature-scaled `Stochastic`)
    /// using [`Xorshift64`] (`0` heap allocations).
    pub fn select_with_sampling(
        &self,
        sampling: ActionSampling,
        rng: &mut Xorshift64,
    ) -> GymAction {
        let ActionSampling::Stochastic { temperature } = sampling else {
            return self.greedy_action;
        };
        if !temperature.is_finite() || temperature <= 1e-4 {
            return self.greedy_action;
        }
        self.sample_action_temp(1.0 / temperature, rng)
    }

    fn sample_action_temp(&self, inv_temp: f32, rng: &mut Xorshift64) -> GymAction {
        if self.action_dim == LEGACY_V1_ACTION_MASK_LEN {
            let mut chosen = [0u8; 4];
            for (head_idx, &(lo, hi)) in LEGACY_V1_HEAD_RANGES.iter().enumerate() {
                chosen[head_idx] = sample_masked_head_scaled(
                    &self.logits[lo..hi],
                    &self.effective_mask[lo..hi],
                    inv_temp,
                    rng.next_f32(),
                );
            }
            return GymAction::from_legacy_v2_unchecked(chosen[0], chosen[1], chosen[2], chosen[3]);
        }
        let mut chosen = [0u8; 5];
        for (head_idx, &(lo, hi)) in ACTION_HEAD_RANGES.iter().enumerate() {
            chosen[head_idx] = sample_masked_head_scaled(
                &self.logits[lo..hi],
                &self.effective_mask[lo..hi],
                inv_temp,
                rng.next_f32(),
            );
        }
        GymAction {
            move_op: chosen[0],
            consume_op: chosen[1],
            pray_op: chosen[2],
            equip_op: chosen[3],
            combat_op: chosen[4],
        }
    }
}

/// Apply PKer Bob's 1v1 PvP legality mask filter (`mask[40..46] = false`, `mask[50] = false`).
pub const fn sanitize_pker_mask(raw: &[bool; ACTION_MASK_LEN]) -> [bool; ACTION_MASK_LEN] {
    let mut out = *raw;
    let mut idx = 40;
    while idx < 46 {
        out[idx] = false;
        idx += 1;
    }
    out[50] = false;
    out
}

pub(super) fn finalize_policy_eval(
    raw_logits: [f32; ACTION_MASK_LEN],
    mask: &[bool; ACTION_MASK_LEN],
    action_dim: usize,
    value: f32,
) -> PolicyEval {
    let (logits, effective_mask, greedy_action) = if action_dim == LEGACY_V1_ACTION_MASK_LEN {
        apply_legacy_v1_action_mask(&raw_logits, mask)
    } else {
        apply_v3_action_mask(&raw_logits, mask)
    };
    PolicyEval {
        raw_logits,
        logits,
        effective_mask,
        action_dim,
        value,
        greedy_action,
    }
}

fn apply_v3_action_mask(
    raw_logits: &[f32; ACTION_MASK_LEN],
    mask: &[bool; ACTION_MASK_LEN],
) -> ([f32; ACTION_MASK_LEN], [bool; ACTION_MASK_LEN], GymAction) {
    let mut masked = *raw_logits;
    let mut effective = *mask;
    let mut argmax = [0u8; 5];
    for (head_idx, &(lo, hi)) in ACTION_HEAD_RANGES.iter().enumerate() {
        argmax[head_idx] = mask_and_argmax_head(raw_logits, &mut masked, &mut effective, lo, hi);
    }
    let action = GymAction {
        move_op: argmax[0],
        consume_op: argmax[1],
        pray_op: argmax[2],
        equip_op: argmax[3],
        combat_op: argmax[4],
    };
    (masked, effective, action)
}

fn apply_legacy_v1_action_mask(
    raw_logits: &[f32; ACTION_MASK_LEN],
    mask51: &[bool; ACTION_MASK_LEN],
) -> ([f32; ACTION_MASK_LEN], [bool; ACTION_MASK_LEN], GymAction) {
    let mut masked = [MLP_ILLEGAL_LOGIT; ACTION_MASK_LEN];
    let mut effective = project_v3_mask_to_legacy47(mask51);
    let mut argmax = [0u8; 4];
    for (head_idx, &(lo, hi)) in LEGACY_V1_HEAD_RANGES.iter().enumerate() {
        argmax[head_idx] = mask_and_argmax_head(raw_logits, &mut masked, &mut effective, lo, hi);
    }
    let action = GymAction::from_legacy_v2_unchecked(argmax[0], argmax[1], argmax[2], argmax[3]);
    (masked, effective, action)
}

fn project_v3_mask_to_legacy47(mask51: &[bool; ACTION_MASK_LEN]) -> [bool; ACTION_MASK_LEN] {
    let mut out = [false; ACTION_MASK_LEN];
    out[0..30].copy_from_slice(&mask51[0..30]);
    out[30..41].copy_from_slice(&mask51[35..46]);
    out[41] = mask51[31];
    out[42] = mask51[32];
    out[43] = mask51[34];
    out[44..47].copy_from_slice(&mask51[48..51]);
    out
}

fn mask_and_argmax_head(
    raw_logits: &[f32; ACTION_MASK_LEN],
    masked: &mut [f32; ACTION_MASK_LEN],
    effective: &mut [bool; ACTION_MASK_LEN],
    lo: usize,
    hi: usize,
) -> u8 {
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
    best_rel as u8
}

fn sample_masked_head(logits: &[f32], legal: &[bool], u_unit: f32) -> u8 {
    sample_masked_head_scaled(logits, legal, 1.0, u_unit)
}

fn sample_masked_head_scaled(logits: &[f32], legal: &[bool], inv_temp: f32, u_unit: f32) -> u8 {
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
            let w = ((logit - max_logit) * inv_temp).exp();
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
