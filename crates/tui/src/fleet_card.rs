//! The fleet-card picker: the Browse list in fleet-card mode. Its entries
//! are "Each bot's own card", "Focused bot's card" and then every Browse
//! card, grouped by category as the Script tab's Browse is. Enter pins the
//! highlighted entry as the card the fleet actions use; Esc leaves the
//! card as it was. Picking changes nothing else: not the Script tab's
//! Browse pick, not the profile form, not a run.
//!
//! The entries are built once when the picker opens, so drawing it
//! allocates nothing per frame and a card list that reloads underneath
//! never moves the cursor onto a stale row.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, Widget};

use frontend_core::{FleetCard, FOCUSED_CARD_LABEL, OWN_CARD_LABEL};

use crate::app::TuiApp;
use crate::script_shape::{browse_lines, kind_badge, source_badge, BrowseLine};
use crate::text::{cells, tail_elide, wrap_cells};

/// One row of the picker.
#[derive(Debug, PartialEq, Eq)]
enum Entry {
    /// A category heading (not selectable).
    Heading(String),
    /// A card the fleet can use.
    Choice {
        label: String,
        card: FleetCard,
        /// It is the card the fleet uses now.
        current: bool,
        /// The provenance of a card that shares its name; empty otherwise.
        detail: String,
    },
}

/// The picker overlay: its rows, the highlighted row and the first drawn
/// row.
#[derive(Debug, PartialEq, Eq)]
pub struct CardPicker {
    entries: Vec<Entry>,
    cursor: usize,
    scroll: usize,
}

impl CardPicker {
    /// The picker over `app`'s Browse cards, with the cursor on the card
    /// the fleet uses now.
    pub fn open(app: &TuiApp) -> Self {
        let now = app.fleet_model.card();
        let mut entries = vec![
            Entry::Choice {
                label: OWN_CARD_LABEL.to_owned(),
                card: FleetCard::OWN,
                current: now.is_own(),
                detail: String::new(),
            },
            Entry::Choice {
                label: FOCUSED_CARD_LABEL.to_owned(),
                card: FleetCard::FOCUSED,
                current: now.is_focused(),
                detail: String::new(),
            },
        ];
        #[cfg(feature = "js")]
        let lines = browse_lines(&app.script_cards, &app.script_category_order, false);
        #[cfg(not(feature = "js"))]
        let lines = browse_lines(&app.script_cards, &app.script_category_order);
        for line in lines {
            match line {
                BrowseLine::Category(name) => entries.push(Entry::Heading(name)),
                BrowseLine::Card(index) => {
                    let (Some(card), Some(choice)) = (
                        app.script_cards.get(index),
                        app.script_card_choices.get(index),
                    ) else {
                        continue;
                    };
                    let label = format!(
                        "{}  [{}] [{}]",
                        card.name,
                        kind_badge(card.kind),
                        source_badge(card.source)
                    );
                    let detail = if card.shared_name {
                        card.provenance().to_owned()
                    } else {
                        String::new()
                    };
                    #[cfg(feature = "js")]
                    let mut label = label;
                    #[cfg(feature = "js")]
                    if card
                        .status
                        .as_ref()
                        .is_some_and(|status| status.blocks_start())
                    {
                        label.push_str(" (unavailable)");
                    }
                    let pinned = FleetCard::pinned(choice.duplicate());
                    entries.push(Entry::Choice {
                        label,
                        current: *now == pinned,
                        card: pinned,
                        detail,
                    });
                }
                #[cfg(feature = "js")]
                BrowseLine::ImportCatalog => {}
                BrowseLine::Empty | BrowseLine::NoMatch => {}
            }
        }
        let cursor = entries
            .iter()
            .position(|entry| matches!(entry, Entry::Choice { current: true, .. }))
            .unwrap_or(0);
        Self {
            entries,
            cursor,
            scroll: 0,
        }
    }

    /// Move the highlight `delta` selectable rows (headings are skipped;
    /// the ends stop it).
    pub fn step(&mut self, delta: isize) {
        let mut at = self.cursor;
        let mut left = delta.unsigned_abs();
        while left > 0 {
            let next = if delta < 0 {
                self.entries[..at]
                    .iter()
                    .rposition(|entry| matches!(entry, Entry::Choice { .. }))
            } else {
                self.entries[at + 1..]
                    .iter()
                    .position(|entry| matches!(entry, Entry::Choice { .. }))
                    .map(|offset| at + 1 + offset)
            };
            match next {
                Some(next) => at = next,
                None => break,
            }
            left -= 1;
        }
        self.cursor = at;
    }

