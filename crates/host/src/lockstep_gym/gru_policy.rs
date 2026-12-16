//! Pure-Rust zero-allocation `GruPolicy` inference over [`Obs2196`] and `RLG2` (`51`-logit v3) or
//! backward-compatible `RLG1` (`47`-logit legacy v2) binary weights.
//!
//! Evaluates the recurrent `MaskedMultiDiscreteGruActorCritic` (`item_emb(16×4)` +
//! `enc_fc(H×605) + LayerNorm + tanh` + PyTorch `r, z, n` `GRU(H, H)` + separate `LayerNorm` +
//! `tanh` actor and critic heads) with zero external ML dependencies, zero `unsafe`, zero per-tick
//! heap allocations, and `< 1e-5` 20-tick sequential PyTorch parity.

use std::fs;
use std::path::Path;

use super::action::{GymAction, ACTION_MASK_LEN};
use super::mlp_policy::{
    encode_obs_features, finalize_policy_eval, parse_policy_header, tanh_f32, write_f32_slice,
    write_layernorm, write_linear, FloatCursor, LayerNorm1d, LinearLayer, PolicyError, PolicyEval,
    LEGACY_V1_ACTION_MASK_LEN, MLP_INPUT_DIM, MLP_ITEM_CLASSES, MLP_ITEM_EMB_DIM,
    MLP_MAX_HIDDEN_DIM, RLP_HEADER_LEN, RLP_VERSION,
};
use super::obs::Obs2196;
use super::policy_eval::{ActionSampling, Xorshift64};

/// 4-byte file header magic for 5-head `RLG2` (`51`-logit) recurrent GRU policy checkpoints.
pub const RLG_MAGIC: [u8; 4] = *b"RLG2";

/// 4-byte file header magic for legacy 4-head `RLG1` (`47`-logit) recurrent GRU policy checkpoints.
pub const RLG1_MAGIC: [u8; 4] = *b"RLG1";

/// Binary format version (`1`) for `RLG2` / `RLG1` checkpoints.
pub const RLG_VERSION: u32 = RLP_VERSION;

/// Fixed `RLG` binary header byte width (`magic[4] + version_u32 + hidden_dim_u32`).
pub const RLG_HEADER_LEN: usize = RLP_HEADER_LEN;

/// Default hidden state width (`256`) used by `WildyPvP` checkpoints.
pub const GRU_DEFAULT_HIDDEN_DIM: usize = 256;

/// Maximum `hidden_dim` accepted by [`GruPolicy::from_bytes`].
pub const GRU_MAX_HIDDEN_DIM: u32 = MLP_MAX_HIDDEN_DIM;

/// Exact `RLG2` (`51`-logit) `f32` parameter count for `hidden_dim` (`696,436` when `hidden_dim == 256`).
pub const fn expected_gru_param_count(hidden_dim: usize) -> usize {
    expected_gru_param_count_for_out(hidden_dim, ACTION_MASK_LEN)
}

/// Exact legacy `RLG1` (`47`-logit) `f32` parameter count for `hidden_dim` (`695,408` when `hidden_dim == 256`).
pub const fn expected_v1_gru_param_count(hidden_dim: usize) -> usize {
    expected_gru_param_count_for_out(hidden_dim, LEGACY_V1_ACTION_MASK_LEN)
}

const fn expected_gru_param_count_for_out(hidden_dim: usize, out_dim: usize) -> usize {
    let emb = MLP_ITEM_CLASSES * MLP_ITEM_EMB_DIM;
    let enc = hidden_dim * MLP_INPUT_DIM + hidden_dim + 2 * hidden_dim;
    let gru = 2 * (3 * hidden_dim * hidden_dim) + 2 * (3 * hidden_dim);
    let actor =
        hidden_dim * hidden_dim + hidden_dim + 2 * hidden_dim + out_dim * hidden_dim + out_dim;
    let critic = hidden_dim * hidden_dim + hidden_dim + 2 * hidden_dim + hidden_dim + 1;
    emb + enc + gru + actor + critic
}

