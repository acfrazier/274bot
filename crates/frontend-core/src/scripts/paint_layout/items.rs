//! The laid-out entries a renderer draws: strip and rail entries, tab
//! band entries, text slots, rows, buttons, the footer's place, and the
//! button's plan the flow works from.

use super::rect::PaintRect;

/// One named chrome entry: a strip tab or a rail entry. The layout
/// bounds the entry to its strip or rail area and gives it the cell
/// count its name may use, so a renderer only draws
/// [`clipped_prefix`](super::clipped_prefix) of the name at the text
/// origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChromeItem {
    pub(super) name_index: usize,
    pub(super) rect: PaintRect,
    pub(super) cells: usize,
    pub(super) text_origin: [f32; 2],
}

impl ChromeItem {
    /// The index into the band's `names()`.
    pub fn name_index(&self) -> usize {
        self.name_index
    }

    /// The entry's rectangle, and its click target.
    pub fn rect(&self) -> PaintRect {
        self.rect
    }

    /// The cells the name may use, the ellipsis included when the
    /// name is clipped.
    pub fn cells(&self) -> usize {
        self.cells
    }

    /// The name's text origin, in applet pixels.
    pub fn text_origin(&self) -> [f32; 2] {
        self.text_origin
    }
}

/// One tabs-band entry: a chrome entry in its band, plus the band it
/// came from. The layout bounds the entry to the panel and gives it the
/// cell count its name may use, so a renderer only draws
/// [`clipped_prefix`](super::clipped_prefix) of the name at the text
/// origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabItem {
    pub(super) band_index: usize,
    pub(super) entry: ChromeItem,
}

impl TabItem {
    /// The index into the paint's `tabs()`.
    pub fn band_index(&self) -> usize {
        self.band_index
    }

    /// The wrapped entry's index into the band's `names()`.
    pub fn name_index(&self) -> usize {
        self.entry.name_index()
    }

    /// The wrapped entry's rectangle, and its click target.
    pub fn rect(&self) -> PaintRect {
        self.entry.rect()
    }

    /// The wrapped entry's cell count, the ellipsis included when the
    /// name is clipped.
    pub fn cells(&self) -> usize {
        self.entry.cells()
    }

    /// The wrapped entry's text origin, in applet pixels.
    pub fn text_origin(&self) -> [f32; 2] {
        self.entry.text_origin()
    }
}

/// A text slot with the cell count its text may use: the strip status
/// and the strip brand. A renderer draws [`clipped_prefix`](super::clipped_prefix)
/// of the text at the slot's left edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaintSlot {
    pub(super) rect: PaintRect,
    pub(super) cells: usize,
}

impl PaintSlot {
    /// The slot's rectangle.
    pub fn rect(&self) -> PaintRect {
        self.rect
    }

    /// The cells the text may use, the ellipsis included when the text
    /// is clipped.
    pub fn cells(&self) -> usize {
        self.cells
    }
}

/// One visible text row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowItem {
    pub(super) index: usize,
    pub(super) rect: PaintRect,
    pub(super) cells: usize,
}

impl RowItem {
    /// The index into the paint's `lines()`.
    pub fn index(&self) -> usize {
        self.index
    }

    /// The row's rectangle. Its top is the row top. The text top is
    /// [`TEXT_DY`](super::super::paint_style::TEXT_DY) below it.
    pub fn rect(&self) -> PaintRect {
        self.rect
    }

    /// The cells the row text may use, the ellipsis included when the
    /// text is clipped.
    pub fn cells(&self) -> usize {
        self.cells
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ButtonItem {
    pub(super) index: usize,
    pub(super) rect: PaintRect,
    pub(super) label_cells: usize,
}

impl ButtonItem {
    /// The index into the paint's `buttons()`.
    pub fn index(&self) -> usize {
        self.index
    }

    /// The button's rectangle, and its click target.
    pub fn rect(&self) -> PaintRect {
        self.rect
    }

    /// The cells the label may use, the ellipsis included when the
    /// label is clipped.
    pub fn label_cells(&self) -> usize {
        self.label_cells
    }
}

/// The footer's place: the origin its (possibly clipped) text draws
/// from, so the text ends at the panel's right edge less
/// [`PAD`](super::super::paint_style::PAD).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FooterLayout {
    pub(super) origin: [f32; 2],
    pub(super) cells: usize,
}

impl FooterLayout {
    /// The text origin, in applet pixels.
    pub fn origin(&self) -> [f32; 2] {
        self.origin
    }

    /// The cells the footer text may use, the ellipsis included when
    /// the text is clipped.
    pub fn cells(&self) -> usize {
        self.cells
    }
}

/// One button's plan while the flow runs: its natural width, whether
/// it is a host control, and whether the flow keeps it.
#[derive(Debug, Clone, Copy)]
pub(super) struct ButtonPlan {
    pub(super) index: usize,
    pub(super) width: f32,
    pub(super) is_host: bool,
    pub(super) keep: bool,
}
