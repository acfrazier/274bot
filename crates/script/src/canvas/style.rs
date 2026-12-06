use super::{BoundFail, FillKind, LineJoinKind, Style, TextAlign, TextBaseline, MAX_FONT_PX};
#[cfg(feature = "canvas-raster")]
use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use std::sync::Arc;
#[cfg(feature = "canvas-raster")]
use std::sync::OnceLock;

#[cfg(feature = "canvas-raster")]
const SANS_BYTES: &[u8] = include_bytes!("../../fonts/LiberationSans-Regular.ttf");
#[cfg(feature = "canvas-raster")]
const MONO_BYTES: &[u8] = include_bytes!("../../fonts/LiberationMono-Regular.ttf");

#[cfg(feature = "canvas-raster")]
static SANS: OnceLock<FontRef<'static>> = OnceLock::new();
#[cfg(feature = "canvas-raster")]
static MONO: OnceLock<FontRef<'static>> = OnceLock::new();

#[cfg(feature = "canvas-raster")]
fn sans_font() -> &'static FontRef<'static> {
    SANS.get_or_init(|| FontRef::try_from_slice(SANS_BYTES).expect("Liberation Sans Regular"))
}

#[cfg(feature = "canvas-raster")]
fn mono_font() -> &'static FontRef<'static> {
    MONO.get_or_init(|| FontRef::try_from_slice(MONO_BYTES).expect("Liberation Mono Regular"))
}

#[cfg(feature = "canvas-raster")]
pub fn font_for(mono: bool) -> &'static FontRef<'static> {
    if mono {
        mono_font()
    } else {
        sans_font()
    }
}
#[cfg(feature = "canvas-raster")]
/// Same metrics as [`measure_text`] for a concrete face/size (tests / panel).
pub fn measure_with(font_px: u16, mono: bool, text: &str) -> f64 {
    let font_px = font_px.clamp(1, MAX_FONT_PX);
    let font = font_for(mono);
    let scale = PxScale::from(font_px as f32);
    let scaled = font.as_scaled(scale);
    let mut width = 0.0f32;
    for ch in text.chars() {
        width += scaled.h_advance(font.glyph_id(ch));
    }
    width as f64
}
pub fn pack_rgba(r: u8, g: u8, b: u8, a: u8) -> u32 {
    (u32::from(r) << 24) | (u32::from(g) << 16) | (u32::from(b) << 8) | u32::from(a)
}

pub fn unpack_rgba(color: u32) -> [u8; 4] {
    [
        (color >> 24) as u8,
        (color >> 16) as u8,
        (color >> 8) as u8,
        color as u8,
    ]
}

pub fn parse_color(input: &str) -> Option<u32> {
    let s = input.trim();
    if s.eq_ignore_ascii_case("transparent") {
        return Some(pack_rgba(0, 0, 0, 0));
    }
    if let Some(hex) = s.strip_prefix('#') {
        match hex.len() {
            3 => {
                let n = u32::from_str_radix(hex, 16).ok()?;
                let r = (((n >> 8) & 0xf) * 0x11) as u8;
                let g = (((n >> 4) & 0xf) * 0x11) as u8;
                let b = ((n & 0xf) * 0x11) as u8;
                Some(pack_rgba(r, g, b, 255))
            }
            6 => {
                let n = u32::from_str_radix(hex, 16).ok()?;
                Some((n << 8) | 0xff)
            }
            8 => u32::from_str_radix(hex, 16).ok(),
            _ => None,
        }
    } else if let Some(inner) = s.strip_prefix("rgba(").and_then(|t| t.strip_suffix(')')) {
        parse_rgb_inner(inner, true)
    } else if let Some(inner) = s.strip_prefix("rgb(").and_then(|t| t.strip_suffix(')')) {
        parse_rgb_inner(inner, false)
    } else {
        None
    }
}

fn parse_rgb_inner(inner: &str, with_alpha: bool) -> Option<u32> {
    let mut parts = inner.split(',').map(|p| p.trim());
    let r = parse_rgb_channel(parts.next()?)?;
    let g = parse_rgb_channel(parts.next()?)?;
    let b = parse_rgb_channel(parts.next()?)?;
    let a = if with_alpha {
        let a = parts.next()?.parse::<f64>().ok()?;
        if !a.is_finite() {
            return None;
        }
        (a.clamp(0.0, 1.0) * 255.0).round() as u8
    } else {
        if parts.next().is_some() {
            return None;
        }
        255
    };
    if parts.next().is_some() {
        return None;
    }
    Some(pack_rgba(r, g, b, a))
}

fn parse_rgb_channel(s: &str) -> Option<u8> {
    let n: f64 = s.parse().ok()?;
    if !n.is_finite() {
        return None;
    }
    Some(n.round().clamp(0.0, 255.0) as u8)
}