    /// Highlight the first or the last card.
    pub fn jump(&mut self, last: bool) {
        // Row 0 ("Each bot's own card") is always selectable.
        self.cursor = if last {
            self.entries
                .iter()
                .rposition(|entry| matches!(entry, Entry::Choice { .. }))
                .unwrap_or(0)
        } else {
            0
        };
    }

    /// Highlight row `index` if it is a card.
    pub fn select(&mut self, index: usize) {
        if matches!(self.entries.get(index), Some(Entry::Choice { .. })) {
            self.cursor = index;
        }
    }

    /// The card of row `index`, if it is a card.
    pub fn card_at(&self, index: usize) -> Option<FleetCard> {
        match self.entries.get(index) {
            Some(Entry::Choice { card, .. }) => Some(card.duplicate()),
            _ => None,
        }
    }

    /// The highlighted row's card.
    pub fn highlighted(&self) -> Option<FleetCard> {
        self.card_at(self.cursor)
    }

    /// Draw the picker over `area`; returns its rectangle and the drawn
    /// card rows (their rectangle and row index) for mouse hits.
    pub fn render(&mut self, area: Rect, buf: &mut Buffer) -> (Rect, Vec<(Rect, usize)>) {
        let popup = popup_rect(&self.entries, area);
        Clear.render(popup, buf);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Pick fleet card · Up/Down · Enter pick · Esc keep ");
        let inner = block.inner(popup);
        block.render(popup, buf);
        let mut hits = Vec::new();
        if inner.height < 2 || inner.width < 8 {
            return (popup, hits);
        }
        let dim = Style::default().add_modifier(Modifier::DIM);
        buf.set_stringn(
            inner.x,
            inner.y,
            "The fleet actions use this card. Nothing else changes.",
            usize::from(inner.width),
            dim,
        );
        // The highlighted card's full provenance, wrapped, under the rows:
        // two cards that share a name and a long path prefix stay apart.
        let footer = card_footer(
            &self.entries,
            self.cursor,
            usize::from(inner.height),
            usize::from(inner.width),
        );
        let rows_h = usize::from(inner.height - 1).saturating_sub(footer.len());
        sync_scroll(&self.entries, self.cursor, &mut self.scroll, rows_h);
        for (line, (index, entry)) in self
            .entries
            .iter()
            .enumerate()
            .skip(self.scroll)
            .take(rows_h)
            .enumerate()
        {
            let y = inner.y + 1 + line as u16;
            card_row(
                entry,
                index,
                self.cursor,
                Rect::new(inner.x, y, inner.width, 1),
                buf,
                &mut hits,
            );
        }
        footer_rows(&footer, inner, buf, dim);
        (popup, hits)
    }
}

/// The picker's centred rect: the widest entry asks for the room, the
/// area caps it.
fn popup_rect(entries: &[Entry], area: Rect) -> Rect {
    let longest = entries.iter().map(entry_width).max().unwrap_or(0);
    let width = u16::try_from(longest.max(40))
        .unwrap_or(u16::MAX)
        .min(area.width.saturating_sub(4).max(20))
        .min(area.width);
    let footer_rows = if entries
        .iter()
        .any(|entry| matches!(entry, Entry::Choice { detail, .. } if !detail.is_empty()))
    {
        FOOTER_ROWS
    } else {
        0
    };
    let height = u16::try_from(entries.len() + 3 + footer_rows)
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

/// Keeps the cursor's row in view: the scroll follows the cursor, and
/// the cursor's category heading stays above it.
fn sync_scroll(entries: &[Entry], cursor: usize, scroll: &mut usize, rows_h: usize) {
    if cursor < *scroll {
        *scroll = cursor;
    } else if cursor >= *scroll + rows_h {
        *scroll = cursor + 1 - rows_h;
    }
    // Keep the heading of the cursor's category in view.
    if *scroll > 0 && cursor == *scroll {
        if let Some(Entry::Heading(_)) = entries.get(*scroll - 1) {
            *scroll -= 1;
        }
    }
}

/// A heading row's text: two cells of indent over the name.
fn heading_text(name: &str) -> String {
    let mut text = String::with_capacity(name.len() + 4);
    text.push_str("  ");
    text.push_str(name);
    text
}

/// A choice row's text: the marker, the label, the provenance tail in
/// the cells the row has left, and the current mark.
fn choice_text(label: &str, current: bool, detail: &str, at: RowAt, width: usize) -> String {
    let mut text = String::with_capacity(label.len() + 14);
    text.push_str(at.marker());
    text.push_str(label);
    // A shared name shows the tail of its provenance, where
    // equal-name files differ, in the cells the row has left.
    if !detail.is_empty() {
        let suffix = if current { CURRENT.len() } else { 0 };
        let room = width.saturating_sub(cells(&text) + cells(SEPARATOR) + suffix);
        if room >= MIN_DETAIL_CELLS {
            text.push_str(SEPARATOR);
            text.push_str(&tail_elide(detail, room));
        }
    }
    if current {
        text.push_str(CURRENT);
    }
    text
}

/// Whether a row is the cursor's: its marker and reversal follow.
#[derive(Clone, Copy)]
enum RowAt {
    At,
    Other,
}

impl RowAt {
    /// The row's marker: the cursor's arrow or the indent.
    fn marker(self) -> &'static str {
        match self {
            RowAt::At => "> ",
            RowAt::Other => "  ",
        }
    }
}

