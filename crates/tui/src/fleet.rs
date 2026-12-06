//! Fleet table: every profile the operator can load (the loaded bots and
//! the vault profiles that are not loaded), a keyboard cursor, explicit row
//! marks (checkboxes, "marked N") and a filter. The rows, marks, filter and
//! shown order live in the core `FleetModel`; this module keeps only the
//! presentation: the cursor, the scroll window and the edit flag. Moving the
//! cursor never changes the selected bot (the core `select`); Enter or a
//! click on a loaded row does. Rows are drawn only for the visible window,
//! so a 1,000-profile fleet costs O(window) per frame and nothing at all
//! while headless.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use std::collections::HashSet;
use std::fmt::Write as _;

use frontend_core::views::{run_state_label, FleetRow};
use frontend_core::{
    state_label, FleetModel, FleetOrder, Placement, ProfileIdentity, ReorderOp, OWN_CARD_LABEL,
};

use crate::layout::SizeClass;
use crate::text::put;

/// One edit of the fleet filter field. The field reports it; the dispatcher
/// stages it on the core-owned filter text and commits it
/// (`SetFleetFilter`), so the shown rows follow the text as it is typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterEdit {
    /// Type a character.
    Push(char),
    /// Delete the last character.
    Pop,
    /// Clear the text.
    Clear,
}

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
struct HeaderSegment {
    part: HeaderPart,
    line: u16,
    x: u16,
    width: u16,
}