/// Apply the symmetric 1v1 PvP duel legality mask filter in place across the 51-bit v3 mask:
/// clears PvM NPC targets (`40..46`), escape teleports/glory/logout (`48..51`), and already-active
/// overhead protection prayers (`obs_f32[20..23] > 0.5 -> mask[24..27] = false`).
pub fn sanitize_pvp_duel_mask(obs: &Obs2196, mask: &mut [bool; ACTION_MASK_LEN]) {
    for bit in &mut mask[40..46] {
        *bit = false;
    }
    for bit in &mut mask[48..51] {
        *bit = false;
    }
    let f = obs.f32_slice();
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
    h: Vec<f32>,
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

    fn ensure_dim(&mut self, hidden_dim: usize) {
        if self.h.len() != hidden_dim {
            self.h.clear();
            self.h.resize(hidden_dim, 0.0);
        }
    }
}

/// Reusable pre-allocated forward-pass workspace for [`GruPolicy::eval`] (`0` heap allocs/tick).
#[derive(Debug, Clone)]
pub struct GruScratch {
    feat: [f32; MLP_INPUT_DIM],
    enc_h: Vec<f32>,
    gi: Vec<f32>,
    gh: Vec<f32>,
    head_h: Vec<f32>,
}

impl Default for GruScratch {
    fn default() -> Self {
        Self::new(GRU_DEFAULT_HIDDEN_DIM)
    }
}

impl GruScratch {
    /// Pre-allocate scratch buffers for a recurrent policy of width `hidden_dim`.
    pub fn new(hidden_dim: usize) -> Self {
        let gate_dim = 3 * hidden_dim;
        Self {
            feat: [0.0; MLP_INPUT_DIM],
            enc_h: vec![0.0; hidden_dim],
            gi: vec![0.0; gate_dim],
            gh: vec![0.0; gate_dim],
            head_h: vec![0.0; hidden_dim],
        }
    }

