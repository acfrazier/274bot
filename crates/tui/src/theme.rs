//! The TUI's colour theme: the shared palettes of `frontend_core::theme`
//! applied to a finished frame.
//!
//! Widgets draw with the terminal's default colours, bold, dim and reverse
//! only. One pass over the frame then gives the default foreground the
//! palette's text colour, dim cells its dim colour, box lines its line
//! colour and the yellow focus accent its emphasis colour. The terminal's
//! own background is never touched, so the palette sits on the terminal's
//! black. Mono makes no pass at all. Cells a widget coloured itself (the
//! radar's scope, errors in red) keep their colour.

use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

use frontend_core::{Rgb, ThemePreset, ThemeTokens};

/// Box-drawing cells the border blocks use.
const LINE_CELLS: [char; 11] = ['─', '│', '┌', '┐', '└', '┘', '├', '┤', '┬', '┴', '┼'];

/// How colours reach the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    /// 24-bit colour.
    TrueColor,
    /// The xterm 256-colour cube.
    Indexed,
}

impl Depth {
    /// `COLORTERM=truecolor|24bit` selects [`Depth::TrueColor`].
    pub fn detect() -> Self {
        match crate::vector::widget::Palette::detect() {
            crate::vector::widget::Palette::TrueColor => Self::TrueColor,
            crate::vector::widget::Palette::Ansi256 => Self::Indexed,
        }
    }
}

/// The ratatui colour of `rgb` at `depth`.
pub fn color(rgb: Rgb, depth: Depth) -> Color {
    match depth {
        Depth::TrueColor => Color::Rgb(rgb.0, rgb.1, rgb.2),
        Depth::Indexed => Color::Indexed(cube_index(rgb)),
    }
}

/// The nearest entry of the 6x6x6 colour cube.
fn cube_index(rgb: Rgb) -> u8 {
    let level = |v: u8| ((u16::from(v) * 5 + 127) / 255) as u8;
    16 + 36 * level(rgb.0) + 6 * level(rgb.1) + level(rgb.2)
}

/// The colours of one frame's pass.
struct Pass {
    text: Color,
    dim: Color,
    lines: Color,
    emphasis: Color,
}

impl Pass {
    fn of(tokens: &ThemeTokens, depth: Depth) -> Self {
        Self {
            text: color(tokens.text, depth),
            dim: color(tokens.dim, depth),
            lines: color(tokens.lines, depth),
            emphasis: color(tokens.emphasis, depth),
        }
    }
}

/// Apply `preset` to every cell of `buf`.
pub fn apply(buf: &mut Buffer, preset: ThemePreset, depth: Depth) {
    let Some(tokens) = preset.tokens() else {
        return;
    };
    let pass = Pass::of(tokens, depth);
    for cell in &mut buf.content {
        if cell.modifier.contains(Modifier::DIM) && cell.fg == Color::Reset {
            cell.fg = pass.dim;
            cell.modifier.remove(Modifier::DIM);
        } else if cell.fg == Color::Reset {
            cell.fg = if is_line(cell.symbol()) {
                pass.lines
            } else {
                pass.text
            };
        } else if cell.fg == Color::Yellow {
            cell.fg = pass.emphasis;
        }
    }
}

fn is_line(symbol: &str) -> bool {
    let mut chars = symbol.chars();
    matches!((chars.next(), chars.next()), (Some(ch), None) if LINE_CELLS.contains(&ch))
}

#[cfg(test)]
#[path = "theme_tests.rs"]
mod tests;
