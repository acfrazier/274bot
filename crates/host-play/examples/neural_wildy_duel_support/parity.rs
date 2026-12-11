//! PyTorch `golden_parity.json` (`RLP1` MLP) and `golden_gru_parity.json` (`RLG1` 20-tick
//! sequential GRU with mid-rollout `reset_h` + `h_out` check) `< 1e-5` parity verifier and
//! `--release` pure-Rust microsecond latency benchmark.

use std::fs;
use std::hint::black_box;
use std::path::Path;
use std::time::Instant;

use host_play::lockstep_gym::{
    sanitize_pvp_duel_mask, GruPolicy, GymAction, MlpPolicy, MlpScratch, Obs2196, ACTION_MASK_LEN,
    LEGACY_V1_ACTION_MASK_LEN, OBS_BYTE_LEN,
};
use serde::{Deserialize, Serialize};

use super::loaded_policy::LoadedPolicy;

const PARITY_TOLERANCE: f32 = 1.0e-5;

#[derive(Deserialize)]
struct GoldenEnvelope {
    #[serde(default)]
    format: Option<String>,
    hidden_dim: usize,
    #[serde(default)]
    vectors: Vec<GoldenMlpVector>,
    #[serde(default)]
    steps: Vec<GoldenGruStep>,
}

#[derive(Deserialize)]
struct GoldenMlpVector {
    index: usize,
    obs_b64: String,
    obs_sha256: String,
    mask: Vec<bool>,
    alice: GoldenAgentExpect,
    bob: GoldenAgentExpect,
}

#[derive(Deserialize)]
struct GoldenAgentExpect {
    raw_logits: Vec<f32>,
    logits: Vec<f32>,
    value: f32,
    argmax_action: Vec<u8>,
}

#[derive(Deserialize)]
struct GoldenGruStep {
    tick: usize,
    obs_b64: String,
    obs_sha256: String,
    raw_mask: Vec<bool>,
    mask: Vec<bool>,
    reset_h: bool,
    raw_logits: Vec<f32>,
    logits: Vec<f32>,
    effective_mask: Vec<bool>,
    value: f32,
    argmax: Vec<u8>,
    h_out: Vec<f32>,
}

/// Summary of one agent's parity verification and `--release` latency benchmark.
#[derive(Debug, Clone, Serialize)]
pub struct AgentParityReport {
    /// Agent label (`alice` or `bob`).
    pub agent: &'static str,
    /// Policy format verified (`RLP1` or `RLG1`).
    pub format: &'static str,
    /// Number of golden vectors/ticks verified.
    pub vectors: usize,
    /// Parameter count loaded from `.rlp` or `.rlg`.
    pub param_count: usize,
    /// Maximum `|rust - pytorch|` across all `47` unmasked actor logits.
    pub max_raw_logit_diff: f32,
    /// Maximum `|rust - pytorch|` across all `47` masked actor logits.
    pub max_masked_logit_diff: f32,
    /// Maximum `|rust - pytorch|` across critic scalar values $V(s)$.
    pub max_value_diff: f32,
    /// Maximum `|rust - pytorch|` across `h_out` recurrent GRU units (`RLG1` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_h_out_diff: Option<f32>,
    /// Number of vectors/ticks where `greedy_action` matched PyTorch `argmax` exactly.
    pub exact_action_matches: usize,
    /// Mean single-agent `eval` wall latency in microseconds.
    pub mean_us_per_tick: f64,
    /// Median single-agent `eval` wall latency in microseconds.
    pub median_us_per_tick: f64,
    /// 99th-percentile single-agent `eval` wall latency in microseconds.
    pub p99_us_per_tick: f64,
}

/// Combined parity and benchmark report for Alice and Bob.
#[derive(Debug, Clone, Serialize)]
pub struct FullParityReport {
    /// Verified format (`RLP1` or `RLG1`).
    pub format: &'static str,
    /// Strict tolerance threshold (`1e-5`).
    pub tolerance: f32,
    /// Benchmark iterations executed per agent.
    pub bench_iters: usize,
    /// Alice parity and latency metrics.
    pub alice: AgentParityReport,
    /// Bob parity and latency metrics.
    pub bob: AgentParityReport,
    /// Combined dual-agent (`Alice + Bob`) mean inference latency per 600ms game tick (`µs`).
    pub dual_agent_mean_us_per_tick: f64,
}

