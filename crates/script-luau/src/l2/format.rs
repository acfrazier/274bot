//! Pure-Rust `.274l2` binary parser, quantized tensor kernels (`q4_g64`, `q8_g32`, `f16`),
//! and vector primitives with zero `unsafe` and zero external ML dependencies.

use std::collections::BTreeMap;

use serde_json::Value;

pub(crate) const MAGIC_V1: &[u8; 8] = b"274L2\x00\x01\x00";

#[derive(Clone, Debug)]
pub(crate) struct ModelHeader {
    pub(crate) vocab_size: usize,
    pub(crate) d_model: usize,
    pub(crate) n_heads: usize,
    pub(crate) d_ff: usize,
    pub(crate) conv_kernel: usize,
    pub(crate) n_unique_layers: usize,
    pub(crate) recurrence_k: usize,
    pub(crate) use_engram: bool,
    pub(crate) engram_ns: Vec<usize>,
    pub(crate) engram_buckets: usize,
    pub(crate) engram_dim: usize,
    pub(crate) bpe_merges: Vec<(usize, usize)>,
}

#[derive(Clone, Debug)]
pub(crate) enum QuantData {
    Q4G64(Vec<u8>),
    Q8G32(Vec<u8>),
    F16(Vec<u16>),
}

#[derive(Clone, Debug)]
pub(crate) struct QuantTensor {
    pub(crate) data: QuantData,
}

pub(crate) fn parse_274l2_archive(
    bytes: &[u8],
) -> Result<(ModelHeader, BTreeMap<String, QuantTensor>), String> {
    if bytes.len() < 12 || &bytes[..8] != MAGIC_V1 {
        return Err("invalid .274l2 magic header".to_owned());
    }
    let hdr_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    let blob_start = 12usize
        .checked_add(hdr_len)
        .ok_or_else(|| "header length overflow".to_owned())?;
    if blob_start > bytes.len() {
        return Err("truncated .274l2 header".to_owned());
    }
    let meta: Value = serde_json::from_slice(&bytes[12..blob_start])
        .map_err(|e| format!("invalid .274l2 header json: {e}"))?;
    let header = parse_header_meta(&meta)?;
    let tensors = parse_tensor_table(&meta, &bytes[blob_start..])?;
    Ok((header, tensors))
}

fn parse_usize_array(val: Option<&Value>) -> Vec<usize> {
    let mut out = Vec::new();
    if let Some(arr) = val.and_then(Value::as_array) {
        for item in arr {
            if let Some(n) = item.as_u64() {
                out.push(n as usize);
            }
        }
    }
    out
}

fn parse_header_meta(meta: &Value) -> Result<ModelHeader, String> {
    let engram_ns = parse_usize_array(meta.get("engram_ns"));
    let bpe_merges = parse_merges(meta.get("bpe_merges"))?;
    Ok(ModelHeader {
        vocab_size: req_usize(meta, "vocab_size")?,
        d_model: req_usize(meta, "d_model")?,
        n_heads: req_usize(meta, "n_heads")?,
        d_ff: req_usize(meta, "d_ff")?,
        conv_kernel: meta.get("conv_kernel").and_then(Value::as_u64).unwrap_or(5) as usize,
        n_unique_layers: req_usize(meta, "n_unique_layers")?,
        recurrence_k: req_usize(meta, "recurrence_k")?,
        use_engram: meta
            .get("use_engram")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        engram_ns,
        engram_buckets: meta
            .get("engram_buckets")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        engram_dim: meta.get("engram_dim").and_then(Value::as_u64).unwrap_or(0) as usize,
        bpe_merges,
    })
}

fn parse_merges(val: Option<&Value>) -> Result<Vec<(usize, usize)>, String> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len());
    for pair in arr {
        let Some(p) = pair.as_array() else {
            return Err("invalid bpe_merges pair".to_owned());
        };
        if p.len() != 2 {
            return Err("bpe_merges pair must have 2 elements".to_owned());
        }
        let a = p[0].as_u64().ok_or_else(|| "invalid merge a".to_owned())? as usize;
        let b = p[1].as_u64().ok_or_else(|| "invalid merge b".to_owned())? as usize;
        out.push((a, b));
    }
    Ok(out)
}

