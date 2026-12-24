use serde_json::json;

use super::bpe::{apply_api_trie_token_mask, EmbeddedBpe, CODE_ID, PROMPT_ID};
use super::format::{f16_bits_to_f32, linear_matvec, QuantData, QuantTensor, MAGIC_V1};
use super::LocalL2Strategist;
use crate::verify::{ApiTrie, StrategistBackend, StrategistRequest, VerifyWorldMode};

#[test]
fn f16_and_q4_g64_matvec_match_reference() {
    assert!((f16_bits_to_f32(0x3C00) - 1.0).abs() < 1e-6);
    assert!((f16_bits_to_f32(0xC000) - (-2.0)).abs() < 1e-6);
    assert!((f16_bits_to_f32(0x3800) - 0.5).abs() < 1e-6);
    assert_eq!(f16_bits_to_f32(0x0000), 0.0);

    let mut raw = Vec::with_capacity(34);
    raw.extend_from_slice(&0x3800u16.to_le_bytes());
    raw.resize(34, 0xAA);
    let w = QuantTensor {
        data: QuantData::Q4G64(raw),
    };
    let x = vec![1.0f32; 64];
    let mut out = vec![0.0f32; 1];
    linear_matvec(&w, &x, &mut out);
    assert!((out[0] - 64.0).abs() < 1e-5, "got {}", out[0]);
}

#[test]
fn embedded_bpe_and_api_trie_mask_block_hallucinated_tokens() {
    let merges = vec![(usize::from(b'o'), usize::from(b'p'))];
    let bpe = EmbeddedBpe::build_bpe(&merges);
    let encoded = bpe.encode_prompt_text("api.bank.openNearest()");
    assert_eq!(bpe.decode_token_ids(&encoded), "api.bank.openNearest()");

    let trie = ApiTrie::build_live_trie();
    let mut logits = vec![1.0f32; bpe.vocab_count()];
    logits[usize::from(b'Z')] = 10.0;
    logits[usize::from(b'N')] = 2.0;
    apply_api_trie_token_mask(b"local x = api.bank.open", &bpe, &trie, &mut logits);
    assert!(logits[usize::from(b'Z')].is_infinite() && logits[usize::from(b'Z')] < 0.0);
    assert!((logits[usize::from(b'N')] - 2.0).abs() < 1e-6);
}

#[test]
fn synthetic_tiny_274l2_loads_and_generates_on_cpu() {
    let d = 64usize;
    let d_ff = 64usize;
    let vocab = 262usize;
    let k_ticks = 2usize;
    let engram_buckets = 16usize;
    let engram_dim = 32usize;

    struct ArchiveBuilder {
        blob: Vec<u8>,
        tensors: Vec<serde_json::Value>,
    }
    impl ArchiveBuilder {
        fn push_f16(&mut self, name: &str, shape: Vec<usize>) {
            let count: usize = shape.iter().product();
            let offset = self.blob.len();
            self.blob.resize(offset + count * 2, 0u8);
            self.tensors.push(json!({
                "name": name, "shape": shape, "dtype": "f16", "offset": offset, "nbytes": count * 2
            }));
        }
        fn push_q4(&mut self, name: &str, out_d: usize, in_d: usize) {
            let nbytes = out_d * (in_d / 64) * 34;
            let offset = self.blob.len();
            self.blob.resize(offset + nbytes, 0u8);
            self.tensors.push(json!({
                "name": name, "shape": [out_d, in_d], "dtype": "q4_g64", "offset": offset, "nbytes": nbytes
            }));
        }
        fn push_q8(&mut self, name: &str, rows: usize, cols: usize) {
            let nbytes = rows * (cols / 32) * 34;
            let offset = self.blob.len();
            self.blob.resize(offset + nbytes, 0u8);
            self.tensors.push(json!({
                "name": name, "shape": [rows, cols], "dtype": "q8_g32", "offset": offset, "nbytes": nbytes
            }));
        }
    }
    let mut b = ArchiveBuilder {
        blob: Vec::new(),
        tensors: Vec::new(),
    };

    b.push_q8("embed.weight", vocab, d);
    b.push_q8("engram.tables.0.weight", engram_buckets, engram_dim);
    b.push_q8("engram.tables.1.weight", engram_buckets, engram_dim);
    b.push_q4("engram.proj.weight", d, 2 * engram_dim);
    b.push_q4("engram.gate.weight", d, d);
    b.push_f16("engram.gate.bias", vec![d]);
    b.push_f16("blocks.0.norm_conv.weight", vec![d]);
    b.push_f16("blocks.0.dw_conv.weight", vec![d, 5, 1]);
    b.push_q4("blocks.0.conv_gate.weight", d, d);
    b.push_f16("blocks.0.norm_attn.weight", vec![d]);
    b.push_f16("blocks.0.q_norm.weight", vec![32]);
    b.push_f16("blocks.0.k_norm.weight", vec![32]);
    b.push_q4("blocks.0.qkv.weight", 3 * d, d);
    b.push_q4("blocks.0.o_proj.weight", d, d);
    b.push_f16("blocks.0.norm_ffn.weight", vec![d]);
    b.push_q4("blocks.0.gate_proj.weight", d_ff, d);
    b.push_q4("blocks.0.up_proj.weight", d_ff, d);
    b.push_q4("blocks.0.down_proj.weight", d, d_ff);
    b.push_f16("tick_embed.weight", vec![k_ticks, d]);
    b.push_f16("tick_s_norm.weight", vec![d]);
    b.push_f16("tick_x0_norm.weight", vec![d]);
    b.push_f16("tick_alpha", vec![k_ticks]);
    b.push_f16("tick_anchor", vec![k_ticks]);
    b.push_f16("norm_out.weight", vec![d]);
    b.push_q4("lm_head.weight", vocab, d);

    let header = json!({
        "format": "274l2_v1",
        "vocab_size": vocab,
        "d_model": d,
        "n_heads": 2,
        "d_ff": d_ff,
        "conv_kernel": 5,
        "n_unique_layers": 1,
        "recurrence_k": k_ticks,
        "use_engram": true,
        "engram_ns": [2, 3],
        "engram_buckets": engram_buckets,
        "engram_dim": engram_dim,
        "bpe_merges": [],
        "tensors": b.tensors,
    });
    let hdr_bytes = serde_json::to_vec(&header).expect("serialize header");
    let mut archive = Vec::new();
    archive.extend_from_slice(MAGIC_V1);
    archive.extend_from_slice(&(hdr_bytes.len() as u32).to_le_bytes());
    archive.extend_from_slice(&hdr_bytes);
    archive.extend_from_slice(&b.blob);

    let mut strat =
        LocalL2Strategist::load_274l2_bytes(&archive).expect("load synthetic .274l2 archive");
    strat.configure_max_tokens(8);
    let info = strat.model_info();
    assert_eq!(info.d_model, d);
    assert_eq!(info.recurrence_k, k_ticks);

    let trie = ApiTrie::build_live_trie();
    let req = StrategistRequest {
        id: "tiny_smoke".to_owned(),
        task_prompt: "Walk to Lumbridge".to_owned(),
        attempt_index: 0,
        previous_code: None,
        repair_feedback: None,
        world_mode: VerifyWorldMode::Nominal,
    };
    let text = strat
        .generate_script(&req, &trie)
        .expect("generate on pure-Rust CPU");
    assert!(text.len() <= 32);
    let (logits, ids) = strat.decode_greedy_ids(&[PROMPT_ID, usize::from(b'a'), CODE_ID], 4, None);
    assert_eq!(logits.len(), vocab);
    assert_eq!(ids.len(), 4);
}
