use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use super::VerifyReceipt;

/// Extracts Luau source from an optional Markdown fenced code block.
pub fn extract_luau_code(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some(fence_pos) = trimmed.find("```") else {
        return trimmed.to_owned();
    };
    let after_open = &trimmed[fence_pos + 3..];
    let body_start = after_open.find('\n').map_or(0, |idx| idx + 1);
    let body = &after_open[body_start..];
    match body.find("```") {
        Some(close_pos) => body[..close_pos].trim().to_owned(),
        None => body.trim().to_owned(),
    }
}

pub(crate) fn scan_api_references(
    code: &str,
    valid_members: &BTreeSet<String>,
    valid_namespaces: &BTreeSet<String>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let stripped = strip_comments_and_strings(code);
    let bytes = stripped.as_bytes();
    let mut used = BTreeSet::new();
    let mut hallucinated = BTreeSet::new();
    let mut i = 0;

    while i + 4 < bytes.len() {
        if let Some(next_i) = scan_api_at(
            bytes,
            i,
            valid_members,
            valid_namespaces,
            &mut used,
            &mut hallucinated,
        ) {
            i = next_i;
        } else {
            i += 1;
        }
    }
    (used, hallucinated)
}

fn scan_api_at(
    bytes: &[u8],
    i: usize,
    valid_members: &BTreeSet<String>,
    valid_namespaces: &BTreeSet<String>,
    used: &mut BTreeSet<String>,
    hallucinated: &mut BTreeSet<String>,
) -> Option<usize> {
    if !bytes[i..].starts_with(b"api.") || (i > 0 && is_ident_char(bytes[i - 1])) {
        return None;
    }
    let start1 = i + 4;
    let end1 = take_ident(bytes, start1);
    if end1 == start1 {
        return None;
    }
    let first = String::from_utf8_lossy(&bytes[start1..end1]);
    if let Some((second, end2)) = take_member_suffix(bytes, end1) {
        let path = format!("{first}.{second}");
        record_api_hit(&path, valid_members, used, hallucinated);
        return Some(end2);
    }
    if valid_members.contains(first.as_ref()) {
        used.insert(first.into_owned());
    } else if !valid_namespaces.contains(first.as_ref()) {
        hallucinated.insert(first.into_owned());
    }
    Some(end1)
}

fn take_member_suffix(bytes: &[u8], dot_pos: usize) -> Option<(String, usize)> {
    if dot_pos >= bytes.len() || bytes[dot_pos] != b'.' {
        return None;
    }
    let start = dot_pos + 1;
    let end = take_ident(bytes, start);
    if end == start {
        return None;
    }
    Some((
        String::from_utf8_lossy(&bytes[start..end]).into_owned(),
        end,
    ))
}

fn record_api_hit(
    path: &str,
    valid_members: &BTreeSet<String>,
    used: &mut BTreeSet<String>,
    hallucinated: &mut BTreeSet<String>,
) {
    if valid_members.contains(path) {
        used.insert(path.to_owned());
    } else {
        hallucinated.insert(path.to_owned());
    }
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn take_ident(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && is_ident_char(bytes[pos]) {
        pos += 1;
    }
    pos
}

fn skip_line_comment(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

fn skip_quoted(bytes: &[u8], mut i: usize, quote: u8) -> usize {
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
        } else if bytes[i] == quote {
            return i + 1;
        } else {
            i += 1;
        }
    }
    i
}

fn strip_comments_and_strings(code: &str) -> String {
    let bytes = code.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            i = skip_line_comment(bytes, i + 2);
            out.push(b' ');
        } else if bytes[i] == b'"' || bytes[i] == b'\'' {
            i = skip_quoted(bytes, i, bytes[i]);
            out.push(b' ');
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Default)]
struct SummaryCounts {
    t1: usize,
    t2: usize,
    t3: usize,
    t4_static: usize,
    t4_behavior: usize,
    t4_pass: usize,
    hallucinated_scripts: usize,
}

/// Aggregates four-tier pass rates and API coverage across verification receipts.
pub fn build_summary(receipts: &[VerifyReceipt], valid_members: &BTreeSet<String>) -> Value {
    let mut counts = SummaryCounts::default();
    let mut api_counts: BTreeMap<String, usize> =
        valid_members.iter().map(|m| (m.clone(), 0)).collect();
    let mut by_domain: BTreeMap<String, (usize, usize)> = BTreeMap::new();

    for receipt in receipts {
        accumulate_receipt(receipt, &mut counts, &mut api_counts, &mut by_domain);
    }

    let uncovered: Vec<String> = api_counts
        .iter()
        .filter(|&(_, &v)| v == 0)
        .map(|(k, _)| k.clone())
        .collect();
    let covered = api_counts.len() - uncovered.len();
    let domain_summary: BTreeMap<String, Value> = by_domain
        .into_iter()
        .map(|(dom, (tot, pass))| (dom, json!({ "total": tot, "tier4_pass": pass })))
        .collect();

    json!({
        "total": receipts.len(),
        "tier1_manifest_pass": counts.t1,
        "tier2_compile_pass": counts.t2,
        "tier3_exec_pass": counts.t3,
        "tier4_api_static_pass": counts.t4_static,
        "tier4_behavior_pass": counts.t4_behavior,
        "tier4_full_pass": counts.t4_pass,
        "scripts_with_hallucinated_apis": counts.hallucinated_scripts,
        "api_members_total": valid_members.len(),
        "api_members_covered": covered,
        "api_members_uncovered": uncovered,
        "api_member_counts": api_counts,
        "by_domain": domain_summary,
    })
}

fn accumulate_receipt(
    receipt: &VerifyReceipt,
    counts: &mut SummaryCounts,
    api_counts: &mut BTreeMap<String, usize>,
    by_domain: &mut BTreeMap<String, (usize, usize)>,
) {
    counts.t1 += usize::from(receipt.tier1_manifest_ok);
    counts.t2 += usize::from(receipt.tier2_compile_ok);
    counts.t3 += usize::from(receipt.tier3_exec_ok);
    counts.t4_static += usize::from(receipt.tier4_api_static_ok);
    counts.t4_behavior += usize::from(receipt.tier4_behavior_ok);
    counts.t4_pass += usize::from(receipt.tier4_pass);
    counts.hallucinated_scripts += usize::from(!receipt.hallucinated_apis.is_empty());

    let dom = receipt.domain.as_deref().unwrap_or("untagged").to_owned();
    let entry = by_domain.entry(dom).or_insert((0, 0));
    entry.0 += 1;
    entry.1 += usize::from(receipt.tier4_pass);

    for api in &receipt.used_apis {
        if let Some(slot) = api_counts.get_mut(api) {
            *slot += 1;
        }
    }
}