/// The fleet header and what it was built from.
#[derive(Debug, Default)]
struct Header {
    /// The wrapped rows.
    lines: Vec<String>,
    /// The cells of the clickable parts.
    segments: Vec<HeaderSegment>,
    card: String,
    order: Option<FleetOrder>,
    marked: usize,
    width: usize,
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
fn wrap_header(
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

/// The order after `order` in the Sort choices, wrapping at the end.
pub fn next_order(order: FleetOrder) -> FleetOrder {
    let choices = FleetOrder::CHOICES;
    let at = choices.iter().position(|&choice| choice == order);
    choices[at.map_or(0, |at| (at + 1) % choices.len())]
}

/// Renderer-local fleet state: presentation only. The rows, marks, filter
/// and shown order are the core `FleetModel`'s; the cursor is a position in
/// its shown rows that follows its profile (by identity) when the rows or
/// the filter change.
#[derive(Debug, Default)]
pub struct FleetState {
    /// Cursor position in the shown (filtered) rows.
    pub cursor: usize,
    /// First shown row of the drawn window.
    pub scroll: usize,
    /// The filter line is being edited.
    pub editing: bool,
    /// The profile under the cursor, so a filter or membership change keeps
    /// the cursor on the same profile while it is still shown.
    cursor_identity: Option<ProfileIdentity>,
    /// The model generation the cursor was last fitted to.
    synced: Option<u64>,
    /// The cached header line and the inputs it was built from.
    header: Header,
}

impl FleetState {
    /// The header lines: `card: <card> · sort: <order> · N marked`,
    /// wrapped to `width` cells. They are rebuilt only when the card
    /// label, the order, the marked count or the width changed since the
    /// last draw, so a steady draw allocates nothing.
    fn header(&mut self, model: &FleetModel, width: usize) -> &[String] {
        let order = model.order();
        let marked = model.counts().marked();
        // Before the first per-loop `sync_card_label` the card is the
        // default one.
        let card = match model.card_label() {
            "" => OWN_CARD_LABEL,
            label => label,
        };
        let header = &mut self.header;
        if header.order != Some(order)
            || header.marked != marked
            || header.width != width
            || header.card != card
        {
            header.order = Some(order);
            header.marked = marked;
            header.width = width;
            header.card.clear();
            header.card.push_str(card);
            wrap_header(
                [
                    format!("card: {card}"),
                    format!("sort: {}", order.label()),
                    format!("{marked} marked"),
                ],
                width,
                &mut header.lines,
                &mut header.segments,
            );
        }
        &header.lines
    }

    /// The cells of the clickable header parts, from the last
    /// [`Self::header`] call.
    fn header_segments(&self) -> &[HeaderSegment] {
        &self.header.segments
    }

    /// Fit the cursor to `model`'s shown rows: keep it on the same profile
    /// when that is still shown, else clamp it. Does nothing while the model
    /// has not moved since the last call.
    pub fn sync(&mut self, model: &FleetModel) {
        if self.synced == Some(model.generation()) {
            return;
        }
        self.synced = Some(model.generation());
        if let Some(identity) = self.cursor_identity {
            if let Some(pos) = model
                .shown()
                .iter()
                .position(|&index| model.identity(index) == Some(identity))
            {
                self.cursor = pos;
            }
        }
        self.cursor = self.cursor.min(model.shown().len().saturating_sub(1));
        self.remember_cursor(model);
    }

    fn remember_cursor(&mut self, model: &FleetModel) {
        self.cursor_identity = model
            .shown()
            .get(self.cursor)
            .and_then(|&index| model.identity(index));
    }

    /// The universe row index under the cursor.
    pub fn cursor_row(&self, model: &FleetModel) -> Option<usize> {
        model.shown().get(self.cursor).copied()
    }

    /// Move the cursor by `delta` shown rows (clamped).
    pub fn move_cursor(&mut self, delta: isize, model: &FleetModel) {
        if model.shown().is_empty() {
            return;
        }
        let last = model.shown().len() - 1;
        self.cursor = self.cursor.saturating_add_signed(delta).min(last);
        self.remember_cursor(model);
    }

    pub fn cursor_to(&mut self, position: usize, model: &FleetModel) {
        if model.shown().is_empty() {
            return;
        }
        self.cursor = position.min(model.shown().len() - 1);
        self.remember_cursor(model);
    }

    /// The reorder that moves the cursor's profile one shown row up
    /// (`delta < 0`, lands before that row) or down (`delta > 0`, lands
    /// after it). `None` at the first or last shown row, or with no cursor
    /// row. The target is a shown row; hidden rows keep their place in the
    /// saved order (the core resolves that).
    pub fn reorder_step(&self, model: &FleetModel, delta: isize) -> Option<ReorderOp> {
        let shown = model.shown();
        let moving = model.identity(*shown.get(self.cursor)?)?;
        let neighbour = self.cursor.checked_add_signed(delta)?;
        let target = model.identity(*shown.get(neighbour)?)?;
        Some(ReorderOp::Move {
            moving,
            to: if delta < 0 {
                Placement::Before(target)
            } else {
                Placement::After(target)
            },
        })
    }

    /// Keep the cursor inside a window of `rows` lines over `shown` rows.
    fn scroll_into_view(&mut self, rows: usize, shown: usize) {
        if rows == 0 {
            return;
        }
        if self.cursor < self.scroll {
            self.scroll = self.cursor;
        } else if self.cursor >= self.scroll + rows {
            self.scroll = self.cursor + 1 - rows;
        }
        self.scroll = self.scroll.min(shown.saturating_sub(rows));
    }
}

/// The `SetMark` request that flips universe row `index`'s mark: the
/// profile's name and the value its mark takes. Any row (loaded or not) can
/// be marked.
pub fn toggled_mark(model: &FleetModel, index: usize) -> Option<(String, bool)> {
    let row = model.rows().get(index)?;
    Some((row.name().to_owned(), !model.is_marked(index)))
}

/// The table widget over the core's fleet model: its shown rows, loaded
/// and not. `selected` is the focused bot's identity (it gets the `*`
/// marker; an unloaded row is never focused); `keys` is whether the fleet
/// pane has keyboard focus (the cursor row is drawn reversed only then, so
/// the operator sees where keys go).
pub struct FleetTable<'a> {
    pub model: &'a FleetModel,
    pub restart_badges: &'a HashSet<ProfileIdentity>,
    pub state: &'a mut FleetState,
    pub selected: Option<ProfileIdentity>,
    pub keys: bool,
    pub class: SizeClass,
    /// Receives the cells of the clickable header parts. The caller clears
    /// it before the draw; a steady draw reuses its capacity.
    pub header_parts: &'a mut Vec<(Rect, HeaderPart)>,
}

/// What the table drew: its row area and the shown-row position on its
/// first line (mouse hits map back through these).
#[derive(Debug, Clone, Copy, Default)]
pub struct FleetHits {
    pub rows: Rect,
    pub first: usize,
}

/// Row prefix: `[x]` selection box, ` >` cursor, `*` selected bot.
pub const MARK_COLUMNS: u16 = 3;
const PREFIX: u16 = 6;
const WORLD: usize = 4;
const STATE: usize = 11;
const QUEUE: usize = 7;
/// Widest script state (`starting`, `stopping`).
const SCRIPT: usize = 8;

/// Append `text` cut or padded to exactly `width` columns. A cut name ends
/// in `~` so it is never mistaken for the whole identity.
fn push_fitted(out: &mut String, text: &str, width: usize) {
    let count = text.chars().count();
    if count <= width {
        out.push_str(text);
        out.extend(std::iter::repeat_n(' ', width - count));
    } else if width > 0 {
        out.extend(text.chars().take(width - 1));
        out.push('~');
    }
}

/// The frame context the fleet table draws into: pane, buffer, style and
/// the scratch cell the draw steps share.
struct FleetFrame<'a> {
    area: Rect,
    buf: &'a mut Buffer,
    dim: Style,
    right: u16,
    bottom: u16,
    cell: &'a mut String,
}

