//! One paint frame's layout: every rectangle a renderer draws, in
//! applet pixels, from a [`PaintView`](super::paint::PaintView) and one
//! measured cell width.
//!
//! Widths are `chars().count() as f32 * cell_w`, as rs2b0t's monospace
//! `charW`, so the layout needs no text-measure callback and its tests
//! need no font. The renderer measures `cell_w` once per frame (the
//! width of "0" at the body size) and maps each rectangle with
//! `min + v * s`.

mod items;
mod layout;
mod rect;
mod text;

pub use items::{ButtonItem, ChromeItem, FooterLayout, PaintSlot, RowItem, TabItem};
pub use layout::PaintLayout;
pub use rect::PaintRect;
pub use text::clipped_prefix;