fn parse_tensor_table(meta: &Value, blob: &[u8]) -> Result<BTreeMap<String, QuantTensor>, String> {
    let entries = meta
        .get("tensors")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing tensors table".to_owned())?;
    let mut map = BTreeMap::new();
    for entry in entries {
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "tensor missing name".to_owned())?
            .to_owned();
        let dtype = entry
            .get("dtype")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("tensor {name} missing dtype"))?;
        let _shape = parse_usize_array(entry.get("shape"));
        let offset = req_usize(entry, "offset")?;
        let nbytes = req_usize(entry, "nbytes")?;
        let end = offset
            .checked_add(nbytes)
            .ok_or_else(|| format!("tensor {name} offset overflow"))?;
        if end > blob.len() {
            return Err(format!("tensor {name} truncated past end of file"));
        }
        let raw = &blob[offset..end];
        let data = decode_tensor_data(dtype, raw, &name)?;
        map.insert(name, QuantTensor { data });
    }
    Ok(map)
}

fn decode_tensor_data(dtype: &str, raw: &[u8], name: &str) -> Result<QuantData, String> {
    match dtype {
        "q4_g64" => Ok(QuantData::Q4G64(raw.to_vec())),
        "q8_g32" => Ok(QuantData::Q8G32(raw.to_vec())),
        "f16" => {
            if !raw.len().is_multiple_of(2) {
                return Err(format!("f16 tensor {name} has odd byte length"));
            }
            let mut vals = Vec::with_capacity(raw.len() / 2);
            for &chunk in raw.as_chunks::<2>().0 {
                vals.push(u16::from_le_bytes(chunk));
            }
            Ok(QuantData::F16(vals))
        }
        other => Err(format!("unsupported dtype `{other}` on tensor `{name}`")),
    }
}

fn req_usize(obj: &Value, key: &str) -> Result<usize, String> {
    obj.get(key)
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .ok_or_else(|| format!("missing integer field `{key}`"))
}

/// Converts an IEEE-754 binary16 bit pattern to `f32`.
pub(crate) fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = u32::from((bits >> 15) & 1) << 31;
    let exp = u32::from((bits >> 10) & 0x1F);
    let mant = u32::from(bits & 0x03FF);
    if exp == 0 {
        if mant == 0 {
            return f32::from_bits(sign);
        }
        let mut m = mant;
        let mut e = 127 - 14;
        while (m & 0x0400) == 0 {
            m <<= 1;
            e -= 1;
        }
        m &= 0x03FF;
        return f32::from_bits(sign | (e << 23) | (m << 13));
    }
    if exp == 31 {
        return f32::from_bits(sign | (0xFF << 23) | (mant << 13));
    }
    let e = exp + (127 - 15);
    f32::from_bits(sign | (e << 23) | (mant << 13))
}

pub(crate) fn tensor_to_f32_vec(t: &QuantTensor) -> Result<Vec<f32>, String> {
    match &t.data {
        QuantData::F16(vals) => Ok(vals.iter().copied().map(f16_bits_to_f32).collect()),
        _ => Err("expected f16 tensor".to_owned()),
    }
}

pub(crate) fn embed_row_into(t: &QuantTensor, row_idx: usize, out: &mut [f32]) {
    let cols = out.len();
    match &t.data {
        QuantData::Q8G32(raw) => {
            let n_groups = cols / 32;
            let row_stride = n_groups * 34;
            let row = &raw[row_idx * row_stride..(row_idx + 1) * row_stride];
            for g in 0..n_groups {
                let grp = &row[g * 34..(g + 1) * 34];
                let scale = f16_bits_to_f32(u16::from_le_bytes([grp[0], grp[1]]));
                let dst = &mut out[g * 32..(g + 1) * 32];
                for j in 0..32 {
                    dst[j] = f32::from(grp[2 + j] as i8) * scale;
                }
            }
        }
        QuantData::F16(vals) => {
            let row = &vals[row_idx * cols..(row_idx + 1) * cols];
            for (dst, &bits) in out.iter_mut().zip(row.iter()) {
                *dst = f16_bits_to_f32(bits);
            }
        }
        QuantData::Q4G64(raw) => {
            let n_groups = cols / 64;
            let row_stride = n_groups * 34;
            let row = &raw[row_idx * row_stride..(row_idx + 1) * row_stride];
            for g in 0..n_groups {
                let grp = &row[g * 34..(g + 1) * 34];
                let scale = f16_bits_to_f32(u16::from_le_bytes([grp[0], grp[1]]));
                let dst = &mut out[g * 64..(g + 1) * 64];
                for p in 0..32 {
                    let byte = grp[2 + p];
                    dst[2 * p] = f32::from((byte & 0x0F) as i8 - 8) * scale;
                    dst[2 * p + 1] = f32::from((byte >> 4) as i8 - 8) * scale;
                }
            }
        }
    }
}