    fn ensure_dim(&mut self, hidden_dim: usize) {
        let gate_dim = 3 * hidden_dim;
        if self.enc_h.len() != hidden_dim {
            self.enc_h.resize(hidden_dim, 0.0);
        }
        if self.gi.len() != gate_dim {
            self.gi.resize(gate_dim, 0.0);
        }
        if self.gh.len() != gate_dim {
            self.gh.resize(gate_dim, 0.0);
        }
        if self.head_h.len() != hidden_dim {
            self.head_h.resize(hidden_dim, 0.0);
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct GruCell {
    hidden_dim: usize,
    ih: LinearLayer,
    hh: LinearLayer,
}

impl GruCell {
    fn read(cursor: &mut FloatCursor<'_>, hidden_dim: usize) -> Result<Self, PolicyError> {
        let gate_dim = 3 * hidden_dim;
        let weight_ih = cursor.read_weight(hidden_dim, gate_dim)?;
        let weight_hh = cursor.read_weight(hidden_dim, gate_dim)?;
        let bias_ih = cursor.read_vec(gate_dim)?;
        let bias_hh = cursor.read_vec(gate_dim)?;
        Ok(Self {
            hidden_dim,
            ih: LinearLayer {
                in_dim: hidden_dim,
                out_dim: gate_dim,
                weight: weight_ih,
                bias: bias_ih,
            },
            hh: LinearLayer {
                in_dim: hidden_dim,
                out_dim: gate_dim,
                weight: weight_hh,
                bias: bias_hh,
            },
        })
    }

    fn write(&self, out: &mut Vec<u8>) {
        self.ih.write_weight(out);
        self.hh.write_weight(out);
        write_f32_slice(out, &self.ih.bias);
        write_f32_slice(out, &self.hh.bias);
    }

    fn step(&self, x: &[f32], h: &mut [f32], gi: &mut [f32], gh: &mut [f32]) {
        self.ih.forward(x, gi);
        self.hh.forward(h, gh);
        self.update(h, gi, gh);
    }

    fn update(&self, h: &mut [f32], gi: &[f32], gh: &[f32]) {
        let dim = self.hidden_dim;
        for (idx, h_slot) in h.iter_mut().enumerate().take(dim) {
            let r = sigmoid_f32(gi[idx] + gh[idx]);
            let z = sigmoid_f32(gi[dim + idx] + gh[dim + idx]);
            let n = tanh_f32(gi[2 * dim + idx] + r * gh[2 * dim + idx]);
            *h_slot = (1.0 - z) * n + z * (*h_slot);
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct GruHead {
    fc0: LinearLayer,
    ln0: LayerNorm1d,
    out: LinearLayer,
}

impl GruHead {
    fn read(
        cursor: &mut FloatCursor<'_>,
        hidden_dim: usize,
        out_dim: usize,
    ) -> Result<Self, PolicyError> {
        let fc0 = cursor.read_linear(hidden_dim, hidden_dim)?;
        let ln0 = cursor.read_layernorm(hidden_dim)?;
        let out = cursor.read_linear(hidden_dim, out_dim)?;
        Ok(Self { fc0, ln0, out })
    }

    fn write(&self, buf: &mut Vec<u8>) {
        write_linear(buf, &self.fc0);
        write_layernorm(buf, &self.ln0);
        write_linear(buf, &self.out);
    }

    fn forward(&self, h: &[f32], work: &mut [f32], out: &mut [f32]) {
        self.fc0.forward(h, work);
        self.ln0.forward_in_place_tanh(work);
        self.out.forward(work, out);
    }
}

/// Pure-Rust recurrent `MaskedMultiDiscreteGruActorCritic` policy loaded from `RLG2` or `RLG1`.
#[derive(Debug, Clone, PartialEq)]
pub struct GruPolicy {
    hidden_dim: usize,
    action_dim: usize,
    item_emb: [[f32; MLP_ITEM_EMB_DIM]; MLP_ITEM_CLASSES],
    enc_fc: LinearLayer,
    enc_ln: LayerNorm1d,
    gru: GruCell,
    actor: GruHead,
    critic: GruHead,
}

impl GruPolicy {
    /// Decode an `RLG2` (`51`-logit) or `RLG1` (`47`-logit) recurrent GRU policy from bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PolicyError> {
        let (hidden_dim, action_dim) = parse_policy_header(bytes, RLG_MAGIC, RLG1_MAGIC)?;
        let param_total = expected_gru_param_count_for_out(hidden_dim, action_dim);
        let expected_bytes = RLG_HEADER_LEN + param_total * 4;
        if bytes.len() != expected_bytes {
            return Err(PolicyError::ByteLengthMismatch {
                hidden_dim,
                expected: expected_bytes,
                got: bytes.len(),
            });
        }
        let mut cursor = FloatCursor::new(&bytes[RLG_HEADER_LEN..]);
        let item_emb = cursor.read_item_embeddings()?;
        let enc_fc = cursor.read_linear(MLP_INPUT_DIM, hidden_dim)?;
        let enc_ln = cursor.read_layernorm(hidden_dim)?;
        let gru = GruCell::read(&mut cursor, hidden_dim)?;
        let actor = GruHead::read(&mut cursor, hidden_dim, action_dim)?;
        let critic = GruHead::read(&mut cursor, hidden_dim, 1)?;
        Ok(Self {
            hidden_dim,
            action_dim,
            item_emb,
            enc_fc,
            enc_ln,
            gru,
            actor,
            critic,
        })
    }

    /// Load and decode an `RLG2` or `RLG1` recurrent GRU policy file from disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, PolicyError> {
        let raw = fs::read(path)?;
        Self::from_bytes(&raw)
    }

    /// Serialize this recurrent policy back into canonical `RLG2` (or `RLG1` if 47-logit) bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let magic = if self.action_dim == LEGACY_V1_ACTION_MASK_LEN {
            RLG1_MAGIC
        } else {
            RLG_MAGIC
        };
        let mut out = Vec::with_capacity(RLG_HEADER_LEN + self.param_count() * 4);
        out.extend_from_slice(&magic);
        out.extend_from_slice(&RLG_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.hidden_dim as u32).to_le_bytes());
        for row in &self.item_emb {
            write_f32_slice(&mut out, row);
        }
        write_linear(&mut out, &self.enc_fc);
        write_layernorm(&mut out, &self.enc_ln);
        self.gru.write(&mut out);
        self.actor.write(&mut out);
        self.critic.write(&mut out);
        out
    }

    /// Hidden state and trunk width (`256` for standard checkpoints).
    pub const fn hidden_dim(&self) -> usize {
        self.hidden_dim
    }

    /// Actor logit output dimensionality (`51` for `RLG2`, `47` for `RLG1`).
    pub const fn action_dim(&self) -> usize {
        self.action_dim
    }

    /// Binary checkpoint format magic tag (`"RLG2"` or `"RLG1"`).
    pub const fn format_tag(&self) -> &'static str {
        if self.action_dim == LEGACY_V1_ACTION_MASK_LEN {
            "RLG1"
        } else {
            "RLG2"
        }
    }

