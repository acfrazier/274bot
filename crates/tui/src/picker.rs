//! The list picker: one contract for Script Browse, the catalog folder, Load
//! file, the fleet-card picker and the world picker.
//!
//! * The cursor (`>`) is separate from the pick (`✓`). Moving the cursor
//!   changes nothing; Enter runs the row under it.
//! * Every row that can act is a cursor stop. Headings are never stops.
//! * The list scrolls to keep the cursor on screen, with the cursor's
//!   heading above it.
//! * A click moves the cursor; a click on the cursor row runs it.
//!
//! The rows are built when the picker opens or changes, never per frame, so
//! drawing allocates nothing.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

/// Under the cursor.
const CURSOR_MARK: &str = "> ";
/// Not under the cursor.
const NO_CURSOR: &str = "  ";
/// On the current pick.
const PICK_MARK: &str = "✓ ";
/// Not the current pick.
const NO_PICK: &str = "  ";
/// Indent of a heading, in cells.
const HEADING_INDENT: u16 = 2;

/// Whether a row can take the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// A category or group name.
    Heading,
    /// A row that acts (or is picked) on Enter.
    Stop,
}

/// One row of a picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub kind: RowKind,
    pub text: String,
    /// The row is the current pick.
    pub picked: bool,
}

impl Row {
    /// A row that takes the cursor.
    pub fn stop(text: impl Into<String>) -> Self {
        Self {
            kind: RowKind::Stop,
            text: text.into(),
            picked: false,
        }
    }

    /// A group name between stops.
    pub fn heading(text: impl Into<String>) -> Self {
        Self {
            kind: RowKind::Heading,
            text: text.into(),
            picked: false,
        }
    }

    /// Mark the row as the current pick.
    pub fn picked(mut self, picked: bool) -> Self {
        self.picked = picked;
        self
    }

    fn is_stop(&self) -> bool {
        self.kind == RowKind::Stop
    }
}

/// Where the cursor is and the first drawn row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListCursor {
    pub cursor: usize,
    pub scroll: usize,
}

impl ListCursor {
    /// A cursor on the first stop.
    pub fn first(rows: &[Row]) -> Self {
        Self {
            cursor: first_stop(rows).unwrap_or(0),
            scroll: 0,
        }
    }

    /// A cursor on the first picked row, else the first stop.
    pub fn on_pick(rows: &[Row]) -> Self {
        let at = rows
            .iter()
            .position(|row| row.is_stop() && row.picked)
            .or_else(|| first_stop(rows))
            .unwrap_or(0);
        Self {
            cursor: at,
            scroll: 0,
        }
    }

    /// Move the cursor `delta` stops (headings are skipped). With `wrap` the
    /// ends meet; without it they stop the cursor.
    pub fn step(&mut self, rows: &[Row], delta: isize, wrap: bool) {
        let count = rows.iter().filter(|row| row.is_stop()).count();
        if count == 0 {
            return;
        }
        let before = rows[..self.cursor.min(rows.len())]
            .iter()
            .filter(|row| row.is_stop())
            .count();
        let at = before.min(count - 1) as isize;
        let last = count as isize - 1;
        let next = at + delta;
        let next = if wrap {
            next.rem_euclid(last + 1)
        } else {
            next.clamp(0, last)
        } as usize;
        if let Some(index) = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.is_stop())
            .nth(next)
            .map(|(index, _)| index)
        {
            self.cursor = index;
        }
    }

    /// The first or the last stop.
    pub fn jump(&mut self, rows: &[Row], last: bool) {
        let at = if last {
            rows.iter().rposition(Row::is_stop)
        } else {
            first_stop(rows)
        };
        self.cursor = at.unwrap_or(0);
    }

    /// Put the cursor on row `index` when it is a stop.
    pub fn put_on(&mut self, rows: &[Row], index: usize) -> bool {
        let is_stop = rows.get(index).is_some_and(Row::is_stop);
        if is_stop {
            self.cursor = index;
        }
        is_stop
    }

    /// Keep the cursor inside a window of `rows_h` lines, with its heading
    /// above it when it is the first drawn row.
    pub fn sync_scroll(&mut self, rows: &[Row], rows_h: usize) {
        if rows_h == 0 {
            return;
        }
        if self.cursor < self.scroll {
            self.scroll = self.cursor;
        } else if self.cursor >= self.scroll + rows_h {
            self.scroll = self.cursor + 1 - rows_h;
        }
        if self.scroll > 0 && self.cursor == self.scroll {
            if let Some(Row {
                kind: RowKind::Heading,
                ..
            }) = rows.get(self.scroll - 1)
            {
                self.scroll -= 1;
            }
        }
        self.scroll = self.scroll.min(rows.len().saturating_sub(rows_h));
    }

    /// Draw the rows into `area`: scroll to the cursor first, then one row
    /// per line. Each stop's rect and index go on `hits`.
    pub fn draw(
        &mut self,
        rows: &[Row],
        area: Rect,
        buf: &mut Buffer,
        hits: &mut Vec<(Rect, usize)>,
    ) {
        self.sync_scroll(rows, usize::from(area.height));
        for line in 0..area.height {
            let index = self.scroll + usize::from(line);
            let Some(row) = rows.get(index) else {
                break;
            };
            let line_rect = Rect::new(area.x, area.y + line, area.width, 1);
            draw_row(row, index == self.cursor, line_rect, buf);
            if row.is_stop() {
                hits.push((line_rect, index));
            }
        }
    }
}

fn first_stop(rows: &[Row]) -> Option<usize> {
    rows.iter().position(Row::is_stop)
}

fn draw_row(row: &Row, at_cursor: bool, line: Rect, buf: &mut Buffer) {
    let width = usize::from(line.width);
    match row.kind {
        RowKind::Heading => {
            let style = Style::default().add_modifier(Modifier::DIM);
            buf.set_stringn(
                line.x + HEADING_INDENT.min(line.width),
                line.y,
                &row.text,
                width.saturating_sub(usize::from(HEADING_INDENT)),
                style,
            );
        }
        RowKind::Stop => {
            let style = if at_cursor {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
            };
            buf.set_style(line, style);
            let (x, _) = buf.set_stringn(
                line.x,
                line.y,
                if at_cursor { CURSOR_MARK } else { NO_CURSOR },
                width,
                style,
            );
            let (x, _) = buf.set_stringn(
                x,
                line.y,
                if row.picked { PICK_MARK } else { NO_PICK },
                usize::from(line.x + line.width - x),
                style,
            );
            buf.set_stringn(
                x,
                line.y,
                &row.text,
                usize::from((line.x + line.width).saturating_sub(x)),
                style,
            );
        }
    }
}

/// The cells a stop row needs beyond its text: cursor and pick marks.
pub const MARK_CELLS: usize = 4;

#[cfg(test)]
#[path = "picker_tests.rs"]
mod tests;
