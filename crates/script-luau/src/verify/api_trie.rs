//! Byte-level prefix trie over the live `script_luau::api_members()` catalog.
//!
//! Used both for zero-hallucination guided decoding (`allowed_next_bytes`) and
//! for edit-distance suggestions in [`crate::verify::RepairFeedback`].

use std::collections::BTreeSet;

/// Byte-level trie built from the live Luau v2 API catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiTrie {
    members: Vec<String>,
    member_set: BTreeSet<String>,
}

impl ApiTrie {
    pub fn build_live_trie() -> Self {
        let mut members: Vec<String> = crate::api_members().map(|m| m.path.to_owned()).collect();
        members.sort();
        members.dedup();
        let member_set: BTreeSet<String> = members.iter().cloned().collect();
        Self {
            members,
            member_set,
        }
    }

    pub fn member_paths(&self) -> &[String] {
        &self.members
    }

    pub fn has_api_member(&self, path: &str) -> bool {
        self.member_set.contains(path)
    }

    /// Returns a 256-entry byte mask when `prefix` ends inside an `api.<path>`
    /// token outside comments/strings, or `None` when decoding is unconstrained.
    pub fn allowed_next_bytes(&self, prefix: &[u8]) -> Option<[bool; 256]> {
        let active = active_api_suffix(prefix)?;
        let mut mask = [false; 256];
        let mut any_match = false;
        let mut exact_match = false;
        for member in &self.members {
            let bytes = member.as_bytes();
            if bytes.starts_with(active) {
                any_match = true;
                if bytes.len() == active.len() {
                    exact_match = true;
                } else {
                    mask[usize::from(bytes[active.len()])] = true;
                }
            }
        }
        if !any_match {
            return None;
        }
        if exact_match {
            allow_terminator_bytes(&mut mask);
        }
        Some(mask)
    }

    /// Closest live `api_members()` path by Levenshtein distance (within threshold).
    pub fn closest_api_member(&self, candidate: &str) -> Option<&str> {
        let mut best: Option<(&str, usize)> = None;
        for member in &self.members {
            let dist = edit_distance(candidate, member);
            if best.is_none_or(|(_, best_d)| dist < best_d) {
                best = Some((member.as_str(), dist));
            }
        }
        let max_dist = (candidate.len() / 2).max(4);
        best.and_then(|(member, dist)| (dist <= max_dist).then_some(member))
    }
}

fn allow_terminator_bytes(mask: &mut [bool; 256]) {
    for (byte, allowed) in mask.iter_mut().enumerate() {
        let b = byte as u8;
        if !is_api_path_byte(b) {
            *allowed = true;
        }
    }
}

fn is_api_path_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.'
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn active_api_suffix(prefix: &[u8]) -> Option<&[u8]> {
    if ends_inside_comment_or_string(prefix) {
        return None;
    }
    let mut start = prefix.len();
    while start > 0 && is_api_path_byte(prefix[start - 1]) {
        start -= 1;
    }
    if start > 0 && is_ident_byte(prefix[start - 1]) {
        return None;
    }
    let tail = &prefix[start..];
    tail.strip_prefix(b"api.")
}

fn ends_inside_comment_or_string(bytes: &[u8]) -> bool {
    let mut i = 0;
    let mut in_quote: Option<u8> = None;
    let mut in_comment = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_comment {
            in_comment = b != b'\n';
            i += 1;
            continue;
        }
        if let Some(q) = in_quote {
            i = advance_inside_quote(bytes, i, q, &mut in_quote);
            continue;
        }
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            in_comment = true;
            i += 2;
        } else if b == b'"' || b == b'\'' {
            in_quote = Some(b);
            i += 1;
        } else {
            i += 1;
        }
    }
    in_comment || in_quote.is_some()
}

fn advance_inside_quote(bytes: &[u8], i: usize, quote: u8, in_quote: &mut Option<u8>) -> usize {
    if bytes[i] == b'\\' && i + 1 < bytes.len() {
        return i + 2;
    }
    if bytes[i] == quote {
        *in_quote = None;
    }
    i + 1
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a_bytes = a.as_bytes();
    let b_bytes = b.as_bytes();
    let mut prev: Vec<usize> = (0..=b_bytes.len()).collect();
    let mut curr = vec![0; b_bytes.len() + 1];
    for (i, &ac) in a_bytes.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &bc) in b_bytes.iter().enumerate() {
            let cost = usize::from(ac != bc);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_bytes.len()]
}
