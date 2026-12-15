//! The script pane's view data: the prefix lines above the picker, the
//! start-zone disclosure lines, the Browse content lines and the vertical
//! scroll bounds. Kept apart from the pane's state and click map in
//! [`super`].

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders};

use frontend_core::scripts::QuesterStartZoneScope;
use frontend_core::views::{script_status_label, script_status_reason, script_status_rows};

use super::cards::{card_rows, BrowseLine};
#[cfg(feature = "js")]
use super::cards::{BrowseStop, RowState};
use super::keys::{failures_label, push_button};
use super::{wrapped_line_count, ScriptPane};

impl<'a> ScriptPane<'a> {
    /// Where the park reason's row sits in `area` when it is cut (a click
    /// there opens the whole text), `None` when the pane shows it whole or
    /// shows no reason.
    pub fn reason_hit(&self, area: Rect) -> Option<Rect> {
        if !self.bulk_row_shown() {
            return None;
        }
        let reason = script_status_reason(self.native_status?)?;
        if !reason.is_cut() {
            return None;
        }
        let inner = Block::default().borders(Borders::ALL).inner(area);
        let lines = self.prefix_lines(inner.width);
        let before = wrapped_line_count(&lines[..3], inner.width);
        let y = inner.y.checked_add(u16::try_from(before).ok()?)?;
        (y < inner.bottom()).then(|| Rect::new(inner.x, y, inner.width, 1))
    }

