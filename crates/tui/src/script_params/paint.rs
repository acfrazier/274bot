//! Params-pane paint, second half: the hint line and its reserved space,
//! the scroll window, the wrapped row paint and the footer (hint text or
//! the borrowed quest labels). Kept apart from the row list in [`super`].

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::{Paragraph, Widget, Wrap};

use frontend_core::scripts::ParameterOptions;

use super::render::RenderedLines;
use super::ParamsPane;
use super::ParamsState;

impl<'a> ParamsPane<'a> {
    fn hint(&self) -> String {
        if let Some(err) = self.state.error.as_deref() {
            return err.to_string();
        }
        if self.state.editing && (self.state.choice_single || self.state.multi_select) {
            if let Some(hint) = self.save_error_hint() {
                return hint;
            }
        }
        if let Some(prompt) = self.state.sync_prompt.as_deref() {
            return prompt.to_string();
        }
        if let Some(report) = self.state.report.as_deref() {
            return report.to_string();
        }
        self.mode_hint()
    }

    fn save_error_hint(&self) -> Option<String> {
        let def = self
            .schema
            .iter()
            .filter(|def| def.visible(self.bag))
            .nth(self.state.cursor)?;
        let (_, error) = self
            .state
            .save_errors
            .iter()
            .find(|(field, _)| field == def.id())?;
        Some(format!("{}: {error}", def.display_label()))
    }

    fn mode_hint(&self) -> String {
        if !self.state.editing {
            return "enter edit · space toggle · a apply to same-card · esc close".into();
        }
        if self.state.choice_single {
            return if self.state.choice_searchable {
                "type to search · enter pick · esc cancel".into()
            } else {
                "enter pick · esc cancel".into()
            };
        }
        if self.state.multi_select {
            return if self.state.choice_searchable {
                "type to search · backspace clear · space toggle · enter save · esc cancel".into()
            } else {
                "space toggle · enter save · esc cancel".into()
            };
        }
        "enter save · esc cancel".into()
    }

    pub(super) fn hint_reserve(
        &self,
        inner: Rect,
        out: &RenderedLines<'_>,
    ) -> (Option<String>, u16) {
        if let Some(current) = out.detail.unavailable_current.as_deref() {
            let reserve = if out.detail.site_reason_detail {
                inner.height.min(3)
            } else {
                inner.height.saturating_sub(5).max(1)
            };
            return (Some(current.to_owned()), reserve);
        }
        if let Some((options, stored)) = out.detail.quest_detail.as_ref() {
            return (None, quest_label_reserve(options, stored, inner));
        }
        let hint = self.hint();
        let reserve = crate::settings::wrapped_rows(&hint, usize::from(inner.width))
            .min(inner.height.saturating_sub(1));
        (Some(hint), reserve)
    }

    pub(super) fn scroll_to_cursor(
        state: &mut ParamsState,
        out: &RenderedLines<'_>,
        inner: Rect,
        reserve: u16,
    ) {
        let wrapped_height =
            |line: &String| crate::settings::wrapped_lines(line, usize::from(inner.width)).count();
        let cursor_start = out
            .lines
            .iter()
            .take(out.cursor_line)
            .map(wrapped_height)
            .sum();
        let cursor_end: usize = out
            .lines
            .iter()
            .take(out.cursor_end_line)
            .map(wrapped_height)
            .sum();
        let content_h = usize::from(inner.height.saturating_sub(reserve));
        if cursor_start < state.scroll {
            state.scroll = cursor_start;
        } else if cursor_end > state.scroll + content_h {
            state.scroll = cursor_end.saturating_sub(content_h).min(cursor_start);
        }
        let total_rows: usize = out.lines.iter().map(wrapped_height).sum();
        state.scroll = state
            .scroll
            .min(total_rows.saturating_sub(content_h.max(1)));
    }

    pub(super) fn draw_rows(
        &self,
        buf: &mut Buffer,
        out: &RenderedLines<'_>,
        inner: Rect,
        reserve: u16,
    ) {
        let list = Rect {
            height: inner.height.saturating_sub(reserve),
            ..inner
        };
        let content_h = usize::from(inner.height.saturating_sub(reserve));
        for (row, text) in out
            .lines
            .iter()
            .flat_map(|line| crate::settings::wrapped_lines(line, usize::from(inner.width)))
            .skip(self.state.scroll)
            .take(content_h)
            .enumerate()
        {
            buf.set_stringn(
                list.x,
                list.y + u16::try_from(row).unwrap_or(u16::MAX),
                text,
                usize::from(list.width),
                Style::default(),
            );
        }
    }

    pub(super) fn draw_footer(
        &self,
        buf: &mut Buffer,
        out: &RenderedLines<'_>,
        inner: Rect,
        hint: Option<String>,
        reserve: u16,
    ) {
        let list = Rect {
            height: inner.height.saturating_sub(reserve),
            ..inner
        };
        let hint_area = Rect {
            y: list.y + list.height,
            height: inner.height - list.height,
            ..inner
        };
        if let Some(hint) = hint.as_deref() {
            crate::settings::draw_wrapped(
                buf,
                hint_area,
                hint_area.y..hint_area.bottom(),
                hint,
                Style::default(),
            );
        } else if let Some((options, stored)) = out.detail.quest_detail.as_ref() {
            self.draw_quest_labels(buf, hint_area, options, stored);
        }
    }

    fn draw_quest_labels(
        &self,
        buf: &mut Buffer,
        hint_area: Rect,
        options: &frontend_core::scripts::ParameterOptions,
        stored: &serde_json::Value,
    ) {
        let mut y = hint_area.y;
        let bottom = hint_area.y.saturating_add(hint_area.height);
        let width = usize::from(hint_area.width.max(1));
        for label in options.preserved_stored_labels(stored) {
            let remaining = bottom.saturating_sub(y);
            if remaining == 0 {
                break;
            }
            let rows = label.chars().count().div_ceil(width).saturating_add(1);
            let height = u16::try_from(rows).unwrap_or(u16::MAX).min(remaining);
            Paragraph::new(label).wrap(Wrap { trim: true }).render(
                Rect {
                    y,
                    height,
                    ..hint_area
                },
                buf,
            );
            y = y.saturating_add(height);
        }
    }
}

fn quest_label_reserve(options: &ParameterOptions, stored: &serde_json::Value, inner: Rect) -> u16 {
    let width = usize::from(inner.width.max(1));
    let rows = options
        .preserved_stored_labels(stored)
        .map(|label| label.chars().count().div_ceil(width).saturating_add(1))
        .fold(0usize, usize::saturating_add);
    u16::try_from(rows)
        .unwrap_or(u16::MAX)
        .min(inner.height / 2)
        .max(1)
}
