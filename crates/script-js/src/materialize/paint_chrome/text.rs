//! Text shaping for the paint chrome: clipping to a column budget, JS
//! whitespace trimming, word wrapping, and the `wrap`, `clipText`,
//! `paintClip` and `gatherPaintAccent` ops.

use super::js::{
    js_number, js_opt_i32, js_property, js_string, js_string_arg, js_string_units, push_units,
    record_lines, string_from_units,
};
use super::list::pending_rows;
use super::state::STATE;
use std::borrow::Cow;

pub(super) fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &str,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    match op {
        "clipText" => clip_text_value(scope, args.get(1), args.get(2), false),
        "paintClip" => clip_text_value(scope, args.get(1), args.get(2), true),
        "gatherPaintAccent" => gather_accent_op(scope, args),
        "wrap" => wrap(scope, args.get(1), args.get(2), args.get(4), args.get(5)),
        other => Err(format!("unknown paint chrome text op {other}")),
    }
}

fn gather_accent_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let kind = args.get(1);
    let accent = if kind.is_string() {
        match js_string_arg(scope, kind).as_str() {
            "fish" => "#7ec8e3",
            "mine" => "#e0c36a",
            _ => "#9be05b",
        }
    } else {
        "#9be05b"
    };
    js_string(scope, accent)
}

pub(super) fn clipped_units(text: &[u16], cols: f64) -> Cow<'_, [u16]> {
    if cols <= 0.0 {
        return Cow::Borrowed(&[]);
    }
    if text.len() as f64 <= cols {
        return Cow::Borrowed(text);
    }
    let end = (cols - 1.0).trunc().max(0.0) as usize;
    let mut clipped = Vec::with_capacity(end + 1);
    clipped.extend_from_slice(&text[..text.len().min(end)]);
    clipped.push(0x2026);
    Cow::Owned(clipped)
}

fn js_whitespace(unit: u16) -> bool {
    matches!(
        unit,
        0x0009..=0x000d
            | 0x0020
            | 0x00a0
            | 0x1680
            | 0x2000..=0x200a
            | 0x2028
            | 0x2029
            | 0x202f
            | 0x205f
            | 0x3000
            | 0xfeff
    )
}

fn trim_units(units: &[u16]) -> &[u16] {
    let start = units
        .iter()
        .position(|unit| !js_whitespace(*unit))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|unit| !js_whitespace(*unit))
        .map_or(start, |end| end + 1);
    &units[start..end]
}

/// Columns available on a line: the first line takes all `cols`, later lines
/// lose the indent `pad_len`.
fn line_room(first: bool, cols: usize, pad_len: usize) -> usize {
    if first {
        cols
    } else {
        cols - pad_len
    }
}

fn wrap_units(text: &[u16], cols: usize, indent: usize) -> Vec<Vec<u16>> {
    if cols == 0 {
        return Vec::new();
    }
    let pad_len = indent.min(cols.saturating_sub(1));
    let pad = vec![0x20; pad_len];
    let mut lines = Vec::new();
    let mut line = Vec::new();
    for word in text
        .split(|unit| js_whitespace(*unit))
        .filter(|word| !word.is_empty())
    {
        let rest = split_long_word(&mut lines, &mut line, word, cols, &pad);
        if rest.is_empty() {
            continue;
        }
        let room = line_room(lines.is_empty(), cols, pad_len);
        place_word(&mut lines, &mut line, rest, room, &pad);
    }
    push_wrapped_line(&mut lines, &mut line, &pad);
    lines
}

/// Splits a word wider than the room left on its line into full-width
/// segments, each pushed as its own line. Returns the tail that still needs
/// placing.
fn split_long_word<'w>(
    lines: &mut Vec<Vec<u16>>,
    line: &mut Vec<u16>,
    word: &'w [u16],
    cols: usize,
    pad: &[u16],
) -> &'w [u16] {
    let pad_len = pad.len();
    let mut start = 0;
    while word.len() - start > line_room(lines.is_empty(), cols, pad_len) {
        push_wrapped_line(lines, line, pad);
        let room = line_room(lines.is_empty(), cols, pad_len);
        let end = start + room.min(word.len() - start);
        push_wrapped_segment(lines, &word[start..end], pad);
        start = end;
    }
    &word[start..]
}