    /// The lines above the picker or disclosure, for an inner width of
    /// `width` cells (the park reason is cut to one row of it).
    pub(super) fn prefix_lines(&self, width: u16) -> Vec<Line<'a>> {
        let state = script_status_label(self.state, self.native_status);
        let selection = self.selection_label();
        let mut buttons = String::new();
        for label in self.main_buttons() {
            push_button(&mut buttons, label);
        }
        let mut lines = vec![
            Line::from(format!("script: {state}   sel: {selection}")),
            Line::from(buttons),
        ];
        self.push_bulk_lines(width, &mut lines);
        if let Some(reason) = self.walk_risk {
            lines.push(Line::from(format!("Walk risk: {reason}")));
        }
        #[cfg(any(feature = "js", feature = "luau"))]
        if self.load_open {
            lines.push(Line::from("load: browse for script files"));
        }
        if self.quester_pane_shown() {
            self.push_quester_lines(&mut lines);
        }
        lines
    }

    /// Questionable-style compact Quester status pane for the focused account.
    fn push_quester_lines(&self, lines: &mut Vec<Line<'a>>) {
        let Some(live) = self.quester_live else {
            lines.push(Line::from("Quester: idle (configure queue via [Params])"));
            return;
        };
        let bold = Style::default().add_modifier(ratatui::style::Modifier::BOLD);
        let dim = Style::default().add_modifier(ratatui::style::Modifier::DIM);
        push_quester_header(live, bold, lines);
        push_quester_details(live, bold, dim, lines);
    }

    /// The bulk row and the park reason and status rows under it.
    fn push_bulk_lines(&self, width: u16, lines: &mut Vec<Line<'a>>) {
        if !self.bulk_row_shown() {
            return;
        }
        let mut row = String::new();
        if self.params_available {
            push_button(&mut row, "Params");
        }
        for label in self.bulk_buttons() {
            push_button(&mut row, label);
        }
        if self.failure_count > 0 {
            push_button(&mut row, &failures_label(self.failure_count));
        }
        lines.push(Line::from(row));
        self.push_status_lines(width, lines);
    }

    /// The cut park reason (one row, then the cells left; the whole text
    /// is one click away) and the status rows.
    fn push_status_lines(&self, width: u16, lines: &mut Vec<Line<'a>>) {
        let Some(status) = self.native_status else {
            return;
        };
        if let Some(reason) = script_status_reason(status) {
            lines.push(Line::from(
                crate::text::ellipsize(&reason.as_str(), usize::from(width)).into_owned(),
            ));
        }
        for (label, value) in script_status_rows(status) {
            lines.push(Line::from(format!("{label}: {value}")));
        }
    }

    /// The start-zone scope and zone rows of the disclosure.
    pub(super) fn start_zone_lines(&self) -> Vec<Line<'a>> {
        match self.start_zones {
            Some(zones) => zones.scopes.iter().flat_map(zone_lines).collect(),
            None => self
                .start_zones_error
                .map(|reason| vec![Line::from(reason)])
                .unwrap_or_default(),
        }
    }

    /// The pane's content: the prefix lines, then the start-zone rows. (An
    /// open Browse draws its list apart, [`Self::browse_list_lines`], so it
    /// can scroll under the prefix.)
    pub(super) fn content_lines(&self, width: u16) -> Vec<Line<'a>> {
        let mut lines = self.prefix_lines(width);
        if self.start_zone_disclosure_shown() {
            lines.extend(self.start_zone_lines());
        }
        lines
    }

    /// Rows the prefix takes above an open Browse list.
    pub(super) fn browse_prefix_height(&self, inner: Rect) -> u16 {
        let lines = self.prefix_lines(inner.width);
        wrapped_line_count(&lines, inner.width).min(usize::from(inner.height)) as u16
    }

    /// The Browse list's rows, each card wrapped to `width`.
    pub(super) fn browse_list_lines(&self, width: u16) -> Vec<Line<'a>> {
        let mut lines = Vec::new();
        for line in self.browse_lines() {
            self.push_browse_line(&mut lines, line, width);
        }
        lines
    }

    /// The first list row to draw so the cursor card (with its heading
    /// above it) stays inside `list_h` rows, starting from the current
    /// offset.
    pub fn browse_scroll_for(&self, area: Rect) -> u16 {
        let inner = Block::default().borders(Borders::ALL).inner(area);
        let list_h = inner
            .height
            .saturating_sub(self.browse_prefix_height(inner));
        let (start, end, total) = self.browse_cursor_block(inner.width);
        let list_h = usize::from(list_h);
        let mut scroll = usize::from(self.browse_scroll);
        if list_h == 0 {
            return 0;
        }
        if start < scroll {
            scroll = start;
        } else if end > scroll + list_h {
            scroll = (end - list_h).min(start);
        }
        scroll.min(total.saturating_sub(list_h)) as u16
    }

    /// The cursor stop's first row, one past its last row and the list's
    /// row count. A card's heading above it counts as part of its block
    /// when the card is the first of its category.
    fn browse_cursor_block(&self, width: u16) -> (usize, usize, usize) {
        let mut y = 0usize;
        let mut block = (0, 0);
        let mut heading_at = None;
        for line in self.browse_lines() {
            let rows = match &line {
                #[cfg(feature = "js")]
                BrowseLine::ImportCatalog => {
                    if self.browse_cursor == Some(BrowseStop::Import) {
                        block = (y, y + 1);
                    }
                    1
                }
                BrowseLine::Category(_) => {
                    heading_at = Some(y);
                    1
                }
                BrowseLine::Empty | BrowseLine::NoMatch => 1,
                BrowseLine::Card(idx) => {
                    let Some(card) = self.cards.get(*idx) else {
                        continue;
                    };
                    let rows = card_rows(card, self.row_state(*idx, card), width).len();
                    if self.card_cursor(*idx) {
                        block = (heading_at.take().unwrap_or(y), y + rows);
                    }
                    heading_at = None;
                    rows
                }
            };
            y += rows;
        }
        (block.0, block.1, y)
    }

    fn push_browse_line(&self, lines: &mut Vec<Line<'a>>, line: BrowseLine, width: u16) {
        match line {
            #[cfg(feature = "js")]
            BrowseLine::ImportCatalog => {
                let cursor = self.browse_cursor == Some(BrowseStop::Import);
                let style = if cursor {
                    Style::default().add_modifier(ratatui::style::Modifier::REVERSED)
                } else {
                    Style::default()
                };
                lines.push(Line::styled(
                    format!(
                        "{}[Import catalog…]",
                        super::cards::row_marks(RowState {
                            cursor,
                            picked: false
                        })
                    ),
                    style,
                ));
            }
            #[cfg(feature = "js")]
            BrowseLine::Empty => {
                lines.push(Line::from(
                    "browse: (no cards — Load a JS file or import catalog)",
                ));
            }
            #[cfg(not(feature = "js"))]
            BrowseLine::Empty => {
                lines.push(Line::from("browse: (no cards)"));
            }
            BrowseLine::NoMatch => {
                lines.push(Line::from("browse: (no card matches the filter)"));
            }
            BrowseLine::Category(cat) => {
                lines.push(Line::from(format!("— {cat} —")));
            }
            BrowseLine::Card(idx) => {
                if let Some(card) = self.cards.get(idx) {
                    lines.extend(card_rows(card, self.row_state(idx, card), width));
                }
            }
        }
    }

    /// Return the maximum offset and PageUp/PageDown step in rendered rows.
    pub fn vertical_scroll_limits(&self, area: Rect) -> (u16, u16) {
        if !self.start_zone_disclosure_shown() {
            return (0, 1);
        }
        let inner = Block::default().borders(Borders::ALL).inner(area);
        let prefix_count = wrapped_line_count(&self.prefix_lines(inner.width), inner.width)
            .min(usize::from(inner.height));
        let available = usize::from(inner.height).saturating_sub(prefix_count);
        let content_count = wrapped_line_count(&self.start_zone_lines(), inner.width);
        let max_scroll = content_count
            .saturating_sub(available)
            .min(usize::from(u16::MAX)) as u16;
        let page_step = available.saturating_sub(1).max(1) as u16;
        (max_scroll, page_step)
    }

    pub fn max_vertical_scroll(&self, area: Rect) -> u16 {
        self.vertical_scroll_limits(area).0
    }
}

