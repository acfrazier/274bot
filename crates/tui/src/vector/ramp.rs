//! How a cell's tone becomes a colour: the 0.3.1 green phosphor, a theme's
//! seven-step ramp, or bold and dim only.
//!
//! The ramp is quantised to seven steps before it reaches the cell, so
//! neighbouring cells share a style and the terminal diff stays short.

use frontend_core::ThemePreset;
use ratatui::buffer::Cell;
use ratatui::style::{Color, Modifier};

use super::widget::Palette;
use crate::theme::{color, Depth};

/// Tone below which each step applies; a tone past the last limit is the
/// seventh step.
pub const STEP_LIMITS: [f32; 6] = [0.20, 0.40, 0.60, 0.80, 0.93, 0.985];
/// Mono: dim below this tone, bold from [`MONO_BOLD`].
const MONO_DIM: f32 = 0.4;
const MONO_BOLD: f32 = 0.8;

/// The amber steps for a 256-colour terminal, dim to hot: xterm indices
/// picked by eye against `#4A3109 .. #FFF1C0` (the 6x6x6 cube's nearest
/// match for the dark steps is olive, not amber).
pub const AMBER_256: [u8; 7] = [58, 94, 136, 172, 214, 221, 230];

/// A cell's colouring.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Ramp {
    /// The continuous green phosphor of the radar.
    #[default]
    Green,
    /// A theme's seven steps, dim to hot, already at the terminal's depth.
    Steps([Color; 7]),
    /// The terminal's own colours: dim, plain and bold.
    Mono,
}

impl Ramp {
    /// The ramp of `preset` at `depth`.
    pub fn for_theme(preset: ThemePreset, depth: Depth) -> Self {
        match (preset, depth) {
            (ThemePreset::Amber, Depth::Indexed) => Self::Steps(AMBER_256.map(Color::Indexed)),
            _ => match preset.tokens() {
                Some(tokens) => Self::Steps(tokens.ramp.map(|rgb| color(rgb, depth))),
                None => Self::Mono,
            },
        }
    }

    /// The step (0-6) a tone falls in.
    pub fn step(tone: f32) -> usize {
        STEP_LIMITS
            .iter()
            .position(|limit| tone < *limit)
            .unwrap_or(STEP_LIMITS.len())
    }

    /// The scope background; `None` leaves the terminal's own (Mono).
    pub(super) fn background(self, palette: Palette) -> Option<Color> {
        (self != Self::Mono).then(|| palette.background())
    }

    /// Colour `cell`'s foreground for a lit `tone`.
    pub(super) fn paint(self, cell: &mut Cell, palette: Palette, tone: f32) {
        match self {
            Self::Green => {
                cell.set_fg(palette.foreground(tone));
            }
            Self::Steps(steps) => {
                cell.set_fg(steps[Self::step(tone)]);
            }
            Self::Mono if tone < MONO_DIM => {
                cell.modifier.insert(Modifier::DIM);
            }
            Self::Mono if tone >= MONO_BOLD => {
                cell.modifier.insert(Modifier::BOLD);
            }
            Self::Mono => {}
        }
    }
}

#[cfg(test)]
#[path = "ramp_tests.rs"]
mod tests;
