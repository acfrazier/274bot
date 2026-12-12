//! The Browse card rows: the card view data, the grouped Browse lines and
//! the wrapped detail rows the pane paints and click-maps. Kept apart from
//! the pane widget in [`super`].

use std::path::PathBuf;

use ratatui::style::Style;
#[cfg(feature = "js")]
use ratatui::style::{Color, Modifier};
use ratatui::text::{Line, Span};

use frontend_core::scripts::paths::resolve_category_order;
#[cfg(feature = "js")]
use frontend_core::scripts::CardStatus;
use frontend_core::scripts::{CardRuntime, CardSource, CompiledCardId, ScriptChoice};

use crate::text::{cells, wrap_cells};

use super::keys::{kind_badge, source_badge};

/// Display category for a card (empty registry category → Uncategorized).
pub fn card_category(card: &BrowseCard) -> String {
    if card.category.is_empty() {
        "Uncategorized".into()
    } else {
        card.category.clone()
    }
}

/// What a File or Catalog card has and a compiled card does not: the facts
/// frontend-core lists for it. Boxed, so a compiled row stays small.
#[derive(Debug, PartialEq, Eq)]
pub struct CardOrigin {
    /// The card's identity token: a File card's canonical path, a Catalog
    /// card's name.
    pub identity_id: String,
    /// The source file.
    pub path: Option<PathBuf>,
    /// `File: /path` or `Catalog: /path`.
    pub provenance: String,
    /// The selected-card detail rows, as frontend-core lists them.
    pub details: Vec<(&'static str, String)>,
}

/// Lightweight Browse row (no origin/js bytes). It carries the card's
/// identity token and provenance from frontend-core; selection, the selected
/// mark and Params key on [`Self::identity`], never on the display name.
#[derive(Debug, PartialEq, Eq)]
pub struct BrowseCard {
    /// The name the picker shows (a manifest card's manifest name).
    pub name: String,
    /// The identity, path, provenance and detail rows of a File or Catalog
    /// card; `None` for a compiled card, whose identity is its name.
    pub origin: Option<Box<CardOrigin>>,
    /// Another card shows the same name.
    pub shared_name: bool,
    pub description: String,
    pub category: String,
    pub tags: Vec<String>,
    pub kind: CardRuntime,
    pub source: CardSource,
    /// Whether the card matches the Browse filter (frontend-core decides).
    pub filter_match: bool,
    #[cfg(feature = "js")]
    pub status: Option<CardStatus>,
}

/// The selected-card detail rows, as frontend-core lists them.
fn origin_details(card: &frontend_core::scripts::BrowseCard<'_>) -> Vec<(&'static str, String)> {
    card.details()
        .rows()
        .map(|(label, value)| (label, value.to_owned()))
        .collect()
}

impl BrowseCard {
    /// The row for `card`; `shared_name` says another card shows its name.
    /// A compiled card carries no origin (its identity is its name), so a
    /// frame's refresh of the rows costs no more for it than the row's own
    /// text.
    pub fn from_core(card: frontend_core::scripts::BrowseCard<'_>, shared_name: bool) -> Self {
        let origin = if card.compiled_id().is_none() {
            Some(Box::new(CardOrigin {
                identity_id: card.identity_id(),
                path: card.path().map(std::path::Path::to_path_buf),
                provenance: card.provenance(),
                details: origin_details(&card),
            }))
        } else {
            None
        };
        Self {
            name: card.display_name().to_owned(),
            origin,
            shared_name,
            description: card.description().to_owned(),
            category: card.category().to_owned(),
            tags: card.tags().map_or_else(Vec::new, ToOwned::to_owned),
            kind: card.kind(),
            source: card.source(),
            #[cfg(feature = "js")]
            status: card.status(),
            filter_match: true,
        }
    }

    /// Whether this row is exactly what [`Self::from_core`] builds for a
    /// compiled `card`. A File or Catalog card's origin is formatted from
    /// its card each time, so such a row never counts as shown.
    pub fn shows(&self, card: frontend_core::scripts::BrowseCard<'_>, shared_name: bool) -> bool {
        #[cfg(feature = "js")]
        let no_status = self.status.is_none();
        #[cfg(not(feature = "js"))]
        let no_status = true;
        card.compiled_id().is_some()
            && self.origin.is_none()
            && no_status
            && self.tags.is_empty()
            && self.shared_name == shared_name
            && self.kind == card.kind()
            && self.source == card.source()
            && self.name == card.display_name()
            && self.description == card.description()
            && self.category == card.category()
    }

    /// The card's identity token: its origin's `identity_id`, or its name
    /// for a compiled card (whose id is its name).
    pub fn identity(&self) -> &str {
        self.origin
            .as_ref()
            .map_or(self.name.as_str(), |origin| origin.identity_id.as_str())
    }

