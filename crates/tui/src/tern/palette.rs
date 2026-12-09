//! The phosphor colours of the SVG scope, from the TUI's theme: the same
//! seven ramp steps the braille viewport colours its cells with.

use frontend_core::{Rgb, ThemePreset};

use crate::vector::scene::svg::LEVELS;

const MONO_RAMP: [&str; LEVELS] = [
    "#3a3a3a", "#5c5c5c", "#808080", "#a3a3a3", "#c4c4c4", "#e2e2e2", "#ffffff",
];

/// The colours of one theme's scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    /// Strokes, dim to hot.
    pub ramp: [String; LEVELS],
    /// The scope's background.
    pub backdrop: &'static str,
    /// The selected target's mark.
    pub selected: String,
    /// The hovered target's mark.
    pub hover: String,
}

fn hex(rgb: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb.0, rgb.1, rgb.2)
}

impl Palette {
    /// The scope's colours under `theme`.
    pub fn of(theme: ThemePreset) -> Self {
        let backdrop = match theme {
            ThemePreset::Amber => "#0a0703",
            ThemePreset::Green => "#031a08",
            ThemePreset::Mono => "#080808",
        };
        match theme.tokens() {
            Some(tokens) => Self {
                ramp: tokens.ramp.map(hex),
                backdrop,
                selected: hex(tokens.emphasis),
                hover: hex(tokens.text),
            },
            None => Self {
                ramp: MONO_RAMP.map(str::to_owned),
                backdrop,
                selected: "#ffffff".to_owned(),
                hover: "#c4c4c4".to_owned(),
            },
        }
    }
}
