//! Cell-width text helpers shared by the panes.

use std::borrow::Cow;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Widget, Wrap};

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

/// Write `args` at column `*x` of row `y` like [`put`], piece by piece as
/// it formats, so nothing is allocated. For text whose pieces do not join
/// into one grapheme (numbers, words).
pub fn put_fmt(
    buf: &mut Buffer,
    (x, y): (&mut u16, u16),
    right: u16,
    style: Style,
    args: std::fmt::Arguments<'_>,
) {
    struct Cells<'a> {
        buf: &'a mut Buffer,
        x: &'a mut u16,
        y: u16,
        right: u16,
        style: Style,
    }
    impl std::fmt::Write for Cells<'_> {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            put(self.buf, self.x, self.y, self.right, text, self.style);
            Ok(())
        }
    }
    let mut cells = Cells {
        buf,
        x,
        y,
        right,
        style,
    };
    let _ = std::fmt::Write::write_fmt(&mut cells, args);
}

/// A bordered pane with `title` on its top border, drawn as a ratatui
/// [`Block`] with that title would be, without building the title's line
/// (so a frame draws it without allocating). Returns the inner area.
pub fn bordered(buf: &mut Buffer, area: Rect, title: &str) -> Rect {
    let block = Block::default().borders(Borders::ALL);
    let inner = block.inner(area);
    block.render(area, buf);
    let area = area.intersection(buf.area);
    if !area.is_empty() {
        let mut x = area.x + 1;
        put(
            buf,
            &mut x,
            area.y,
            area.right().saturating_sub(1),
            title,
            Style::default(),
        );
    }
    inner
}

/// Lines of text written in place: one buffer, and where each line ends
/// with its style. Cleared and written again each frame, it keeps its
/// allocation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextLines {
    text: String,
    ends: Vec<(usize, Style)>,
}

impl TextLines {
    pub fn clear(&mut self) {
        self.text.clear();
        self.ends.clear();
    }

    /// Append a line in the default style.
    pub fn line(&mut self, args: std::fmt::Arguments<'_>) {
        self.styled(Style::default(), args);
    }

    /// Append a line in `style`.
    pub fn styled(&mut self, style: Style, args: std::fmt::Arguments<'_>) {
        let _ = std::fmt::Write::write_fmt(&mut self.text, args);
        self.ends.push((self.text.len(), style));
    }

    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// The lines' text and style.
    pub fn iter(&self) -> impl Iterator<Item = (&str, Style)> {
        let starts = std::iter::once(0).chain(self.ends.iter().map(|&(end, _)| end));
        starts
            .zip(&self.ends)
            .map(|(start, &(end, style))| (&self.text[start..end], style))
    }

    /// The lines as ratatui lines borrowing this text.
    pub fn to_lines(&self) -> Vec<Line<'_>> {
        self.iter()
            .map(|(text, style)| Line::styled(text, style))
            .collect()
    }
}

/// [`TextLines`] drawn wrapped (a ratatui [`Paragraph`] that does not trim)
/// into a rectangle, laid out again only when the lines or the rectangle
/// changed: a steady frame copies the cells it laid out and allocates
/// nothing.
#[derive(Default)]
pub struct WrappedText {
    /// This frame's lines; the caller clears and writes them, then renders.
    pub lines: TextLines,
    shown: TextLines,
    area: Rect,
    cells: Buffer,
}

impl WrappedText {
    /// Draw [`Self::lines`] into `area` of `buf`, as a paragraph drawn over
    /// empty cells would be.
    pub fn render(&mut self, area: Rect, buf: &mut Buffer) {
        let area = area.intersection(buf.area);
        if self.lines != self.shown || area != self.area {
            self.cells = Buffer::empty(area);
            Paragraph::new(self.lines.to_lines())
                .wrap(Wrap { trim: false })
                .render(area, &mut self.cells);
            self.shown.clone_from(&self.lines);
            self.area = area;
        }
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                buf[(x, y)].clone_from(&self.cells[(x, y)]);
            }
        }
    }
}
