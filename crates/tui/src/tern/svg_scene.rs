//! The viewport as one `image/svg+xml` document: a dark scope, the strokes
//! the scene hook recorded in the theme's phosphor colours (solid where the
//! line is visible, dashed and dim where x-ray shows it through a surface),
//! and the marks of the hovered and selected targets.

use std::fmt::Write as _;

use super::palette::Palette;
use crate::vector::scene::svg::{StrokeLayer, LEVELS, SCALE};
use crate::vector::scene::{CellRect, Reticle};

/// The scope's virtual dot grid. The picking, the level of detail and the
/// mesh density follow it exactly as they follow a terminal pane's.
pub const DOTS: (usize, usize) = (480, 300);
/// The scope's cells (two dots across, four down): where picking and the
/// target marks are measured.
pub const CELLS: (u16, u16) = (240, 75);
/// What Tern accepts of an SVG blob.
pub const LIMIT: usize = 256 * 1024;
/// The path data a frame may carry: the rest of the document is small.
pub const PATH_BUDGET: usize = 200_000;
const DASH: &str = "4 5";
const HOT_WIDTH: f32 = 1.8;
const WIDTH: f32 = 1.2;
const GLOW_FROM: usize = LEVELS - 2;
const BRACKET: f32 = 10.0;

/// What marks the viewport besides its strokes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    pub hover: Option<Reticle>,
    pub selected: Option<Reticle>,
}

/// The SVG document of one frame, `size` SVG units wide and tall.
pub fn document(
    layers: &[StrokeLayer],
    size: (u32, u32),
    palette: &Palette,
    marks: &Marks,
) -> String {
    let mut svg = String::with_capacity(4096);
    let _ = write!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}"><rect width="{w}" height="{h}" fill="{back}"/><g fill="none" stroke-linecap="round" stroke-linejoin="round">"#,
        w = size.0,
        h = size.1,
        back = palette.backdrop,
    );
    layers_markup(&mut svg, layers, palette);
    mark_markup(&mut svg, marks.hover, &palette.hover);
    mark_markup(&mut svg, marks.selected, &palette.selected);
    svg.push_str("</g></svg>");
    svg
}

fn layers_markup(svg: &mut String, layers: &[StrokeLayer], palette: &Palette) {
    for layer in layers {
        let colour = &palette.ramp[layer.level];
        if layer.hidden {
            let _ = write!(
                svg,
                r#"<path stroke="{colour}" stroke-width="{WIDTH}" stroke-opacity=".7" stroke-dasharray="{DASH}" d="{}"/>"#,
                layer.path
            );
            continue;
        }
        if layer.level >= GLOW_FROM {
            let _ = write!(
                svg,
                r#"<path stroke="{colour}" stroke-width="4" stroke-opacity=".16" d="{}"/>"#,
                layer.path
            );
        }
        let width = if layer.level == LEVELS - 1 {
            HOT_WIDTH
        } else {
            WIDTH
        };
        let _ = write!(
            svg,
            r#"<path stroke="{colour}" stroke-width="{width}" d="{}"/>"#,
            layer.path
        );
    }
}

fn mark_markup(svg: &mut String, mark: Option<Reticle>, colour: &str) {
    let Some(mark) = mark else {
        return;
    };
    let _ = write!(
        svg,
        r#"<path stroke="{colour}" stroke-width="1.6" d="{}"/>"#,
        mark_path(mark)
    );
}

/// The corner brackets of a frame, or a diamond over a ground tile, in SVG
/// units.
fn mark_path(mark: Reticle) -> String {
    let (cell_w, cell_h) = (2.0 * SCALE, 4.0 * SCALE);
    match mark {
        Reticle::Frame(rect) => brackets(rect, cell_w, cell_h),
        Reticle::Mark(col, row) => {
            let (x, y) = ((col as f32 + 0.5) * cell_w, (row as f32 + 0.5) * cell_h);
            format!(
                "M{:.0} {:.0}l{:.0} {:.0}l{:.0} {:.0}l{:.0} {:.0}z",
                x - BRACKET,
                y,
                BRACKET,
                -BRACKET / 2.0,
                BRACKET,
                BRACKET / 2.0,
                -BRACKET,
                BRACKET / 2.0
            )
        }
    }
}

fn brackets(rect: CellRect, cell_w: f32, cell_h: f32) -> String {
    let (x0, y0) = (rect.col as f32 * cell_w, rect.row as f32 * cell_h);
    let (x1, y1) = (
        x0 + rect.cols as f32 * cell_w,
        y0 + rect.rows as f32 * cell_h,
    );
    let mut path = String::new();
    for (x, y, dx, dy) in [
        (x0, y0, BRACKET, BRACKET),
        (x1, y0, -BRACKET, BRACKET),
        (x1, y1, -BRACKET, -BRACKET),
        (x0, y1, BRACKET, -BRACKET),
    ] {
        let _ = write!(path, "M{:.0} {y:.0}H{x:.0}V{:.0}", x + dx, y + dy);
    }
    path
}

#[cfg(test)]
#[path = "svg_scene_tests.rs"]
mod tests;
