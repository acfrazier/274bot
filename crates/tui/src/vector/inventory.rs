//! The Bot tab's inventory as a grid of vector thumbnails: each occupied
//! slot draws a feature-edge wireframe of its item's model in the active
//! theme's phosphor ramp, with the stack count and a short name beside it.
//!
//! The grid is a presentation of the same inventory the text line lists: when
//! no item's model is available (no cache published yet, or every model
//! missing) or the pane is too narrow, [`InventoryGrid::paint`] draws nothing
//! and says so, and the caller shows the text list.

use std::sync::Arc;
use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::Widget;

use crate::text::{put, put_fmt};

use super::model::{draw_wireframe_in, Scratch, Wireframe};
use super::phosphor::{Beam, Phosphor};
use super::ramp::Ramp;
use super::scene::models::ModelFeed;
use super::widget::{Glyphs, VectorWidget};

/// A slot's cells: a 4x2 thumbnail (8x8 dots) with the count and the name
/// in the four columns to its right.
pub const SLOT_COLS: u16 = 8;
pub const SLOT_ROWS: u16 = 2;
const THUMB_COLS: u16 = 4;
/// Slots across at the widest, the game's own inventory width.
const MAX_ACROSS: u16 = 4;
/// Characters of an item's name shown beside its thumbnail.
const NAME_CHARS: usize = 4;
/// The fixed view every thumbnail is drawn from (radians).
pub const YAW: f32 = 0.6;
pub const PITCH: f32 = 0.45;
/// A thumbnail's stroke energy.
pub const THUMB_ENERGY: f32 = 0.8;

/// One occupied slot.
#[derive(Clone, Copy, Debug)]
pub struct Slot<'a> {
    pub obj: i32,
    pub count: i32,
    pub name: &'a str,
}

/// What a paint needs besides the slots.
#[derive(Clone, Copy)]
pub struct GridStyle {
    pub ramp: Ramp,
    pub glyphs: Glyphs,
}

/// The grid's retained buffers: the phosphor over the whole grid (allocated
/// on the first paint that draws) and the projection scratch.
#[derive(Default)]
pub struct InventoryGrid {
    phosphor: Option<Phosphor>,
    scratch: Scratch,
    wires: Vec<Option<Arc<Wireframe>>>,
}

/// How many slots fit across `width` cells, at least two; `None` when the
/// pane is too narrow for a grid.
pub fn slots_across(width: u16) -> Option<u16> {
    let across = (width / SLOT_COLS).min(MAX_ACROSS);
    (across >= 2).then_some(across)
}

/// The rows a grid of `count` slots needs in `width` cells; `0` when the
/// grid does not apply.
pub fn rows_needed(width: u16, count: usize) -> u16 {
    slots_across(width).map_or(0, |across| {
        let lines = count.div_ceil(usize::from(across));
        u16::try_from(lines)
            .unwrap_or(u16::MAX)
            .saturating_mul(SLOT_ROWS)
    })
}

