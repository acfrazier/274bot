//! Status pane (spec `2026-09-01-headless-tui-design.md`): the selected
//! slot's key/value rows — state, player, tile, walk, queue, modals, mem —
//! plus the guardian status, the current login notice (or, once it has
//! cleared, the last login error while retrying) and the newest operation,
//! then the process meter. The values come from the shared `frontend-core`
//! projection ([`SlotDetail`], [`ResourceView`]), the same the panel's
//! status and resource sections show; this pane only lays them out.

use std::fmt;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::widgets::{Block, Borders};

use frontend_core::resources::{format_background, format_bots};
use frontend_core::{ResourceView, SlotDetail};

use crate::text::{TextLines, WrappedText};

/// The status pane widget: key/value rows for the selected slot, plus the
/// operator's picked walk dest and the selected profile's mem mode.
pub struct StatusPane<'a> {
    pub detail: Option<&'a SlotDetail>,
    /// The walk cell: the operator's picked dest.
    pub walk: WalkCell,
    /// The applied memory mode, with the queued next-login mode if different.
    pub mem: &'a str,
    /// Pending whole-client next-login notice on its own wrapped line.
    pub mem_notice: Option<&'a str>,
    /// The resource meter, and its `bots:` cell.
    pub resources: Option<(&'a ResourceView, &'a str)>,
    pub background_notice: Option<&'a str>,
    /// The viewport's target block; none shows none.
    pub target: Option<&'a TextLines>,
}

/// The operator's picked walk dest (`x`, `z`, `level`), shown `x z level`,
/// or `—` without one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WalkCell(pub Option<(i32, i32, i32)>);

impl fmt::Display for WalkCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some((x, z, level)) => write!(f, "{x} {z} {level}"),
            None => f.write_str("—"),
        }
    }
}

impl<'a> StatusPane<'a> {
    pub fn new(detail: Option<&'a SlotDetail>, walk: WalkCell, mem: &'a str) -> Self {
        Self {
            detail,
            walk,
            mem,
            mem_notice: None,
            resources: None,
            background_notice: None,
            target: None,
        }
    }

    pub fn mem_notice(mut self, notice: Option<&'a str>) -> Self {
        self.mem_notice = notice;
        self
    }

    pub fn resources(mut self, view: &'a ResourceView, bots: &'a str) -> Self {
        self.resources = Some((view, bots));
        self
    }

    /// The viewport's target block: what the pointer names and the view's
    /// mode.
    pub fn target(mut self, lines: &'a TextLines) -> Self {
        self.target = Some(lines);
        self
    }

    pub fn notice(mut self, notice: Option<&'a str>) -> Self {
        self.background_notice = notice;
        self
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
        let mut lines = TextLines::default();
        let reason = self.write_lines(inner.width, &mut lines)?;
        let row = crate::script_shape::wrapped_line_count(&lines.to_lines()[..reason], inner.width);
        let y = inner.y.checked_add(u16::try_from(row).ok()?)?;
        (y < inner.bottom()).then(|| Rect::new(inner.x, y, inner.width, 1))
    }

    /// Draw the pane into `area`; its text goes through `text`, kept from
    /// frame to frame so a steady pane is not laid out again.
    pub fn render(&self, area: Rect, buf: &mut Buffer, text: &mut WrappedText) {
        let inner = crate::text::bordered(buf, area, "status");
        text.lines.clear();
        self.write_lines(inner.width, &mut text.lines);
        text.render(inner, buf);
    }

    /// The pane's lines for an inner width of `width` cells, appended to
    /// `out`, and the index of the `reason:` line when it is cut. Most
    /// important first, so a short pane keeps what explains the bot: its
    /// state, why it is retrying, its newest operation and any guardian or
    /// welcome hold; related cells share a line so the meter still fits the
    /// 120x40 pane.
    fn write_lines(&self, width: u16, out: &mut TextLines) -> Option<usize> {
        let mut cut_reason = None;
        match self.detail {
            None => {
                out.line(format_args!("state: no bot selected"));
                out.line(format_args!("walk: {}", self.walk));
            }
            Some(d) => {
                out.line(format_args!("state: {}", d.state()));
                script_lines(d, width, out, &mut cut_reason);
                slot_facts(d, out);
                slot_cells(d, self, out);
            }
        }
        for (line, style) in self.target.iter().flat_map(|target| target.iter()) {
            out.styled(style, format_args!("{line}"));
        }
        if let Some((view, bots)) = self.resources {
            resource_lines(view, bots, out);
        }
        if let Some(notice) = self.background_notice {
            out.line(format_args!("notice: {notice}"));
        }
        cut_reason
    }
}

