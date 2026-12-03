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

    fn background(self) -> Color {
        match self {
            Palette::TrueColor => SCOPE_BLACK,
            Palette::Ansi256 => Color::Indexed(16),
        }
    }

    fn foreground(self, tone: f32) -> Color {
        let (r, g, b) = phosphor_rgb(tone);
        match self {
            Palette::TrueColor => Color::Rgb(r, g, b),
            Palette::Ansi256 => Color::Indexed(nearest_green(r, g, b)),
        }
    }
}

fn nearest_green(r: u8, g: u8, b: u8) -> u8 {
    let dist = |c: (u8, u8, u8)| {
        let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2);
        d(r, c.0) + d(g, c.1) + d(b, c.2)
    };
    ANSI_GREENS
        .iter()
        .min_by_key(|(_, rgb)| dist(*rgb))
        .map_or(46, |(index, _)| *index)
}

/// Borrowed view of a [`Phosphor`] buffer.
pub struct VectorWidget<'a> {
    phosphor: &'a Phosphor,
    palette: Palette,
}

impl<'a> VectorWidget<'a> {
    pub fn new(phosphor: &'a Phosphor) -> Self {
        Self {
            phosphor,
            palette: Palette::detect(),
        }
    }

    pub fn palette(mut self, palette: Palette) -> Self {
        self.palette = palette;
        self
    }
}

impl Widget for VectorWidget<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let bg = self.palette.background();
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                buf[(x, y)].reset();
                buf[(x, y)].set_bg(bg);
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
                if bits == 0 && bloom_t < BLOOM_BG_FLOOR {
                    continue;
                }

                let cell = &mut buf[(area.x + cx as u16, area.y + cy as u16)];
                if bits != 0 {
                    cell.set_char(braille_char(bits));
                    cell.set_fg(self.palette.foreground(lit_tone));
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

#[cfg(test)]
mod tests {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    use super::*;
    use crate::vector::phosphor::Phosphor;

    fn render(p: &Phosphor, w: u16, h: u16) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal
            .draw(|frame| {
                frame.render_widget(
                    VectorWidget::new(p).palette(Palette::TrueColor),
                    frame.area(),
                )
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn braille_bits(sym: &str) -> Option<u8> {
        let u = sym.chars().next()? as u32;
        (0x2800..=0x28FF).contains(&u).then(|| (u - 0x2800) as u8)
    }

    #[test]
    fn horizontal_segment_lights_one_dot_row_in_one_cell_row() {
        let mut p = Phosphor::new();
        p.bloom = false;
        p.resize(16, 6);
        // Cell row 2 covers dots y=8..11. A line at y=9.25 sits between dot
        // rows 9 and 10; only the nearer row (9) may light.
        let (x0, y) = p.dot_to_ndc(4.0, 9.25);
        let (x1, _) = p.dot_to_ndc(28.0, 9.25);
        p.stroke(x0, y, x1, y, 2.0);

        let buf = render(&p, 16, 6);
        let row9 = braille_bit(0, 1) | braille_bit(1, 1);
        let mut lit = 0usize;
        for y in 0..6u16 {
            for x in 0..16u16 {
                let sym = buf[(x, y)].symbol();
                if sym == " " {
                    continue;
                }
                lit += 1;
                assert_eq!(y, 2, "glyph at ({x},{y}) = {sym:?} outside target row");
                let bits = braille_bits(sym).expect("braille glyph");
                assert_eq!(bits & !row9, 0, "line is thicker than one dot: {bits:#04x}");
            }
        }
        assert!(lit >= 10, "expected a continuous run of cells, lit={lit}");
    }

    #[test]
    fn shallow_diagonal_is_continuous_one_dot_per_column() {
        let mut p = Phosphor::new();
        p.bloom = false;
        p.resize(20, 6);
        let (x0, y0) = p.dot_to_ndc(2.0, 3.0);
        let (x1, y1) = p.dot_to_ndc(37.0, 19.0);
        p.stroke(x0, y0, x1, y1, 1.0);

        let buf = render(&p, 20, 6);
        for dx in 2..=37usize {
            let lit: usize = (0..6u16)
                .map(|cy| {
                    let bits = braille_bits(buf[((dx / 2) as u16, cy)].symbol()).unwrap_or(0);
                    (0..4)
                        .filter(|&ly| bits & braille_bit(dx % 2, ly) != 0)
                        .count()
                })
                .sum();
            assert_eq!(lit, 1, "dot column {dx} has {lit} lit dots");
        }
    }

    #[test]
    fn empty_area_is_painted_scope_black_without_glyphs() {
        let mut p = Phosphor::new();
        p.resize(12, 8);
        let buf = render(&p, 12, 8);
        for c in buf.content() {
            assert_eq!(c.symbol(), " ");
            assert_eq!(c.bg, SCOPE_BLACK);
        }
    }

    #[test]
    fn decayed_buffer_renders_fully_blank() {
        let mut p = Phosphor::new();
        p.bloom = true;
        p.resize(12, 8);
        p.stroke(-0.8, 0.2, 0.8, -0.2, 4.0);
        p.refresh_bloom();
        let before = render(&p, 12, 8);
        assert!(
            before.content().iter().any(|c| c.symbol() != " "),
            "pre-decay frame must show the stroke"
        );

        p.decay(3.0);
        p.refresh_bloom();
        let after = render(&p, 12, 8);
        for c in after.content() {
            assert_eq!(c.symbol(), " ", "stray glyph {:?}", c.symbol());
            assert_eq!(c.bg, SCOPE_BLACK, "stray bloom");
        }
    }

    #[test]
    fn persistence_trail_renders_dimmer_than_the_live_beam() {
        let mut p = Phosphor::new();
        p.bloom = false;
        p.resize(12, 8);
        p.stroke(-0.7, 0.0, 0.7, 0.0, 1.0);
        let live = render(&p, 12, 8);
        p.decay(0.05);
        let trail = render(&p, 12, 8);
        let green = |buf: &ratatui::buffer::Buffer| {
            buf.content()
                .iter()
                .filter_map(|c| match c.fg {
                    Color::Rgb(_, g, _) if c.symbol() != " " => Some(g),
                    _ => None,
                })
                .max()
                .unwrap_or(0)
        };
        let (g_live, g_trail) = (green(&live), green(&trail));
        assert!(g_trail > 0, "the trail must still show");
        assert!(g_trail < g_live, "trail {g_trail} vs live {g_live}");
    }

    #[test]
    fn ansi256_palette_uses_indexed_greens_and_no_bloom_tint() {
        let mut p = Phosphor::new();
        p.bloom = true;
        p.resize(12, 8);
        p.stroke(-0.8, 0.0, 0.8, 0.0, 2.0);
        p.refresh_bloom();
        let mut terminal = Terminal::new(TestBackend::new(12, 8)).unwrap();
        terminal
            .draw(|frame| {
                frame.render_widget(
                    VectorWidget::new(&p).palette(Palette::Ansi256),
                    frame.area(),
                )
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        assert!(buf.content().iter().any(|c| c.symbol() != " "));
        for c in buf.content() {
            assert_eq!(c.bg, Color::Indexed(16));
            if c.symbol() != " " {
                let Color::Indexed(i) = c.fg else {
                    panic!("expected an indexed fg, got {:?}", c.fg);
                };
                assert!(ANSI_GREENS.iter().any(|(g, _)| *g == i), "fg {i}");
            }
        }
    }
}