impl InventoryGrid {
    /// Draw the slots into `area`. Returns the rows used, or `None` when
    /// nothing was drawn: the area is too narrow or short, or no slot has a
    /// wireframe yet (the buffer is then untouched).
    pub fn paint<'s>(
        &mut self,
        buf: &mut Buffer,
        area: Rect,
        slots: impl ExactSizeIterator<Item = Slot<'s>> + Clone,
        style: GridStyle,
        feed: &mut ModelFeed<'_>,
    ) -> Option<u16> {
        let across = slots_across(area.width)?;
        let count = slots.len();
        let lines =
            (area.height / SLOT_ROWS).min(u16::try_from(count.div_ceil(usize::from(across))).ok()?);
        if lines == 0 {
            return None;
        }
        let shown = slots.take(count.min(usize::from(lines * across)));
        self.resolve(shown.clone(), feed);
        if self.wires.iter().all(Option::is_none) {
            return None;
        }
        let grid = Rect::new(area.x, area.y, across * SLOT_COLS, lines * SLOT_ROWS);
        let mut phosphor = self.phosphor.take().unwrap_or_default();
        phosphor.resize(grid.width, grid.height);
        phosphor.clear();
        self.stroke_thumbs(&mut phosphor, across);
        VectorWidget::new(&phosphor)
            .ramp(style.ramp)
            .glyphs(style.glyphs)
            .render(grid, buf);
        self.phosphor = Some(phosphor);
        self.label(buf, grid, shown, across);
        Some(lines * SLOT_ROWS)
    }

    /// Stroke each resolved wireframe into its slot's thumbnail.
    fn stroke_thumbs(&mut self, phosphor: &mut Phosphor, across: u16) {
        for (index, wire) in self.wires.iter().enumerate() {
            if let Some(wire) = wire {
                let (col, row) = slot_origin(index, across);
                let rect = thumb_rect(col, row);
                let mut beam = Thumb { phosphor, rect };
                draw_wireframe_in(wire, &mut self.scratch, YAW, PITCH, &mut beam);
            }
        }
    }

    /// The wireframe of each shown slot's item, `None` where it is not
    /// available (yet).
    fn resolve<'s>(&mut self, slots: impl Iterator<Item = Slot<'s>>, feed: &mut ModelFeed<'_>) {
        let now = Instant::now();
        feed.cache.begin_frame();
        self.wires.clear();
        for slot in slots {
            self.wires.push(slot_wire(feed, &slot, now));
        }
    }

    /// The count and short name in the columns beside each thumbnail.
    fn label<'s>(
        &self,
        buf: &mut Buffer,
        grid: Rect,
        slots: impl Iterator<Item = Slot<'s>>,
        across: u16,
    ) {
        let dim = Style::default().add_modifier(Modifier::DIM);
        for (index, slot) in slots.enumerate() {
            let (col, row) = slot_origin(index, across);
            let x0 = grid.x + col * SLOT_COLS + THUMB_COLS;
            let right = grid.x + (col + 1) * SLOT_COLS;
            let y = grid.y + row * SLOT_ROWS;
            if slot.count > 1 {
                let mut x = x0;
                let count = CountText(slot.count);
                put_fmt(
                    buf,
                    (&mut x, y),
                    right,
                    Style::default(),
                    format_args!("{count}"),
                );
            }
            let end = slot
                .name
                .char_indices()
                .nth(NAME_CHARS)
                .map_or(slot.name.len(), |(at, _)| at);
            let mut x = x0;
            put(buf, &mut x, y + 1, right, &slot.name[..end], dim);
        }
    }
}

/// The wireframe of a slot's item, building it if the frame's allowance
/// permits.
fn slot_wire(feed: &mut ModelFeed<'_>, slot: &Slot<'_>, now: Instant) -> Option<Arc<Wireframe>> {
    let obj = usize::try_from(slot.obj).ok()?;
    let model = feed.source.obj(obj, slot.count)?;
    feed.cache.get(&[model], now, |ids| feed.source.build(ids))
}

/// The grid cell `(column, row)` slot `index` sits in.
fn slot_origin(index: usize, across: u16) -> (u16, u16) {
    let across = usize::from(across);
    ((index % across) as u16, (index / across) as u16)
}

/// The dot rectangle `(x, y, width, height)` of the thumbnail in grid cell
/// `(col, row)`.
fn thumb_rect(col: u16, row: u16) -> (f32, f32, f32, f32) {
    (
        f32::from(col * SLOT_COLS) * 2.0,
        f32::from(row * SLOT_ROWS) * 4.0,
        f32::from(THUMB_COLS) * 2.0,
        f32::from(SLOT_ROWS) * 4.0,
    )
}

/// A stack count in at most four characters: `999`, `9999`, `125k`, `12M`.
pub fn count_text(count: i32) -> String {
    CountText(count).to_string()
}

/// [`count_text`] as a value that formats without allocating.
struct CountText(i32);

impl std::fmt::Display for CountText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            count @ ..=9_999 => write!(f, "{count}"),
            count @ 10_000..=999_999 => write!(f, "{}k", count / 1000),
            count => write!(f, "{}M", (count / 1_000_000).min(999)),
        }
    }
}

/// A thumbnail's beam: maps a wireframe's `-1..1` square onto a rectangle of
/// the grid's dots, constant energy.
struct Thumb<'a> {
    phosphor: &'a mut Phosphor,
    /// Dot `(x, y, width, height)`.
    rect: (f32, f32, f32, f32),
}

impl Thumb<'_> {
    fn ndc(&self, u: f32, v: f32) -> (f32, f32) {
        let (x, y, width, height) = self.rect;
        self.phosphor
            .dot_to_ndc(x + (u + 1.0) * 0.5 * width, y + (1.0 - v) * 0.5 * height)
    }
}

impl Beam for Thumb<'_> {
    fn segment(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, _brightness: f32) {
        self.trace(x0, y0, x1, y1, THUMB_ENERGY);
    }

    fn trace(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, brightness: f32) {
        let ((ax, ay), (bx, by)) = (self.ndc(x0, y0), self.ndc(x1, y1));
        self.phosphor.trace(ax, ay, bx, by, brightness);
    }

    fn point(&mut self, x: f32, y: f32, brightness: f32) {
        let (x, y) = self.ndc(x, y);
        self.phosphor.plot(x, y, brightness);
    }
}

#[cfg(test)]
#[path = "inventory_tests.rs"]
mod tests;
