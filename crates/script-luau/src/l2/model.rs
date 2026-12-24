//! Exact pure-Rust KV-cached forward pass for `.274l2` looped-core + Hash-Engram models.

use std::collections::BTreeMap;

use super::format::{
    apply_rmsnorm, embed_row_into, linear_matvec, sigmoid_f32, silu_f32, tensor_to_f32_vec,
    ModelHeader, QuantTensor,
};

const ENGRAM_SEEDS: [u32; 5] = [257, 65537, 131071, 524287, 1048573];

pub(crate) struct BlockWeights {
    norm_conv: Vec<f32>,
    dw_conv: Vec<f32>,
    conv_gate: QuantTensor,
    norm_attn: Vec<f32>,
    q_norm: Vec<f32>,
    k_norm: Vec<f32>,
    qkv: QuantTensor,
    o_proj: QuantTensor,
    norm_ffn: Vec<f32>,
    gate_proj: QuantTensor,
    up_proj: QuantTensor,
    down_proj: QuantTensor,
}

pub(crate) struct EngramWeights {
    tables: Vec<QuantTensor>,
    proj: QuantTensor,
    gate_w: QuantTensor,
    gate_b: Vec<f32>,
}

pub(crate) struct LoopedWeights {
    tick_embed: Vec<f32>,
    tick_s_norm: Vec<f32>,
    tick_x0_norm: Vec<f32>,
    tick_alpha: Vec<f32>,
    tick_anchor: Vec<f32>,
}

pub(crate) struct L2ModelWeights {
    pub(crate) header: ModelHeader,
    embed: QuantTensor,
    engram: Option<EngramWeights>,
    blocks: Vec<BlockWeights>,
    looped: Option<LoopedWeights>,
    norm_out: Vec<f32>,
    lm_head: QuantTensor,
    alibi_slopes: Vec<f32>,
}

pub(crate) struct BlockCache {
    conv_hist: Vec<Vec<f32>>,
    k_cache: Vec<Vec<f32>>,
    v_cache: Vec<Vec<f32>>,
}

pub(crate) struct DecodeSession {
    caches: Vec<BlockCache>,
    history: Vec<usize>,
    step_pos: usize,
}

impl L2ModelWeights {
    pub(crate) fn assemble_weights(
        header: ModelHeader,
        mut tensors: BTreeMap<String, QuantTensor>,
    ) -> Result<Self, String> {
        let embed = take_t(&mut tensors, "embed.weight")?;
        let engram = if header.use_engram {
            Some(assemble_engram(&header, &mut tensors)?)
        } else {
            None
        };
        let mut blocks = Vec::with_capacity(header.n_unique_layers);
        for i in 0..header.n_unique_layers {
            blocks.push(assemble_block(i, &mut tensors)?);
        }
        let looped = if header.recurrence_k > 1 {
            Some(assemble_looped(&mut tensors)?)
        } else {
            None
        };
        let norm_out = take_f32(&mut tensors, "norm_out.weight")?;
        let lm_head = take_t(&mut tensors, "lm_head.weight")?;
        let alibi_slopes = compute_alibi_slopes(header.n_heads);
        Ok(Self {
            header,
            embed,
            engram,
            blocks,
            looped,
            norm_out,
            lm_head,
            alibi_slopes,
        })
    }

    pub(crate) fn init_decode_session(&self) -> DecodeSession {
        let total_slots = self.header.n_unique_layers * self.header.recurrence_k.max(1);
        let conv_keep = self.header.conv_kernel.saturating_sub(1);
        let mut caches = Vec::with_capacity(total_slots);
        for _ in 0..total_slots {
            caches.push(BlockCache {
                conv_hist: vec![vec![0.0; self.header.d_model]; conv_keep],
                k_cache: Vec::with_capacity(1024),
                v_cache: Vec::with_capacity(1024),
            });
        }
        DecodeSession {
            caches,
            history: Vec::with_capacity(1024),
            step_pos: 0,
        }
    }