    /// Total `f32` parameter count across `item_emb`, encoder, GRU cell, actor, and critic.
    pub const fn param_count(&self) -> usize {
        expected_gru_param_count_for_out(self.hidden_dim, self.action_dim)
    }

    /// Allocate a zero-initialized [`GruState`] sized for [`Self::hidden_dim`].
    pub fn new_state(&self) -> GruState {
        GruState::new(self.hidden_dim)
    }

    /// Allocate a matching [`GruScratch`] sized for [`Self::hidden_dim`].
    pub fn new_scratch(&self) -> GruScratch {
        GruScratch::new(self.hidden_dim)
    }

    /// Advance the recurrent GRU state by one tick and evaluate masked actor logits + critic value
    /// with `0` heap allocations.
    pub fn eval(
        &self,
        obs: &Obs2196,
        mask: &[bool; ACTION_MASK_LEN],
        state: &mut GruState,
        scratch: &mut GruScratch,
    ) -> PolicyEval {
        let mut eval = self.eval_actor(obs, mask, state, scratch);
        self.critic.forward(
            &state.h,
            &mut scratch.head_h,
            std::slice::from_mut(&mut eval.value),
        );
        eval
    }

    /// Advance one tick without computing the critic. `PolicyEval::value` is zero.
    pub fn eval_actor(
        &self,
        obs: &Obs2196,
        mask: &[bool; ACTION_MASK_LEN],
        state: &mut GruState,
        scratch: &mut GruScratch,
    ) -> PolicyEval {
        state.ensure_dim(self.hidden_dim);
        scratch.ensure_dim(self.hidden_dim);
        encode_obs_features(obs, &self.item_emb, &mut scratch.feat);

        self.enc_fc.forward(&scratch.feat, &mut scratch.enc_h);
        self.enc_ln.forward_in_place_tanh(&mut scratch.enc_h);
        self.gru.step(
            &scratch.enc_h,
            &mut state.h,
            &mut scratch.gi,
            &mut scratch.gh,
        );

        let mut raw_logits = [0.0f32; ACTION_MASK_LEN];
        self.actor.forward(
            &state.h,
            &mut scratch.head_h,
            &mut raw_logits[..self.action_dim],
        );

        finalize_policy_eval(raw_logits, mask, self.action_dim, 0.0)
    }