    /// The source file of a File or Catalog card.
    pub fn path(&self) -> Option<&std::path::Path> {
        self.origin.as_ref()?.path.as_deref()
    }

    /// `File: /path`, `Catalog: /path`; empty for a compiled card.
    pub fn provenance(&self) -> &str {
        self.origin
            .as_ref()
            .map_or("", |origin| origin.provenance.as_str())
    }

    /// The selected-card detail rows; none for a compiled card.
    pub fn details(&self) -> &[(&'static str, String)] {
        self.origin
            .as_ref()
            .map_or(&[], |origin| origin.details.as_slice())
    }
}

/// The selection represented by a Browse card: its identity token, never its
/// display name.
pub fn card_selection(card: &BrowseCard) -> Option<ScriptChoice> {
    if card.kind == CardRuntime::Compiled {
        CompiledCardId::lookup(card.identity()).map(ScriptChoice::compiled)
    } else if card.kind == CardRuntime::Luau {
        Some(ScriptChoice::luau(card.identity()))
    } else {
        Some(ScriptChoice::loaded(card.source, card.identity()))
    }
}

impl<'a> From<frontend_core::scripts::BrowseCard<'a>> for BrowseCard {
    fn from(card: frontend_core::scripts::BrowseCard<'a>) -> Self {
        Self::from_core(card, false)
    }
}

/// Categories present on `cards`, first-seen order.
pub fn categories_present(cards: &[BrowseCard]) -> Vec<String> {
    let mut out = Vec::new();
    for card in cards {
        let cat = card_category(card);
        if !out.iter().any(|c| c == &cat) {
            out.push(cat);
        }
    }
    out
}

/// A Browse cursor stop: every row that can act. Headings are never stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowseStop {
    /// `[Import catalog…]`, listed while the catalog import is deferred.
    #[cfg(feature = "js")]
    Import,
    /// The card at this index of the Browse cards.
    Card(usize),
}

/// One logical line in the Browse list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowseLine {
    #[cfg(feature = "js")]
    ImportCatalog,
    Category(String),
    Card(usize),
    Empty,
    /// The Browse filter matches no card.
    NoMatch,
}

/// Build grouped Browse lines.
pub fn browse_lines(
    cards: &[BrowseCard],
    category_order: &[String],
    #[cfg(feature = "js")] catalog_deferred: bool,
) -> Vec<BrowseLine> {
    let mut lines = Vec::new();
    #[cfg(feature = "js")]
    if catalog_deferred {
        lines.push(BrowseLine::ImportCatalog);
    }
    if cards.is_empty() {
        lines.push(BrowseLine::Empty);
        return lines;
    }
    let present = categories_present(cards);
    let order = resolve_category_order(category_order, &present);
    for cat in order {
        let mut any = false;
        for (idx, card) in cards.iter().enumerate() {
            if card_category(card) != cat {
                continue;
            }
            if !any {
                lines.push(BrowseLine::Category(cat.clone()));
                any = true;
            }
            lines.push(BrowseLine::Card(idx));
        }
    }
    lines
}

/// `lines` limited to the cards that match the Browse filter
/// ([`BrowseCard::filter_match`]), without the heading of a category left
/// empty. A filter that matches no card leaves [`BrowseLine::NoMatch`].
pub fn retain_matching(lines: Vec<BrowseLine>, cards: &[BrowseCard]) -> Vec<BrowseLine> {
    let mut out = Vec::with_capacity(lines.len());
    let mut heading = None;
    let mut shown = 0usize;
    for line in lines {
        match line {
            BrowseLine::Category(category) => heading = Some(BrowseLine::Category(category)),
            BrowseLine::Card(idx) if cards.get(idx).is_some_and(|card| card.filter_match) => {
                out.extend(heading.take());
                out.push(BrowseLine::Card(idx));
                shown += 1;
            }
            BrowseLine::Card(_) => {}
            other => out.push(other),
        }
    }
    if shown == 0 && !cards.is_empty() {
        out.push(BrowseLine::NoMatch);
    }
    out
}

/// The detail-row style: a card whose status blocks start is drawn dim.
#[cfg(feature = "js")]
fn card_style(card: &BrowseCard) -> Style {
    if card.status.as_ref().is_some_and(CardStatus::blocks_start) {
        Style::default()
            .fg(Color::DarkGray)
            .add_modifier(Modifier::DIM)
    } else {
        Style::default()
    }
}

#[cfg(not(feature = "js"))]
fn card_style(_card: &BrowseCard) -> Style {
    Style::default()
}

/// The cursor and pick marks that start a Browse row: `>` where the cursor
/// is, `✓` on the current pick.
pub const MARKS_CELLS: usize = 4;

/// How a Browse row stands: under the cursor, and/or the current pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RowState {
    pub cursor: bool,
    pub picked: bool,
}

