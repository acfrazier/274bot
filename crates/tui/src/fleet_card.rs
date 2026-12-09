//! The fleet-card picker: the Browse list in fleet-card mode, one of the
//! list pickers ([`crate::picker`]). Its entries are "Each bot's own card",
//! "Focused bot's card" and then every Browse card, grouped by category as
//! the Script tab's Browse is. The cursor `>` moves without picking; `✓`
//! marks the card the fleet uses now. Enter pins the cursor's entry as the
//! card the fleet actions use; Esc leaves the card as it was. Picking
//! changes nothing else: not the Script tab's Browse pick, not the profile
//! form, not a run.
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
use crate::picker::{ListCursor, Row, MARK_CELLS};
use crate::script_shape::{browse_lines, kind_badge, source_badge, BrowseCard, BrowseLine};
use crate::text::wrap_cells;

/// The picker overlay: its rows, what each row picks, the cursor and the
/// first drawn row.
#[derive(Debug, PartialEq, Eq)]
pub struct CardPicker {
    rows: Vec<Row>,
    /// The card each row picks; `None` for a heading.
    cards: Vec<Option<FleetCard>>,
    /// The provenance of a card that shares its name; empty otherwise.
    details: Vec<String>,
    list: ListCursor,
}

impl CardPicker {
    /// The picker over `app`'s Browse cards, with the cursor on the card
    /// the fleet uses now.
    pub fn open(app: &TuiApp) -> Self {
        let now = app.fleet_model.card();
        let mut picker = Self {
            rows: Vec::new(),
            cards: Vec::new(),
            details: Vec::new(),
            list: ListCursor::default(),
        };
        picker.push_choice(OWN_CARD_LABEL.to_owned(), FleetCard::OWN, now.is_own(), "");
        picker.push_choice(
            FOCUSED_CARD_LABEL.to_owned(),
            FleetCard::FOCUSED,
            now.is_focused(),
            "",
        );
        #[cfg(feature = "js")]
        let lines = browse_lines(&app.script_cards, &app.script_category_order, false);
        #[cfg(not(feature = "js"))]
        let lines = browse_lines(&app.script_cards, &app.script_category_order);
        for line in lines {
            match line {
                BrowseLine::Category(name) => {
                    picker.rows.push(Row::heading(name));
                    picker.cards.push(None);
                    picker.details.push(String::new());
                }
                BrowseLine::Card(index) => {
                    let (Some(card), Some(choice)) = (
                        app.script_cards.get(index),
                        app.script_card_choices.get(index),
                    ) else {
                        continue;
                    };
                    let label = card_label(card);
                    let pinned = FleetCard::pinned(choice.duplicate());
                    let current = *now == pinned;
                    let detail = if card.shared_name {
                        card.provenance()
                    } else {
                        ""
                    };
                    picker.push_choice(label, pinned, current, detail);
                }
                #[cfg(feature = "js")]
                BrowseLine::ImportCatalog => {}
                BrowseLine::Empty | BrowseLine::NoMatch => {}
            }
        }
        picker.list = ListCursor::on_pick(&picker.rows);
        picker
    }

    fn push_choice(&mut self, label: String, card: FleetCard, current: bool, detail: &str) {
        self.rows.push(Row::stop(label).picked(current));
        self.cards.push(Some(card));
        self.details.push(detail.to_owned());
    }

    /// Move the cursor `delta` cards (headings are skipped; the ends stop
    /// it).
    pub fn step(&mut self, delta: isize) {
        self.list.step(&self.rows, delta, false);
    }

    /// Put the cursor on the first or the last card.
    pub fn jump(&mut self, last: bool) {
        self.list.jump(&self.rows, last);
    }

    /// Put the cursor on row `index` if it is a card.
    pub fn select(&mut self, index: usize) {
        self.list.put_on(&self.rows, index);
    }

    /// The card of row `index`, if it is a card.
    pub fn card_at(&self, index: usize) -> Option<FleetCard> {
        self.cards.get(index)?.as_ref().map(FleetCard::duplicate)
    }

    /// The cursor row's card.
    pub fn highlighted(&self) -> Option<FleetCard> {
        self.card_at(self.list.cursor)
    }

    /// The row under the cursor.
    pub fn cursor(&self) -> usize {
        self.list.cursor
    }

    /// Draw the picker over `area`; returns its rectangle and the drawn
    /// card rows (their rectangle and row index) for mouse hits.
    pub fn render(&mut self, area: Rect, buf: &mut Buffer) -> (Rect, Vec<(Rect, usize)>) {
        let popup = self.popup_rect(area);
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
            "The fleet actions use this card (✓). Nothing else changes.",
            usize::from(inner.width),
            dim,
        );
        let footer = self.footer(usize::from(inner.height), usize::from(inner.width));
        let rows_h = inner.height - 1 - footer.len().min(usize::from(inner.height - 1)) as u16;
        let list = Rect::new(inner.x, inner.y + 1, inner.width, rows_h);
        self.list.draw(&self.rows, list, buf, &mut hits);
        for (line, row) in footer.iter().enumerate() {
            let y = inner.y + inner.height - (footer.len() - line) as u16;
            buf.set_stringn(inner.x, y, row, usize::from(inner.width), dim);
        }
        (popup, hits)
    }

    /// The picker's centred rect: the widest row asks for the room, the
    /// area caps it.
    fn popup_rect(&self, area: Rect) -> Rect {
        let longest = self
            .rows
            .iter()
            .map(|row| row.text.chars().count() + MARK_CELLS)
            .max()
            .unwrap_or(0);
        let width = u16::try_from(longest.max(40))
            .unwrap_or(u16::MAX)
            .min(area.width.saturating_sub(4).max(20))
            .min(area.width);
        let footer_rows = if self.details.iter().any(|detail| !detail.is_empty()) {
            FOOTER_ROWS
        } else {
            0
        };
        let height = u16::try_from(self.rows.len() + 3 + footer_rows)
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

    /// The cursor card's provenance wrapped under the rows: two cards that
    /// share a name and a long path prefix stay apart.
    fn footer(&self, height: usize, width: usize) -> Vec<String> {
        match self.details.get(self.list.cursor) {
            Some(detail) if !detail.is_empty() && height >= 9 => {
                let mut rows = wrap_cells(detail, "  ", "    ", width);
                rows.truncate(FOOTER_ROWS);
                rows
            }
            _ => Vec::new(),
        }
    }
}

/// A card's row: its name and badges, and why it cannot start when it
/// cannot.
fn card_label(card: &BrowseCard) -> String {
    let label = format!(
        "{}  [{}] [{}]",
        card.name,
        kind_badge(card.kind),
        source_badge(card.source)
    );
    #[cfg(feature = "js")]
    if card
        .status
        .as_ref()
        .is_some_and(|status| status.blocks_start())
    {
        return format!("{label} (unavailable)");
    }
    label
}

/// Rows under the list for the cursor card's whole provenance.
const FOOTER_ROWS: usize = 3;
