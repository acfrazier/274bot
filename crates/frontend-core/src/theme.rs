//! Shared colour themes: named palettes both front ends can draw from. The
//! panel keeps its own saved `chrome` colours; the TUI saves its choice
//! under its own key ([`crate::tui_prefs::TUI_THEME_KEY`]), so the two are
//! configured separately and never share one mutable setting.
//!
//! Amber is the default and matches the panel's `#FFB000` chrome
//! (`crates/panel/src/theme.rs`); Green keeps the 0.3.1 scope; Mono carries
//! no colours at all: a front end draws it with the terminal's own colours
//! and bold, dim and reverse only.

/// One 24-bit colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// The colours of one palette. `ramp` runs dim to hot: seven steps for
/// phosphor-style scenes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeTokens {
    /// Body text.
    pub text: Rgb,
    /// De-emphasised text.
    pub dim: Rgb,
    /// Lines and borders.
    pub lines: Rgb,
    /// Fills behind text.
    pub fill: Rgb,
    /// Emphasis: the focused pane, headings.
    pub emphasis: Rgb,
    /// Seven-step intensity ramp, dim to hot.
    pub ramp: [Rgb; 7],
}

const AMBER: ThemeTokens = ThemeTokens {
    text: Rgb(0xFF, 0xB0, 0x00),
    dim: Rgb(0xB0, 0x7A, 0x1A),
    lines: Rgb(0x6E, 0x4A, 0x10),
    fill: Rgb(0x14, 0x0C, 0x00),
    emphasis: Rgb(0xFF, 0xD0, 0x60),
    ramp: [
        Rgb(0x4A, 0x31, 0x09),
        Rgb(0x7A, 0x52, 0x12),
        Rgb(0xB0, 0x7A, 0x1A),
        Rgb(0xE0, 0x9A, 0x0A),
        Rgb(0xFF, 0xB0, 0x00),
        Rgb(0xFF, 0xD0, 0x60),
        Rgb(0xFF, 0xF1, 0xC0),
    ],
};

const GREEN: ThemeTokens = ThemeTokens {
    text: Rgb(0x33, 0xFF, 0x66),
    dim: Rgb(0x1E, 0x99, 0x44),
    lines: Rgb(0x0F, 0x5A, 0x26),
    fill: Rgb(0x03, 0x1A, 0x08),
    emphasis: Rgb(0xD8, 0xFF, 0xE0),
    ramp: [
        Rgb(0x0A, 0x3A, 0x12),
        Rgb(0x11, 0x60, 0x2A),
        Rgb(0x1E, 0x99, 0x44),
        Rgb(0x2C, 0xD3, 0x5C),
        Rgb(0x33, 0xFF, 0x66),
        Rgb(0xA0, 0xFF, 0xB6),
        Rgb(0xD8, 0xFF, 0xE0),
    ],
};

/// A named palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemePreset {
    #[default]
    Amber,
    Green,
    Mono,
}

impl ThemePreset {
    /// Every preset, in cycling order.
    pub const ALL: [ThemePreset; 3] = [Self::Amber, Self::Green, Self::Mono];

    /// The saved spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Amber => "amber",
            Self::Green => "green",
            Self::Mono => "mono",
        }
    }

    /// The preset a saved spelling names; `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| preset.as_str() == text)
    }

    /// The preset after this one, wrapping.
    pub fn next(self) -> Self {
        match self {
            Self::Amber => Self::Green,
            Self::Green => Self::Mono,
            Self::Mono => Self::Amber,
        }
    }

    /// The palette's colours; `None` for Mono, which uses the terminal's own.
    pub fn tokens(self) -> Option<&'static ThemeTokens> {
        match self {
            Self::Amber => Some(&AMBER),
            Self::Green => Some(&GREEN),
            Self::Mono => None,
        }
    }
}

impl serde::Serialize for ThemePreset {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// Never fails: an unknown or malformed value (for example one a newer
/// release wrote) reads as the default and leaves the rest of the document.
impl<'de> serde::Deserialize<'de> for ThemePreset {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(value.as_str().and_then(Self::parse).unwrap_or_default())
    }
}

#[cfg(test)]
#[path = "theme_tests.rs"]
mod tests;
