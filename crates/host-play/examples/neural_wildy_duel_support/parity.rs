//! PyTorch `golden_parity.json` 20-vector verifier (`< 1e-5` max abs diff) and `--release`
//! pure-Rust `MlpPolicy::eval` microsecond latency benchmark.

use std::fs;
use std::hint::black_box;
use std::path::Path;
use std::time::Instant;

use host_play::lockstep_gym::{MlpPolicy, MlpScratch, Obs2196, ACTION_MASK_LEN, OBS_BYTE_LEN};
use serde::{Deserialize, Serialize};

const PARITY_TOLERANCE: f32 = 1.0e-5;

#[derive(Deserialize)]
struct GoldenFixture {
    hidden_dim: usize,
    vectors: Vec<GoldenVector>,
}

#[derive(Deserialize)]
struct GoldenVector {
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
    argmax_action: [u8; 4],
}

/// Summary of one agent's parity verification and `--release` latency benchmark.
#[derive(Debug, Clone, Serialize)]
pub struct AgentParityReport {
    /// Agent label (`alice` or `bob`).
    pub agent: &'static str,
    /// Number of golden vectors verified.
    pub vectors: usize,
    /// Parameter count loaded from `.rlp`.
    pub param_count: usize,
    /// Maximum `|rust - pytorch|` across all `47` unmasked actor logits.
    pub max_raw_logit_diff: f32,
    /// Maximum `|rust - pytorch|` across all `47` masked actor logits.
    pub max_masked_logit_diff: f32,
    /// Maximum `|rust - pytorch|` across critic scalar values $V(s)$.
    pub max_value_diff: f32,
    /// Number of vectors where `greedy_action` matched PyTorch `argmax_action` exactly.
    pub exact_action_matches: usize,
    /// Mean single-agent `MlpPolicy::eval` wall latency in microseconds.
    pub mean_us_per_tick: f64,
    /// Median single-agent `MlpPolicy::eval` wall latency in microseconds.
    pub median_us_per_tick: f64,
    /// 99th-percentile single-agent `MlpPolicy::eval` wall latency in microseconds.
    pub p99_us_per_tick: f64,
}

/// Combined parity and benchmark report for Alice and Bob.
#[derive(Debug, Clone, Serialize)]
pub struct FullParityReport {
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

/// Run the 20-vector PyTorch golden parity gate and `--release` latency benchmark.
pub fn verify_golden_parity_and_bench(
    alice: &MlpPolicy,
    bob: &MlpPolicy,
    golden_json_path: &Path,
    bench_iters: usize,
) -> Result<FullParityReport, String> {
    let raw_json = fs::read_to_string(golden_json_path)
        .map_err(|e| format!("read {}: {e}", golden_json_path.display()))?;
    let fixture: GoldenFixture =
        serde_json::from_str(&raw_json).map_err(|e| format!("parse golden JSON: {e}"))?;
    if fixture.vectors.is_empty() {
        return Err("golden_parity.json contains zero test vectors".to_owned());
    }
    if alice.hidden_dim() != fixture.hidden_dim || bob.hidden_dim() != fixture.hidden_dim {
        return Err(format!(
            "hidden_dim mismatch vs golden fixture ({})",
            fixture.hidden_dim
        ));
    }

    let decoded = decode_all_vectors(&fixture.vectors)?;
    let mut alice_rep = check_agent_vectors("alice", alice, &decoded, true)?;
    let mut bob_rep = check_agent_vectors("bob", bob, &decoded, false)?;

    let iters = bench_iters.max(200);
    let (a_mean, a_med, a_p99) = bench_single_agent(alice, &decoded, iters);
    let (b_mean, b_med, b_p99) = bench_single_agent(bob, &decoded, iters);
    alice_rep.mean_us_per_tick = a_mean;
    alice_rep.median_us_per_tick = a_med;
    alice_rep.p99_us_per_tick = a_p99;
    bob_rep.mean_us_per_tick = b_mean;
    bob_rep.median_us_per_tick = b_med;
    bob_rep.p99_us_per_tick = b_p99;

    Ok(FullParityReport {
        tolerance: PARITY_TOLERANCE,
        bench_iters: iters,
        dual_agent_mean_us_per_tick: a_mean + b_mean,
        alice: alice_rep,
        bob: bob_rep,
    })
}

struct DecodedCase<'a> {
    index: usize,
    obs: Obs2196,
    mask: [bool; ACTION_MASK_LEN],
    alice: &'a GoldenAgentExpect,
    bob: &'a GoldenAgentExpect,
}

