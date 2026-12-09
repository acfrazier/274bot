//! The fleet header's wrapped rows and the cells of its clickable parts.

use frontend_core::FleetOrder;

/// Between header parts that share a row.
const HEADER_SEP: &str = " · ";

/// A clickable part of the fleet header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderPart {
    /// `card: <card>`: a click opens the card picker.
    Card,
    /// `sort: <order>`: a click shows the next order.
    Sort,
}

/// The header parts in display order. The marked count is not clickable.
const PART_KINDS: [Option<HeaderPart>; 3] = [Some(HeaderPart::Card), Some(HeaderPart::Sort), None];

/// Where one clickable header part sits, relative to the header's first
/// cell. A part that wraps has one segment per header row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct HeaderSegment {
    pub(super) part: HeaderPart,
    pub(super) line: u16,
    pub(super) x: u16,
    pub(super) width: u16,
}

/// The fleet header and what it was built from.
#[derive(Debug, Default)]
pub(super) struct Header {
    /// The wrapped rows.
    pub(super) lines: Vec<String>,
    /// The cells of the clickable parts.
    pub(super) segments: Vec<HeaderSegment>,
    pub(super) card: String,
    pub(super) order: Option<FleetOrder>,
    pub(super) marked: usize,
    pub(super) shown_loaded: usize,
    pub(super) width: usize,
}

/// Record that `part` covers `width` cells from column `x` of header row
/// `line`. Pieces of one part on one row merge into one segment.
fn note_segment(
    segments: &mut Vec<HeaderSegment>,
    part: Option<HeaderPart>,
    line: usize,
    x: usize,
    width: usize,
) {
    let Some(part) = part else {
        return;
    };
    if width == 0 {
        return;
    }
    let (line, x, width) = (
        u16::try_from(line).unwrap_or(u16::MAX),
        u16::try_from(x).unwrap_or(u16::MAX),
        u16::try_from(width).unwrap_or(u16::MAX),
    );
    if let Some(last) = segments.last_mut() {
        if last.part == part && last.line == line {
            last.width = (x + width).saturating_sub(last.x);
            return;
        }
    }
    segments.push(HeaderSegment {
        part,
        line,
        x,
        width,
    });
}

/// The header row under construction: its text and the cells it uses.
#[derive(Debug, Default)]
struct HeaderRow {
    text: String,
    used: usize,
}

/// Lay the header `parts` out in rows of at most `width` cells: parts
/// share a row while they fit and move whole to the next row when they do
/// not; a part wider than a row wraps at its spaces (a word wider than a
/// row is cut). `segments` receives the cells of the clickable parts.
pub(super) fn wrap_header(
    parts: [String; 3],
    width: usize,
    lines: &mut Vec<String>,
    segments: &mut Vec<HeaderSegment>,
) {
    lines.clear();
    segments.clear();
    let width = width.max(1);
    let mut row = HeaderRow::default();
    for (part, kind) in parts.iter().zip(PART_KINDS) {
        wrap_part(part, kind, width, &mut row, lines, segments);
    }
    if row.used > 0 {
        lines.push(row.text);
    }
}

/// Put `part` on the row under construction: after the separator while it
/// fits the current row, else on a fresh row. A part wider than a row
/// wraps at its spaces.
fn wrap_part(
    part: &str,
    kind: Option<HeaderPart>,
    width: usize,
    row: &mut HeaderRow,
    lines: &mut Vec<String>,
    segments: &mut Vec<HeaderSegment>,
) {
    let sep = HEADER_SEP.chars().count();
    let part_width = part.chars().count();
    if row.used > 0 && row.used + sep + part_width <= width {
        note_segment(segments, kind, lines.len(), row.used + sep, part_width);
        row.text.push_str(HEADER_SEP);
        row.text.push_str(part);
        row.used += sep + part_width;
        return;
    }
    if row.used > 0 {
        lines.push(std::mem::take(&mut row.text));
        row.used = 0;
    }
    if part_width <= width {
        note_segment(segments, kind, lines.len(), 0, part_width);
        row.text.push_str(part);
        row.used = part_width;
        return;
    }
    for word in part.split(' ') {
        wrap_word(word, kind, width, row, lines, segments);
    }
}

/// Put one word of an oversized part on the row under construction: after
/// a space while it fits, else on a fresh row. A word wider than a row is
/// cut at row boundaries.
fn wrap_word(
    word: &str,
    kind: Option<HeaderPart>,
    width: usize,
    row: &mut HeaderRow,
    lines: &mut Vec<String>,
    segments: &mut Vec<HeaderSegment>,
) {
    let word_width = word.chars().count();
    if row.used > 0 && row.used + 1 + word_width <= width {
        note_segment(segments, kind, lines.len(), row.used + 1, word_width);
        row.text.push(' ');
        row.text.push_str(word);
        row.used += 1 + word_width;
        return;
    }
    if row.used > 0 {
        lines.push(std::mem::take(&mut row.text));
        row.used = 0;
    }
    let rest = cut_word(word, width, kind, lines, segments);
    let rest_width = rest.chars().count();
    note_segment(segments, kind, lines.len(), 0, rest_width);
    row.text.push_str(rest);
    row.used = rest_width;
}

/// Cut `word` into rows of at most `width` chars: every full row is
/// pushed and recorded, and the tail that stays on the row under
/// construction is returned.
fn cut_word<'a>(
    word: &'a str,
    width: usize,
    kind: Option<HeaderPart>,
    lines: &mut Vec<String>,
    segments: &mut Vec<HeaderSegment>,
) -> &'a str {
    let mut rest = word;
    while rest.chars().count() > width {
        let cut = rest
            .char_indices()
            .nth(width)
            .map_or(rest.len(), |(at, _)| at);
        note_segment(segments, kind, lines.len(), 0, width);
        lines.push(rest[..cut].to_owned());
        rest = &rest[cut..];
    }
    rest
}