    /// Advances the model by one token ID and writes final logits when `compute_logits` is true.
    pub(crate) fn forward_step_token(
        &self,
        tid: usize,
        session: &mut DecodeSession,
        logits_out: Option<&mut [f32]>,
    ) {
        let d = self.header.d_model;
        session.history.push(tid);
        let mut s = vec![0.0f32; d];
        embed_row_into(&self.embed, tid, &mut s);
        if let Some(engram) = &self.engram {
            add_engram_token(engram, &self.header, &session.history, &mut s);
        }
        if let Some(looped) = &self.looped {
            self.run_looped_ticks(looped, &mut s, session);
        } else {
            for (idx, blk) in self.blocks.iter().enumerate() {
                run_block_step(
                    blk,
                    &self.header,
                    &self.alibi_slopes,
                    &mut s,
                    &mut session.caches[idx],
                    session.step_pos,
                );
            }
        }
        session.step_pos += 1;
        if let Some(logits) = logits_out {
            let mut normed = vec![0.0f32; d];
            apply_rmsnorm(&s, &self.norm_out, &mut normed);
            linear_matvec(&self.lm_head, &normed, logits);
        }
    }

    fn run_looped_ticks(&self, looped: &LoopedWeights, s: &mut [f32], session: &mut DecodeSession) {
        let d = self.header.d_model;
        let mut x0_norm = vec![0.0f32; d];
        apply_rmsnorm(s, &looped.tick_x0_norm, &mut x0_norm);
        let mut h_in = vec![0.0f32; d];
        let mut h = vec![0.0f32; d];
        let mut slot = 0;

        for k in 0..self.header.recurrence_k {
            apply_rmsnorm(s, &looped.tick_s_norm, &mut h_in);
            let anchor = sigmoid_f32(looped.tick_anchor[k]);
            let tk = &looped.tick_embed[k * d..(k + 1) * d];
            for j in 0..d {
                h_in[j] += anchor * x0_norm[j] + tk[j];
            }
            h.copy_from_slice(&h_in);
            for blk in &self.blocks {
                run_block_step(
                    blk,
                    &self.header,
                    &self.alibi_slopes,
                    &mut h,
                    &mut session.caches[slot],
                    session.step_pos,
                );
                slot += 1;
            }
            let step_scale = 2.0 * sigmoid_f32(looped.tick_alpha[k]);
            for j in 0..d {
                s[j] += step_scale * (h[j] - h_in[j]);
            }
        }
    }
}

fn add_engram_token(
    engram: &EngramWeights,
    header: &ModelHeader,
    history: &[usize],
    s: &mut [f32],
) {
    let edim = header.engram_dim;
    let mask = (header.engram_buckets - 1) as u32;
    let mut cat = vec![0.0f32; header.engram_ns.len() * edim];
    for (idx, (&n, tbl)) in header
        .engram_ns
        .iter()
        .zip(engram.tables.iter())
        .enumerate()
    {
        let bucket = hash_ngram_tail(history, n, ENGRAM_SEEDS[idx % ENGRAM_SEEDS.len()], mask);
        embed_row_into(tbl, bucket, &mut cat[idx * edim..(idx + 1) * edim]);
    }
    let d = header.d_model;
    let mut mem = vec![0.0f32; d];
    let mut gate = vec![0.0f32; d];
    linear_matvec(&engram.proj, &cat, &mut mem);
    linear_matvec(&engram.gate_w, s, &mut gate);
    for j in 0..d {
        s[j] += sigmoid_f32(gate[j] + engram.gate_b[j]) * mem[j];
    }
}

fn hash_ngram_tail(history: &[usize], n: usize, seed: u32, mask: u32) -> usize {
    let mut h: u32 = 0;
    let len = history.len();
    for k in 0..n {
        let offset_from_end = n - 1 - k;
        let tok_plus_one = if offset_from_end < len {
            (history[len - 1 - offset_from_end] as u32).wrapping_add(1)
        } else {
            0
        };
        h = h.wrapping_mul(seed).wrapping_add(tok_plus_one);
    }
    let mixed = (h ^ (h >> 13)).wrapping_mul(2_654_435_761u32);
    (mixed & mask) as usize
}

fn run_block_step(
    blk: &BlockWeights,
    header: &ModelHeader,
    slopes: &[f32],
    x: &mut [f32],
    cache: &mut BlockCache,
    pos: usize,
) {
    run_depthwise_conv(blk, header, x, cache);
    run_alibi_attention(blk, header, slopes, x, cache, pos);
    run_swiglu_ffn(blk, header, x);
}

