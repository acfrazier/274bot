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
        if self.start_zone_disclosure_shown() {
            lines.push(Line::from(frontend_core::scripts::START_ZONE_SCOPE_TITLE));
            self.push_start_zone_lines(&mut lines);
        }
        lines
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

    /// The start-zone disclosure: the unqualified warning, the notice and
    /// the scroll hint, or the unavailable notice.
    fn push_start_zone_lines(&self, lines: &mut Vec<Line<'a>>) {
        match self.start_zones {
            Some(zones) => {
                if let Some(warning) = zones.unqualified_warning() {
                    lines.push(Line::styled(
                        warning,
                        Style::default().add_modifier(ratatui::style::Modifier::BOLD),
                    ));
                }
                lines.push(Line::from(zones.notice()));
                if !zones.is_empty() {
                    lines.push(Line::from(
                        frontend_core::scripts::START_ZONE_TUI_SCROLL_HINT,
                    ));
                }
            }
            None => {
                lines.push(Line::from(
                    frontend_core::scripts::START_ZONE_UNAVAILABLE_NOTICE,
                ));
                lines.push(Line::from(
                    frontend_core::scripts::START_ZONE_TUI_SCROLL_HINT,
                ));
            }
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

    /// The pane's content: the prefix lines, then the start-zone rows or
    /// the Browse picker rows.
    pub(super) fn content_lines(&self, width: u16) -> Vec<Line<'a>> {
        let mut lines = self.prefix_lines(width);
        if self.start_zone_disclosure_shown() {
            lines.extend(self.start_zone_lines());
        } else if self.browse_open {
            self.push_browse_lines(&mut lines, width);
        }
        lines
    }

    fn push_browse_lines(&self, lines: &mut Vec<Line<'a>>, width: u16) {
        for line in self.browse_lines() {
            self.push_browse_line(lines, line, width);
        }
    }

    fn push_browse_line(&self, lines: &mut Vec<Line<'a>>, line: BrowseLine, width: u16) {
        match line {
            #[cfg(feature = "js")]
            BrowseLine::ImportCatalog => {
                lines.push(Line::from("[Import catalog…]"));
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
                let selected = self.cards.get(idx).is_some_and(|c| self.card_selected(c));
                if let Some(card) = self.cards.get(idx) {
                    lines.extend(card_rows(card, selected, width));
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
