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
    /// The viewport's target block, one line each; empty shows none.
    pub target: &'a [String],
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
            target: &[],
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

    /// The viewport's target block: what the pointer names and the view's
    /// mode.
    pub fn target(mut self, lines: &'a [String]) -> Self {
        self.target = lines;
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
            Some(d) => detail_lines(
                d,
                self.walk,
                self.mem,
                self.mem_notice,
                width,
                &mut cut_reason,
            ),
        };
        lines.extend(self.target.iter().map(|line| Line::from(line.as_str())));
        if let Some(view) = self.resources {
            lines.extend(resource_lines(view));
        }
        if let Some(notice) = self.background_notice {
            lines.push(Line::from(format!("notice: {notice}")));
        }
        (lines, cut_reason)
    }
}

/// The detail rows for slot `d`: script, phase, reason, the login notice
/// or error, the operation and the slot's own cells. `cut_reason` records
/// the reason line's index when it is cut.
fn detail_lines<'b>(
    d: &'b SlotDetail,
    walk: &str,
    mem: &str,
    mem_notice: Option<&str>,
    width: u16,
    cut_reason: &mut Option<usize>,
) -> Vec<Line<'b>> {
    let mut lines = vec![Line::from(format!("state: {}", d.state()))];
    script_lines(d, width, &mut lines, cut_reason);
    slot_facts(d, &mut lines);
    slot_cells(d, walk, mem, mem_notice, &mut lines);
    lines
}

/// The login notice or last error, the last operation, random, survival
/// and welcome rows.
fn slot_facts<'b>(d: &'b SlotDetail, lines: &mut Vec<Line<'b>>) {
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
}

/// The player, world, tile, walk-risk, queue, modal and mem rows.
fn slot_cells<'b>(
    d: &'b SlotDetail,
    walk: &str,
    mem: &str,
    mem_notice: Option<&str>,
    lines: &mut Vec<Line<'b>>,
) {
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
        walk
    )));
    if let Some(reason) = d.manual_walk_risk() {
        lines.push(Line::from(format!("Walk risk: {reason}")));
    }
    lines.push(Line::from(format!(
        "queue: {queue} · modals: {} · mem: {}",
        d.modal(),
        mem
    )));
    if let Some(note) = mem_notice {
        lines.push(Line::from(format!("mem: {note}")));
    }
}

/// The script rows: the script's label, its phase and its reason (the
/// reason cut to the room, with its index recorded in `cut_reason`).
fn script_lines<'b>(
    d: &'b SlotDetail,
    width: u16,
    lines: &mut Vec<Line<'b>>,
    cut_reason: &mut Option<usize>,
) {
    let Some(script) = d.script_phase() else {
        return;
    };
    lines.push(Line::from(format!("script: {}", script.label())));
    if let Some(phase) = script.phase() {
        lines.push(Line::from(format!("phase: {phase}")));
    }
    if let Some(reason) = script.reason() {
        const LABEL: &str = "reason: ";
        let room = usize::from(width).saturating_sub(LABEL.len());
        if reason.is_cut() {
            *cut_reason = Some(lines.len());
        }
        lines.push(Line::from(format!(
            "{LABEL}{}",
            crate::text::ellipsize(&reason.as_str(), room)
        )));
    }
}

/// The resource rows: bots, cpu, ram and traffic.
fn resource_lines(view: &ResourceView) -> Vec<Line<'static>> {
    let mut bots = format!("bots: {}", format_bots(view.bots(), view.ingame()));
    if view.background() > 0 {
        bots.push_str(" · ");
        bots.push_str(&format_background(view.background()));
    }
    vec![
        Line::from(bots),
        Line::from(format!("cpu: {}", view.cpu().text())),
        Line::from(format!("ram: {}", view.ram().text())),
        Line::from(format!("traffic: {}", view.traffic().text())),
    ]
}