fn run_depthwise_conv(
    blk: &BlockWeights,
    header: &ModelHeader,
    x: &mut [f32],
    cache: &mut BlockCache,
) {
    let d = header.d_model;
    let k_size = header.conv_kernel;
    let mut xn = vec![0.0f32; d];
    apply_rmsnorm(x, &blk.norm_conv, &mut xn);
    let mut gate = vec![0.0f32; d];
    linear_matvec(&blk.conv_gate, &xn, &mut gate);

    for ch in 0..d {
        let w_base = ch * k_size;
        let mut acc = 0.0f32;
        for (tap, prev) in cache.conv_hist.iter().enumerate() {
            acc += blk.dw_conv[w_base + tap] * prev[ch];
        }
        acc += blk.dw_conv[w_base + k_size - 1] * xn[ch];
        x[ch] += acc * sigmoid_f32(gate[ch]);
    }
    if !cache.conv_hist.is_empty() {
        cache.conv_hist.rotate_left(1);
        if let Some(last) = cache.conv_hist.last_mut() {
            last.copy_from_slice(&xn);
        }
    }
}

fn run_alibi_attention(
    blk: &BlockWeights,
    header: &ModelHeader,
    slopes: &[f32],
    x: &mut [f32],
    cache: &mut BlockCache,
    pos: usize,
) {
    let d = header.d_model;
    let n_heads = header.n_heads;
    let hd = d / n_heads;
    let mut xa = vec![0.0f32; d];
    apply_rmsnorm(x, &blk.norm_attn, &mut xa);
    let mut qkv = vec![0.0f32; 3 * d];
    linear_matvec(&blk.qkv, &xa, &mut qkv);

    let mut q = vec![0.0f32; d];
    let mut k = vec![0.0f32; d];
    for h in 0..n_heads {
        let off = h * hd;
        apply_rmsnorm(&qkv[off..off + hd], &blk.q_norm, &mut q[off..off + hd]);
        apply_rmsnorm(
            &qkv[d + off..d + off + hd],
            &blk.k_norm,
            &mut k[off..off + hd],
        );
    }
    cache.k_cache.push(k);
    cache.v_cache.push(qkv[2 * d..3 * d].to_vec());

    let mut attn = vec![0.0f32; d];
    let scale = 1.0 / (hd as f32).sqrt();
    for (h, &slope) in slopes.iter().enumerate().take(n_heads) {
        let ctx = HeadAttnCtx {
            head: h,
            hd,
            scale,
            slope,
            pos,
        };
        attend_single_head(ctx, &q, cache, &mut attn);
    }
    let mut proj = vec![0.0f32; d];
    linear_matvec(&blk.o_proj, &attn, &mut proj);
    for j in 0..d {
        x[j] += proj[j];
    }
}

struct HeadAttnCtx {
    head: usize,
    hd: usize,
    scale: f32,
    slope: f32,
    pos: usize,
}

fn attend_single_head(ctx: HeadAttnCtx, q: &[f32], cache: &BlockCache, attn_out: &mut [f32]) {
    let off = ctx.head * ctx.hd;
    let qh = &q[off..off + ctx.hd];
    let k_len = cache.k_cache.len();
    let mut scores = vec![0.0f32; k_len];
    let mut max_s = f32::NEG_INFINITY;
    for (t, score) in scores.iter_mut().enumerate() {
        let kh = &cache.k_cache[t][off..off + ctx.hd];
        let mut dot = 0.0f32;
        for j in 0..ctx.hd {
            dot += qh[j] * kh[j];
        }
        let rel = (t as f32) - (ctx.pos as f32);
        let s = dot * ctx.scale + ctx.slope * rel;
        *score = s;
        if s > max_s {
            max_s = s;
        }
    }
    let mut denom = 0.0f32;
    for s in &mut scores {
        *s = (*s - max_s).exp();
        denom += *s;
    }
    let inv = 1.0 / denom.max(1e-12);
    let out_h = &mut attn_out[off..off + ctx.hd];
    for (t, &w) in scores.iter().enumerate() {
        let p = w * inv;
        let vh = &cache.v_cache[t][off..off + ctx.hd];
        for j in 0..ctx.hd {
            out_h[j] += p * vh[j];
        }
    }
}