/// The login notice or last error, the last operation, random, survival
/// and welcome rows.
fn slot_facts(d: &SlotDetail, out: &mut TextLines) {
    if let Some(notice) = d.login_notice_line() {
        out.styled(Style::default().fg(Color::Red), format_args!("{notice}"));
    } else if let Some(error) = d.row().last_error() {
        out.line(format_args!("last error: {error}"));
    }
    if let Some(op) = d.row().last_op() {
        out.line(format_args!("operation: {op}"));
    }
    if let Some(random) = d.random() {
        out.line(format_args!("random: {random}"));
    }
    if let Some(survival) = d.survival() {
        out.line(format_args!("survival: {survival}"));
    }
    if let Some(welcome) = d.welcome() {
        out.line(format_args!("welcome: {welcome}"));
    }
}

/// `value`, or `none` without one.
struct Or<T>(Option<T>, &'static str);

impl<T: fmt::Display> fmt::Display for Or<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(value) => write!(f, "{value}"),
            None => f.write_str(self.1),
        }
    }
}

/// A world number as `w<n>`.
struct World<T>(T);

impl<T: fmt::Display> fmt::Display for World<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "w{}", self.0)
    }
}

/// The player, world, tile, walk-risk, queue, modal and mem rows.
fn slot_cells(d: &SlotDetail, pane: &StatusPane<'_>, out: &mut TextLines) {
    let player = if d.player().is_empty() {
        "?"
    } else {
        d.player()
    };
    let world = Or(d.row().world().map(World), "local");
    let queue = Or(d.row().queue(), "—");
    out.line(format_args!("player: {player} · world: {world}"));
    out.line(format_args!(
        "tile: {} {} · walk: {}",
        d.tile().0,
        d.tile().1,
        pane.walk
    ));
    if let Some(reason) = d.manual_walk_risk() {
        out.line(format_args!("Walk risk: {reason}"));
    }
    out.line(format_args!(
        "queue: {queue} · modals: {} · mem: {}",
        d.modal(),
        pane.mem
    ));
    if let Some(note) = pane.mem_notice {
        out.line(format_args!("mem: {note}"));
    }
}

/// The script rows: the script's label, its phase and its reason (the
/// reason cut to the room, with its index recorded in `cut_reason`).
fn script_lines(d: &SlotDetail, width: u16, out: &mut TextLines, cut_reason: &mut Option<usize>) {
    let Some(script) = d.script_phase() else {
        return;
    };
    out.line(format_args!("script: {}", script.label()));
    if let Some(phase) = script.phase() {
        out.line(format_args!("phase: {phase}"));
    }
    if let Some(reason) = script.reason() {
        const LABEL: &str = "reason: ";
        let room = usize::from(width).saturating_sub(LABEL.len());
        if reason.is_cut() {
            *cut_reason = Some(out.len());
        }
        out.line(format_args!(
            "{LABEL}{}",
            crate::text::ellipsize(&reason.as_str(), room)
        ));
    }
}

/// The resource meter's `bots:` cell, formatted again only when its counts
/// change.
#[derive(Debug, Default)]
pub struct BotsCell {
    counts: Option<(usize, usize, usize)>,
    text: String,
}

impl BotsCell {
    /// The cell for `view`'s counts.
    pub fn of(&mut self, view: &ResourceView) -> &str {
        let counts = (view.bots(), view.ingame(), view.background());
        if self.counts != Some(counts) {
            self.counts = Some(counts);
            self.text = format_bots(counts.0, counts.1);
            if counts.2 > 0 {
                self.text.push_str(" · ");
                self.text.push_str(&format_background(counts.2));
            }
        }
        &self.text
    }
}

/// The resource rows: bots, cpu, ram and traffic.
fn resource_lines(view: &ResourceView, bots: &str, out: &mut TextLines) {
    out.line(format_args!("bots: {bots}"));
    out.line(format_args!("cpu: {}", view.cpu().text()));
    out.line(format_args!("ram: {}", view.ram().text()));
    out.line(format_args!("traffic: {}", view.traffic().text()));
}
