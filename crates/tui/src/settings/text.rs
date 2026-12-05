//! Character-wrapping and sliced drawing helpers for the settings popup:
//! borrowed wrapped rows, piecewise rows, and the popup's notice column.
//! Everything here slices borrowed text and allocates nothing per frame.

use std::ops::Range;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;

/// The notices under the popup's rows as one column of wrapped lines, of
/// which the lines `first..` show from `top` down to `bottom`. Each piece of
/// text follows the one before it. Borrows the text: allocates nothing.
pub(super) struct NoticeArea {
    pub(super) x: u16,
    pub(super) width: usize,
    pub(super) top: u16,
    pub(super) bottom: u16,
    /// The first line of the column the area shows.
    pub(super) first: u16,
    /// The column line the next piece of text starts on.
    pub(super) line: u16,
}

impl NoticeArea {
    /// The row `y` the column line `line` shows on, if it shows.
    fn row(&self, line: u16) -> Option<u16> {
        let y = self.top.checked_add(line.checked_sub(self.first)?)?;
        (y < self.bottom).then_some(y)
    }

    pub(super) fn text(&mut self, buf: &mut Buffer, text: &str, style: Style) {
        for line in wrapped_lines(text, self.width) {
            if let Some(y) = self.row(self.line) {
                buf.set_stringn(self.x, y, line, self.width, style);
            }
            self.line = self.line.saturating_add(1);
        }
    }

    pub(super) fn parts<const N: usize>(
        &mut self,
        buf: &mut Buffer,
        parts: [&str; N],
        style: Style,
    ) {
        for row in wrapped_parts(parts, self.width) {
            if let Some(y) = self.row(self.line) {
                draw_slices(
                    buf,
                    RowSpot {
                        x: self.x,
                        y,
                        width: self.width,
                    },
                    row,
                    style,
                );
            }
            self.line = self.line.saturating_add(1);
        }
    }
}

/// A run of columns on one row: where a wrapped row's slices start drawing.
struct RowSpot {
    x: u16,
    y: u16,
    width: usize,
}

/// The width in columns of one character, as [`Span`] measures it.
fn char_width(text: &str, at: usize, ch: char) -> usize {
    Span::raw(&text[at..at + ch.len_utf8()]).width()
}

/// Borrow character-wrapped rows without copying the text.
pub(crate) fn wrapped_lines(text: &str, width: usize) -> impl Iterator<Item = &str> {
    let mut remaining = text;
    let width = width.max(1);
    std::iter::from_fn(move || {
        if remaining.is_empty() {
            return None;
        }
        let mut used = 0;
        let mut end = remaining.len();
        for (at, ch) in remaining.char_indices() {
            let columns = char_width(remaining, at, ch);
            if at > 0 && used + columns > width {
                end = at;
                break;
            }
            used += columns;
        }
        let (line, rest) = remaining.split_at(end);
        remaining = rest;
        Some(line)
    })
}

/// How many character-wrapped rows `text` takes. Empty text takes none.
pub(crate) fn wrapped_rows(text: &str, width: usize) -> u16 {
    u16::try_from(wrapped_lines(text, width).count()).unwrap_or(u16::MAX)
}

/// Borrow character-wrapped rows of the text `parts` make up in order,
/// without copying any of it. Each row holds, per part, the slice of it
/// that row shows (empty when none).
fn wrapped_parts<const N: usize>(
    parts: [&str; N],
    width: usize,
) -> impl Iterator<Item = [&str; N]> {
    let mut rest = parts;
    let width = width.max(1);
    std::iter::from_fn(move || {
        let mut empty = true;
        for part in rest.iter() {
            if !part.is_empty() {
                empty = false;
                break;
            }
        }
        if empty {
            return None;
        }
        let mut row = [""; N];
        fill_parts_row(&mut row, &mut rest, width);
        Some(row)
    })
}

