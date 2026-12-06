//! Text-buffer helpers the refresh and the detail write share: compare-and
//! swap setters and the bounded-reason cap.

use std::sync::Arc;

use super::REASON_CAP;

pub(crate) fn swap_if_different(current: &mut String, candidate: &mut String) -> bool {
    if current == candidate {
        return false;
    }
    std::mem::swap(current, candidate);
    true
}

pub(crate) fn set_shared_text(current: &mut Option<Arc<str>>, next: Option<Arc<str>>) -> bool {
    if match (current.as_ref(), next.as_ref()) {
        (Some(current), Some(next)) => Arc::ptr_eq(current, next),
        (None, None) => true,
        _ => false,
    } {
        return false;
    }
    *current = next;
    true
}

pub(crate) fn set_text(current: &mut Option<String>, text: Option<&str>) -> bool {
    match (current.as_mut(), text) {
        (Some(held), Some(text)) if held == text => false,
        (Some(held), Some(text)) => {
            held.clear();
            held.push_str(text);
            true
        }
        (None, Some(text)) => {
            *current = Some(text.to_string());
            true
        }
        (Some(_), None) => {
            *current = None;
            true
        }
        (None, None) => false,
    }
}

/// Where [`capped`] cuts `text` (a char boundary), or `None` when it fits.
fn cap_end(text: &str) -> Option<usize> {
    if text.len() <= REASON_CAP {
        return None;
    }
    let mut end = REASON_CAP - '…'.len_utf8();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Some(end)
}

/// `text` cut to [`REASON_CAP`] bytes on a char boundary, ending in `…`.
pub(crate) fn capped(text: &str) -> String {
    let Some(end) = cap_end(text) else {
        return text.to_string();
    };
    let mut out = String::with_capacity(end + '…'.len_utf8());
    out.push_str(&text[..end]);
    out.push('…');
    out
}

/// Whether `held` is what [`capped`] makes of `text`, without allocating.
pub(crate) fn same_capped(held: Option<&str>, text: &str) -> bool {
    let Some(held) = held else {
        return false;
    };
    match cap_end(text) {
        None => held == text,
        Some(end) => held
            .strip_suffix('…')
            .is_some_and(|head| head == &text[..end]),
    }
}