/// Run the 20-vector MLP or 20-tick sequential GRU PyTorch golden parity gate and `--release` benchmark.
pub fn verify_golden_parity_and_bench(
    alice: &LoadedPolicy,
    bob: &LoadedPolicy,
    golden_json_path: &Path,
    bench_iters: usize,
) -> Result<FullParityReport, String> {
    let raw_json = fs::read_to_string(golden_json_path)
        .map_err(|e| format!("read {}: {e}", golden_json_path.display()))?;
    let env: GoldenEnvelope =
        serde_json::from_str(&raw_json).map_err(|e| format!("parse golden JSON: {e}"))?;
    if alice.hidden_dim() != env.hidden_dim || bob.hidden_dim() != env.hidden_dim {
        return Err(format!(
            "hidden_dim mismatch vs golden fixture ({})",
            env.hidden_dim
        ));
    }
    let iters = bench_iters.max(200);
    if !env.steps.is_empty() || matches!(env.format.as_deref(), Some("RLG1" | "RLG2")) {
        let (LoadedPolicy::Gru(a_gru), LoadedPolicy::Gru(b_gru)) = (alice, bob) else {
            return Err(
                "golden GRU parity JSON requires RLG2/RLG1 GruPolicy checkpoints".to_owned(),
            );
        };
        return verify_gru_fixture(a_gru, b_gru, &env.steps, iters);
    }
    if !env.vectors.is_empty() {
        let (LoadedPolicy::Mlp(a_mlp), LoadedPolicy::Mlp(b_mlp)) = (alice, bob) else {
            return Err(
                "golden MLP parity JSON requires RLP2/RLP1 MlpPolicy checkpoints".to_owned(),
            );
        };
        return verify_mlp_fixture(a_mlp, b_mlp, &env.vectors, iters);
    }
    Err("golden JSON contained neither `vectors` (RLP) nor `steps` (RLG)".to_owned())
}

struct DecodedMlpCase<'a> {
    index: usize,
    obs: Obs2196,
    mask: [bool; ACTION_MASK_LEN],
    alice: &'a GoldenAgentExpect,
    bob: &'a GoldenAgentExpect,
}

struct DecodedGruStep<'a> {
    obs: Obs2196,
    raw_mask: [bool; ACTION_MASK_LEN],
    mask: [bool; ACTION_MASK_LEN],
    effective_mask: [bool; ACTION_MASK_LEN],
    step: &'a GoldenGruStep,
}

fn verify_mlp_fixture(
    alice: &MlpPolicy,
    bob: &MlpPolicy,
    vectors: &[GoldenMlpVector],
    iters: usize,
) -> Result<FullParityReport, String> {
    let decoded = decode_mlp_vectors(vectors, alice.action_dim())?;
    let alice_exps: Vec<&GoldenAgentExpect> = decoded.iter().map(|c| c.alice).collect();
    let bob_exps: Vec<&GoldenAgentExpect> = decoded.iter().map(|c| c.bob).collect();
    let mut alice_rep = check_mlp_agent("alice", alice, &decoded, &alice_exps)?;
    let mut bob_rep = check_mlp_agent("bob", bob, &decoded, &bob_exps)?;

    let (a_mean, a_med, a_p99) = bench_mlp_agent(alice, &decoded, iters);
    let (b_mean, b_med, b_p99) = bench_mlp_agent(bob, &decoded, iters);
    apply_bench_stats(&mut alice_rep, (a_mean, a_med, a_p99));
    apply_bench_stats(&mut bob_rep, (b_mean, b_med, b_p99));

    Ok(FullParityReport {
        format: alice.format_tag(),
        tolerance: PARITY_TOLERANCE,
        bench_iters: iters,
        dual_agent_mean_us_per_tick: a_mean + b_mean,
        alice: alice_rep,
        bob: bob_rep,
    })
}

fn verify_gru_fixture(
    alice: &GruPolicy,
    bob: &GruPolicy,
    steps: &[GoldenGruStep],
    iters: usize,
) -> Result<FullParityReport, String> {
    if steps.is_empty() {
        return Err("golden_gru_parity.json contains zero sequential steps".to_owned());
    }
    let decoded = decode_gru_steps(steps, alice.action_dim())?;
    let mut alice_rep = check_gru_agent("alice", alice, &decoded)?;
    let mut bob_rep = check_gru_agent("bob", bob, &decoded)?;

    let (a_mean, a_med, a_p99) = bench_gru_agent(alice, &decoded, iters);
    let (b_mean, b_med, b_p99) = bench_gru_agent(bob, &decoded, iters);
    apply_bench_stats(&mut alice_rep, (a_mean, a_med, a_p99));
    apply_bench_stats(&mut bob_rep, (b_mean, b_med, b_p99));

    Ok(FullParityReport {
        format: alice.format_tag(),
        tolerance: PARITY_TOLERANCE,
        bench_iters: iters,
        dual_agent_mean_us_per_tick: a_mean + b_mean,
        alice: alice_rep,
        bob: bob_rep,
    })
}