pub(super) fn row_marks(state: RowState) -> String {
    format!(
        "{}{}",
        if state.cursor { "> " } else { "  " },
        if state.picked { "✓ " } else { "  " }
    )
}

fn card_title_line(card: &BrowseCard, state: RowState, style: Style) -> Line<'static> {
    let style = if state.cursor {
        style.add_modifier(ratatui::style::Modifier::REVERSED)
    } else {
        style
    };
    Line::from(Span::styled(
        format!(
            "{}{}  [{}] [{}]",
            row_marks(state),
            card.name,
            kind_badge(card.kind),
            source_badge(card.source)
        ),
        style,
    ))
}

/// The description, category and tag rows.
fn push_body_lines(card: &BrowseCard, out: &mut Vec<Line<'static>>, style: Style) {
    if !card.description.is_empty() {
        out.push(Line::from(Span::styled(
            format!("    {}", card.description),
            style,
        )));
    }
    out.push(Line::from(Span::styled(
        format!("    category: {}", card_category(card)),
        style,
    )));
    if !card.tags.is_empty() {
        out.push(Line::from(Span::styled(
            format!("    tags: {}", card.tags.join(", ")),
            style,
        )));
    }
}

#[cfg(feature = "js")]
fn push_status_line(card: &BrowseCard, out: &mut Vec<Line<'static>>) {
    let Some(status) = &card.status else {
        return;
    };
    let color = if status.is_error() {
        Color::Red
    } else if status.is_verified() {
        Color::Green
    } else {
        Color::Yellow
    };
    out.push(Line::from(Span::styled(
        format!("    {}", status.line()),
        Style::default().fg(color),
    )));
}

/// The selected card's detail rows, else the provenance of a card that
/// shares its display name with another.
fn push_selection_lines(
    card: &BrowseCard,
    selected: bool,
    out: &mut Vec<Line<'static>>,
    style: Style,
) {
    if selected {
        for (label, value) in card.details() {
            out.push(Line::from(Span::styled(
                format!("    {label}: {value}"),
                style,
            )));
        }
    } else if card.shared_name && !card.provenance().is_empty() {
        out.push(Line::from(Span::styled(
            format!("    {}", card.provenance()),
            style,
        )));
    }
}

/// Logical rows for one card: its title line, then the description,
/// category, tags and status. A card that shares its display name with
/// another shows its provenance, so the pair can be told apart; the card
/// under the cursor shows every detail row (source, path, version, author,
/// API family, declared capabilities). Rows are not wrapped here; see
/// [`card_rows`].
pub fn card_detail_lines(card: &BrowseCard, state: RowState) -> Vec<Line<'static>> {
    let style = card_style(card);
    let mut out = vec![card_title_line(card, state, style)];
    push_body_lines(card, &mut out, style);
    #[cfg(feature = "js")]
    push_status_line(card, &mut out);
    push_selection_lines(card, state.cursor, &mut out, style);
    out
}

/// One detail row wrapped to `width` cells: a row that fits stays as it
/// is, a long one wraps under its marks or indent. `title` is the card's
/// first row, which starts with the cursor and pick marks.
fn wrapped_row(line: Line<'static>, width: usize, title: bool) -> Vec<Line<'static>> {
    let text: String = line
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect();
    if cells(&text) <= width {
        return vec![line];
    }
    let style = line
        .spans
        .first()
        .map(|span| span.style)
        .unwrap_or_default();
    let (first, body) = if title {
        let marks: String = text.chars().take(MARKS_CELLS).collect();
        let body = text[marks.len()..].to_owned();
        (marks, body)
    } else {
        let indent = " ".repeat(text.len() - text.trim_start().len());
        (indent, text.trim_start().to_owned())
    };
    wrap_cells(&body, &first, "    ", width)
        .into_iter()
        .map(|row| Line::from(Span::styled(row, style)))
        .collect()
}

/// [`card_detail_lines`] wrapped to `width` cells, so every row is at most
/// as wide as the pane and the row count is exact: the paint, the click
/// map and the scroll bounds agree. A long description, tag list or path
/// wraps under a four-cell indent; nothing is cut.
pub fn card_rows(card: &BrowseCard, state: RowState, width: u16) -> Vec<Line<'static>> {
    let width = usize::from(width);
    let mut rows = Vec::new();
    for (index, line) in card_detail_lines(card, state).into_iter().enumerate() {
        rows.extend(wrapped_row(line, width, index == 0));
    }
    rows
}

/// True when `root/src/bot/scripts/index.ts` exists.
#[cfg(feature = "js")]
pub fn rs2b0t_root_has_index(root: &std::path::Path) -> bool {
    frontend_core::scripts::paths::registry_index_path(root).is_file()
}

#[cfg(all(test, feature = "luau", feature = "neural-combat"))]
#[path = "cards_tests.rs"]
mod tests;
