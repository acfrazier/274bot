//! The viewport's text over the scope: the mode line, the vitals strip and
//! the player's name tag, plus the compass rose the beam draws.
//!
//! Text cells replace the braille cells under them. Colours are the plain
//! styles of the rest of the TUI (default, dim, the yellow accent), which
//! the theme pass maps to the palette; mono keeps them as bold, dim and
//! plain.

use std::fmt::Write as _;

use api::snapshot::WorldTile;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use super::input::Vitals;
use super::Reticle;
use crate::text::{cells, put};
use crate::vector::phosphor::Phosphor;

/// Dots the compass rose's radius spans, and where its centre sits from
/// the pane's right and top edges.
const ROSE_RADIUS: f32 = 9.0;
const ROSE_FROM_RIGHT: f32 = 15.0;
const ROSE_FROM_TOP: f32 = 21.0;
/// Cells the rose needs cleared round it, and the rows it spans.
const ROSE_COLS: u16 = 14;
const ROSE_ROWS: u16 = 8;
/// The smallest pane that has a rose: dots wide and tall.
const ROSE_MIN_DOTS: (usize, usize) = (40, 48);
/// Ring sides and strokes' energies.
const ROSE_SIDES: usize = 24;
const RING: f32 = 0.5;
const NEEDLE: f32 = 1.6;
const TAIL: f32 = 0.45;
/// A vitals bar is this many cells wide, from this pane width.
const BAR_CELLS: usize = 8;
const BAR_FROM: u16 = 70;

/// Where text goes on the scope, in cells from the pane's corner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    /// The `N` beside the rose's needle.
    pub north: Option<(u16, u16)>,
    /// The left cell and row of the local player's name tag.
    pub name: Option<(u16, u16)>,
}

/// What the text rows say.
pub struct HudText<'a> {
    pub mode: &'a str,
    pub vitals: Vitals,
    pub tile: Option<WorldTile>,
    pub fps: u32,
    pub name: &'a str,
    /// The pointer's target as the client words its first menu row; shown
    /// in place of the mode line while there is one.
    pub hover: &'a str,
    /// `Some(false)` WATCH, `Some(true)` CONTROL; `None` shows neither.
    pub control: Option<bool>,
}

/// Draw the rose into `phosphor`: a ring and a needle towards north.
/// `north` is the ground direction north as `(right, ahead)` of the camera.
/// Returns the cell of the `N`.
pub fn draw_rose(phosphor: &mut Phosphor, north: (f32, f32)) -> Option<(u16, u16)> {
    let (width, height) = (phosphor.dot_width(), phosphor.dot_height());
    if width < ROSE_MIN_DOTS.0 || height < ROSE_MIN_DOTS.1 {
        return None;
    }
    let cols = phosphor.cols();
    phosphor.clear_cells(cols.saturating_sub(ROSE_COLS), 1, ROSE_COLS, ROSE_ROWS);
    let centre = (width as f32 - ROSE_FROM_RIGHT, ROSE_FROM_TOP);
    let at = |x: f32, y: f32| phosphor.dot_to_ndc(x, y);
    let ring: [(f32, f32); ROSE_SIDES + 1] = std::array::from_fn(|k| {
        let angle = k as f32 * std::f32::consts::TAU / ROSE_SIDES as f32;
        at(
            centre.0 + ROSE_RADIUS * angle.cos(),
            centre.1 + ROSE_RADIUS * angle.sin(),
        )
    });
    let length = north.0.hypot(north.1).max(1.0e-6);
    let (nx, ny) = (north.0 / length, -north.1 / length);
    let tip = at(
        centre.0 + nx * (ROSE_RADIUS - 2.0),
        centre.1 + ny * (ROSE_RADIUS - 2.0),
    );
    let tail = at(
        centre.0 - nx * (ROSE_RADIUS - 4.0),
        centre.1 - ny * (ROSE_RADIUS - 4.0),
    );
    let hub = at(centre.0, centre.1);
    for pair in ring.windows(2) {
        phosphor.trace(pair[0].0, pair[0].1, pair[1].0, pair[1].1, RING);
    }
    phosphor.trace(hub.0, hub.1, tip.0, tip.1, NEEDLE);
    phosphor.trace(hub.0, hub.1, tail.0, tail.1, TAIL);
    let label = (
        centre.0 + nx * (ROSE_RADIUS + 5.0),
        centre.1 + ny * (ROSE_RADIUS + 5.0),
    );
    Some(((label.0 / 2.0) as u16, (label.1 / 4.0) as u16))
}

fn dim() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}

pub(super) fn accent() -> Style {
    Style::default()
        .fg(Color::Yellow)
        .add_modifier(Modifier::BOLD)
}

pub(super) fn selected_style() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