fn decode_all_vectors(vectors: &[GoldenVector]) -> Result<Vec<DecodedCase<'_>>, String> {
    let mut out = Vec::with_capacity(vectors.len());
    for vec_row in vectors {
        let obs_bytes = decode_base64_2196(&vec_row.obs_b64)?;
        let obs = Obs2196::from_le_bytes(&obs_bytes)
            .ok_or_else(|| format!("vector {}: invalid Obs2196 byte length", vec_row.index))?;
        if obs.sha256_hex() != vec_row.obs_sha256 {
            return Err(format!(
                "vector {}: Obs2196 SHA-256 mismatch ({} != {})",
                vec_row.index,
                obs.sha256_hex(),
                vec_row.obs_sha256
            ));
        }
        let mask = to_mask_array(vec_row.index, &vec_row.mask)?;
        out.push(DecodedCase {
            index: vec_row.index,
            obs,
            mask,
            alice: &vec_row.alice,
            bob: &vec_row.bob,
        });
    }
    Ok(out)
}

fn check_agent_vectors(
    label: &'static str,
    policy: &MlpPolicy,
    cases: &[DecodedCase<'_>],
    is_alice: bool,
) -> Result<AgentParityReport, String> {
    let mut scratch = policy.new_scratch();
    let mut max_raw = 0.0f32;
    let mut max_masked = 0.0f32;
    let mut max_val = 0.0f32;
    let mut matches = 0usize;

    for case in cases {
        let exp = if is_alice { case.alice } else { case.bob };
        let eval = policy.eval(&case.obs, &case.mask, &mut scratch);
        let raw_d = max_slice_diff(&eval.raw_logits, &exp.raw_logits)?;
        let mask_d = max_slice_diff(&eval.logits, &exp.logits)?;
        let val_d = (eval.value - exp.value).abs();
        max_raw = max_raw.max(raw_d);
        max_masked = max_masked.max(mask_d);
        max_val = max_val.max(val_d);
        check_tolerance(label, case.index, raw_d, mask_d, val_d)?;
        if eval.greedy_action.to_array() == exp.argmax_action {
            matches += 1;
        } else {
            return Err(format!(
                "{label} vector {}: argmax mismatch rust={:?} vs pytorch={:?}",
                case.index,
                eval.greedy_action.to_array(),
                exp.argmax_action
            ));
        }
    }

    Ok(AgentParityReport {
        agent: label,
        vectors: cases.len(),
        param_count: policy.param_count(),
        max_raw_logit_diff: max_raw,
        max_masked_logit_diff: max_masked,
        max_value_diff: max_val,
        exact_action_matches: matches,
        mean_us_per_tick: 0.0,
        median_us_per_tick: 0.0,
        p99_us_per_tick: 0.0,
    })
}

fn check_tolerance(
    label: &str,
    idx: usize,
    raw_d: f32,
    mask_d: f32,
    val_d: f32,
) -> Result<(), String> {
    if raw_d >= PARITY_TOLERANCE || mask_d >= PARITY_TOLERANCE || val_d >= PARITY_TOLERANCE {
        return Err(format!(
            "{label} vector {idx} exceeded {PARITY_TOLERANCE:e}: raw={raw_d:e}, masked={mask_d:e}, val={val_d:e}"
        ));
    }
    Ok(())
}

fn max_slice_diff(got: &[f32; ACTION_MASK_LEN], exp: &[f32]) -> Result<f32, String> {
    if exp.len() != ACTION_MASK_LEN {
        return Err(format!(
            "expected {ACTION_MASK_LEN} logits, got {}",
            exp.len()
        ));
    }
    let mut worst = 0.0f32;
    for (&a, &b) in got.iter().zip(exp) {
        worst = worst.max((a - b).abs());
    }
    Ok(worst)
}

fn bench_single_agent(
    policy: &MlpPolicy,
    cases: &[DecodedCase<'_>],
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
    let total_us = Instant::now()
        .saturating_duration_since(total_start)
        .as_secs_f64()
        * 1.0e6;
    samples_us.sort_by(|a, b| a.total_cmp(b));
    let mean = total_us / (iters as f64);
    let median = samples_us[iters / 2];
    let p99 = samples_us[((iters * 99) / 100).min(iters - 1)];
    (mean, median, p99)
}

fn to_mask_array(idx: usize, slice: &[bool]) -> Result<[bool; ACTION_MASK_LEN], String> {
    if slice.len() != ACTION_MASK_LEN {
        return Err(format!(
            "vector {idx}: expected {ACTION_MASK_LEN} mask booleans, got {}",
            slice.len()
        ));
    }
    let mut out = [false; ACTION_MASK_LEN];
    out.copy_from_slice(slice);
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
