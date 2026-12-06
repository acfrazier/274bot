//! The applet-space rectangle every laid-out entry carries, and the cell
//! arithmetic that measures widths in it.

use super::super::paint_style::PANEL_RECT;

/// One applet-space rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaintRect {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
}
impl PaintRect {
    pub(super) fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// The left edge.
    pub fn x(&self) -> f32 {
        self.x
    }

    /// The top edge.
    pub fn y(&self) -> f32 {
        self.y
    }

    /// The width.
    pub fn w(&self) -> f32 {
        self.w
    }

    /// The height.
    pub fn h(&self) -> f32 {
        self.h
    }

    /// The right edge: `x + w`.
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    /// The bottom edge: `y + h`.
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

impl Default for PaintRect {
    fn default() -> Self {
        Self::new(PANEL_RECT[0], PANEL_RECT[1], PANEL_RECT[2], PANEL_RECT[3])
    }
}

/// The cells that fit in `width` at `cell_w`, never negative. The
/// epsilon keeps a width built as `n * cell_w` (a button's label area)
/// from flooring to `n - 1` cells through float rounding: at cell
/// widths just above a whole pixel the quotient can land at
/// 3.9999998 for n = 4. The PAINT-SLICE-A headed check first drew a
/// "Stop" label as "St…" that way.
pub(super) fn cells_in(width: f32, cell_w: f32) -> usize {
    let cells = (width / cell_w + 1e-4).floor();
    if cells > 0.0 {
        cells as usize
    } else {
        0
    }
}
