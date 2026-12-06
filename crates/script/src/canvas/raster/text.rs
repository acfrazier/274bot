//! Text for the dirty-rect raster: the pen origin of a recorded `fillText`, its
//! dirty bounds, and the coverage and colour glyph passes.

use ab_glyph::{point, Font, OutlinedGlyph, ScaleFont};
use tiny_skia::{Mask, Pixmap};

use super::super::geom::{DrawExtras, TextAlign, TextBaseline};
use super::super::{font_for, measure_with, unpack_rgba, DirtyRect, MAX_FONT_PX, MAX_PAINT_TEXT};
use super::{blend_premul, clip_intersect_dirty, draw_coverage_shadow, expand_bounds};

/// The text, anchor, face and alignment of one recorded `FillText`.
#[derive(Clone, Copy)]
pub(super) struct TextFace<'a> {
    pub(super) text: &'a str,
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) font_px: u16,
    pub(super) mono: bool,
    pub(super) align: TextAlign,
    pub(super) baseline: TextBaseline,
}

/// One line of text at its pen origin and face.
#[derive(Clone, Copy)]
struct GlyphRun<'a> {
    text: &'a str,
    pen_x: f32,
    pen_y: f32,
    font_px: u16,
    mono: bool,
}

/// The pen origin of `face`: its anchor shifted by the alignment and baseline.
fn text_pen(face: TextFace<'_>) -> (f32, f32) {
    let TextFace {
        text,
        x,
        y,
        font_px,
        mono,
        align,
        baseline,
    } = face;
    let width = measure_with(font_px, mono, text) as f32;
    let mut px = x as f32;
    let mut py = y as f32;
    match align {
        TextAlign::Left => {}
        TextAlign::Center => px -= width / 2.0,
        TextAlign::Right => px -= width,
    }
    let font = font_for(mono);
    let scale = ab_glyph::PxScale::from(font_px.max(1) as f32);
    let scaled = font.as_scaled(scale);
    let ascent = scaled.ascent();
    let descent = scaled.descent();
    match baseline {
        TextBaseline::Alphabetic => {}
        TextBaseline::Top => py += ascent,
        TextBaseline::Middle => py += (ascent + descent) / 2.0,
        TextBaseline::Bottom => py += descent,
    }
    (px, py)
}

/// The dirty bounds of one recorded `fillText`, clipped to its clip paths.
pub(super) fn text_dirty(face: TextFace<'_>, extras: &DrawExtras) -> Option<DirtyRect> {
    let TextFace {
        text,
        font_px,
        mono,
        ..
    } = face;
    if font_px == 0 || font_px > MAX_FONT_PX {
        return None;
    }
    let (pen_x, pen_y) = text_pen(face);
    let font = font_for(mono);
    let scale = ab_glyph::PxScale::from(font_px as f32);
    let scaled = font.as_scaled(scale);
    let width = measure_with(font_px, mono, text).ceil() as f32;
    let ascent = scaled.ascent();
    let descent = scaled.descent().abs();
    let pad = font_px as f32;
    let dirty = expand_bounds(
        pen_x - pad,
        pen_y - ascent - pad,
        pen_x + width + pad,
        pen_y + descent + pad,
        0.0,
        extras.shadow,
    )?;
    clip_intersect_dirty(dirty, &extras.clips)
}

/// Draw one recorded `fillText`: its shadow first, then its glyphs.
pub(super) fn fill_text_op(
    pixmap: &mut Pixmap,
    dirty: DirtyRect,
    face: TextFace<'_>,
    color: u32,
    extras: &DrawExtras,
    clip: Option<&Mask>,
) {
    let TextFace {
        text,
        font_px,
        mono,
        ..
    } = face;
    if font_px == 0 || font_px > MAX_FONT_PX || text.len() > MAX_PAINT_TEXT {
        return;
    }
    let (pen_x, pen_y) = text_pen(face);
    let run = GlyphRun {
        text,
        pen_x,
        pen_y,
        font_px,
        mono,
    };
    if extras.shadow.active() {
        // Glyph coverage into a mask, then blur.
        if let Some(mut coverage) = Mask::new(dirty.w as u32, dirty.h as u32) {
            draw_glyphs_coverage(&mut coverage, dirty, run);
            draw_coverage_shadow(pixmap, dirty, &coverage, extras, clip);
        }
    }
    draw_glyphs_color(pixmap, dirty, run, color, clip);
}