/// Parse CSS font shorthand enough for `12px monospace` / `10px sans-serif`.
pub fn parse_font(input: &str) -> Option<(u16, bool)> {
    let s = input.trim();
    let px = s.find("px")?;
    let mut start = px;
    let bytes = s.as_bytes();
    while start > 0 {
        let c = bytes[start - 1];
        if c.is_ascii_digit() || c == b'.' {
            start -= 1;
        } else {
            break;
        }
    }
    if start == px {
        return None;
    }
    let size: f64 = s[start..px].parse().ok()?;
    if !size.is_finite() || size <= 0.0 || size > f64::from(MAX_FONT_PX) {
        return None;
    }
    let family = s[px + 2..]
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .to_ascii_lowercase();
    let mono = family == "monospace"
        || family == "courier"
        || family == "courier new"
        || family.contains("liberation mono");
    let sans = family == "sans-serif"
        || family == "sans"
        || family == "arial"
        || family == "helvetica"
        || family.contains("liberation sans");
    if !mono && !sans {
        return None;
    }
    Some((size.round() as u16, mono))
}
/// True when a decoded/recorded font size is inside the parser cap.
pub fn font_px_allowed(font_px: u16) -> bool {
    font_px > 0 && font_px <= MAX_FONT_PX
}

/// The CSS value a declared style property reads back as, or `""` for an
/// unknown name. A rejected assignment reads back as the previous value.
pub(super) fn get_style_value<'a>(style: &'a Style, prop: &str) -> &'a str {
    match prop {
        "font" => style.font_css.as_deref().unwrap_or("10px sans-serif"),
        "fillStyle" => fill_css_value(style),
        "strokeStyle" => style.stroke_css.as_deref().unwrap_or("#000000"),
        "shadowColor" => style.shadow_css.as_deref().unwrap_or("transparent"),
        "lineJoin" => line_join_name(style.line_join),
        "textAlign" => text_align_name(style.text_align),
        "textBaseline" => text_baseline_name(style.text_baseline),
        _ => "",
    }
}

fn fill_css_value(style: &Style) -> &str {
    match style.fill {
        FillKind::Solid(_) => style.fill_css.as_deref().unwrap_or("#000000"),
        FillKind::Gradient(_) => "",
    }
}

fn line_join_name(join: LineJoinKind) -> &'static str {
    match join {
        LineJoinKind::Miter => "miter",
        LineJoinKind::Round => "round",
        LineJoinKind::Bevel => "bevel",
    }
}

fn text_align_name(align: TextAlign) -> &'static str {
    match align {
        TextAlign::Left => "left",
        TextAlign::Center => "center",
        TextAlign::Right => "right",
    }
}

fn text_baseline_name(baseline: TextBaseline) -> &'static str {
    match baseline {
        TextBaseline::Alphabetic => "alphabetic",
        TextBaseline::Top => "top",
        TextBaseline::Middle => "middle",
        TextBaseline::Bottom => "bottom",
    }
}

/// Apply one declared style assignment. A rejected text-align or baseline
/// keyword returns the bound failure it records; other rejects keep the
/// previous value (HTML).
pub(super) fn set_style_value(style: &mut Style, prop: &str, value: &str) -> Option<BoundFail> {
    match prop {
        "textAlign" => set_text_align(style, value),
        "textBaseline" => set_text_baseline(style, value),
        _ => {
            set_css_value(style, prop, value);
            None
        }
    }
}

fn set_css_value(style: &mut Style, prop: &str, value: &str) {
    match prop {
        "font" => set_font(style, value),
        "fillStyle" | "strokeStyle" | "shadowColor" => set_colour(style, prop, value),
        "lineJoin" => set_line_join(style, value),
        _ => {}
    }
}

fn set_font(style: &mut Style, value: &str) {
    if let Some((px, mono)) = parse_font(value) {
        style.font_px = px;
        style.mono = mono;
        style.font_css = Some(Arc::from(value));
    }
}

fn set_colour(style: &mut Style, prop: &str, value: &str) {
    let Some(color) = parse_color(value) else {
        return;
    };
    match prop {
        "fillStyle" => {
            style.fill = FillKind::Solid(color);
            style.fill_css = Some(Arc::from(value));
        }
        "strokeStyle" => {
            style.stroke = color;
            style.stroke_css = Some(Arc::from(value));
        }
        _ => {
            style.shadow_color = color;
            style.shadow_css = Some(Arc::from(value));
        }
    }
}

fn set_line_join(style: &mut Style, value: &str) {
    match value.trim().to_ascii_lowercase().as_str() {
        "miter" => style.line_join = LineJoinKind::Miter,
        "round" => style.line_join = LineJoinKind::Round,
        "bevel" => style.line_join = LineJoinKind::Bevel,
        _ => {}
    }
}

fn set_text_align(style: &mut Style, value: &str) -> Option<BoundFail> {
    style.text_align = match value.trim().to_ascii_lowercase().as_str() {
        "left" | "start" => TextAlign::Left,
        "center" => TextAlign::Center,
        "right" | "end" => TextAlign::Right,
        _ => return Some(BoundFail::Align),
    };
    None
}

fn set_text_baseline(style: &mut Style, value: &str) -> Option<BoundFail> {
    style.text_baseline = match value.trim().to_ascii_lowercase().as_str() {
        "alphabetic" => TextBaseline::Alphabetic,
        "top" => TextBaseline::Top,
        "middle" => TextBaseline::Middle,
        "bottom" => TextBaseline::Bottom,
        _ => return Some(BoundFail::Align),
    };
    None
}