/// One start-zone scope's rows: its label, then every zone's label and
/// guide reason.
fn zone_lines<'s>(scope: &'s QuesterStartZoneScope) -> Vec<Line<'s>> {
    let mut lines = vec![Line::from(scope.display_label.as_str())];
    for zone in &scope.zones {
        lines.push(Line::from(zone.display_label.as_str()));
        lines.push(Line::from("Guide reason:"));
        lines.push(Line::from(zone.reason.as_str()));
    }
    lines
}

fn push_quester_header(
    live: &frontend_core::scripts::QuesterLiveView,
    bold: Style,
    lines: &mut Vec<Line<'_>>,
) {
    let title = live
        .active_quest_display
        .as_deref()
        .unwrap_or("No active quest");
    let stage = live
        .stage
        .map_or_else(String::new, |s| format!(" [stage {s}]"));
    let steps = if live.step_total > 0 {
        format!("  {}/{}", live.step_index, live.step_total)
    } else {
        String::new()
    };
    lines.push(Line::styled(format!("Quest: {title}{stage}{steps}"), bold));
    if live.in_combat {
        let mode = if live.neural_combat {
            "Neural PvE"
        } else {
            "Legacy"
        };
        lines.push(Line::styled(format!("Combat: {mode}"), bold));
    } else if !live.current_task.is_empty() {
        lines.push(Line::from(format!("Task: {}", live.current_task)));
    }
}

fn push_quester_details(
    live: &frontend_core::scripts::QuesterLiveView,
    bold: Style,
    dim: Style,
    lines: &mut Vec<Line<'_>>,
) {
    for shortage in &live.preflight_shortages {
        lines.push(Line::styled(format!("Missing: {shortage}"), bold));
    }
    for (idx, task) in live.remaining_tasks.iter().take(5).enumerate() {
        let short = frontend_core::scripts::truncate_task_label(task);
        let style = if idx == 0 && live.running { bold } else { dim };
        lines.push(Line::styled(format!("  {short}"), style));
    }
    if !live.queue.is_empty() {
        lines.push(Line::styled(
            format!("Queue: {}", live.queue.join(", ")),
            dim,
        ));
    }
}