fn apply_bench_stats(rep: &mut AgentParityReport, stats: (f64, f64, f64)) {
    rep.mean_us_per_tick = stats.0;
    rep.median_us_per_tick = stats.1;
    rep.p99_us_per_tick = stats.2;
}

fn decode_mlp_vectors(
    vectors: &[GoldenMlpVector],
    action_dim: usize,
) -> Result<Vec<DecodedMlpCase<'_>>, String> {
    let mut out = Vec::with_capacity(vectors.len());
    for row in vectors {
        let obs = decode_verified_obs(row.index, &row.obs_b64, &row.obs_sha256)?;
        let mask = to_mask_array(row.index, &row.mask, action_dim)?;
        out.push(DecodedMlpCase {
            index: row.index,
            obs,
            mask,
            alice: &row.alice,
            bob: &row.bob,
        });
    }
    Ok(out)
}

fn decode_gru_steps(
    steps: &[GoldenGruStep],
    action_dim: usize,
) -> Result<Vec<DecodedGruStep<'_>>, String> {
    let mut out = Vec::with_capacity(steps.len());
    for step in steps {
        let obs = decode_verified_obs(step.tick, &step.obs_b64, &step.obs_sha256)?;
        let raw_mask = to_mask_array(step.tick, &step.raw_mask, action_dim)?;
        let mask = to_mask_array(step.tick, &step.mask, action_dim)?;
        let mut effective_mask = [false; ACTION_MASK_LEN];
        if step.effective_mask.len() != action_dim {
            return Err(format!(
                "step {}: expected {action_dim} effective_mask bools, got {}",
                step.tick,
                step.effective_mask.len()
            ));
        }
        effective_mask[..action_dim].copy_from_slice(&step.effective_mask);
        out.push(DecodedGruStep {
            obs,
            raw_mask,
            mask,
            effective_mask,
            step,
        });
    }
    Ok(out)
}

fn decode_verified_obs(idx: usize, b64: &str, sha256_hex: &str) -> Result<Obs2196, String> {
    let obs_bytes = decode_base64_2196(b64)?;
    let obs = Obs2196::from_le_bytes(&obs_bytes)
        .ok_or_else(|| format!("step {idx}: invalid Obs2196 byte length"))?;
    if obs.sha256_hex() != sha256_hex {
        return Err(format!(
            "step {idx}: Obs2196 SHA-256 mismatch ({} != {sha256_hex})",
            obs.sha256_hex()
        ));
    }
    Ok(obs)
}