/// What one drawn fleet row needs beyond the model and state.
struct RowDraw<'a> {
    selected: Option<ProfileIdentity>,
    restart_badges: &'a HashSet<ProfileIdentity>,
    keys: bool,
    wide: bool,
    name_w: usize,
}

/// How a drawn row reads: loaded or not, under the cursor, the selected bot.
#[derive(Clone, Copy)]
struct RowFlags {
    loaded: bool,
    cursor: bool,
    selected: bool,
}

impl FleetTable<'_> {
    /// Draw into `area` (the pane's inner rect): the card / sort / marks
    /// header, the filter line while a filter is set or edited, the column
    /// header, the visible rows, then the count line. `reserve` rows at the
    /// bottom stay free for the caller's buttons.
    pub fn render(self, area: Rect, buf: &mut Buffer, reserve: u16) -> FleetHits {
        let Self {
            model,
            state,
            selected,
            restart_badges,
            keys,
            class,
            header_parts,
        } = self;
        state.sync(model);
        if area.height == 0 || area.width < 12 {
            return FleetHits::default();
        }
        let mut cell = String::with_capacity(usize::from(area.width) + 8);
        let mut frame = FleetFrame {
            area,
            buf,
            dim: Style::default().add_modifier(Modifier::DIM),
            right: area.x + area.width,
            bottom: area.y + area.height,
            cell: &mut cell,
        };
        let mut y = header_lines(state, model, &mut frame, header_parts);
        y = filter_line(state, model, &mut frame, y);
        let wide = class == SizeClass::Large;
        let name_w = name_width(usize::from(area.width), wide);
        y = column_header(&mut frame, y, wide, name_w);
        let rows_h = frame.bottom.saturating_sub(y).saturating_sub(1 + reserve);
        state.scroll_into_view(usize::from(rows_h), model.shown().len());
        let rows = Rect::new(area.x, y, area.width, rows_h);
        empty_notice(&mut frame, model, rows);
        let paint = RowDraw {
            selected,
            restart_badges,
            keys,
            wide,
            name_w,
        };
        row_lines(model, state, &paint, &mut frame, rows);
        count_line(&mut frame, model, paint.selected, rows);
        FleetHits {
            rows,
            first: state.scroll,
        }
    }
}

/// Draw the header lines and record the clickable parts' rects; returns
/// the row below the header.
fn header_lines(
    state: &mut FleetState,
    model: &FleetModel,
    frame: &mut FleetFrame<'_>,
    header_parts: &mut Vec<(Rect, HeaderPart)>,
) -> u16 {
    let mut y = frame.area.y;
    for line in state.header(model, usize::from(frame.area.width)) {
        if y >= frame.bottom {
            break;
        }
        let mut x = frame.area.x;
        put(frame.buf, &mut x, y, frame.right, line, frame.dim);
        y += 1;
    }
    for segment in state.header_segments() {
        let line_y = frame.area.y.saturating_add(segment.line);
        if line_y < y {
            header_parts.push((
                Rect::new(
                    frame.area.x + segment.x.min(frame.area.width),
                    line_y,
                    segment
                        .width
                        .min(frame.area.width.saturating_sub(segment.x)),
                    1,
                ),
                segment.part,
            ));
        }
    }
    y
}

