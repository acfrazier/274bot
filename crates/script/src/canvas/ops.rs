//! The recorded canvas operation vocabulary, its error type and the dirty-rect
//! raster it produces.

use super::geom::{DrawExtras, LineJoinKind, PathSeg, TextAlign, TextBaseline};

/// A failure returned by a Canvas operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CanvasError {
    #[error("IndexSizeError: radius must be non-negative")]
    NegativeRadius,
    #[error("canvas: createLinearGradient not finite")]
    LinearGradientNotFinite,
    #[error("canvas: exceeded gradients")]
    ExceededGradients,
    #[error("canvas: createRadialGradient not finite")]
    RadialGradientNotFinite,
    #[error("IndexSizeError: radii must be non-negative")]
    NegativeRadii,
    #[error("IndexSizeError: offset must be in [0, 1]")]
    OffsetOutOfRange,
    #[error("SyntaxError: invalid color")]
    InvalidColor,
    #[error("canvas: unknown gradient")]
    UnknownGradient,
    #[error("canvas: exceeded gradient stops")]
    ExceededGradientStops,
    #[error("canvas: measureText exceeds {MAX_PAINT_TEXT} byte cap")]
    MeasureTextTooLong,
    #[error("canvas: measureText requires canvas raster support")]
    MeasureTextUnavailable,
}

/// Max recorded canvas ops per onPaint call / paint frame.
pub const MAX_CANVAS_OPS: usize = 256;
/// Max UTF-8 bytes per fillText / measureText string.
pub const MAX_PAINT_TEXT: usize = 512;
/// Font size cap (CSS parser and decode/raster share this).
pub const MAX_FONT_PX: u16 = 256;

/// One recorded draw op. Color is packed `0xRRGGBBAA`.
///
/// Additive `extras` / align / baseline default to the old fillRect/fillText
/// behaviour so previous buffers stay valid.
#[derive(Debug, Clone, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(tag = "op")]
pub enum CanvasOp {
    #[serde(rename = "fillRect")]
    FillRect {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: u32,
        #[serde(default)]
        extras: DrawExtras,
    },
    #[serde(rename = "fillText")]
    FillText {
        text: String,
        x: i32,
        y: i32,
        color: u32,
        font_px: u16,
        mono: bool,
        #[serde(default)]
        align: TextAlign,
        #[serde(default)]
        baseline: TextBaseline,
        #[serde(default)]
        extras: DrawExtras,
    },
    #[serde(rename = "fillPath")]
    FillPath {
        segs: Vec<PathSeg>,
        color: u32,
        extras: DrawExtras,
    },
    #[serde(rename = "strokePath")]
    StrokePath {
        segs: Vec<PathSeg>,
        color: u32,
        line_width: f32,
        line_join: LineJoinKind,
        extras: DrawExtras,
    },
}

impl Eq for CanvasOp {}

impl CanvasOp {
    pub fn fill_rect(x: i32, y: i32, w: i32, h: i32, color: u32) -> Self {
        Self::FillRect {
            x,
            y,
            w,
            h,
            color,
            extras: DrawExtras::default(),
        }
    }

    pub fn fill_text(
        text: impl Into<String>,
        x: i32,
        y: i32,
        color: u32,
        font_px: u16,
        mono: bool,
    ) -> Self {
        Self::FillText {
            text: text.into(),
            x,
            y,
            color,
            font_px,
            mono,
            align: TextAlign::Left,
            baseline: TextBaseline::Alphabetic,
            extras: DrawExtras::default(),
        }
    }
}

/// Dirty-rect pixmap in applet space. Never a full 765×503 unless the ops
/// actually cover that much.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raster {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

impl Raster {
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}