/// Fill one wrapped row from `rest`: each part lends the slice that fits the
/// columns left, and the parts that do not fit stay for the next row.
fn fill_parts_row<'a, const N: usize>(
    row: &mut [&'a str; N],
    rest: &mut [&'a str; N],
    width: usize,
) {
    let mut used = 0;
    let mut full = false;
    for (shown, part) in row.iter_mut().zip(rest.iter_mut()) {
        if full {
            break;
        }
        let mut end = part.len();
        for (at, ch) in part.char_indices() {
            let columns = char_width(part, at, ch);
            if used > 0 && used + columns > width {
                end = at;
                full = true;
                break;
            }
            used += columns;
        }
        let (head, tail) = part.split_at(end);
        *shown = head;
        *part = tail;
    }
}

/// How many wrapped rows the text `parts` make up take.
pub(super) fn wrapped_rows_parts<const N: usize>(parts: [&str; N], width: usize) -> u16 {
    u16::try_from(wrapped_parts(parts, width).count()).unwrap_or(u16::MAX)
}

/// Draw the slices of one wrapped row one after the other from the spot, at
/// most `width` columns.
fn draw_slices<const N: usize>(buf: &mut Buffer, spot: RowSpot, row: [&str; N], style: Style) {
    let RowSpot { x, y, width } = spot;
    let mut x = x;
    let mut left = width;
    for slice in row {
        if slice.is_empty() || left == 0 {
            continue;
        }
        let (next, _) = buf.set_stringn(x, y, slice, left, style);
        left = left.saturating_sub(usize::from(next.saturating_sub(x)));
        x = next;
    }
}

/// [`draw_wrapped`] for text made of pieces: each wrapped row draws its
/// slices one after the other, over the rows `rows`. Allocates nothing.
pub(super) fn draw_wrapped_parts<const N: usize>(
    buf: &mut Buffer,
    inner: Rect,
    rows: Range<u16>,
    parts: [&str; N],
    style: Style,
) -> u16 {
    let width = usize::from(inner.width).max(1);
    let mut y = rows.start;
    for row in wrapped_parts(parts, width) {
        if y < rows.end {
            draw_slices(
                buf,
                RowSpot {
                    x: inner.x,
                    y,
                    width,
                },
                row,
                style,
            );
        }
        y += 1;
    }
    y
}

/// One setting's block: its lead-in `header`, then its row text and
/// feedback `parts`, drawn with its first `skip` wrapped lines scrolled out
/// above.
pub(super) struct ScrolledBlock<'a> {
    pub(super) header: Option<(&'a str, Style)>,
    pub(super) parts: [&'a str; 3],
    pub(super) style: Style,
    pub(super) skip: u16,
}

/// Draw one setting's block from the top of `inner` to `bottom`, with its
/// first `skip` wrapped lines scrolled out above. Allocates nothing.
pub(super) fn draw_scrolled_block(
    buf: &mut Buffer,
    inner: Rect,
    bottom: u16,
    block: ScrolledBlock<'_>,
) {
    let width = usize::from(inner.width).max(1);
    let mut skip = usize::from(block.skip);
    let mut y = inner.y;
    if let Some((text, header_style)) = block.header {
        for line in wrapped_lines(text, width) {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            if y >= bottom {
                return;
            }
            buf.set_stringn(inner.x, y, line, width, header_style);
            y += 1;
        }
    }
    for row in wrapped_parts(block.parts, width).skip(skip) {
        if y >= bottom {
            return;
        }
        draw_slices(
            buf,
            RowSpot {
                x: inner.x,
                y,
                width,
            },
            row,
            block.style,
        );
        y += 1;
    }
}

/// Draw `text` into `buf` inside `inner` over the rows `rows`, wrapped at
/// the popup's width. Returns the next free row. Slices the borrowed text,
/// so it allocates nothing.
pub(crate) fn draw_wrapped(
    buf: &mut Buffer,
    inner: Rect,
    rows: Range<u16>,
    text: &str,
    style: Style,
) -> u16 {
    let width = usize::from(inner.width).max(1);
    let mut y = rows.start;
    for line in wrapped_lines(text, width) {
        if y < rows.end {
            buf.set_stringn(inner.x, y, line, width, style);
        }
        y += 1;
    }
    y
}
