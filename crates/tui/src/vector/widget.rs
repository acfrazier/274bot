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

/// The glyphs a cell's dots are drawn with. The dot grid is the same for all
/// three (2x4 to a cell); Quadrant and ASCII fold it down at the widget.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Glyphs {
    /// Unicode braille, 2x4 dots a cell.
    #[default]
    Braille,
    /// Block quadrants, 2x2 a cell: terminals and fonts without braille.
    Quadrant,
    /// Plain ASCII density, `.-:+*#`, for a locale that is not UTF-8.
    Ascii,
}

/// ASCII density characters, sparse to dense.
const ASCII_DENSITY: [char; 6] = ['.', '-', ':', '+', '*', '#'];
/// Quadrant glyphs by bits: top-left 1, top-right 2, bottom-left 4,
/// bottom-right 8.
const QUADRANTS: [char; 16] = [
    ' ', '▘', '▝', '▀', '▖', '▌', '▞', '▛', '▗', '▚', '▐', '▜', '▄', '▙', '▟', '█',
];

impl Glyphs {
    /// The saved or flag spelling: `braille`, `quad` or `ascii`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "braille" => Some(Self::Braille),
            "quad" => Some(Self::Quadrant),
            "ascii" => Some(Self::Ascii),
            _ => None,
        }
    }

    /// What the terminal can draw: braille, unless the locale is not UTF-8
    /// (ASCII) or the terminal is the Linux console (quadrants). Read once
    /// per process.
    pub fn detect() -> Self {
        static DETECTED: LazyLock<Glyphs> = LazyLock::new(Glyphs::from_environment);
        *DETECTED
    }

    fn from_environment() -> Self {
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"].into_iter().find_map(env_var);
        Self::from_terminal(env_var("TERM").as_deref(), locale.as_deref())
    }

    /// The glyph set for a terminal type and the locale in effect (`None`
    /// when none is set, which reads as UTF-8).
    pub fn from_terminal(term: Option<&str>, locale: Option<&str>) -> Self {
        let utf8 = locale.is_none_or(|locale| {
            let locale = locale.to_ascii_lowercase();
            locale.contains("utf-8") || locale.contains("utf8")
        });
        if !utf8 {
            Self::Ascii
        } else if term == Some("linux") {
            Self::Quadrant
        } else {
            Self::Braille
        }
    }

    /// The glyph for a cell whose lit dots are `bits` (braille bit order).
    fn glyph(self, bits: u8) -> char {
        match self {
            Self::Braille => braille_char(bits),
            Self::Quadrant => QUADRANTS[usize::from(quadrant_bits(bits))],
            Self::Ascii => ASCII_DENSITY[ascii_step(bits)],
        }
    }
}

/// An environment variable, `None` when unset or empty.
fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Fold braille's 2x4 dots into 2x2 quadrants: a quadrant is lit when either
/// of its two dots is.
fn quadrant_bits(bits: u8) -> u8 {
    let lit = |mask: u8| u8::from(bits & mask != 0);
    // Braille: left column 0x01 0x02 0x04 0x40, right column 0x08 0x10 0x20 0x80.
    lit(0x01 | 0x02) | lit(0x08 | 0x10) << 1 | lit(0x04 | 0x40) << 2 | lit(0x20 | 0x80) << 3
}

/// The density step (0-5) of a cell with some dots lit.
fn ascii_step(bits: u8) -> usize {
    (bits.count_ones().saturating_sub(1) as usize * 6 / 8).min(5)
}

/// Borrowed view of a [`Phosphor`] buffer.
pub struct VectorWidget<'a> {
    phosphor: &'a Phosphor,
    palette: Palette,
    ramp: Ramp,
    glyphs: Glyphs,
}

impl<'a> VectorWidget<'a> {
    pub fn new(phosphor: &'a Phosphor) -> Self {
        Self {
            phosphor,
            palette: Palette::detect(),
            ramp: Ramp::default(),
            glyphs: Glyphs::Braille,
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

    /// Draw the cells with `glyphs` instead of braille.
    pub fn glyphs(mut self, glyphs: Glyphs) -> Self {
        self.glyphs = glyphs;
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
                    cell.set_char(self.glyphs.glyph(bits));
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

#[cfg(test)]
#[path = "widget_tests.rs"]
mod tests;
