//! Ratatui widget: braille glyphs + phosphor ramp + bloom background.
//!
//! Dot presence is a threshold, not a dither: a vector monitor draws
//! continuous lines whose *brightness* varies, so intensity goes into the
//! cell colour and the braille dots only carry the beam's path (the
//! rasteriser already lays strokes one dot thick). A dot lights when it
//! clears [`DOT_FLOOR`] and holds [`CELL_RELATIVE`] of its cell's brightest
//! dot, because each cell has a single foreground colour.
//!
//! The whole area is painted scope-black so the terminal's own background
//! never shows through. Allocation-free on the cell path (`Cell::set_char`,
//! no `format!`).

use std::sync::LazyLock;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::widgets::Widget;

use super::phosphor::{
    braille_bit, braille_char, phosphor_rgb, tone_map, Phosphor, BLOOM_BG_CAP, BLOOM_BG_FLOOR,
    BLOOM_GAIN,
};
use super::ramp::Ramp;

/// Intensity below which a dot never lights (the dim end of a decaying
/// trail; about tone 0.08).
pub const DOT_FLOOR: f32 = 0.04;
/// A cell has one foreground colour, so a dot lights only at this share of
/// the cell's brightest dot: a fresh stroke hides the dim trail it shares a
/// cell with, and cells holding only trail keep it at the trail's colour.
pub const CELL_RELATIVE: f32 = 0.85;
/// The cell peak is capped here before the relative test, so a short hot
/// stroke does not erase an ordinary one crossing the same cell.
pub const CELL_RELATIVE_CAP: f32 = 1.5;
/// Truecolor scope background.
const SCOPE_BLACK: Color = Color::Rgb(0, 0, 0);
/// xterm-256 greens, dark to hot, for terminals without truecolor.
const ANSI_GREENS: [(u8, (u8, u8, u8)); 10] = [
    (22, (0x00, 0x5f, 0x00)),
    (28, (0x00, 0x87, 0x00)),
    (34, (0x00, 0xaf, 0x00)),
    (40, (0x00, 0xd7, 0x00)),
    (46, (0x00, 0xff, 0x00)),
    (83, (0x5f, 0xff, 0x5f)),
    (120, (0x87, 0xff, 0x87)),
    (157, (0xaf, 0xff, 0xaf)),
    (194, (0xd7, 0xff, 0xd7)),
    (231, (0xff, 0xff, 0xff)),
];

/// How colours reach the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Palette {
    /// 24-bit `Color::Rgb` (iTerm2, kitty, WezTerm, …).
    TrueColor,
    /// xterm-256 indices (macOS Terminal.app and friends). No bloom tint:
    /// the darkest 256-colour green is too bright for a background.
    Ansi256,
}

impl Palette {
    /// `COLORTERM=truecolor|24bit` selects [`Palette::TrueColor`]; anything
    /// else falls back to 256 colours. Read once per process.
    pub fn detect() -> Self {
        static DETECTED: LazyLock<Palette> =
            LazyLock::new(|| match std::env::var("COLORTERM").as_deref() {
                Ok("truecolor") | Ok("24bit") => Palette::TrueColor,
                _ => Palette::Ansi256,
            });
        *DETECTED
    }

    pub(super) fn background(self) -> Color {
        match self {
            Palette::TrueColor => SCOPE_BLACK,
            Palette::Ansi256 => Color::Indexed(16),
        }
    }

    pub(super) fn foreground(self, tone: f32) -> Color {
        let (r, g, b) = phosphor_rgb(tone);
        match self {
            Palette::TrueColor => Color::Rgb(r, g, b),
            Palette::Ansi256 => Color::Indexed(nearest_green(r, g, b)),
        }
    }
}

fn nearest_green(r: u8, g: u8, b: u8) -> u8 {
    ANSI_GREENS
        .iter()
        .min_by_key(|(_, rgb)| chan_dist(r, rgb.0) + chan_dist(g, rgb.1) + chan_dist(b, rgb.2))
        .map_or(46, |(index, _)| *index)
}

