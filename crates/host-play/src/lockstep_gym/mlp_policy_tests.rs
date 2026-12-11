use super::*;
use crate::lockstep_gym::{GymAction, Obs2196, ACTION_MASK_LEN, OBS_BYTE_LEN, OBS_F32_LEN};

fn build_synthetic_rlp_bytes(hidden_dim: u32, fill_fn: impl Fn(usize) -> f32) -> Vec<u8> {
    let count = expected_param_count(hidden_dim as usize);
    let mut out = Vec::with_capacity(RLP_HEADER_LEN + count * 4);
    out.extend_from_slice(&RLP_MAGIC);
    out.extend_from_slice(&RLP_VERSION.to_le_bytes());
    out.extend_from_slice(&hidden_dim.to_le_bytes());
    for idx in 0..count {
        out.extend_from_slice(&fill_fn(idx).to_le_bytes());
    }
    out
}

fn deterministic_weight(idx: usize) -> f32 {
    let centered = ((idx % 97) as f32) - 48.0;
    centered * 0.005
}

fn make_probe_obs() -> Obs2196 {
    let mut raw = [0u8; OBS_BYTE_LEN];
    for idx in 0..OBS_F32_LEN {
        let val = ((idx % 19) as f32 - 9.0) * 0.08;
        raw[idx * 4..idx * 4 + 4].copy_from_slice(&val.to_le_bytes());
    }
    let i32_base = OBS_F32_LEN * 4;
    let item_tokens: [i32; 4] = [-5, 3, 15, 99];
    for (slot, &tok) in item_tokens.iter().enumerate() {
        let off = i32_base + slot * 4;
        raw[off..off + 4].copy_from_slice(&tok.to_le_bytes());
    }
    let grid_base = i32_base + 56 * 4;
    let blocked_tile: i32 = 0x0000_0100;
    let decor_walkable_tile: i32 = 0x0004_0000;
    raw[grid_base..grid_base + 4].copy_from_slice(&blocked_tile.to_le_bytes());
    raw[grid_base + 4..grid_base + 8].copy_from_slice(&decor_walkable_tile.to_le_bytes());
    Obs2196::from_le_bytes(&raw).expect("valid 2196-byte probe obs")
}

