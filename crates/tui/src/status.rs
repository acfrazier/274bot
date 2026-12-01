//! Status pane (spec `2026-09-01-headless-tui-design.md`): the selected
//! slot's key/value rows — state, player, tile, walk, queue, modals, mem —
//! plus the guardian status, the current login notice (or, once it has
//! cleared, the last login error while retrying) and the newest operation,
//! then the process meter. The values come from the shared `frontend-core`
//! projection ([`SlotDetail`], [`ResourceView`]), the same the panel's
//! status and resource sections show; this pane only lays them out.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph, Widget, Wrap};

use frontend_core::resources::{format_background, format_bots};
use frontend_core::{ResourceView, SlotDetail};

/// The status pane widget: key/value rows for the selected slot, plus the
/// operator's picked walk dest and the selected profile's mem mode.
pub struct StatusPane<'a> {
    pub detail: Option<&'a SlotDetail>,
    /// The walk cell: the operator's picked dest (`x z level`) or `—`.
    pub walk: &'a str,
    /// The applied memory mode, with the queued next-login mode if different.
    pub mem: &'a str,
    /// Pending whole-client next-login notice on its own wrapped line.
    pub mem_notice: Option<&'a str>,
    pub resources: Option<&'a ResourceView>,
    pub background_notice: Option<&'a str>,
}

impl<'a> StatusPane<'a> {
    pub fn new(detail: Option<&'a SlotDetail>, walk: &'a str, mem: &'a str) -> Self {
        Self {
            detail,
            walk,
            mem,
            mem_notice: None,
            resources: None,
            background_notice: None,
        }
    }

    pub fn mem_notice(mut self, notice: Option<&'a str>) -> Self {
        self.mem_notice = notice;
        self
    }

    pub fn resources(mut self, view: &'a ResourceView) -> Self {
        self.resources = Some(view);
        self
    }

    pub fn notice(mut self, notice: Option<&'a str>) -> Self {
        self.background_notice = notice;
        self
    }
}

impl Widget for StatusPane<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let block = Block::default().borders(Borders::ALL).title("status");
        let inner = block.inner(area);
        block.render(area, buf);
        let (lines, _) = self.lines(inner.width);
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .render(inner, buf);
    }
}

impl<'a> StatusPane<'a> {
    /// Where the `reason:` row sits in `area` when the reason is cut (a
    /// click there opens the whole text), `None` when it is whole or off the
    /// pane.
    pub fn reason_hit(&self, area: Rect) -> Option<Rect> {
        // Most frames have no cut reason: say so before building any line.
        let cut = self
            .detail
            .and_then(SlotDetail::script_phase)
            .and_then(|script| script.reason())
            .is_some_and(|reason| reason.is_cut());
        if !cut {
            return None;
        }
        let inner = Block::default().borders(Borders::ALL).inner(area);
        let (lines, reason) = self.lines(inner.width);
        let reason = reason?;
        let row = crate::script_shape::wrapped_line_count(&lines[..reason], inner.width);
        let y = inner.y.checked_add(u16::try_from(row).ok()?)?;
        (y < inner.bottom()).then(|| Rect::new(inner.x, y, inner.width, 1))
    }

    /// The pane's lines for an inner width of `width` cells, and the index of
    /// the `reason:` line when it is cut. Most important first, so a short
    /// pane keeps what explains the bot: its state, why it is retrying, its
    /// newest operation and any guardian or welcome hold; related cells
    /// share a line so the meter still fits the 120x40 pane.
    fn lines(&self, width: u16) -> (Vec<Line<'a>>, Option<usize>) {
        let mut cut_reason = None;
        let mut lines: Vec<Line> = match self.detail {
            None => vec![
                Line::from("state: no bot selected"),
                Line::from(format!("walk: {}", self.walk)),
            ],
            Some(d) => {
                let mut lines = vec![Line::from(format!("state: {}", d.state()))];
                if let Some(script) = d.script_phase() {
                    lines.push(Line::from(format!("script: {}", script.label())));
                    if let Some(phase) = script.phase() {
                        lines.push(Line::from(format!("phase: {phase}")));
                    }
                    if let Some(reason) = script.reason() {
                        // One row: at most `SUMMARY_MAX` characters, then
                        // the cells left. The whole text is one click away.
                        const LABEL: &str = "reason: ";
                        let room = usize::from(width).saturating_sub(LABEL.len());
                        if reason.is_cut() {
                            cut_reason = Some(lines.len());
                        }
                        lines.push(Line::from(format!(
                            "{LABEL}{}",
                            crate::text::ellipsize(&reason.as_str(), room)
                        )));
                    }
                }
                // The current login notice takes the history row's place
                // while it stands (the panel's status rows do the same).
                if let Some(notice) = d.login_notice_line() {
                    lines.push(Line::styled(notice, Style::default().fg(Color::Red)));
                } else if let Some(error) = d.row().last_error() {
                    lines.push(Line::from(format!("last error: {error}")));
                }
                if let Some(op) = d.row().last_op() {
                    lines.push(Line::from(format!("operation: {op}")));
                }
                if let Some(random) = d.random() {
                    lines.push(Line::from(format!("random: {random}")));
                }
                if let Some(survival) = d.survival() {
                    lines.push(Line::from(format!("survival: {survival}")));
                }
                if let Some(welcome) = d.welcome() {
                    lines.push(Line::from(format!("welcome: {welcome}")));
                }
                let player = if d.player().is_empty() {
                    "?"
                } else {
                    d.player()
                };
                let world = match d.row().world() {
                    Some(number) => format!("w{number}"),
                    None => "local".to_string(),
                };
                let queue = match d.row().queue() {
                    Some(place) => place.to_string(),
                    None => "—".to_string(),
                };
                lines.push(Line::from(format!("player: {player} · world: {world}")));
                lines.push(Line::from(format!(
                    "tile: {} {} · walk: {}",
                    d.tile().0,
                    d.tile().1,
                    self.walk
                )));
                if let Some(reason) = d.manual_walk_risk() {
                    lines.push(Line::from(format!("Walk risk: {reason}")));
                }
                lines.push(Line::from(format!(
                    "queue: {queue} · modals: {} · mem: {}",
                    d.modal(),
                    self.mem
                )));
                if let Some(note) = self.mem_notice {
                    lines.push(Line::from(format!("mem: {note}")));
                }
                lines
            }
        };
        if let Some(view) = self.resources {
            let mut bots = format!("bots: {}", format_bots(view.bots(), view.ingame()));
            if view.background() > 0 {
                bots.push_str(" · ");
                bots.push_str(&format_background(view.background()));
            }
            lines.push(Line::from(bots));
            lines.push(Line::from(format!("cpu: {}", view.cpu().text())));
            lines.push(Line::from(format!("ram: {}", view.ram().text())));
            lines.push(Line::from(format!("traffic: {}", view.traffic().text())));
        }
        if let Some(notice) = self.background_notice {
            lines.push(Line::from(format!("notice: {notice}")));
        }
        (lines, cut_reason)
    }
}