fn check_mlp_agent(
    label: &'static str,
    policy: &MlpPolicy,
    cases: &[DecodedMlpCase<'_>],
    expects: &[&GoldenAgentExpect],
) -> Result<AgentParityReport, String> {
    let mut scratch = policy.new_scratch();
    let mut max_raw = 0.0f32;
    let mut max_masked = 0.0f32;
    let mut max_val = 0.0f32;

    let dim = policy.action_dim();
    for (case, exp) in cases.iter().zip(expects) {
        let eval = policy.eval(&case.obs, &case.mask, &mut scratch);
        let raw_d = max_vec_diff(&eval.raw_logits[..dim], &exp.raw_logits, "raw_logits")?;
        let mask_d = max_vec_diff(&eval.logits[..dim], &exp.logits, "logits")?;
        let val_d = (eval.value - exp.value).abs();
        check_step_diffs(label, case.index, [raw_d, mask_d, val_d, 0.0])?;
        check_argmax_match(label, case.index, eval.greedy_action, &exp.argmax_action)?;
        max_raw = max_raw.max(raw_d);
        max_masked = max_masked.max(mask_d);
        max_val = max_val.max(val_d);
    }

    Ok(AgentParityReport {
        agent: label,
        format: policy.format_tag(),
        vectors: cases.len(),
        param_count: policy.param_count(),
        max_raw_logit_diff: max_raw,
        max_masked_logit_diff: max_masked,
        max_value_diff: max_val,
        max_h_out_diff: None,
        exact_action_matches: cases.len(),
        mean_us_per_tick: 0.0,
        median_us_per_tick: 0.0,
        p99_us_per_tick: 0.0,
    })
}

fn check_gru_agent(
    label: &'static str,
    policy: &GruPolicy,
    steps: &[DecodedGruStep<'_>],
) -> Result<AgentParityReport, String> {
    let mut state = policy.new_state();
    let mut scratch = policy.new_scratch();
    let mut max_raw = 0.0f32;
    let mut max_masked = 0.0f32;
    let mut max_val = 0.0f32;
    let mut max_h = 0.0f32;

    let dim = policy.action_dim();
    for item in steps {
        verify_gru_mask_parity(label, item)?;
        if item.step.reset_h {
            state.reset();
        }
        let eval = policy.eval(&item.obs, &item.mask, &mut state, &mut scratch);
        if eval.effective_mask[..dim] != item.effective_mask[..dim] {
            return Err(format!(
                "{label} tick {}: effective_mask mismatch",
                item.step.tick
            ));
        }
        let raw_d = max_vec_diff(&eval.raw_logits[..dim], &item.step.raw_logits, "raw_logits")?;
        let mask_d = max_vec_diff(&eval.logits[..dim], &item.step.logits, "logits")?;
        let val_d = (eval.value - item.step.value).abs();
        let h_d = max_vec_diff(state.as_slice(), &item.step.h_out, "h_out")?;
        check_step_diffs(label, item.step.tick, [raw_d, mask_d, val_d, h_d])?;
        check_argmax_match(label, item.step.tick, eval.greedy_action, &item.step.argmax)?;
        max_raw = max_raw.max(raw_d);
        max_masked = max_masked.max(mask_d);
        max_val = max_val.max(val_d);
        max_h = max_h.max(h_d);
    }

    Ok(AgentParityReport {
        agent: label,
        format: policy.format_tag(),
        vectors: steps.len(),
        param_count: policy.param_count(),
        max_raw_logit_diff: max_raw,
        max_masked_logit_diff: max_masked,
        max_value_diff: max_val,
        max_h_out_diff: Some(max_h),
        exact_action_matches: steps.len(),
        mean_us_per_tick: 0.0,
        median_us_per_tick: 0.0,
        p99_us_per_tick: 0.0,
    })
}

fn verify_gru_mask_parity(label: &str, item: &DecodedGruStep<'_>) -> Result<(), String> {
    let mut sanitized = item.raw_mask;
    sanitize_pvp_duel_mask(&item.obs, &mut sanitized);
    if sanitized != item.mask {
        return Err(format!(
            "{label} tick {}: sanitize_pvp_duel_mask mismatch vs golden mask",
            item.step.tick
        ));
    }
    Ok(())
}

fn check_step_diffs(label: &str, idx: usize, diffs: [f32; 4]) -> Result<(), String> {
    let [raw_d, mask_d, val_d, h_d] = diffs;
    if raw_d >= PARITY_TOLERANCE
        || mask_d >= PARITY_TOLERANCE
        || val_d >= PARITY_TOLERANCE
        || h_d >= PARITY_TOLERANCE
    {
        return Err(format!(
            "{label} step {idx} exceeded {PARITY_TOLERANCE:e}: raw={raw_d:e}, masked={mask_d:e}, val={val_d:e}, h_out={h_d:e}"
        ));
    }
    Ok(())
}

fn check_argmax_match(
    label: &str,
    idx: usize,
    got: GymAction,
    expected: &[u8],
) -> Result<(), String> {
    let matched = match *expected {
        [m, c, p, e, k] => got.to_array() == [m, c, p, e, k],
        [m, c, p, k] => GymAction::from_legacy_v2(m, c, p, k).is_ok_and(|exp| exp == got),
        _ => false,
    };
    if !matched {
        return Err(format!(
            "{label} step {idx}: argmax mismatch rust={:?} vs pytorch={expected:?}",
            got.to_array()
        ));
    }
    Ok(())
}

fn max_vec_diff(got: &[f32], exp: &[f32], field: &str) -> Result<f32, String> {
    if got.len() != exp.len() {
        return Err(format!(
            "{field} length mismatch: rust={} vs golden={}",
            got.len(),
            exp.len()
        ));
    }
    let mut worst = 0.0f32;
    for (&a, &b) in got.iter().zip(exp) {
        worst = worst.max((a - b).abs());
    }
    Ok(worst)
}

fn bench_mlp_agent(
    policy: &MlpPolicy,
    cases: &[DecodedMlpCase<'_>],
    iters: usize,
) -> (f64, f64, f64) {
    let mut scratch = MlpScratch::new(policy.hidden_dim());
    for warm in 0..64 {
        let c = &cases[warm % cases.len()];
        black_box(policy.eval(black_box(&c.obs), black_box(&c.mask), &mut scratch));
    }
    let mut samples_us = Vec::with_capacity(iters);
    let total_start = Instant::now();
    for step in 0..iters {
        let c = &cases[step % cases.len()];
        let t0 = Instant::now();
        let out = policy.eval(black_box(&c.obs), black_box(&c.mask), &mut scratch);
        black_box(out);
        samples_us.push(Instant::now().saturating_duration_since(t0).as_secs_f64() * 1.0e6);
    }
    summarize_samples_us(total_start, &mut samples_us)
}

fn bench_gru_agent(
    policy: &GruPolicy,
    steps: &[DecodedGruStep<'_>],
    iters: usize,
) -> (f64, f64, f64) {
    let mut state = policy.new_state();
    let mut scratch = policy.new_scratch();
    for warm in 0..64 {
        let s = &steps[warm % steps.len()];
        if s.step.reset_h {
            state.reset();
        }
        black_box(policy.eval(
            black_box(&s.obs),
            black_box(&s.mask),
            &mut state,
            &mut scratch,
        ));
    }
    let mut samples_us = Vec::with_capacity(iters);
    let total_start = Instant::now();
    for idx in 0..iters {
        let s = &steps[idx % steps.len()];
        let t0 = Instant::now();
        if s.step.reset_h {
            state.reset();
        }
        let out = policy.eval(
            black_box(&s.obs),
            black_box(&s.mask),
            &mut state,
            &mut scratch,
        );
        black_box(out);
        samples_us.push(Instant::now().saturating_duration_since(t0).as_secs_f64() * 1.0e6);
    }
    summarize_samples_us(total_start, &mut samples_us)
}

fn summarize_samples_us(total_start: Instant, samples_us: &mut [f64]) -> (f64, f64, f64) {
    let total_us = Instant::now()
        .saturating_duration_since(total_start)
        .as_secs_f64()
        * 1.0e6;
    samples_us.sort_by(|a, b| a.total_cmp(b));
    let n = samples_us.len();
    let mean = total_us / (n as f64);
    let median = samples_us[n / 2];
    let p99 = samples_us[((n * 99) / 100).min(n - 1)];
    (mean, median, p99)
}

fn to_mask_array(
    idx: usize,
    slice: &[bool],
    action_dim: usize,
) -> Result<[bool; ACTION_MASK_LEN], String> {
    if slice.len() != action_dim {
        return Err(format!(
            "step {idx}: expected {action_dim} mask booleans, got {}",
            slice.len()
        ));
    }
    let mut out = [false; ACTION_MASK_LEN];
    if action_dim == LEGACY_V1_ACTION_MASK_LEN {
        out[0..30].copy_from_slice(&slice[0..30]);
        out[30] = true;
        out[31] = slice[41];
        out[32] = slice[42];
        out[34] = slice[43];
        out[35..46].copy_from_slice(&slice[30..41]);
        out[48..51].copy_from_slice(&slice[44..47]);
    } else {
        out.copy_from_slice(slice);
    }
    Ok(out)
}

fn decode_base64_2196(b64: &str) -> Result<[u8; OBS_BYTE_LEN], String> {
    let clean: Vec<u8> = b64.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.len() != (OBS_BYTE_LEN / 3) * 4 {
        return Err(format!(
            "expected {} base64 chars for Obs2196, got {}",
            (OBS_BYTE_LEN / 3) * 4,
            clean.len()
        ));
    }
    let mut out = [0u8; OBS_BYTE_LEN];
    for (chunk_idx, &[q0, q1, q2, q3]) in clean.as_chunks::<4>().0.iter().enumerate() {
        let v0 = b64_val(q0)?;
        let v1 = b64_val(q1)?;
        let v2 = b64_val(q2)?;
        let v3 = b64_val(q3)?;
        let triple = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        let dst = chunk_idx * 3;
        out[dst] = ((triple >> 16) & 0xff) as u8;
        out[dst + 1] = ((triple >> 8) & 0xff) as u8;
        out[dst + 2] = (triple & 0xff) as u8;
    }
    Ok(out)
}

fn b64_val(ch: u8) -> Result<u32, String> {
    match ch {
        b'A'..=b'Z' => Ok(u32::from(ch - b'A')),
        b'a'..=b'z' => Ok(u32::from(ch - b'a') + 26),
        b'0'..=b'9' => Ok(u32::from(ch - b'0') + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(format!("invalid base64 byte 0x{ch:02x}")),
    }
}