/// Computes `out = W * x` where `W` has shape `[out_dim, in_dim]`.
pub(crate) fn linear_matvec(w: &QuantTensor, x: &[f32], out: &mut [f32]) {
    let in_dim = x.len();
    match &w.data {
        QuantData::Q4G64(raw) => matvec_q4_g64(raw, x, in_dim, out),
        QuantData::Q8G32(raw) => matvec_q8_g32(raw, x, in_dim, out),
        QuantData::F16(vals) => matvec_f16(vals, x, in_dim, out),
    }
}

fn matvec_q4_g64(raw: &[u8], x: &[f32], in_dim: usize, out: &mut [f32]) {
    let n_groups = in_dim / 64;
    let row_stride = n_groups * 34;
    for (r, slot) in out.iter_mut().enumerate() {
        let row = &raw[r * row_stride..(r + 1) * row_stride];
        let mut sum = 0.0f32;
        for g in 0..n_groups {
            let grp = &row[g * 34..(g + 1) * 34];
            let scale = f16_bits_to_f32(u16::from_le_bytes([grp[0], grp[1]]));
            let xg = &x[g * 64..(g + 1) * 64];
            let mut acc = 0.0f32;
            for p in 0..32 {
                let byte = grp[2 + p];
                let lo = f32::from((byte & 0x0F) as i8 - 8);
                let hi = f32::from((byte >> 4) as i8 - 8);
                acc += lo * xg[2 * p] + hi * xg[2 * p + 1];
            }
            sum += acc * scale;
        }
        *slot = sum;
    }
}

fn matvec_q8_g32(raw: &[u8], x: &[f32], in_dim: usize, out: &mut [f32]) {
    let n_groups = in_dim / 32;
    let row_stride = n_groups * 34;
    for (r, slot) in out.iter_mut().enumerate() {
        let row = &raw[r * row_stride..(r + 1) * row_stride];
        let mut sum = 0.0f32;
        for g in 0..n_groups {
            let grp = &row[g * 34..(g + 1) * 34];
            let scale = f16_bits_to_f32(u16::from_le_bytes([grp[0], grp[1]]));
            let xg = &x[g * 32..(g + 1) * 32];
            let mut acc = 0.0f32;
            for j in 0..32 {
                acc += f32::from(grp[2 + j] as i8) * xg[j];
            }
            sum += acc * scale;
        }
        *slot = sum;
    }
}

fn matvec_f16(vals: &[u16], x: &[f32], in_dim: usize, out: &mut [f32]) {
    for (r, slot) in out.iter_mut().enumerate() {
        let row = &vals[r * in_dim..(r + 1) * in_dim];
        let mut sum = 0.0f32;
        for (&bits, &xv) in row.iter().zip(x.iter()) {
            sum += f16_bits_to_f32(bits) * xv;
        }
        *slot = sum;
    }
}

pub(crate) fn apply_rmsnorm(x: &[f32], weight: &[f32], out: &mut [f32]) {
    let mut sq = 0.0f32;
    for &v in x {
        sq += v * v;
    }
    let inv = 1.0 / (sq / (x.len() as f32) + 1e-5).sqrt();
    for ((dst, &xv), &wv) in out.iter_mut().zip(x.iter()).zip(weight.iter()) {
        *dst = xv * inv * wv;
    }
}

pub(crate) fn sigmoid_f32(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

pub(crate) fn silu_f32(x: f32) -> f32 {
    x * sigmoid_f32(x)
}