/// Draw `reticle` on the scope in `area`: corners round a box, or one mark,
/// clipped to the scope.
pub(super) fn draw_reticle(
    buf: &mut Buffer,
    area: Rect,
    reticle: Reticle,
    ascii: bool,
    style: Style,
) {
    let mut put_at = |col: i32, row: i32, ch: char| {
        let (x, y) = (i32::from(area.x) + col, i32::from(area.y) + row);
        let inside =
            col >= 0 && row >= 0 && col < i32::from(area.width) && row < i32::from(area.height);
        if inside {
            buf[(x as u16, y as u16)].set_char(ch).set_style(style);
        }
    };
    match reticle {
        Reticle::Mark(col, row) => put_at(col, row, if ascii { 'x' } else { '◇' }),
        Reticle::Frame(rect) => {
            let (right, bottom) = (rect.col + rect.cols - 1, rect.row + rect.rows - 1);
            let corners = if ascii {
                ['+'; 4]
            } else {
                ['┌', '┐', '└', '┘']
            };
            put_at(rect.col, rect.row, corners[0]);
            put_at(right, rect.row, corners[1]);
            put_at(rect.col, bottom, corners[2]);
            put_at(right, bottom, corners[3]);
        }
    }
}

/// `value` of `max` as `width` cells of `█` and `░`.
fn bar(out: &mut String, value: i32, max: i32, width: usize) {
    let filled = if max > 0 {
        (value.clamp(0, max) as usize * width).div_ceil(max as usize)
    } else {
        0
    };
    out.extend((0..width).map(|k| if k < filled { '█' } else { '░' }));
}

/// The vitals strip into `line`: `HP 10/10 ████████ Run 92% ███████░ x,z,level`.
fn vitals_line(line: &mut String, text: &HudText<'_>, wide: bool) {
    if let Some((now, max)) = text.vitals.hitpoints {
        let _ = write!(line, "HP {now}/{max} ");
        if wide {
            bar(line, now, max, BAR_CELLS);
            line.push(' ');
        }
    }
    if let Some(run) = text.vitals.run {
        let _ = write!(line, "Run {run}% ");
        if wide {
            bar(line, run, 100, BAR_CELLS);
            line.push(' ');
        }
    }
    if let Some(tile) = text.tile {
        let _ = write!(line, "{},{},{}", tile.x, tile.z, tile.level);
    }
}

/// Write the text rows and marks over the scope drawn in `area`. `line` is
/// the caller's buffer for the formatted rows, kept from paint to paint.
pub fn draw_text(
    buf: &mut Buffer,
    area: Rect,
    text: &HudText<'_>,
    marks: Marks,
    line: &mut String,
) {
    if area.is_empty() {
        return;
    }
    let right = area.x + area.width;
    let tag = match text.control {
        Some(true) => "● CONTROL",
        Some(false) => "○ WATCH",
        None => "",
    };
    let tag_x = right.saturating_sub(cells(tag) as u16 + 1).max(area.x + 1);
    let mut x = area.x + 1;
    if text.hover.is_empty() {
        put(
            buf,
            &mut x,
            area.y,
            tag_x.saturating_sub(1),
            text.mode,
            dim(),
        );
    } else {
        put(
            buf,
            &mut x,
            area.y,
            tag_x.saturating_sub(1),
            text.hover,
            Style::default(),
        );
    }
    let mut x = tag_x;
    let style = if text.control == Some(true) {
        accent()
    } else {
        dim()
    };
    put(buf, &mut x, area.y, right, tag, style);
    let bottom = area.y + area.height - 1;
    line.clear();
    vitals_line(line, text, area.width >= BAR_FROM);
    let mut x = area.x + 1;
    put(buf, &mut x, bottom, right, line, Style::default());
    line.clear();
    let _ = write!(line, "{} fps", text.fps);
    let rate_x = right.saturating_sub(cells(line) as u16 + 1).max(x + 1);
    let mut x = rate_x;
    put(buf, &mut x, bottom, right, line, dim());
    if let Some((col, row)) = marks.north {
        put(buf, &mut (area.x + col), area.y + row, right, "N", accent());
    }
    if let Some((col, row)) = marks.name {
        put(
            buf,
            &mut (area.x + col),
            area.y + row,
            right,
            text.name,
            accent(),
        );
    }
}

/// The cell for a name tag of `len` cells centred over `column`, one row
/// above `row`, kept inside a pane of `cols` x `rows` cells and off the
/// text rows.
pub fn name_cell(
    column: i32,
    row: i32,
    len: usize,
    (cols, rows): (u16, u16),
) -> Option<(u16, u16)> {
    if len == 0 || rows < 3 || usize::from(cols) < len + 2 {
        return None;
    }
    let left = (column - len as i32 / 2).clamp(1, i32::from(cols) - len as i32 - 1);
    let top = (row - 2).clamp(1, i32::from(rows) - 2);
    Some((left as u16, top as u16))
}