fn draw_glyphs_coverage(mask: &mut Mask, dirty: DirtyRect, run: GlyphRun<'_>) {
    let GlyphRun {
        text,
        pen_x,
        pen_y,
        font_px,
        mono,
    } = run;
    let font = font_for(mono);
    let scale = ab_glyph::PxScale::from(font_px as f32);
    let scaled = font.as_scaled(scale);
    let mut pen = pen_x;
    let data = mask.data_mut();
    for ch in text.chars() {
        let gid = font.glyph_id(ch);
        let glyph = gid.with_scale_and_position(scale, point(pen, pen_y));
        if let Some(outlined) = font.outline_glyph(glyph) {
            add_coverage(data, dirty, &outlined);
        }
        pen += scaled.h_advance(gid);
    }
}

/// Add one glyph's coverage into an 8-bit mask laid over the dirty window.
fn add_coverage(data: &mut [u8], dirty: DirtyRect, outlined: &OutlinedGlyph) {
    let w = dirty.w as usize;
    let h = dirty.h as usize;
    let bounds = outlined.px_bounds();
    outlined.draw(|gx, gy, cov| {
        if cov <= 0.0 {
            return;
        }
        let px = bounds.min.x.round() as i32 + gx as i32 - dirty.x;
        let py = bounds.min.y.round() as i32 + gy as i32 - dirty.y;
        if px < 0 || py < 0 || px as usize >= w || py as usize >= h {
            return;
        }
        let i = py as usize * w + px as usize;
        let add = (cov.clamp(0.0, 1.0) * 255.0).round() as u8;
        data[i] = data[i].saturating_add(add);
    });
}

fn draw_glyphs_color(
    pixmap: &mut Pixmap,
    dirty: DirtyRect,
    run: GlyphRun<'_>,
    color: u32,
    clip: Option<&Mask>,
) {
    let GlyphRun {
        text,
        pen_x,
        pen_y,
        font_px,
        mono,
    } = run;
    let font = font_for(mono);
    let scale = ab_glyph::PxScale::from(font_px as f32);
    let scaled = font.as_scaled(scale);
    let rgba = unpack_rgba(color);
    let clip_data = clip.map(Mask::data);
    let mut pen = pen_x;
    for ch in text.chars() {
        let gid = font.glyph_id(ch);
        let glyph = gid.with_scale_and_position(scale, point(pen, pen_y));
        if let Some(outlined) = font.outline_glyph(glyph) {
            blend_glyph(pixmap, dirty, clip_data, &outlined, rgba);
        }
        pen += scaled.h_advance(gid);
    }
}

/// Blend one glyph's colour over the pixmap, scaled by its coverage and clip.
fn blend_glyph(
    pixmap: &mut Pixmap,
    dirty: DirtyRect,
    clip_data: Option<&[u8]>,
    outlined: &OutlinedGlyph,
    rgba: [u8; 4],
) {
    let [sr, sg, sb, sa] = rgba;
    let w = dirty.w as usize;
    let h = dirty.h as usize;
    let bounds = outlined.px_bounds();
    outlined.draw(|gx, gy, cov| {
        if cov <= 0.0 {
            return;
        }
        let px = bounds.min.x.round() as i32 + gx as i32 - dirty.x;
        let py = bounds.min.y.round() as i32 + gy as i32 - dirty.y;
        if px < 0 || py < 0 || px as usize >= w || py as usize >= h {
            return;
        }
        let i = py as usize * w + px as usize;
        let mut src_a = (sa as f32 / 255.0) * cov.clamp(0.0, 1.0);
        if let Some(c) = clip_data {
            src_a *= c[i] as f32 / 255.0;
        }
        blend_premul(
            pixmap,
            i,
            sr as f32 / 255.0,
            sg as f32 / 255.0,
            sb as f32 / 255.0,
            src_a,
        );
    });
}