fn run_swiglu_ffn(blk: &BlockWeights, header: &ModelHeader, x: &mut [f32]) {
    let d = header.d_model;
    let d_ff = header.d_ff;
    let mut xf = vec![0.0f32; d];
    apply_rmsnorm(x, &blk.norm_ffn, &mut xf);
    let mut g = vec![0.0f32; d_ff];
    let mut u = vec![0.0f32; d_ff];
    linear_matvec(&blk.gate_proj, &xf, &mut g);
    linear_matvec(&blk.up_proj, &xf, &mut u);
    for j in 0..d_ff {
        let gc = 6.0 * (g[j] / 6.0).tanh();
        let uc = 16.0 * (u[j] / 16.0).tanh();
        g[j] = silu_f32(gc) * uc;
    }
    let mut down = vec![0.0f32; d];
    linear_matvec(&blk.down_proj, &g, &mut down);
    for j in 0..d {
        x[j] += down[j];
    }
}

fn compute_alibi_slopes(n_heads: usize) -> Vec<f32> {
    fn pow2_slopes(n: usize) -> Vec<f32> {
        let exp = -(2.0f64.powf(-((n as f64).log2() - 3.0)));
        let start = 2.0f64.powf(exp);
        (0..n)
            .map(|i| (start * start.powi(i as i32)) as f32)
            .collect()
    }
    if n_heads.is_power_of_two() {
        return pow2_slopes(n_heads);
    }
    let closest = 1usize << (usize::BITS - 1 - n_heads.leading_zeros());
    let mut out = pow2_slopes(closest);
    let extra = pow2_slopes(2 * closest);
    for val in extra.into_iter().step_by(2).take(n_heads - closest) {
        out.push(val);
    }
    out
}

fn assemble_engram(
    header: &ModelHeader,
    tensors: &mut BTreeMap<String, QuantTensor>,
) -> Result<EngramWeights, String> {
    let mut tables = Vec::with_capacity(header.engram_ns.len());
    for i in 0..header.engram_ns.len() {
        tables.push(take_t(tensors, &format!("engram.tables.{i}.weight"))?);
    }
    Ok(EngramWeights {
        tables,
        proj: take_t(tensors, "engram.proj.weight")?,
        gate_w: take_t(tensors, "engram.gate.weight")?,
        gate_b: take_f32(tensors, "engram.gate.bias")?,
    })
}

fn assemble_block(
    idx: usize,
    tensors: &mut BTreeMap<String, QuantTensor>,
) -> Result<BlockWeights, String> {
    let p = format!("blocks.{idx}");
    Ok(BlockWeights {
        norm_conv: take_f32(tensors, &format!("{p}.norm_conv.weight"))?,
        dw_conv: take_f32(tensors, &format!("{p}.dw_conv.weight"))?,
        conv_gate: take_t(tensors, &format!("{p}.conv_gate.weight"))?,
        norm_attn: take_f32(tensors, &format!("{p}.norm_attn.weight"))?,
        q_norm: take_f32(tensors, &format!("{p}.q_norm.weight"))?,
        k_norm: take_f32(tensors, &format!("{p}.k_norm.weight"))?,
        qkv: take_t(tensors, &format!("{p}.qkv.weight"))?,
        o_proj: take_t(tensors, &format!("{p}.o_proj.weight"))?,
        norm_ffn: take_f32(tensors, &format!("{p}.norm_ffn.weight"))?,
        gate_proj: take_t(tensors, &format!("{p}.gate_proj.weight"))?,
        up_proj: take_t(tensors, &format!("{p}.up_proj.weight"))?,
        down_proj: take_t(tensors, &format!("{p}.down_proj.weight"))?,
    })
}

fn assemble_looped(tensors: &mut BTreeMap<String, QuantTensor>) -> Result<LoopedWeights, String> {
    Ok(LoopedWeights {
        tick_embed: take_f32(tensors, "tick_embed.weight")?,
        tick_s_norm: take_f32(tensors, "tick_s_norm.weight")?,
        tick_x0_norm: take_f32(tensors, "tick_x0_norm.weight")?,
        tick_alpha: take_f32(tensors, "tick_alpha")?,
        tick_anchor: take_f32(tensors, "tick_anchor")?,
    })
}

fn take_t(tensors: &mut BTreeMap<String, QuantTensor>, name: &str) -> Result<QuantTensor, String> {
    tensors
        .remove(name)
        .ok_or_else(|| format!("missing tensor `{name}` in .274l2 file"))
}

fn take_f32(tensors: &mut BTreeMap<String, QuantTensor>, name: &str) -> Result<Vec<f32>, String> {
    let t = take_t(tensors, name)?;
    tensor_to_f32_vec(&t)
}
