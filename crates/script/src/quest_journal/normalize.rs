//! Bounded lowercase normalization for quest journal text.

use std::sync::Arc;

const MAX_NORMALIZED_JOURNAL_BYTES: usize = 16 * 1024;

/// Colour tags `@xxx@` are stripped; whitespace and pipes collapse to single spaces.
pub fn normalize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_NORMALIZED_JOURNAL_BYTES));
    normalize_into(text, &mut out);
    out
}

/// Normalize all journal lines into a single bounded lowercase string.
pub fn normalize_journal(lines: &[Arc<str>]) -> String {
    let mut text = String::new();
    for line in lines {
        for fragment in line.split('|') {
            if text.len() >= MAX_NORMALIZED_JOURNAL_BYTES {
                return text;
            }
            let before = text.len();
            if before != 0 {
                push_bounded(&mut text, ' ');
            }
            let start = text.len();
            normalize_into(fragment, &mut text);
            if text.len() == start || &text[start..] == "close window" {
                text.truncate(before);
            }
        }
    }
    text
}

fn normalize_into(text: &str, out: &mut String) {
    let mut chars = text.chars();
    let mut pending_space = false;
    while let Some(ch) = chars.next() {
        if skip_colour_tag(ch, &mut chars) {
            continue;
        }
        if ch == '|' || ch.is_whitespace() {
            pending_space |= !out.is_empty() && !out.ends_with(' ');
            continue;
        }
        if pending_space {
            push_bounded(out, ' ');
            pending_space = false;
        }
        for lower in ch.to_lowercase() {
            if out.len() >= MAX_NORMALIZED_JOURNAL_BYTES {
                return;
            }
            out.push(lower);
        }
    }
}

fn skip_colour_tag(ch: char, chars: &mut std::str::Chars<'_>) -> bool {
    if ch != '@' {
        return false;
    }
    let mut probe = chars.clone();
    let is_tag = probe.next().is_some()
        && probe.next().is_some()
        && probe.next().is_some()
        && probe.next() == Some('@');
    if is_tag {
        for _ in 0..4 {
            chars.next();
        }
    }
    is_tag
}

fn push_bounded(out: &mut String, ch: char) {
    if out.len() < MAX_NORMALIZED_JOURNAL_BYTES {
        out.push(ch);
    }
}