/// The squared channel difference between two colour components.
fn chan_dist(a: u8, b: u8) -> i32 {
    (i32::from(a) - i32::from(b)).pow(2)
}

/// Borrowed view of a [`Phosphor`] buffer.
pub struct VectorWidget<'a> {
    phosphor: &'a Phosphor,
    palette: Palette,
    ramp: Ramp,
}

impl<'a> VectorWidget<'a> {
    pub fn new(phosphor: &'a Phosphor) -> Self {
        Self {
            phosphor,
            palette: Palette::detect(),
            ramp: Ramp::default(),
        }
    }

    pub fn palette(mut self, palette: Palette) -> Self {
        self.palette = palette;
        self
    }

    /// Colour the cells with `ramp` instead of the green phosphor.
    pub fn ramp(mut self, ramp: Ramp) -> Self {
        self.ramp = ramp;
        self
    }
}

impl Widget for VectorWidget<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let bg = self.ramp.background(self.palette);
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                buf[(x, y)].reset();
                if let Some(bg) = bg {
                    buf[(x, y)].set_bg(bg);
                }
            }
        }
        let p = self.phosphor;
        let cols = (p.cols() as usize).min(area.width as usize);
        let rows = (p.rows() as usize).min(area.height as usize);
        if cols == 0 || rows == 0 {
            return;
        }
        let pcols = p.cols() as usize;
        let bloom = p.bloom_cells();
        let has_bloom = self.palette == Palette::TrueColor
            && p.bloom
            && bloom.len() >= pcols * p.rows() as usize;

        for cy in 0..rows {
            for cx in 0..cols {
                let (bits, lit_tone, bloom_t) = cell_paint(p, bloom, pcols, cx, cy, has_bloom);
                if bits == 0 && bloom_t < BLOOM_BG_FLOOR {
                    continue;
                }

                let cell = &mut buf[(area.x + cx as u16, area.y + cy as u16)];
                if bits != 0 {
                    cell.set_char(braille_char(bits));
                    self.ramp.paint(cell, self.palette, lit_tone);
                }
                if bloom_t >= BLOOM_BG_FLOOR {
                    let (r, g, b) = phosphor_rgb(bloom_t);
                    cell.set_bg(Color::Rgb(
                        r.min(BLOOM_BG_CAP.0),
                        g.min(BLOOM_BG_CAP.1),
                        b.min(BLOOM_BG_CAP.2),
                    ));
                }
            }
        }
    }
}

/// One cell's braille bits, lit tone and bloom tone: the dots' peaks
/// kept above the cell's floor, and the bloom cell's tone when blooming.
fn cell_paint(
    p: &Phosphor,
    bloom: &[f32],
    pcols: usize,
    cx: usize,
    cy: usize,
    has_bloom: bool,
) -> (u8, f32, f32) {
    let mut dots = [0.0_f32; 8];
    let mut cell_peak = 0.0_f32;
    for ly in 0..4 {
        for lx in 0..2 {
            let i = p.intensity_at_dot(cx * 2 + lx, cy * 4 + ly);
            dots[ly * 2 + lx] = i;
            cell_peak = cell_peak.max(i);
        }
    }
    let keep = (CELL_RELATIVE * cell_peak.min(CELL_RELATIVE_CAP)).max(DOT_FLOOR);
    let mut bits: u8 = 0;
    for (k, &i) in dots.iter().enumerate() {
        if i >= keep {
            bits |= braille_bit(k % 2, k / 2);
        }
    }
    let lit_tone = tone_map(cell_peak);
    let bloom_t = if has_bloom {
        tone_map(bloom[cy * pcols + cx] * BLOOM_GAIN)
    } else {
        0.0
    };
    (bits, lit_tone, bloom_t)
}