/// Appends `word` to the current line when it fits in `room`, otherwise
/// flushes the line and starts a new one with `word`.
fn place_word(
    lines: &mut Vec<Vec<u16>>,
    line: &mut Vec<u16>,
    word: &[u16],
    room: usize,
    pad: &[u16],
) {
    if line.is_empty() {
        line.extend_from_slice(word);
    } else if line.len() + 1 + word.len() <= room {
        line.push(0x20);
        line.extend_from_slice(word);
    } else {
        push_wrapped_line(lines, line, pad);
        line.extend_from_slice(word);
    }
}

fn push_wrapped_line(lines: &mut Vec<Vec<u16>>, line: &mut Vec<u16>, pad: &[u16]) {
    if line.is_empty() {
        return;
    }
    if pad.is_empty() {
        lines.push(std::mem::take(line));
        return;
    }
    let pad_len = if lines.is_empty() { 0 } else { pad.len() };
    let mut output = Vec::with_capacity(pad_len + line.len());
    output.extend_from_slice(&pad[..pad_len]);
    output.append(line);
    lines.push(output);
}

fn push_wrapped_segment(lines: &mut Vec<Vec<u16>>, text: &[u16], pad: &[u16]) {
    let pad_len = if lines.is_empty() { 0 } else { pad.len() };
    let mut output = Vec::with_capacity(pad_len + text.len());
    output.extend_from_slice(&pad[..pad_len]);
    output.extend_from_slice(text);
    lines.push(output);
}

fn clip_text_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    text: v8::Local<'s, v8::Value>,
    cols: v8::Local<'s, v8::Value>,
    trim: bool,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let units = js_string_units(scope, text)?;
    let units = if trim { trim_units(&units) } else { &units };
    let cols = js_number(scope, cols);
    let clipped = clipped_units(units, cols);
    string_from_units(scope, clipped.as_ref())
}

/// Appends one item's text to `units`, clipped to `cols` with an ellipsis.
pub(super) fn append_paint_line<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: v8::Local<'s, v8::Value>,
    cols: f64,
    units: &mut Vec<u16>,
) -> Result<(), String> {
    let text = if item.is_string() {
        item
    } else {
        js_property(scope, item, "text")?
    };
    let text = text
        .to_string(scope)
        .ok_or_else(|| "paint text conversion failed".to_string())?;
    if cols <= 0.0 {
        return Ok(());
    }
    let length = text.length();
    let (copied, ellipsis) = if length as f64 <= cols {
        (length, false)
    } else {
        ((cols.floor() as usize).saturating_sub(1), true)
    };
    if copied > 0 {
        let start = units.len();
        units.resize(start + copied, 0);
        text.write_v2(scope, 0, &mut units[start..], v8::WriteFlags::empty());
    }
    if ellipsis {
        units.push('…' as u16);
    }
    Ok(())
}

fn wrap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    record: v8::Local<'s, v8::Value>,
    text: v8::Local<'s, v8::Value>,
    indent: v8::Local<'s, v8::Value>,
    pending: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    pending_rows(scope, pending);
    let units = js_string_units(scope, text)?;
    let indent = js_opt_i32(scope, indent, 0).max(0) as usize;
    let (collapsed, cols) = STATE.with(|s| {
        let state = s.borrow();
        (state.collapsed, state.cols().max(0) as usize)
    });
    if collapsed {
        return Ok(v8::undefined(scope).into());
    }
    let wrapped = wrap_units(&units, cols, indent);
    let lines = record_lines(scope, record)?;
    for line in &wrapped {
        push_units(scope, lines, line)?;
    }
    STATE.with(|s| s.borrow_mut().consume_lines(wrapped.len() as i64));
    Ok(v8::undefined(scope).into())
}
