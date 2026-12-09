//! A dot grid's NDC mapping and the tone of a stroke's energy, with no
//! intensity buffer behind them: what a beam that records strokes (the SVG
//! beam) shares with the phosphor.

use super::phosphor::{MIN_SEGMENT_LEN, REF_SEGMENT_LEN, SEGMENT_LEN_EXP, TONE_K};

/// A dot grid's NDC mapping with no intensity buffer behind it: the fit the
/// phosphor uses, for beams that record strokes instead of dots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DotGrid {
    pub width: usize,
    pub height: usize,
}

impl DotGrid {
    pub fn new(width: usize, height: usize) -> Self {
        Self { width, height }
    }

    pub(super) fn map_params(self) -> (f32, f32, f32) {
        let dw = self.width.saturating_sub(1) as f32;
        let dh = self.height.saturating_sub(1) as f32;
        let scale = dw.min(dh) * 0.5;
        (dw * 0.5, dh * 0.5, scale)
    }

    /// NDC to fractional dot coordinates (y down, uniform scale).
    pub fn ndc_to_dot(self, x: f32, y: f32) -> (f32, f32) {
        let (cx, cy, scale) = self.map_params();
        if scale <= 0.0 {
            return (0.0, 0.0);
        }
        (cx + x * scale, cy - y * scale)
    }
}

/// The per-dot energy of a vector-generator stroke `len` NDC long: shorter
/// vectors burn brighter.
pub fn dwell_energy(brightness: f32, len: f32) -> f32 {
    brightness * (REF_SEGMENT_LEN / len.max(MIN_SEGMENT_LEN)).powf(SEGMENT_LEN_EXP)
}

/// The tone a dot of `energy` shows at: `1 - exp(-TONE_K * energy)`.
pub fn tone_of(energy: f32) -> f32 {
    1.0 - (-TONE_K * energy).exp()
}
