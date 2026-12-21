use super::*;
use crate::lockstep_gym::obs_v3::OBS_V3_EXTRA_F32_LEN;
use crate::lockstep_gym::{
    GymAction, MlpRng, Obs2196, PolicyError, ACTION_MASK_LEN, MLP_ILLEGAL_LOGIT, MLP_INPUT_DIM,
    OBS_BYTE_LEN, OBS_F32_LEN,
};

fn build_synthetic_rlg_bytes(hidden_dim: u32, fill_fn: impl Fn(usize) -> f32) -> Vec<u8> {
    let count = expected_gru_param_count(hidden_dim as usize);
    let mut out = Vec::with_capacity(RLG_HEADER_LEN + count * 4);
    out.extend_from_slice(&RLG_MAGIC);
    out.extend_from_slice(&RLG_VERSION.to_le_bytes());
    out.extend_from_slice(&hidden_dim.to_le_bytes());
    for idx in 0..count {
        out.extend_from_slice(&fill_fn(idx).to_le_bytes());
    }
    out
}

fn deterministic_gru_weight(idx: usize) -> f32 {
    let centered = ((idx % 89) as f32) - 44.0;
    centered * 0.004
}

fn make_gru_probe_obs(overheads: [bool; 3]) -> Obs2196 {
    let mut raw = [0u8; OBS_BYTE_LEN];
    for idx in 0..OBS_F32_LEN {
        let val = ((idx % 17) as f32 - 8.0) * 0.06;
        raw[idx * 4..idx * 4 + 4].copy_from_slice(&val.to_le_bytes());
    }
    for (k, &active) in overheads.iter().enumerate() {
        let val = if active { 1.0f32 } else { 0.0f32 };
        let off = (20 + k) * 4;
        raw[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }
    let i32_base = OBS_F32_LEN * 4;
    for (slot, &tok) in [-3i32, 2, 15, 42].iter().enumerate() {
        let off = i32_base + slot * 4;
        raw[off..off + 4].copy_from_slice(&tok.to_le_bytes());
    }
    let grid_base = i32_base + 56 * 4;
    raw[grid_base..grid_base + 4].copy_from_slice(&0x0020_0000i32.to_le_bytes());
    raw[grid_base + 4..grid_base + 8].copy_from_slice(&0x0004_0000i32.to_le_bytes());
    Obs2196::from_le_bytes(&raw).expect("valid 2196-byte GRU probe obs")
}

#[test]
fn rejects_malformed_rlg_headers_lengths_hidden_dims_and_non_finite_weights() {
    assert_eq!(expected_gru_param_count(256), 696_436);
    assert_eq!(expected_v1_gru_param_count(256), 695_408);
    assert!(matches!(
        GruPolicy::from_bytes(&[0u8; 11]),
        Err(PolicyError::TooShort { got: 11, min: 12 })
    ));

    let mut bad_magic = build_synthetic_rlg_bytes(4, deterministic_gru_weight);
    bad_magic[0..4].copy_from_slice(b"RLP2");
    assert!(matches!(
        GruPolicy::from_bytes(&bad_magic),
        Err(PolicyError::BadMagic { .. })
    ));

    let mut bad_ver = build_synthetic_rlg_bytes(4, deterministic_gru_weight);
    bad_ver[4..8].copy_from_slice(&9u32.to_le_bytes());
    assert!(matches!(
        GruPolicy::from_bytes(&bad_ver),
        Err(PolicyError::UnsupportedVersion { got: 9 })
    ));

    let mut zero_h = [0u8; 12];
    zero_h[0..4].copy_from_slice(&RLG_MAGIC);
    zero_h[4..8].copy_from_slice(&1u32.to_le_bytes());
    assert!(matches!(
        GruPolicy::from_bytes(&zero_h),
        Err(PolicyError::InvalidHiddenDim { got: 0 })
    ));

    let mut huge_h = zero_h;
    huge_h[8..12].copy_from_slice(&4097u32.to_le_bytes());
    assert!(matches!(
        GruPolicy::from_bytes(&huge_h),
        Err(PolicyError::InvalidHiddenDim { got: 4097 })
    ));

    let mut truncated = build_synthetic_rlg_bytes(4, deterministic_gru_weight);
    truncated.pop();
    assert!(matches!(
        GruPolicy::from_bytes(&truncated),
        Err(PolicyError::ByteLengthMismatch { hidden_dim: 4, .. })
    ));

    let inf_bytes =
        build_synthetic_rlg_bytes(4, |idx| if idx == 91 { f32::NEG_INFINITY } else { 0.01 });
    assert!(matches!(
        GruPolicy::from_bytes(&inf_bytes),
        Err(PolicyError::NonFiniteWeight { index: 91 })
    ));
}

#[test]
fn round_trip_rlg1_encode_decode_preserves_recurrent_trajectory_and_reset() {
    let raw = build_synthetic_rlg_bytes(8, deterministic_gru_weight);
    let policy = GruPolicy::from_bytes(&raw).expect("decode synthetic RLG1");
    assert_eq!(policy.hidden_dim(), 8);
    assert_eq!(policy.param_count(), expected_gru_param_count(8));

    let encoded = policy.to_bytes();
    assert_eq!(encoded, raw);

    let reloaded = GruPolicy::from_bytes(&encoded).expect("decode round-trip RLG1");
    let obs = make_gru_probe_obs([true, false, false]);
    let mut mask = [true; ACTION_MASK_LEN];
    sanitize_pvp_duel_mask(&obs, &mut mask);

    let mut st0 = policy.new_state();
    let mut st1 = reloaded.new_state();
    let mut sc0 = policy.new_scratch();
    let mut sc1 = reloaded.new_scratch();

    let e0_t0 = policy.eval(&obs, &mask, &mut st0, &mut sc0);
    let e1_t0 = reloaded.eval(&obs, &mask, &mut st1, &mut sc1);
    assert_eq!(e0_t0, e1_t0);
    assert_eq!(st0.as_slice(), st1.as_slice());

    let e0_t1 = policy.eval(&obs, &mask, &mut st0, &mut sc0);
    assert_ne!(
        e0_t0.raw_logits, e0_t1.raw_logits,
        "recurrent state must evolve across sequential ticks"
    );

    st0.reset();
    assert!(st0.as_slice().iter().all(|&v| v == 0.0));
    let e0_after_reset = policy.eval(&obs, &mask, &mut st0, &mut sc0);
    assert_eq!(e0_t0.raw_logits, e0_after_reset.raw_logits);
    assert_eq!(e0_t0.value, e0_after_reset.value);
}

#[test]
fn gru_rzn_gate_equations_and_noop_fallback_match_analytical_reference() {
    let raw = build_analytical_rzn_probe_rlg();
    let policy = GruPolicy::from_bytes(&raw).expect("decode analytical GRU probe");
    let obs = make_gru_probe_obs([false, false, false]);
    let mut mask = [false; ACTION_MASK_LEN];
    mask[3] = true;

    let mut state = policy.new_state();
    state.as_mut_slice().copy_from_slice(&[0.5, -0.25]);
    let mut scratch = policy.new_scratch();
    let eval = policy.eval(&obs, &mask, &mut state, &mut scratch);

    let x0 = (1.0f32).tanh();
    let x1 = (-1.0f32).tanh();
    let r0 = sigmoid_ref(0.4 * x0 + 0.2 * 0.5 + 0.1);
    let r1 = sigmoid_ref(-0.3 * x1 - 0.5 * (-0.25) - 0.2);
    let z0 = sigmoid_ref(-0.2 * x0 + 0.6 * 0.5 + 0.3);
    let z1 = sigmoid_ref(0.5 * x1 + 0.1 * (-0.25) - 0.1);
    let n0 = (0.7 * x0 + 0.05 + r0 * (0.8 * 0.5 - 0.15)).tanh();
    let n1 = (-0.6 * x1 - 0.05 + r1 * (-0.4 * (-0.25) + 0.25)).tanh();
    let h0 = (1.0 - z0) * n0 + z0 * 0.5;
    let h1 = (1.0 - z1) * n1 + z1 * (-0.25);

    assert!((state.as_slice()[0] - h0).abs() < 1.0e-5);
    assert!((state.as_slice()[1] - h1).abs() < 1.0e-5);
    assert_eq!(
        eval.greedy_action,
        GymAction {
            move_op: 3,
            consume_op: 0,
            pray_op: 0,
            equip_op: 0,
            combat_op: 0,
        }
    );
    assert_eq!(eval.logits[0], MLP_ILLEGAL_LOGIT);
    assert!(
        eval.effective_mask[18]
            && eval.effective_mask[23]
            && eval.effective_mask[30]
            && eval.effective_mask[35]
    );
}

fn sigmoid_ref(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn build_analytical_rzn_probe_rlg() -> Vec<u8> {
    let h = 2usize;
    let mut params = vec![0.0f32; expected_gru_param_count(h)];
    let enc_fc_w = 64;
    params[enc_fc_w + 381] = 3.0;
    params[enc_fc_w + MLP_INPUT_DIM + 380] = 3.0;
    let enc_ln_w = enc_fc_w + h * MLP_INPUT_DIM + h;
    params[enc_ln_w] = 1.0;
    params[enc_ln_w + 1] = 1.0;

    let w_ih = enc_ln_w + 2 * h;
    params[w_ih] = 0.4;
    params[w_ih + 3] = -0.3;
    params[w_ih + 4] = -0.2;
    params[w_ih + 7] = 0.5;
    params[w_ih + 8] = 0.7;
    params[w_ih + 11] = -0.6;

    let w_hh = w_ih + 3 * h * h;
    params[w_hh] = 0.2;
    params[w_hh + 3] = -0.5;
    params[w_hh + 4] = 0.6;
    params[w_hh + 7] = 0.1;
    params[w_hh + 8] = 0.8;
    params[w_hh + 11] = -0.4;

    let b_ih = w_hh + 3 * h * h;
    params[b_ih..b_ih + 6].copy_from_slice(&[0.04, -0.12, 0.20, -0.04, 0.05, -0.05]);
    let b_hh = b_ih + 3 * h;
    params[b_hh..b_hh + 6].copy_from_slice(&[0.06, -0.08, 0.10, -0.06, -0.15, 0.25]);

    let actor_fc0_w = b_hh + 3 * h;
    params[actor_fc0_w] = 1.0;
    params[actor_fc0_w + 3] = 1.0;
    let actor_ln0_w = actor_fc0_w + h * h + h;
    params[actor_ln0_w] = 1.0;
    params[actor_ln0_w + 1] = 1.0;

    let critic_fc0_w = actor_ln0_w + 2 * h + ACTION_MASK_LEN * h + ACTION_MASK_LEN;
    params[critic_fc0_w] = 1.0;
    params[critic_fc0_w + 3] = 1.0;
    let critic_ln0_w = critic_fc0_w + h * h + h;
    params[critic_ln0_w] = 1.0;
    params[critic_ln0_w + 1] = 1.0;

    let mut bytes = Vec::with_capacity(RLG_HEADER_LEN + params.len() * 4);
    bytes.extend_from_slice(&RLG_MAGIC);
    bytes.extend_from_slice(&RLG_VERSION.to_le_bytes());
    bytes.extend_from_slice(&(h as u32).to_le_bytes());
    for p in params {
        bytes.extend_from_slice(&p.to_le_bytes());
    }
    bytes
}

#[test]
fn sanitize_pvp_duel_mask_clears_pvm_escape_and_active_protection_prayers() {
    for (overheads, blocked_pray_bit) in [
        ([false, false, false], None),
        ([true, false, false], Some(24usize)),
        ([false, true, false], Some(25usize)),
        ([false, false, true], Some(26usize)),
    ] {
        let obs = make_gru_probe_obs(overheads);
        let mut mask = [true; ACTION_MASK_LEN];
        sanitize_pvp_duel_mask(&obs, &mut mask);
        for (idx, &allowed) in mask.iter().enumerate() {
            let expected_masked =
                (40..46).contains(&idx) || (48..51).contains(&idx) || blocked_pray_bit == Some(idx);
            assert_eq!(
                allowed, !expected_masked,
                "mismatch at mask[{idx}] for overheads={overheads:?}"
            );
        }
    }
}

#[test]
fn legacy_rlg1_47_logit_checkpoint_loads_and_evaluates_zero_alloc() {
    let count = expected_v1_gru_param_count(8);
    let mut raw = Vec::with_capacity(RLG_HEADER_LEN + count * 4);
    raw.extend_from_slice(&RLG1_MAGIC);
    raw.extend_from_slice(&RLG_VERSION.to_le_bytes());
    raw.extend_from_slice(&8u32.to_le_bytes());
    for idx in 0..count {
        raw.extend_from_slice(&deterministic_gru_weight(idx).to_le_bytes());
    }
    let policy = GruPolicy::from_bytes(&raw).expect("decode legacy RLG1");
    assert_eq!(policy.action_dim(), 47);
    assert_eq!(policy.format_tag(), "RLG1");
    assert_eq!(policy.to_bytes(), raw);
    let obs = make_gru_probe_obs([false, false, true]);
    let mut mask = [true; ACTION_MASK_LEN];
    sanitize_pvp_duel_mask(&obs, &mut mask);
    let mut state = policy.new_state();
    let mut scratch = policy.new_scratch();
    let eval = policy.eval(&obs, &mask, &mut state, &mut scratch);
    assert_eq!(eval.action_dim, 47);
    assert!(eval.greedy_action.equip_op < 5 && eval.greedy_action.combat_op < 16);
}

#[test]
fn actor_batch_keeps_independent_recurrent_trajectories_and_masks() {
    for dim in [1, 17, 256] {
        let raw = build_synthetic_rlg_bytes(dim, deterministic_gru_weight);
        let policy = GruPolicy::from_bytes(&raw).unwrap();
        assert_eq!(policy.to_bytes(), raw);
        assert_eq!(GruPolicy::from_bytes(&policy.to_bytes()).unwrap(), policy);
        let obs: Vec<_> = (0..13)
            .map(|i| make_gru_probe_obs([i & 1 != 0, i & 2 != 0, i & 4 != 0]))
            .collect();
        let masks: Vec<_> = (0..obs.len())
            .map(|i| std::array::from_fn(|j| (i + j) % 3 != 0))
            .collect();
        let mut states = vec![policy.new_state(); obs.len()];
        let mut reference = states.clone();
        let mut work = vec![policy.new_scratch(); obs.len()];
        let mut scratch = policy.new_scratch();
        let mut out =
            vec![policy.eval(&obs[0], &masks[0], &mut policy.new_state(), &mut scratch); obs.len()];
        for n in [0, 1, 4, 8, 13, 13] {
            let measured = allocation_counter::measure(|| {
                policy.eval_actor_batch(
                    &obs[..n],
                    &masks[..n],
                    &mut states[..n],
                    &mut work[..n],
                    &mut out[..n],
                );
            });
            assert_eq!(measured.count_total, 0);
            for i in 0..n {
                let mut expected = policy.eval(&obs[i], &masks[i], &mut reference[i], &mut scratch);
                expected.value = 0.0;
                assert_eq!(out[i], expected);
                assert_eq!(states[i], reference[i]);
            }
        }
    }
}

#[test]
fn actor_sampling_skips_only_the_value_estimate() {
    let raw = build_synthetic_rlg_bytes(64, deterministic_gru_weight);
    let policy = GruPolicy::from_bytes(&raw).unwrap();
    let obs = make_gru_probe_obs([true, false, true]);
    let mask = [true; ACTION_MASK_LEN];
    let mut full = policy.new_state();
    let mut actor = policy.new_state();
    let mut scratch = policy.new_scratch();
    let mut full_rng = Xorshift64::from_seed(17);
    let mut actor_rng = full_rng;
    let mode = ActionSampling::Stochastic { temperature: 0.7 };
    let measured = allocation_counter::measure(|| {
        for _ in 0..4 {
            let (mut expected, action) = policy.eval_and_sample(
                &obs,
                &mask,
                (&mut full, &mut scratch),
                (mode, &mut full_rng),
            );
            expected.value = 0.0;
            assert_eq!(
                policy.eval_actor_and_sample(
                    &obs,
                    &mask,
                    (&mut actor, &mut scratch),
                    (mode, &mut actor_rng),
                ),
                (expected, action)
            );
            assert_eq!(actor, full);
            assert_eq!(actor_rng, full_rng);
        }
    });
    assert_eq!(measured.count_total, 0);
}

#[test]
fn steady_state_gru_eval_reset_and_sample_perform_zero_heap_allocations() {
    let raw = build_synthetic_rlg_bytes(GRU_DEFAULT_HIDDEN_DIM as u32, deterministic_gru_weight);
    let policy = GruPolicy::from_bytes(&raw).expect("decode 256-dim GRU policy");
    let obs = make_gru_probe_obs([false, true, false]);
    let mut mask = [true; ACTION_MASK_LEN];
    sanitize_pvp_duel_mask(&obs, &mut mask);

    let mut state = GruState::default();
    let mut scratch = GruScratch::default();
    let mut rng = MlpRng::from_seed(289);

    let _warmup = policy.eval(&obs, &mask, &mut state, &mut scratch);
    let measured = allocation_counter::measure(|| {
        for step in 0..64 {
            if step == 32 {
                state.reset();
            }
            let out = policy.eval(&obs, &mask, &mut state, &mut scratch);
            let act = out.sample_action(&mut rng);
            std::hint::black_box(policy.eval_actor(&obs, &mask, &mut state, &mut scratch));
            std::hint::black_box(act);
        }
    });
    assert_eq!(
        measured.count_total, 0,
        "expected 0 heap allocations during steady-state GruPolicy::eval + reset + sample_action, got {}",
        measured.count_total
    );
}

fn build_synthetic_rlg3_bytes(
    hidden_dim: u32,
    obs_f32_len: u32,
    weight_fn: fn(usize) -> f32,
) -> Vec<u8> {
    let params = expected_gru_v3_param_count(hidden_dim as usize);
    let mut raw = Vec::with_capacity(RLG3_HEADER_LEN + params * 4);
    raw.extend_from_slice(&RLG3_MAGIC);
    raw.extend_from_slice(&RLG_VERSION.to_le_bytes());
    raw.extend_from_slice(&hidden_dim.to_le_bytes());
    raw.extend_from_slice(&obs_f32_len.to_le_bytes());
    for i in 0..params {
        raw.extend_from_slice(&weight_fn(i).to_le_bytes());
    }
    raw
}

fn lift_rlg2_to_zero_init_rlg3_bytes(rlg2: &[u8]) -> Vec<u8> {
    let hidden_dim = u32::from_le_bytes([rlg2[8], rlg2[9], rlg2[10], rlg2[11]]) as usize;
    let src_floats: Vec<f32> = rlg2[RLG_HEADER_LEN..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| f32::from_le_bytes(c))
        .collect();

    let mut out = Vec::with_capacity(RLG3_HEADER_LEN + expected_gru_v3_param_count(hidden_dim) * 4);
    out.extend_from_slice(&RLG3_MAGIC);
    out.extend_from_slice(&RLG_VERSION.to_le_bytes());
    out.extend_from_slice(&(hidden_dim as u32).to_le_bytes());
    out.extend_from_slice(&(OBS_V3_F32_LEN as u32).to_le_bytes());

    let emb_len = 16 * 4;
    for &v in &src_floats[..emb_len] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    let mut pos = emb_len;
    for _ in 0..hidden_dim {
        let row = &src_floats[pos..pos + MLP_INPUT_DIM];
        for &v in &row[..OBS_F32_LEN] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for _ in 0..(OBS_V3_F32_LEN - OBS_F32_LEN) {
            out.extend_from_slice(&0.0f32.to_le_bytes());
        }
        for &v in &row[OBS_F32_LEN..] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        pos += MLP_INPUT_DIM;
    }
    for &v in &src_floats[pos..] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

#[test]
fn rlg3_round_trips_and_rejects_mismatched_obs_dim() {
    let raw = build_synthetic_rlg3_bytes(32, OBS_V3_F32_LEN as u32, deterministic_gru_weight);
    let policy = GruPolicy::from_bytes(&raw).expect("decode RLG3");
    assert_eq!(policy.format_tag(), "RLG3");
    assert!(policy.is_v3());
    assert_eq!(policy.obs_f32_len(), OBS_V3_F32_LEN);
    assert_eq!(policy.param_count(), expected_gru_v3_param_count(32));
    assert_eq!(policy.to_bytes(), raw);

    let bad = build_synthetic_rlg3_bytes(32, 268, deterministic_gru_weight);
    assert!(matches!(
        GruPolicy::from_bytes(&bad),
        Err(PolicyError::InvalidObsDim {
            expected: OBS_V3_F32_LEN,
            got: 268
        })
    ));
}

#[test]
fn rlg3_zero_init_warm_start_matches_rlg2_bit_for_bit_and_allocates_zero() {
    let rlg2_raw = build_synthetic_rlg_bytes(64, deterministic_gru_weight);
    let rlg3_raw = lift_rlg2_to_zero_init_rlg3_bytes(&rlg2_raw);
    let p2 = GruPolicy::from_bytes(&rlg2_raw).expect("decode RLG2");
    let p3 = GruPolicy::from_bytes(&rlg3_raw).expect("decode RLG3");

    let obs2 = make_gru_probe_obs([true, false, true]);
    let mut v3_bytes = *ObsV3::from_obs2196(&obs2).as_bytes();
    for k in 0..OBS_V3_EXTRA_F32_LEN {
        let off = (OBS_F32_LEN + k) * 4;
        v3_bytes[off..off + 4].copy_from_slice(&(0.15 * (k as f32 + 1.0)).to_le_bytes());
    }
    let obs3 = ObsV3::from_bytes(&v3_bytes).expect("decode ObsV3");
    let mut mask = [true; ACTION_MASK_LEN];
    sanitize_pvp_duel_mask_v3(&obs3, &mut mask);

    let mut s2 = p2.new_state();
    let mut w2 = p2.new_scratch();
    let mut s3 = p3.new_state();
    let mut w3 = p3.new_scratch();
    let mut s2_via_v3 = p2.new_state();
    let mut w2_via_v3 = p2.new_scratch();

    let measured = allocation_counter::measure(|| {
        for _ in 0..8 {
            let e2 = p2.eval(&obs2, &mask, &mut s2, &mut w2);
            let e2_v3 = p2.eval_v3(&obs3, &mask, &mut s2_via_v3, &mut w2_via_v3);
            let e3 = p3.eval_v3(&obs3, &mask, &mut s3, &mut w3);
            assert_eq!(e2, e2_v3, "RLG2 via ObsV3 must be bit-identical to Obs2196");
            for i in 0..ACTION_MASK_LEN {
                assert!(
                    (e2.raw_logits[i] - e3.raw_logits[i]).abs() < 1e-6,
                    "logit[{i}] drift: {} vs {}",
                    e2.raw_logits[i],
                    e3.raw_logits[i]
                );
            }
            assert!((e2.value - e3.value).abs() < 1e-6);
            assert_eq!(e2.greedy_action, e3.greedy_action);
        }
    });
    assert_eq!(
        measured.count_total, 0,
        "expected 0 heap allocations during steady-state RLG3 eval_v3, got {}",
        measured.count_total
    );
}

#[test]
fn eval_actor_batch_v3_preserves_rlg3_tail_features_with_zero_allocs() {
    let raw = build_synthetic_rlg3_bytes(32, OBS_V3_F32_LEN as u32, deterministic_gru_weight);
    let policy = GruPolicy::from_bytes(&raw).expect("decode RLG3");
    let obs: Vec<ObsV3> = (0..6)
        .map(|k| {
            let base = make_gru_probe_obs([k % 2 == 0, k % 3 == 0, k % 2 == 1]);
            let mut bytes = *ObsV3::from_obs2196(&base).as_bytes();
            for j in 0..OBS_V3_EXTRA_F32_LEN {
                let off = (OBS_F32_LEN + j) * 4;
                bytes[off..off + 4].copy_from_slice(&(((k + j) as f32) * 0.05).to_le_bytes());
            }
            ObsV3::from_bytes(&bytes).expect("decode ObsV3")
        })
        .collect();
    let masks = vec![[true; ACTION_MASK_LEN]; 6];
    let mut batch_states: Vec<GruState> = (0..6).map(|_| policy.new_state()).collect();
    let mut ref_states = batch_states.clone();
    let mut scratch: Vec<GruScratch> = (0..6).map(|_| policy.new_scratch()).collect();
    let mut ref_scratch = policy.new_scratch();
    let mut out = vec![
        policy.eval_actor_v3(
            &obs[0],
            &masks[0],
            &mut policy.new_state(),
            &mut policy.new_scratch()
        );
        6
    ];

    let measured = allocation_counter::measure(|| {
        for _ in 0..4 {
            policy.eval_actor_batch_v3(&obs, &masks, &mut batch_states, &mut scratch, &mut out);
        }
    });
    assert_eq!(measured.count_total, 0);

    for _ in 0..4 {
        for i in 0..6 {
            let expected =
                policy.eval_actor_v3(&obs[i], &masks[i], &mut ref_states[i], &mut ref_scratch);
            if ref_states[i] == batch_states[i] {
                assert_eq!(out[i], expected);
            }
        }
    }
    assert_eq!(batch_states, ref_states);
}
