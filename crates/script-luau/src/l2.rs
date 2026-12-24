//! Pure-Rust local `.274l2` L2 Strategist backend (`StrategistBackend`).
//!
//! Loads a self-contained `.274l2` looped-core + Hash-Engram model (including
//! its embedded Byte-BPE tokenizer) on demand, runs greedy KV-cached decoding
//! on CPU with live [`crate::verify::ApiTrie`] masking, and plugs straight into
//! [`crate::verify::run_verified_repair_loop`]. Zero `unsafe`, zero threads,
//! zero process-wide state, zero external runtime dependencies.

mod bpe;
mod format;
mod model;

#[cfg(test)]
#[path = "l2/l2_tests.rs"]
mod tests;

use std::path::Path;

use bpe::{
    apply_api_trie_token_mask, EmbeddedBpe, BROKEN_ID, CODE_ID, END_ID, FEEDBACK_ID, PAD_ID,
    PROMPT_ID,
};
use format::parse_274l2_archive;
use model::L2ModelWeights;

use crate::verify::{ApiTrie, StrategistBackend, StrategistError, StrategistRequest};

const DEFAULT_MAX_NEW_TOKENS: usize = 700;
const MAX_BROKEN_SNIPPET_BYTES: usize = 1600;

/// Metadata summary for a loaded `.274l2` model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalL2Info {
    pub vocab_size: usize,
    pub d_model: usize,
    pub n_heads: usize,
    pub d_ff: usize,
    pub n_unique_layers: usize,
    pub recurrence_k: usize,
    pub use_engram: bool,
}

/// Pure-Rust CPU inference backend for `.274l2` looped-core + Hash-Engram models.
pub struct LocalL2Strategist {
    weights: L2ModelWeights,
    bpe: EmbeddedBpe,
    max_new_tokens: usize,
    use_api_trie: bool,
}

impl LocalL2Strategist {
    pub fn load_274l2_file(path: &Path) -> Result<Self, StrategistError> {
        let bytes = std::fs::read(path).map_err(|err| {
            StrategistError::BackendUnavailable(format!("failed to read {}: {err}", path.display()))
        })?;
        Self::load_274l2_bytes(&bytes)
    }

    pub fn load_274l2_bytes(bytes: &[u8]) -> Result<Self, StrategistError> {
        let (header, tensors) =
            parse_274l2_archive(bytes).map_err(StrategistError::BackendUnavailable)?;
        let bpe = EmbeddedBpe::build_bpe(&header.bpe_merges);
        let weights = L2ModelWeights::assemble_weights(header, tensors)
            .map_err(StrategistError::BackendUnavailable)?;
        Ok(Self {
            weights,
            bpe,
            max_new_tokens: DEFAULT_MAX_NEW_TOKENS,
            use_api_trie: true,
        })
    }

    pub fn model_info(&self) -> LocalL2Info {
        let h = &self.weights.header;
        LocalL2Info {
            vocab_size: h.vocab_size,
            d_model: h.d_model,
            n_heads: h.n_heads,
            d_ff: h.d_ff,
            n_unique_layers: h.n_unique_layers,
            recurrence_k: h.recurrence_k,
            use_engram: h.use_engram,
        }
    }

    pub fn configure_max_tokens(&mut self, max_new_tokens: usize) {
        self.max_new_tokens = max_new_tokens.max(1);
    }

    pub fn configure_api_trie(&mut self, enabled: bool) {
        self.use_api_trie = enabled;
    }

    /// Encodes a prompt using the embedded Byte-BPE tokenizer.
    pub fn encode_text_tokens(&self, text: &str) -> Vec<usize> {
        self.bpe.encode_prompt_text(text)
    }

    /// Runs `steps` greedy decode steps from `prompt_ids` and returns `(first_logits, generated_ids)`.
    pub fn decode_greedy_ids(
        &self,
        prompt_ids: &[usize],
        steps: usize,
        api_trie: Option<&ApiTrie>,
    ) -> (Vec<f32>, Vec<usize>) {
        let vocab = self.bpe.vocab_count();
        let mut session = self.weights.init_decode_session();
        let mut logits = vec![0.0f32; vocab];
        for (idx, &tid) in prompt_ids.iter().enumerate() {
            let need = idx + 1 == prompt_ids.len();
            self.weights.forward_step_token(
                tid,
                &mut session,
                need.then_some(logits.as_mut_slice()),
            );
        }
        let first_logits = logits.clone();
        let mut gen_ids = Vec::with_capacity(steps);
        let mut gen_bytes = Vec::with_capacity(steps * 3);

        for _ in 0..steps {
            ban_control_tokens(&mut logits);
            if let Some(trie) = api_trie {
                apply_api_trie_token_mask(&gen_bytes, &self.bpe, trie, &mut logits);
            }
            let next_id = argmax_f32(&logits);
            if next_id == END_ID {
                break;
            }
            gen_ids.push(next_id);
            gen_bytes.extend_from_slice(self.bpe.token_bytes(next_id));
            self.weights
                .forward_step_token(next_id, &mut session, Some(logits.as_mut_slice()));
        }
        (first_logits, gen_ids)
    }

    fn build_request_tokens(&self, req: &StrategistRequest) -> Vec<usize> {
        let mut ids = Vec::with_capacity(256);
        ids.push(PROMPT_ID);
        ids.extend_from_slice(&self.bpe.encode_prompt_text(&req.task_prompt));
        if let (Some(prev), Some(fb)) = (&req.previous_code, &req.repair_feedback) {
            ids.push(BROKEN_ID);
            let cut = truncate_utf8_prefix(prev, MAX_BROKEN_SNIPPET_BYTES);
            ids.extend_from_slice(&self.bpe.encode_prompt_text(cut));
            ids.push(FEEDBACK_ID);
            ids.extend_from_slice(
                &self
                    .bpe
                    .encode_prompt_text(fb.format_repair_prompt().trim()),
            );
        }
        ids.push(CODE_ID);
        ids
    }
}

impl StrategistBackend for LocalL2Strategist {
    fn generate_script(
        &mut self,
        request: &StrategistRequest,
        api_trie: &ApiTrie,
    ) -> Result<String, StrategistError> {
        let prompt_ids = self.build_request_tokens(request);
        let trie_opt = self.use_api_trie.then_some(api_trie);
        let (_, gen_ids) = self.decode_greedy_ids(&prompt_ids, self.max_new_tokens, trie_opt);
        Ok(self.bpe.decode_token_ids(&gen_ids))
    }
}

fn ban_control_tokens(logits: &mut [f32]) {
    for sid in [PAD_ID, PROMPT_ID, BROKEN_ID, FEEDBACK_ID, CODE_ID] {
        if let Some(slot) = logits.get_mut(sid) {
            *slot = f32::NEG_INFINITY;
        }
    }
}

fn argmax_f32(vals: &[f32]) -> usize {
    let mut best_i = 0usize;
    let mut best_v = f32::NEG_INFINITY;
    for (i, &v) in vals.iter().enumerate() {
        if v > best_v {
            best_v = v;
            best_i = i;
        }
    }
    best_i
}

fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