#[test]
fn rejects_malformed_headers_lengths_and_non_finite_weights() {
    assert!(matches!(
        MlpPolicy::from_bytes(&[0u8; 8]),
        Err(MlpPolicyError::TooShort { got: 8, min: 12 })
    ));

    let mut bad_magic = build_synthetic_rlp_bytes(4, deterministic_weight);
    bad_magic[0..4].copy_from_slice(b"RLP0");
    assert!(matches!(
        MlpPolicy::from_bytes(&bad_magic),
        Err(MlpPolicyError::BadMagic { .. })
    ));

    let mut bad_ver = build_synthetic_rlp_bytes(4, deterministic_weight);
    bad_ver[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert!(matches!(
        MlpPolicy::from_bytes(&bad_ver),
        Err(MlpPolicyError::UnsupportedVersion { got: 2 })
    ));

    let mut zero_h = [0u8; 12];
    zero_h[0..4].copy_from_slice(&RLP_MAGIC);
    zero_h[4..8].copy_from_slice(&1u32.to_le_bytes());
    assert!(matches!(
        MlpPolicy::from_bytes(&zero_h),
        Err(MlpPolicyError::InvalidHiddenDim { got: 0 })
    ));

    let mut truncated = build_synthetic_rlp_bytes(4, deterministic_weight);
    truncated.pop();
    assert!(matches!(
        MlpPolicy::from_bytes(&truncated),
        Err(MlpPolicyError::ByteLengthMismatch { hidden_dim: 4, .. })
    ));

    let nan_bytes = build_synthetic_rlp_bytes(4, |idx| if idx == 17 { f32::NAN } else { 0.01 });
    assert!(matches!(
        MlpPolicy::from_bytes(&nan_bytes),
        Err(MlpPolicyError::NonFiniteWeight { index: 17 })
    ));
}

#[test]
fn round_trip_binary_encode_decode_preserves_exact_weights_and_inference() {
    let raw = build_synthetic_rlp_bytes(8, deterministic_weight);
    let policy = MlpPolicy::from_bytes(&raw).expect("decode synthetic policy");
    assert_eq!(policy.hidden_dim(), 8);
    assert_eq!(policy.param_count(), expected_param_count(8));

    let encoded = policy.to_bytes();
    assert_eq!(encoded, raw);

    let reloaded = MlpPolicy::from_bytes(&encoded).expect("decode round-trip policy");
    let obs = make_probe_obs();
    let mask = [true; ACTION_MASK_LEN];
    let mut s0 = policy.new_scratch();
    let mut s1 = reloaded.new_scratch();
    let e0 = policy.eval(&obs, &mask, &mut s0);
    let e1 = reloaded.eval(&obs, &mask, &mut s1);
    assert_eq!(e0.raw_logits, e1.raw_logits);
    assert_eq!(e0.logits, e1.logits);
    assert_eq!(e0.value, e1.value);
    assert_eq!(e0.greedy_action, e1.greedy_action);
}

#[test]
fn enforces_illegal_action_mask_noop_fallback_and_stochastic_support() {
    let raw = build_synthetic_rlp_bytes(8, |idx| if idx % 2 == 0 { 0.03 } else { -0.02 });
    let mut policy = MlpPolicy::from_bytes(&raw).expect("decode policy");
    set_final_biases_for_probe(&mut policy);

    let obs = make_probe_obs();
    let mut mask = [false; ACTION_MASK_LEN];
    mask[5] = true;
    mask[12] = true;
    mask[19] = true;
    mask[20] = true;
    let mut scratch = policy.new_scratch();
    let eval = policy.eval(&obs, &mask, &mut scratch);

    assert_eq!(
        eval.greedy_action,
        GymAction {
            move_op: 12,
            consume_op: 2,
            pray_op: 0,
            equip_op: 0,
            combat_op: 0,
        }
    );
    assert_eq!(eval.logits[17], MLP_ILLEGAL_LOGIT);
    assert!(eval.logits[23] > -1.0e8);
    assert!(eval.logits[30] > -1.0e8);
    assert!(eval.logits[35] > -1.0e8);

    let mut rng = MlpRng::from_seed(0x000C_0FFE_E289);
    let mut saw_move_5 = false;
    let mut saw_move_12 = false;
    for _ in 0..256 {
        let sampled = eval.sample_action(&mut rng);
        assert!(matches!(sampled.move_op, 5 | 12));
        assert!(matches!(sampled.consume_op, 1 | 2));
        assert_eq!(sampled.pray_op, 0);
        assert_eq!(sampled.equip_op, 0);
        assert_eq!(sampled.combat_op, 0);
        saw_move_5 |= sampled.move_op == 5;
        saw_move_12 |= sampled.move_op == 12;
    }
    assert!(saw_move_5 && saw_move_12);
}

fn set_final_biases_for_probe(policy: &mut MlpPolicy) {
    for (idx, b) in policy
        .actor_output_bias_mut_for_test()
        .iter_mut()
        .enumerate()
    {
        *b = (idx as f32) * 0.25;
    }
}

#[test]
fn layernorm_tanh_item_clamp_and_walk_grid_match_analytical_reference() {
    let raw = build_zeroed_identity_probe_rlp();
    let policy = MlpPolicy::from_bytes(&raw).expect("decode analytical probe");
    let obs = make_probe_obs();
    let mask = [true; ACTION_MASK_LEN];
    let mut scratch = policy.new_scratch();
    let eval = policy.eval(&obs, &mask, &mut scratch);

    let expected_val = (1.0f32).tanh() * 2.0 - (-1.0f32).tanh() + 0.5;
    assert!(
        (eval.value - expected_val).abs() < 1.0e-5,
        "critic value {} != analytical {}",
        eval.value,
        expected_val
    );
    let expected_logit0 = (1.0f32).tanh() - (-1.0f32).tanh();
    assert!(
        (eval.raw_logits[0] - expected_logit0).abs() < 1.0e-4,
        "actor logit0 {} != analytical {}",
        eval.raw_logits[0],
        expected_logit0
    );
}

fn build_zeroed_identity_probe_rlp() -> Vec<u8> {
    let h = 2usize;
    let mut params = vec![0.0f32; expected_param_count(h)];
    params[0] = 10.0;
    params[15 * 4] = -6.0;

    let actor_base = 64;
    params[actor_base + 381] = 4.0;
    params[actor_base + MLP_INPUT_DIM + 380] = 4.0;
    let a_ln0_w = actor_base + h * MLP_INPUT_DIM + h;
    params[a_ln0_w] = 1.0;
    params[a_ln0_w + 1] = 1.0;
    let a_l1_w = a_ln0_w + 2 * h;
    params[a_l1_w] = 2.0;
    params[a_l1_w + 3] = 2.0;
    let a_ln1_w = a_l1_w + h * h + h;
    params[a_ln1_w] = 1.0;
    params[a_ln1_w + 1] = 1.0;
    let a_l2_w = a_ln1_w + 2 * h;
    params[a_l2_w] = 1.0;
    params[a_l2_w + 1] = -1.0;

    let actor_len =
        h * MLP_INPUT_DIM + h + 2 * h + h * h + h + 2 * h + ACTION_MASK_LEN * h + ACTION_MASK_LEN;
    let critic_base = 64 + actor_len;
    params[critic_base + 268] = 1.0;
    params[critic_base + MLP_INPUT_DIM + 268 + 12] = 1.0;
    let c_ln0_w = critic_base + h * MLP_INPUT_DIM + h;
    params[c_ln0_w] = 1.0;
    params[c_ln0_w + 1] = 1.0;
    let c_l1_w = c_ln0_w + 2 * h;
    params[c_l1_w] = 3.0;
    params[c_l1_w + 3] = 3.0;
    let c_ln1_w = c_l1_w + h * h + h;
    params[c_ln1_w] = 1.0;
    params[c_ln1_w + 1] = 1.0;
    let c_l2_w = c_ln1_w + 2 * h;
    params[c_l2_w] = 2.0;
    params[c_l2_w + 1] = -1.0;
    params[c_l2_w + 2] = 0.5;

    let mut bytes = Vec::with_capacity(RLP_HEADER_LEN + params.len() * 4);
    bytes.extend_from_slice(&RLP_MAGIC);
    bytes.extend_from_slice(&RLP_VERSION.to_le_bytes());
    bytes.extend_from_slice(&(h as u32).to_le_bytes());
    for p in params {
        bytes.extend_from_slice(&p.to_le_bytes());
    }
    bytes
}

#[test]
fn sanitize_pker_mask_clears_pvm_npc_and_logout_bits_only() {
    let raw = [true; ACTION_MASK_LEN];
    let sanitized = sanitize_pker_mask(&raw);
    for (idx, &allowed) in sanitized.iter().enumerate() {
        let should_mask = (40..46).contains(&idx) || idx == 50;
        assert_eq!(allowed, !should_mask, "mismatch at bit {idx}");
    }
}

#[test]
fn legacy_rlp1_47_logit_checkpoint_loads_and_projects_to_5_head_action() {
    let count = expected_v1_param_count(8);
    let mut raw = Vec::with_capacity(RLP_HEADER_LEN + count * 4);
    raw.extend_from_slice(&RLP1_MAGIC);
    raw.extend_from_slice(&RLP_VERSION.to_le_bytes());
    raw.extend_from_slice(&8u32.to_le_bytes());
    for idx in 0..count {
        raw.extend_from_slice(&deterministic_weight(idx).to_le_bytes());
    }
    let policy = MlpPolicy::from_bytes(&raw).expect("decode legacy RLP1");
    assert_eq!(policy.action_dim(), 47);
    assert_eq!(policy.format_tag(), "RLP1");
    assert_eq!(policy.to_bytes(), raw);
    let obs = make_probe_obs();
    let mut scratch = policy.new_scratch();
    let eval = policy.eval(&obs, &[true; ACTION_MASK_LEN], &mut scratch);
    assert_eq!(eval.action_dim, 47);
    let mut rng = MlpRng::from_seed(77);
    let sampled = eval.sample_action(&mut rng);
    assert!(sampled.equip_op < 5 && sampled.combat_op < 16);
}

#[test]
fn steady_state_eval_and_sample_perform_zero_heap_allocations() {
    let raw = build_synthetic_rlp_bytes(MLP_DEFAULT_HIDDEN_DIM as u32, deterministic_weight);
    let policy = MlpPolicy::from_bytes(&raw).expect("decode 256-dim policy");
    let obs = make_probe_obs();
    let mask = sanitize_pker_mask(&[true; ACTION_MASK_LEN]);
    let mut scratch = MlpScratch::default();
    let mut rng = MlpRng::from_seed(42);

    let _warmup = policy.eval(&obs, &mask, &mut scratch);
    let measured = allocation_counter::measure(|| {
        for _ in 0..64 {
            let out = policy.eval(&obs, &mask, &mut scratch);
            let act = out.sample_action(&mut rng);
            std::hint::black_box(act);
        }
    });
    assert_eq!(
        measured.count_total, 0,
        "expected 0 heap allocations during steady-state MlpPolicy::eval + sample_action, got {}",
        measured.count_total
    );
}