/// Draw the filter line while a filter is set or edited; returns the row
/// below it.
fn filter_line(state: &FleetState, model: &FleetModel, frame: &mut FleetFrame<'_>, y: u16) -> u16 {
    let filter = model.filter();
    if !state.editing && filter.text().is_empty() {
        return y;
    }
    let mut x = frame.area.x;
    put(frame.buf, &mut x, y, frame.right, "/filter: ", frame.dim);
    // The field shows what is typed while it is edited, the
    // applied filter otherwise.
    let line = if state.editing {
        filter.staged()
    } else {
        filter.text()
    };
    put(frame.buf, &mut x, y, frame.right, line, Style::default());
    if state.editing {
        put(
            frame.buf,
            &mut x,
            y,
            frame.right,
            "_",
            Style::default().add_modifier(Modifier::BOLD),
        );
    }
    y + 1
}

/// The name column's width: the pane's cells minus the fixed columns.
fn name_width(pane_w: usize, wide: bool) -> usize {
    let fixed =
        usize::from(PREFIX) + 1 + WORLD + 1 + STATE + if wide { 1 + QUEUE + 1 + SCRIPT } else { 0 };
    pane_w.saturating_sub(fixed).max(4)
}

/// Draw the column header when a row is left; returns the row below it.
fn column_header(frame: &mut FleetFrame<'_>, y: u16, wide: bool, name_w: usize) -> u16 {
    if y >= frame.bottom {
        return y;
    }
    frame.cell.push_str("sel   ");
    push_fitted(frame.cell, "name", name_w);
    frame.cell.push(' ');
    push_fitted(frame.cell, "wrld", WORLD);
    frame.cell.push(' ');
    push_fitted(frame.cell, "state", STATE);
    if wide {
        frame.cell.push(' ');
        push_fitted(frame.cell, "queue", QUEUE);
        frame.cell.push_str(" script");
    }
    let mut x = frame.area.x;
    put(frame.buf, &mut x, y, frame.right, frame.cell, frame.dim);
    y + 1
}

/// The empty-fleet notices over the row area.
fn empty_notice(frame: &mut FleetFrame<'_>, model: &FleetModel, rows: Rect) {
    if rows.height == 0 {
        return;
    }
    let text = if model.rows().is_empty() {
        "no profiles: press N to add one"
    } else if model.shown().is_empty() {
        "no profile matches (Esc clears the filter)"
    } else {
        return;
    };
    let mut x = frame.area.x;
    put(frame.buf, &mut x, rows.y, frame.right, text, frame.dim);
}

/// Draw the visible rows, newest window first, into the row area.
fn row_lines(
    model: &FleetModel,
    state: &FleetState,
    paint: &RowDraw<'_>,
    frame: &mut FleetFrame<'_>,
    rows: Rect,
) {
    for line in 0..rows.height {
        let position = state.scroll + usize::from(line);
        let Some(&index) = model.shown().get(position) else {
            break;
        };
        let row = &model.rows()[index];
        let identity = model.identities()[index];
        let is_loaded = row.loaded();
        let flags = RowFlags {
            loaded: is_loaded,
            cursor: position == state.cursor,
            selected: is_loaded && paint.selected == Some(identity),
        };
        let style = row_style(paint, flags);
        frame.cell.clear();
        row_marks(frame.cell, model, index, flags);
        row_name(frame.cell, paint, row, identity);
        row_world(frame.cell, row, is_loaded);
        push_fitted(frame.cell, state_label(Some(row)), STATE);
        if paint.wide {
            row_queue(frame.cell, row, is_loaded);
        }
        if flags.cursor && paint.keys {
            let used = frame.cell.chars().count();
            frame.cell.extend(std::iter::repeat_n(
                ' ',
                usize::from(frame.area.width).saturating_sub(used),
            ));
        }
        let mut x = frame.area.x;
        put(
            frame.buf,
            &mut x,
            rows.y + line,
            frame.right,
            frame.cell,
            style,
        );
    }
}