impl From<bool> for RowAt {
    fn from(value: bool) -> Self {
        if value {
            RowAt::At
        } else {
            RowAt::Other
        }
    }
}

/// One card row: the heading or the choice, its style and its hit rect.
fn card_row(
    entry: &Entry,
    index: usize,
    cursor: usize,
    row: Rect,
    buf: &mut Buffer,
    hits: &mut Vec<(Rect, usize)>,
) {
    let dim = Style::default().add_modifier(Modifier::DIM);
    match entry {
        Entry::Heading(name) => {
            buf.set_stringn(
                row.x,
                row.y,
                heading_text(name),
                usize::from(row.width),
                dim,
            );
        }
        Entry::Choice {
            label,
            current,
            detail,
            ..
        } => {
            let at = index == cursor;
            let text = choice_text(label, *current, detail, at.into(), usize::from(row.width));
            let mut style = Style::default();
            if at {
                style = style.add_modifier(Modifier::REVERSED);
            }
            buf.set_stringn(row.x, row.y, &text, usize::from(row.width), style);
            hits.push((row, index));
        }
    }
}

/// The provenance footer rows under the list, last row at the bottom.
fn footer_rows(footer: &[String], inner: Rect, buf: &mut Buffer, dim: Style) {
    for (line, row) in footer.iter().enumerate() {
        let y = inner.y + inner.height - (footer.len() - line) as u16;
        buf.set_stringn(inner.x, y, row, usize::from(inner.width), dim);
    }
}
/// The cells an entry asks the popup for.
fn entry_width(entry: &Entry) -> usize {
    match entry {
        Entry::Heading(name) => name.chars().count() + 4,
        // A provenance is shown by its tail in what the row has left,
        // so a card with one asks for room (the area's width caps it).
        Entry::Choice { label, detail, .. } => {
            let tail = if detail.is_empty() {
                0
            } else {
                cells(SEPARATOR) + detail.chars().count().min(PROVENANCE_TAIL_CELLS)
            };
            label.chars().count() + 14 + tail
        }
    }
}

/// The highlighted card's provenance wrapped under the rows: two cards
/// that share a name and a long path prefix stay apart.
fn card_footer(entries: &[Entry], cursor: usize, height: usize, width: usize) -> Vec<String> {
    match entries.get(cursor) {
        Some(Entry::Choice { detail, .. }) if !detail.is_empty() && height >= 9 => {
            let mut rows = wrap_cells(detail, "  ", "    ", width);
            rows.truncate(FOOTER_ROWS);
            rows
        }
        _ => Vec::new(),
    }
}

/// Rows under the list for the highlighted card's whole provenance.
const FOOTER_ROWS: usize = 3;
/// Between a row's label and its provenance tail.
const SEPARATOR: &str = " · ";
/// After the row of the card the fleet uses now.
const CURRENT: &str = "  (current)";
/// Cells of a provenance the popup asks room for on a row.
const PROVENANCE_TAIL_CELLS: usize = 40;
/// Fewest cells worth showing of a provenance tail on a row.
const MIN_DETAIL_CELLS: usize = 12;
