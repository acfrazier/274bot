//! Cell-width text helpers shared by the panes.

use std::borrow::Cow;

use ratatui::buffer::Buffer;
use ratatui::style::Style;
use ratatui::text::Span;

/// Display cells `text` takes, by the width function ratatui draws with.
pub fn cells(text: &str) -> usize {
    Span::raw(text).width()
}

/// `text` cut to at most `max` display cells, ending in `…` when it was cut.
/// The cut falls between characters by their cell width, so a wide character
/// is never split across the last column. Borrowed when the text fits.
pub fn ellipsize(text: &str, max: usize) -> Cow<'_, str> {
    if cells(text) <= max {
        return Cow::Borrowed(text);
    }
    let mut out = String::new();
    // `…` takes one cell.
    let room = max.saturating_sub(1);
    let mut used = 0;
    let mut buf = [0u8; 4];
    for ch in text.chars() {
        let width = cells(ch.encode_utf8(&mut buf));
        if used + width > room {
            break;
        }
        out.push(ch);
        used += width;
    }
    if max > 0 {
        out.push('…');
    }
    Cow::Owned(out)
}

/// `text` cut to at most `max` display cells from the front, keeping the end
/// and starting with `…` when it was cut: where two paths differ.
pub fn tail_elide(text: &str, max: usize) -> String {
    if cells(text) <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let room = max - 1;
    let mut used = 0;
    let mut start = text.len();
    let mut buf = [0u8; 4];
    for (index, ch) in text.char_indices().rev() {
        let width = cells(ch.encode_utf8(&mut buf));
        if used + width > room {
            break;
        }
        used += width;
        start = index;
    }
    format!("…{}", &text[start..])
}

/// `text` wrapped to rows of at most `width` display cells. The first row
/// starts with `first_indent`, every later row with `rest_indent`. Words
/// break at spaces; a word longer than a row (a path) breaks between
/// characters, so nothing is cut and no row is wider than `width`. Always
/// returns at least one row.
pub fn wrap_cells(text: &str, first_indent: &str, rest_indent: &str, width: usize) -> Vec<String> {
    let width = width.max(cells(first_indent).max(cells(rest_indent)) + 1);
    let mut rows = Vec::new();
    let mut row = first_indent.to_owned();
    let mut used = cells(&row);
    let mut has_word = false;
    for word in text.split_whitespace() {
        let mut rest = word;
        while !rest.is_empty() {
            let need = cells(rest) + usize::from(has_word);
            if used + need <= width {
                if has_word {
                    row.push(' ');
                }
                row.push_str(rest);
                used += need;
                has_word = true;
                break;
            }
            if has_word {
                rows.push(std::mem::replace(&mut row, rest_indent.to_owned()));
                used = cells(&row);
                has_word = false;
                continue;
            }
            // A word wider than the room on an empty row: break it between
            // characters, at least one per row.
            let end = cells_fit(rest, width - used);
            row.push_str(&rest[..end]);
            rows.push(std::mem::replace(&mut row, rest_indent.to_owned()));
            used = cells(&row);
            rest = &rest[end..];
        }
    }
    if has_word || rows.is_empty() {
        rows.push(row);
    }
    rows
}

/// How many bytes of `rest` fit in `room` cells, at least one character
/// (a single wide character still takes its own row).
fn cells_fit(rest: &str, room: usize) -> usize {
    let mut taken = 0;
    let mut end = 0;
    let mut buf = [0u8; 4];
    for (index, ch) in rest.char_indices() {
        let ch_cells = cells(ch.encode_utf8(&mut buf));
        if taken + ch_cells > room && taken > 0 {
            break;
        }
        taken += ch_cells;
        end = index + ch.len_utf8();
    }
    end
}

/// Whether `hay` contains `needle` as an ASCII case-insensitive substring.
pub fn contains_ci(hay: &str, needle: &str) -> bool {
    let (hay, needle) = (hay.as_bytes(), needle.as_bytes());
    needle.is_empty()
        || hay
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Write `text` at column `*x` of row `y`, clipped so it never crosses the
/// `right` boundary, then advance `*x` past the written cells.
pub fn put(buf: &mut Buffer, x: &mut u16, y: u16, right: u16, text: &str, style: Style) {
    if *x < right {
        let (next, _) = buf.set_stringn(*x, y, text, usize::from(right - *x), style);
        *x = next;
    }
}
