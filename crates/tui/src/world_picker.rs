//! The world picker: the bound server's public worlds, one row each, with
//! the bot's own world marked `✓`. `Enter` (or a click on the cursor row)
//! picks a world and the dispatcher asks core for a Switch world plan,
//! which the confirm overlay then shows. `Esc` (or a click outside) leaves
//! everything as it was. Picking the world the bot is already on closes the
//! picker and does nothing: no plan, no write, no relog. It is one of the
//! list pickers ([`crate::picker`]): the cursor `>` moves without picking.
//!
//! The rows are built once when the picker opens, from the core's cached
//! world list (nothing is fetched or read from disk), so drawing it
//! allocates nothing per frame.

use crate::app::TerminalAction;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, Widget};

use frontend_core::world_picker::{is_current_world, switch_world_heading, world_row_label};

use crate::app::AppAction;
use crate::picker::{ListCursor, Row, MARK_CELLS};

/// The picker overlay: its rows, the cursor and the first drawn row.
#[derive(Debug, PartialEq, Eq)]
pub struct WorldPicker {
    /// The profile it moves (the fleet row under the cursor); `None` for
    /// the marked rows, or the loaded shown rows when none is marked.
    profile: Option<String>,
    /// The world the profile is on now, if it has one: the `✓` row.
    current: Option<u16>,
    /// The world of each row.
    worlds: Vec<u16>,
    rows: Vec<Row>,
    list: ListCursor,
    /// The box title, built when the picker opens.
    title: String,
    /// The line under the title.
    note: &'static str,
    /// The widest line the box needs: title, note and rows.
    wanted: usize,
}

impl WorldPicker {
    /// The picker over `worlds` for `profile` (`None`: the marked rows),
    /// which is on `current`. The cursor starts on that world.
    pub fn open(
        profile: Option<String>,
        current: Option<u16>,
        worlds: impl Iterator<Item = u16>,
    ) -> Self {
        let worlds: Vec<u16> = worlds.collect();
        let rows: Vec<Row> = worlds
            .iter()
            .map(|&world| {
                Row::stop(world_row_label(world)).picked(is_current_world(current, world))
            })
            .collect();
        let list = ListCursor::on_pick(&rows);
        let mut title = String::new();
        let note = match profile.as_deref() {
            Some(name) => {
                title.push_str(&format!(
                    " {} · Enter pick · Esc cancel ",
                    switch_world_heading(Some(name), 0, 0)
                ));
                "✓ is its own world. It moves after you confirm."
            }
            None => {
                title.push_str(" Switch world of marked · Enter pick · Esc cancel ");
                "The marked bots, else the loaded shown bots, move after you confirm."
            }
        };
        let wanted = rows
            .iter()
            .map(|row| row.text.chars().count() + MARK_CELLS)
            .max()
            .unwrap_or(0)
            .max(title.chars().count())
            .max(note.chars().count() + 2);
        Self {
            profile,
            current,
            worlds,
            rows,
            list,
            title,
            note,
            wanted,
        }
    }

    /// Move the cursor `delta` rows (the ends stop it).
    pub fn step(&mut self, delta: isize) {
        self.list.step(&self.rows, delta, false);
    }

    /// Put the cursor on the first or the last world.
    pub fn jump(&mut self, last: bool) {
        self.list.jump(&self.rows, last);
    }

    /// The row under the cursor.
    pub fn cursor(&self) -> usize {
        self.list.cursor
    }

    /// Put the cursor on row `index`.
    pub fn put_on(&mut self, index: usize) {
        self.list.put_on(&self.rows, index);
    }

    /// What picking row `index` asks for: a Switch world plan for another
    /// world, nothing for the world the bot is on (or a row that is not
    /// there).
    pub fn pick(&self, index: usize) -> AppAction {
        match self.worlds.get(index) {
            Some(&world) if !is_current_world(self.current, world) => AppAction::Fleet(
                crate::app::FleetAction::PlanSwitchWorld(self.profile.clone(), world),
            ),
            _ => AppAction::Terminal(TerminalAction::None),
        }
    }

    /// Draw the picker over `area`; the clickable rows (their rectangle and
    /// row index) are pushed onto `hits`. Returns the picker's rectangle.
    pub fn render(&mut self, area: Rect, buf: &mut Buffer, hits: &mut Vec<(Rect, usize)>) -> Rect {
        let popup = picker_rect(area, self.wanted, self.rows.len());
        Clear.render(popup, buf);
        let block = Block::default().borders(Borders::ALL);
        let inner = block.inner(popup);
        block.render(popup, buf);
        if popup.height == 0 || popup.width < 3 {
            return popup;
        }
        buf.set_stringn(
            popup.x + 1,
            popup.y,
            &self.title,
            usize::from(popup.width.saturating_sub(2)),
            Style::default(),
        );
        if inner.height < 2 || inner.width < 8 {
            return popup;
        }
        let dim = Style::default().add_modifier(Modifier::DIM);
        buf.set_stringn(inner.x, inner.y, self.note, usize::from(inner.width), dim);
        let list = Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1);
        self.list.draw(&self.rows, list, buf, hits);
        popup
    }
}

/// The picker's rectangle: the wanted size clamped to `area`.
fn picker_rect(area: Rect, wanted: usize, entry_rows: usize) -> Rect {
    let width = u16::try_from(wanted + 2)
        .unwrap_or(u16::MAX)
        .max(40)
        .min(area.width.saturating_sub(4).max(20))
        .min(area.width);
    let height = u16::try_from(entry_rows + 3)
        .unwrap_or(u16::MAX)
        .min(area.height.saturating_sub(2).max(5))
        .min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}