    /// Advance independent actors sharing this policy. Each output is equivalent to
    /// [`Self::eval_actor`] for the corresponding observation, mask, and state.
    /// Pre-size states and scratch with [`Self::new_state`] and [`Self::new_scratch`].
    ///
    /// # Panics
    /// Panics if the five slices have different lengths.
    pub fn eval_actor_batch(
        &self,
        obs: &[Obs2196],
        masks: &[[bool; ACTION_MASK_LEN]],
        states: &mut [GruState],
        scratch: &mut [GruScratch],
        out: &mut [PolicyEval],
    ) {
        let n = obs.len();
        assert_eq!(masks.len(), n);
        assert_eq!(states.len(), n);
        assert_eq!(scratch.len(), n);
        assert_eq!(out.len(), n);
        let (groups, tail) = scratch.as_chunks_mut::<4>();
        let (hidden, rest) = states.as_chunks_mut::<4>();
        for (group, (work, h)) in groups.iter_mut().zip(hidden).enumerate() {
            let base = group * 4;
            self.advance_four(&obs[base..base + 4], h, work);
            let mut inputs = h.iter();
            self.actor.fc0.forward_four(work.each_mut().map(|s| {
                (
                    inputs.next().expect("four states").as_slice(),
                    &mut s.head_h[..],
                )
            }));
            for (i, s) in work.iter_mut().enumerate() {
                self.actor.ln0.forward_in_place_tanh(&mut s.head_h);
                let mut raw = [0.0; ACTION_MASK_LEN];
                self.actor
                    .out
                    .forward(&s.head_h, &mut raw[..self.action_dim]);
                out[base + i] = finalize_policy_eval(raw, &masks[base + i], self.action_dim, 0.0);
            }
        }
        let offset = n - tail.len();
        for (i, s) in tail.iter_mut().enumerate() {
            let j = offset + i;
            out[j] = self.eval_actor(&obs[j], &masks[j], &mut rest[i], s);
        }
    }

    fn advance_four(&self, obs: &[Obs2196], h: &mut [GruState; 4], work: &mut [GruScratch; 4]) {
        for i in 0..4 {
            h[i].ensure_dim(self.hidden_dim);
            work[i].ensure_dim(self.hidden_dim);
            encode_obs_features(&obs[i], &self.item_emb, &mut work[i].feat);
        }
        self.enc_fc
            .forward_four(work.each_mut().map(|s| (&s.feat[..], &mut s.enc_h[..])));
        for s in &mut *work {
            self.enc_ln.forward_in_place_tanh(&mut s.enc_h);
        }
        self.gru
            .ih
            .forward_four(work.each_mut().map(|s| (&s.enc_h[..], &mut s.gi[..])));
        let mut inputs = h.iter();
        self.gru.hh.forward_four(work.each_mut().map(|s| {
            (
                inputs.next().expect("four states").as_slice(),
                &mut s.gh[..],
            )
        }));
        for (state, s) in h.iter_mut().zip(&*work) {
            self.gru.update(&mut state.h, &s.gi, &s.gh);
        }
    }

    /// Sample as in [`Self::eval_and_sample`] without evaluating the critic.
    pub fn eval_actor_and_sample(
        &self,
        obs: &Obs2196,
        mask: &[bool; ACTION_MASK_LEN],
        agent: (&mut GruState, &mut GruScratch),
        sampler: (ActionSampling, &mut Xorshift64),
    ) -> (PolicyEval, GymAction) {
        let eval = self.eval_actor(obs, mask, agent.0, agent.1);
        let action = eval.select_with_sampling(sampler.0, sampler.1);
        (eval, action)
    }

    /// Evaluate one recurrent GRU tick and select an action via `Greedy` argmax or
    /// temperature-scaled `Stochastic` categorical sampling (`0` heap allocations).
    pub fn eval_and_sample(
        &self,
        obs: &Obs2196,
        mask: &[bool; ACTION_MASK_LEN],
        agent: (&mut GruState, &mut GruScratch),
        sampler: (ActionSampling, &mut Xorshift64),
    ) -> (PolicyEval, GymAction) {
        let eval = self.eval(obs, mask, agent.0, agent.1);
        let action = eval.select_with_sampling(sampler.0, sampler.1);
        (eval, action)
    }
}

fn sigmoid_f32(val: f32) -> f32 {
    0.5 + 0.5 * tanh_f32(0.5 * val)
}

#[cfg(test)]
#[path = "gru_policy_tests.rs"]
mod tests;
