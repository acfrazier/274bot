//! Zero-dependency embedded Byte-BPE tokenizer and live `ApiTrie` token masker.

use std::collections::HashMap;

use crate::verify::ApiTrie;

pub(crate) const PAD_ID: usize = 256;
pub(crate) const PROMPT_ID: usize = 257;
pub(crate) const BROKEN_ID: usize = 258;
pub(crate) const FEEDBACK_ID: usize = 259;
pub(crate) const CODE_ID: usize = 260;
pub(crate) const END_ID: usize = 261;
pub(crate) const SPECIAL_START: usize = 256;
pub(crate) const SPECIAL_END: usize = 262;

#[derive(Clone, Debug)]
pub(crate) struct EmbeddedBpe {
    id_to_bytes: Vec<Vec<u8>>,
    merge_rank: HashMap<(usize, usize), usize>,
    merge_to_id: HashMap<(usize, usize), usize>,
}

impl EmbeddedBpe {
    pub(crate) fn build_bpe(merges: &[(usize, usize)]) -> Self {
        let mut id_to_bytes: Vec<Vec<u8>> = (0..256).map(|b| vec![b as u8]).collect();
        for tok in [
            "<|pad|>",
            "<|prompt|>",
            "<|broken|>",
            "<|feedback|>",
            "<|code|>",
            "<|end|>",
        ] {
            id_to_bytes.push(tok.as_bytes().to_vec());
        }
        let mut merge_rank = HashMap::with_capacity(merges.len());
        let mut merge_to_id = HashMap::with_capacity(merges.len());
        for (idx, &(a, b)) in merges.iter().enumerate() {
            let nid = SPECIAL_END + idx;
            merge_rank.insert((a, b), idx);
            merge_to_id.insert((a, b), nid);
            let mut merged = id_to_bytes[a].clone();
            merged.extend_from_slice(&id_to_bytes[b]);
            id_to_bytes.push(merged);
        }
        Self {
            id_to_bytes,
            merge_rank,
            merge_to_id,
        }
    }

    pub(crate) fn vocab_count(&self) -> usize {
        self.id_to_bytes.len()
    }

    pub(crate) fn token_bytes(&self, tid: usize) -> &[u8] {
        if (SPECIAL_START..SPECIAL_END).contains(&tid) || tid >= self.id_to_bytes.len() {
            &[]
        } else {
            &self.id_to_bytes[tid]
        }
    }

    pub(crate) fn encode_prompt_text(&self, text: &str) -> Vec<usize> {
        let bytes = text.as_bytes();
        if self.merge_rank.is_empty() {
            return bytes.iter().map(|&b| usize::from(b)).collect();
        }
        let mut out = Vec::with_capacity(bytes.len() / 2);
        let mut i = 0;
        while i < bytes.len() {
            let end = next_chunk_end(bytes, i);
            self.encode_chunk_into(&bytes[i..end], &mut out);
            i = end;
        }
        out
    }

    pub(crate) fn decode_token_ids(&self, ids: &[usize]) -> String {
        let mut buf = Vec::new();
        for &tid in ids {
            buf.extend_from_slice(self.token_bytes(tid));
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn encode_chunk_into(&self, chunk: &[u8], out: &mut Vec<usize>) {
        let mut ids: Vec<usize> = chunk.iter().map(|&b| usize::from(b)).collect();
        while ids.len() >= 2 {
            let Some((a, b, nid)) = self.find_best_pair(&ids) else {
                break;
            };
            ids = merge_pair_ids(&ids, a, b, nid);
        }
        out.extend_from_slice(&ids);
    }

    fn find_best_pair(&self, ids: &[usize]) -> Option<(usize, usize, usize)> {
        let mut best: Option<(usize, usize, usize, usize)> = None;
        for win in ids.windows(2) {
            let pair = (win[0], win[1]);
            if let Some(&rank) = self.merge_rank.get(&pair) {
                if best.is_none_or(|(best_r, _, _, _)| rank < best_r) {
                    best = Some((rank, pair.0, pair.1, self.merge_to_id[&pair]));
                }
            }
        }
        best.map(|(_, a, b, nid)| (a, b, nid))
    }
}

fn merge_pair_ids(ids: &[usize], a: usize, b: usize, nid: usize) -> Vec<usize> {
    let mut next = Vec::with_capacity(ids.len());
    let mut i = 0;
    while i < ids.len() {
        if i + 1 < ids.len() && ids[i] == a && ids[i + 1] == b {
            next.push(nid);
            i += 2;
        } else {
            next.push(ids[i]);
            i += 1;
        }
    }
    next
}

fn next_chunk_end(bytes: &[u8], start: usize) -> usize {
    let b = bytes[start];
    if is_ident_start(b) {
        return take_while_pred(bytes, start + 1, is_ident_cont);
    }
    if b.is_ascii_digit() {
        return take_while_pred(bytes, start + 1, |c| c.is_ascii_digit());
    }
    if b == b' ' {
        return next_space_chunk_end(bytes, start);
    }
    if b == b'\n' {
        return take_while_pred(bytes, start + 1, |c| c == b' ');
    }
    if !is_ascii_ws(b) {
        return take_while_pred(bytes, start + 1, is_punct_chunk);
    }
    start + 1
}

fn next_space_chunk_end(bytes: &[u8], start: usize) -> usize {
    if let Some(&next) = bytes.get(start + 1) {
        if is_ident_start(next) {
            return take_while_pred(bytes, start + 2, is_ident_cont);
        }
        if next.is_ascii_digit() {
            return take_while_pred(bytes, start + 2, |c| c.is_ascii_digit());
        }
    }
    take_while_pred(bytes, start + 1, |c| c == b' ')
}

fn take_while_pred(bytes: &[u8], mut pos: usize, pred: fn(u8) -> bool) -> usize {
    while pos < bytes.len() && pred(bytes[pos]) {
        pos += 1;
    }
    pos
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C)
}

fn is_punct_chunk(b: u8) -> bool {
    !is_ascii_ws(b) && !is_ident_cont(b)
}

/// Applies the live [`ApiTrie`] constraint over a BPE vocabulary when `prefix`
/// ends inside an `api.<path>` identifier outside strings and comments.
pub(crate) fn apply_api_trie_token_mask(
    prefix: &[u8],
    bpe: &EmbeddedBpe,
    trie: &ApiTrie,
    logits: &mut [f32],
) {
    let Some(first_mask) = trie.allowed_next_bytes(prefix) else {
        return;
    };
    let mut allowed_any = false;
    let mut allow_vec = vec![false; logits.len()];
    let mut probe = Vec::with_capacity(prefix.len() + 32);
    for (tid, slot) in allow_vec.iter_mut().enumerate() {
        let tb = bpe.token_bytes(tid);
        if tb.is_empty() || !first_mask[usize::from(tb[0])] {
            continue;
        }
        if token_passes_api_trie(prefix, tb, trie, &mut probe) {
            *slot = true;
            allowed_any = true;
        }
    }
    if allowed_any {
        for (logit, &ok) in logits.iter_mut().zip(allow_vec.iter()) {
            if !ok {
                *logit = f32::NEG_INFINITY;
            }
        }
    }
}

fn token_passes_api_trie(prefix: &[u8], tb: &[u8], trie: &ApiTrie, probe: &mut Vec<u8>) -> bool {
    probe.clear();
    probe.extend_from_slice(prefix);
    for &b in tb {
        if let Some(mask) = trie.allowed_next_bytes(probe) {
            if !mask[usize::from(b)] {
                return false;
            }
            probe.push(b);
        } else {
            break;
        }
    }
    true
}