/// A row's style: dim unloaded, bold selected, reversed cursor with keys.
fn row_style(paint: &RowDraw<'_>, flags: RowFlags) -> Style {
    let mut style = Style::default();
    if !flags.loaded {
        style = style.add_modifier(Modifier::DIM);
    }
    if flags.selected {
        style = style.add_modifier(Modifier::BOLD);
    }
    if flags.cursor && paint.keys {
        style = style.add_modifier(Modifier::REVERSED);
    }
    style
}

/// The row's mark columns: `[x]` / `[ ]`, the cursor `>` and the `*`.
fn row_marks(cell: &mut String, model: &FleetModel, index: usize, flags: RowFlags) {
    cell.push_str(if model.is_marked(index) { "[x]" } else { "[ ]" });
    cell.push_str(if flags.cursor { " >" } else { "  " });
    cell.push(if flags.selected { '*' } else { ' ' });
}

/// The row's name column, with the restart badge's `!` when needed.
fn row_name(cell: &mut String, paint: &RowDraw<'_>, row: &FleetRow, identity: ProfileIdentity) {
    let restart_required = paint.restart_badges.contains(&identity);
    push_fitted(
        cell,
        row.name(),
        paint.name_w.saturating_sub(usize::from(restart_required)),
    );
    if restart_required {
        cell.push('!');
    }
    cell.push(' ');
}

/// The row's world column: `wN`, `loc` local, `-` unloaded.
fn row_world(cell: &mut String, row: &FleetRow, loaded: bool) {
    let world_at = cell.len();
    match row.world() {
        _ if !loaded => cell.push('-'),
        Some(world) => {
            let _ = write!(cell, "w{world}");
        }
        None => cell.push_str("loc"),
    }
    let world_len = cell.len() - world_at;
    cell.extend(std::iter::repeat_n(' ', WORLD.saturating_sub(world_len)));
    cell.push(' ');
}

/// The row's queue and script columns (the wide panes only).
fn row_queue(cell: &mut String, row: &FleetRow, loaded: bool) {
    cell.push(' ');
    let queue_at = cell.len();
    match row.queue() {
        Some(place) if loaded => {
            let _ = write!(cell, "{}/{}", place.position, place.total);
        }
        _ => cell.push('-'),
    }
    let queue_len = cell.len() - queue_at;
    cell.extend(std::iter::repeat_n(' ', QUEUE.saturating_sub(queue_len)));
    cell.push(' ');
    cell.push_str(if loaded {
        run_state_label(row.script())
    } else {
        "-"
    });
}

/// The count line under the rows: shown / total, marked and the focused
/// bot's name when it fits.
fn count_line(
    frame: &mut FleetFrame<'_>,
    model: &FleetModel,
    selected: Option<ProfileIdentity>,
    rows: Rect,
) {
    let count_y = rows.y + rows.height;
    if count_y >= frame.bottom {
        return;
    }
    frame.cell.clear();
    let counts = model.counts();
    let _ = write!(
        frame.cell,
        "{}/{} shown · marked {}",
        counts.shown(),
        counts.rows(),
        counts.marked()
    );
    if counts.hidden_marked() > 0 {
        let _ = write!(frame.cell, " ({} not shown)", counts.hidden_marked());
    }
    // The focused bot also heads the detail pane; name it here only
    // when it fits whole.
    if let Some(row) = selected
        .and_then(|identity| model.index_of(identity))
        .map(|index| &model.rows()[index])
    {
        let name = row.name();
        if frame.cell.chars().count() + 7 + name.chars().count() <= usize::from(frame.area.width) {
            let _ = write!(frame.cell, " · BOT {name}");
        }
    }
    let mut x = frame.area.x;
    put(
        frame.buf,
        &mut x,
        count_y,
        frame.right,
        frame.cell,
        frame.dim,
    );
}
