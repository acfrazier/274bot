//! The script pane's click map and paint: the button/row hit testing
//! behind [`ScriptPane::on_click`] and the two render modes (the
//! start-zone disclosure and the ordinary content). Kept apart from the
//! pane's state and view data in [`super`].

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::{Block, Borders, Paragraph, Widget, Wrap};

use super::cards::{card_rows, BrowseLine};
use super::keys::{button_width, failures_label};
use super::{wrapped_line_count, ScriptClick, ScriptPane};

/// The button whose column range holds `col`, if any.
fn hit_button(
    inner: Rect,
    col: u16,
    labels: &mut dyn Iterator<Item = &'static str>,
) -> Option<&'static str> {
    let mut cursor = inner.x;
    for label in labels {
        let width = button_width(label);
        if col >= cursor && col < cursor + width {
            return Some(label);
        }
        cursor += width + 1;
    }
    None
}

fn rect_contains(rect: Rect, col: u16, row: u16) -> bool {
    col >= rect.x && col < rect.right() && row >= rect.y && row < rect.bottom()
}

impl<'a> ScriptPane<'a> {
    /// The click inside the pane. Buttons live on the second inner line;
    /// Browse picker rows follow the state + buttons lines when the
    /// picker is open.
    pub fn on_click(&self, area: Rect, col: u16, row: u16) -> ScriptClick {
        let inner = Block::default().borders(Borders::ALL).inner(area);
        if row == inner.y + 1 {
            if let Some(label) = hit_button(inner, col, &mut self.main_buttons()) {
                return ScriptClick::Button(label);
            }
        }
        if self.bulk_row_shown() && row == inner.y + 2 && row < inner.bottom() {
            if let Some(click) = self.bulk_click(inner, col) {
                return click;
            }
        }
        if self
            .reason_hit(area)
            .is_some_and(|rect| rect_contains(rect, col, row))
        {
            return ScriptClick::Reason;
        }
        if self.browse_open && row >= inner.y + 2 {
            if let Some(click) = self.browse_click(inner, row) {
                return click;
            }
        }
        ScriptClick::None
    }

    /// The bulk row's click: `[Params]`, a bulk button, or `[Failed N]`.
    fn bulk_click(&self, inner: Rect, col: u16) -> Option<ScriptClick> {
        let params = self.params_available.then_some("Params");
        match hit_button(
            inner,
            col,
            &mut params.into_iter().chain(self.bulk_buttons()),
        ) {
            Some("Params") => return Some(ScriptClick::Params),
            Some(label) => return Some(ScriptClick::Button(label)),
            None => {}
        }
        if self.failure_count > 0 {
            let before = params
                .into_iter()
                .chain(self.bulk_buttons())
                .map(|label| button_width(label) + 1)
                .sum::<u16>();
            let start = inner.x + before;
            if col >= start && col < start + button_width(&failures_label(self.failure_count)) {
                return Some(ScriptClick::Failures);
            }
        }
        None
    }

    /// The Browse picker's click: the row a list line covers, by the
    /// wrapped height of its card and the list's scroll offset.
    fn browse_click(&self, inner: Rect, row: u16) -> Option<ScriptClick> {
        let top = inner.y + self.browse_prefix_height(inner);
        let list_row = usize::from(row.checked_sub(top)?) + usize::from(self.browse_scroll);
        let mut y = 0usize;
        for line in &self.browse_lines() {
            match line {
                #[cfg(feature = "js")]
                BrowseLine::ImportCatalog => {
                    if list_row == y {
                        return Some(ScriptClick::ImportCatalog);
                    }
                    y += 1;
                }
                BrowseLine::Category(_) | BrowseLine::Empty | BrowseLine::NoMatch => y += 1,
                BrowseLine::Card(idx) => {
                    let card = &self.cards[*idx];
                    let h = card_rows(card, self.row_state(*idx, card), inner.width).len();
                    if list_row >= y && list_row < y + h {
                        return Some(ScriptClick::Pick(*idx));
                    }
                    y += h;
                }
            }
        }
        None
    }

    /// The pane's title: the load state, the Browse filter or plain.
    fn title(&self) -> String {
        #[cfg(any(feature = "js", feature = "luau"))]
        let load_open = self.load_open;
        #[cfg(not(any(feature = "js", feature = "luau")))]
        let load_open = false;
        if load_open {
            "script — load".to_owned()
        } else if self.browse_open && self.browse_filter_editing {
            format!("script — browse /{}_", self.browse_filter)
        } else if self.browse_open && !self.browse_filter.is_empty() {
            format!("script — browse /{}", self.browse_filter)
        } else if self.browse_open {
            "script — browse".to_owned()
        } else {
            "script".to_owned()
        }
    }

    /// The start-zone disclosure: the prefix lines, then the scrolled
    /// start-zone rows below them.
    fn render_start_zone(&self, inner: Rect, area: Rect, buf: &mut Buffer) {
        let prefix_lines = self.prefix_lines(inner.width);
        let prefix_height =
            wrapped_line_count(&prefix_lines, inner.width).min(usize::from(inner.height)) as u16;
        let prefix_area = Rect::new(inner.x, inner.y, inner.width, prefix_height);
        Paragraph::new(prefix_lines)
            .wrap(Wrap { trim: false })
            .render(prefix_area, buf);
        let list_area = Rect::new(
            inner.x,
            inner.y.saturating_add(prefix_height),
            inner.width,
            inner.height.saturating_sub(prefix_height),
        );
        Paragraph::new(self.start_zone_lines())
            .wrap(Wrap { trim: false })
            .scroll((
                self.start_zone_scroll.min(self.max_vertical_scroll(area)),
                0,
            ))
            .render(list_area, buf);
    }
}

impl ScriptPane<'_> {
    /// The open Browse: the prefix rows, then the card list scrolled under
    /// them so the cursor stays on screen.
    fn render_browse(&self, inner: Rect, buf: &mut Buffer) {
        let prefix_h = self.browse_prefix_height(inner);
        Paragraph::new(self.prefix_lines(inner.width))
            .wrap(Wrap { trim: false })
            .render(Rect::new(inner.x, inner.y, inner.width, prefix_h), buf);
        let list = Rect::new(
            inner.x,
            inner.y + prefix_h,
            inner.width,
            inner.height - prefix_h,
        );
        Paragraph::new(self.browse_list_lines(inner.width))
            .wrap(Wrap { trim: false })
            .scroll((self.browse_scroll, 0))
            .render(list, buf);
    }
}

impl Widget for ScriptPane<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let title = self.title();
        let block = Block::default().borders(Borders::ALL).title(title);
        let inner = block.inner(area);
        block.render(area, buf);
        if self.start_zone_disclosure_shown() {
            self.render_start_zone(inner, area, buf);
        } else if self.browse_open {
            self.render_browse(inner, buf);
        } else {
            Paragraph::new(self.content_lines(inner.width))
                .wrap(Wrap { trim: false })
                .render(inner, buf);
        }
    }
}
