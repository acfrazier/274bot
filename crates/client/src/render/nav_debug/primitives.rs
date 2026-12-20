use crate::client::client::Client;
use crate::graphics::Pix3D;
use crate::render::budget::RenderLimit;
use crate::render::draw::get_av_h;
use crate::render::Renderer;

use super::mesh::{NavBuffer, NavVertex, Quad};
use super::{
    NavDebugCell, NavDebugColors, CORNER_NE, CORNER_NW, CORNER_SE, CORNER_SW, FACE_E, FACE_N,
    FACE_S, FACE_W, GLYPH_E, GLYPH_N, GLYPH_S, GLYPH_W, STROKE_ALPHA, TILE, WALK_FILL_ALPHA,
};

#[derive(Clone, Copy)]
pub(super) struct TileStyle {
    pub(super) colour: i32,
    pub(super) fill_alpha: i32,
    pub(super) stroke_alpha: i32,
}

#[derive(Clone, Copy)]
pub(super) struct StrokeStyle {
    pub(super) colour: i32,
    pub(super) alpha: i32,
}

pub(super) struct HopLabel<'a> {
    pub(super) tile: (i32, i32),
    pub(super) text: &'a str,
    pub(super) colour: i32,
}

pub(super) fn rgb(bytes: [u8; 3]) -> i32 {
    ((bytes[0] as i32) << 16) | ((bytes[1] as i32) << 8) | bytes[2] as i32
}

fn rgba(colour: i32, alpha: i32) -> [u8; 4] {
    [
        ((colour >> 16) & 0xff) as u8,
        ((colour >> 8) & 0xff) as u8,
        (colour & 0xff) as u8,
        alpha.clamp(0, 255) as u8,
    ]
}

pub(super) fn tile_quad(
    client: &Client,
    r: &Renderer,
    tile: (i32, i32),
    style: TileStyle,
) -> Option<Quad> {
    let x0 = tile.0.wrapping_mul(TILE);
    let z0 = tile.1.wrapping_mul(TILE);
    let p0 = r.project_overlay(client, x0, z0, 0);
    let p1 = r.project_overlay(client, x0 + TILE, z0, 0);
    let p2 = r.project_overlay(client, x0 + TILE, z0 + TILE, 0);
    let p3 = r.project_overlay(client, x0, z0 + TILE, 0);
    if p0.0 == -1 || p1.0 == -1 || p2.0 == -1 || p3.0 == -1 {
        return None;
    }
    let depth = scene_depth(client, x0 + TILE / 2, z0 + TILE / 2, 0);
    Some(Quad {
        depth,
        x: [p0.0, p1.0, p2.0, p3.0],
        y: [p0.1, p1.1, p2.1, p3.1],
        colour: style.colour,
        fill_alpha: style.fill_alpha,
        order: 0,
        stroke_alpha: style.stroke_alpha,
    })
}

fn scene_depth(client: &Client, x: i32, z: i32, height: i32) -> i32 {
    let y = get_av_h(&client.groundh, &client.mapl, x, z, client.minusedlevel) - height;
    let dx = x - client.cam_x;
    let dy = y - client.cam_y;
    let dz = z - client.cam_z;
    let sin_pitch = Pix3D::sin_table()[(client.cam_pitch & 0x7ff) as usize];
    let cos_pitch = Pix3D::cos_table()[(client.cam_pitch & 0x7ff) as usize];
    let sin_yaw = Pix3D::sin_table()[(client.cam_yaw & 0x7ff) as usize];
    let cos_yaw = Pix3D::cos_table()[(client.cam_yaw & 0x7ff) as usize];
    let var14 = dz
        .wrapping_mul(cos_yaw)
        .wrapping_sub(dx.wrapping_mul(sin_yaw))
        >> 16;
    dy.wrapping_mul(sin_pitch)
        .wrapping_add(var14.wrapping_mul(cos_pitch))
        >> 16
}

pub(super) fn append_triangle(
    out: &mut NavBuffer<'_, NavVertex>,
    a: (f32, f32),
    b: (f32, f32),
    c: (f32, f32),
    colour: i32,
    alpha: i32,
) -> Result<(), RenderLimit> {
    let rgba = rgba(colour, alpha);
    out.extend([
        NavVertex {
            x: a.0,
            y: a.1,
            rgba,
        },
        NavVertex {
            x: b.0,
            y: b.1,
            rgba,
        },
        NavVertex {
            x: c.0,
            y: c.1,
            rgba,
        },
    ])?;
    Ok(())
}

pub(super) fn append_filled_quad(
    out: &mut NavBuffer<'_, NavVertex>,
    quad: &Quad,
) -> Result<(), RenderLimit> {
    let p = [
        (quad.x[0] as f32, quad.y[0] as f32),
        (quad.x[1] as f32, quad.y[1] as f32),
        (quad.x[2] as f32, quad.y[2] as f32),
        (quad.x[3] as f32, quad.y[3] as f32),
    ];
    append_triangle(out, p[0], p[1], p[2], quad.colour, quad.fill_alpha)?;
    append_triangle(out, p[0], p[2], p[3], quad.colour, quad.fill_alpha)?;
    Ok(())
}

fn append_caption_fill(
    out: &mut NavBuffer<'_, NavVertex>,
    quad: &Quad,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
) -> Result<(), RenderLimit> {
    if quad.colour & 0x00ff_ffff == 0 {
        return Ok(());
    }
    let mut polygon = [(0.0, 0.0); 8];
    for (i, point) in polygon.iter_mut().take(4).enumerate() {
        *point = (quad.x[i] as f32, quad.y[i] as f32);
    }
    let mut scratch = [(0.0, 0.0); 8];
    let mut len = 4;
    for (axis, bound, keep_greater) in [
        (0, left, true),
        (0, right, false),
        (1, top, true),
        (1, bottom, false),
    ] {
        len = clip_polygon_edge(&polygon, len, &mut scratch, axis, bound, keep_greater);
        std::mem::swap(&mut polygon, &mut scratch);
    }
    for i in 1..len.saturating_sub(1) {
        append_triangle(
            out,
            polygon[0],
            polygon[i],
            polygon[i + 1],
            quad.colour,
            STROKE_ALPHA,
        )?;
    }
    Ok(())
}

fn clip_polygon_edge(
    input: &[(f32, f32); 8],
    input_len: usize,
    output: &mut [(f32, f32); 8],
    axis: usize,
    bound: f32,
    keep_greater: bool,
) -> usize {
    if input_len == 0 {
        return 0;
    }
    let coordinate = |point: (f32, f32)| if axis == 0 { point.0 } else { point.1 };
    let inside = |point: (f32, f32)| {
        let value = coordinate(point);
        if keep_greater {
            value >= bound
        } else {
            value <= bound
        }
    };
    let mut output_len = 0;
    let mut previous = input[input_len - 1];
    let mut previous_inside = inside(previous);
    for &current in input.iter().take(input_len) {
        let current_inside = inside(current);
        if current_inside != previous_inside {
            let previous_axis = coordinate(previous);
            let scale = (bound - previous_axis) / (coordinate(current) - previous_axis);
            let intersection = (
                previous.0 + (current.0 - previous.0) * scale,
                previous.1 + (current.1 - previous.1) * scale,
            );
            output[output_len] = intersection;
            output_len += 1;
        }
        if current_inside {
            output[output_len] = current;
            output_len += 1;
        }
        previous = current;
        previous_inside = current_inside;
    }
    output_len
}

pub(super) fn append_quad_stroke(
    out: &mut NavBuffer<'_, NavVertex>,
    quad: &Quad,
) -> Result<(), RenderLimit> {
    for i in 0..4 {
        append_line(
            out,
            (quad.x[i], quad.y[i]),
            (quad.x[(i + 1) % 4], quad.y[(i + 1) % 4]),
            quad.colour,
            quad.stroke_alpha,
        )?;
    }
    Ok(())
}

pub(super) fn append_line(
    out: &mut NavBuffer<'_, NavVertex>,
    a: (i32, i32),
    b: (i32, i32),
    colour: i32,
    alpha: i32,
) -> Result<(), RenderLimit> {
    let dx = (b.0 - a.0) as f32;
    let dy = (b.1 - a.1) as f32;
    let len = dx.hypot(dy);
    if len == 0.0 {
        append_pixel(out, a.0, a.1, colour, alpha)?;
        return Ok(());
    }
    let tx = dx * 0.5 / len;
    let ty = dy * 0.5 / len;
    let nx = -ty;
    let ny = tx;
    let p0 = (a.0 as f32 - tx + nx, a.1 as f32 - ty + ny);
    let p1 = (b.0 as f32 + tx + nx, b.1 as f32 + ty + ny);
    let p2 = (b.0 as f32 + tx - nx, b.1 as f32 + ty - ny);
    let p3 = (a.0 as f32 - tx - nx, a.1 as f32 - ty - ny);
    append_triangle(out, p0, p1, p2, colour, alpha)?;
    append_triangle(out, p0, p2, p3, colour, alpha)?;
    Ok(())
}

fn append_pixel(
    out: &mut NavBuffer<'_, NavVertex>,
    x: i32,
    y: i32,
    colour: i32,
    alpha: i32,
) -> Result<(), RenderLimit> {
    let p0 = (x as f32 - 0.5, y as f32 - 0.5);
    let p1 = (x as f32 + 0.5, y as f32 - 0.5);
    let p2 = (x as f32 + 0.5, y as f32 + 0.5);
    let p3 = (x as f32 - 0.5, y as f32 + 0.5);
    append_triangle(out, p0, p1, p2, colour, alpha)?;
    append_triangle(out, p0, p2, p3, colour, alpha)?;
    Ok(())
}

pub(super) fn append_projected_line(
    client: &Client,
    r: &Renderer,
    out: &mut NavBuffer<'_, NavVertex>,
    segment: ((i32, i32), (i32, i32)),
    style: StrokeStyle,
) -> Result<(), RenderLimit> {
    let (start, end) = segment;
    let a = r.project_overlay(client, start.0, start.1, 0);
    let b = r.project_overlay(client, end.0, end.1, 0);
    if a.0 != -1 && b.0 != -1 {
        append_line(out, a, b, style.colour, style.alpha)?;
    }
    Ok(())
}

pub(super) fn append_nsew(
    client: &Client,
    r: &Renderer,
    out: &mut NavBuffer<'_, NavVertex>,
    cell: &NavDebugCell,
    colour: i32,
) -> Result<(), RenderLimit> {
    let glyphs = [GLYPH_N, GLYPH_S, GLYPH_E, GLYPH_W];
    for ((bit, fx, fz), glyph) in nsew_centres(cell).into_iter().zip(glyphs) {
        if cell.bits & bit == 0 {
            continue;
        }
        let (px, py) = r.project_overlay(client, fx, fz, 0);
        if px != -1 {
            append_glyph(out, px - 2, py - 2, glyph, colour, STROKE_ALPHA)?;
        }
    }
    Ok(())
}

pub(super) fn cell_fill(cell: &NavDebugCell, colors: &NavDebugColors) -> Option<(i32, i32)> {
    if cell.blocked {
        Some((rgb(colors.collision), WALK_FILL_ALPHA))
    } else if !cell.reach {
        Some((rgb(colors.reach), WALK_FILL_ALPHA))
    } else {
        None
    }
}

pub(super) fn nsew_centres(cell: &NavDebugCell) -> [(u8, i32, i32); 4] {
    let x = cell.lx.wrapping_mul(TILE);
    let z = cell.lz.wrapping_mul(TILE);
    [
        (FACE_N, x + TILE / 2, z + TILE),
        (FACE_S, x + TILE / 2, z),
        (FACE_E, x + TILE, z + TILE / 2),
        (FACE_W, x, z + TILE / 2),
    ]
}

pub(super) fn cardinal_edges(cell: &NavDebugCell) -> [(u8, i32, i32, i32, i32); 4] {
    let x = cell.lx.wrapping_mul(TILE);
    let z = cell.lz.wrapping_mul(TILE);
    [
        (FACE_N, x, z + TILE, x + TILE, z + TILE),
        (FACE_S, x, z, x + TILE, z),
        (FACE_E, x + TILE, z, x + TILE, z + TILE),
        (FACE_W, x, z, x, z + TILE),
    ]
}

pub(super) fn corner_strokes(cell: &NavDebugCell) -> [(u8, i32, i32, i32, i32); 4] {
    let x = cell.lx.wrapping_mul(TILE);
    let z = cell.lz.wrapping_mul(TILE);
    let q = TILE / 4;
    [
        (CORNER_NE, x + TILE, z + TILE, x + TILE - q, z + TILE - q),
        (CORNER_SE, x + TILE, z, x + TILE - q, z + q),
        (CORNER_NW, x, z + TILE, x + q, z + TILE - q),
        (CORNER_SW, x, z, x + q, z + q),
    ]
}

pub(super) fn append_hop_label(
    client: &Client,
    r: &Renderer,
    out: &mut NavBuffer<'_, NavVertex>,
    fills: &[Quad],
    label: HopLabel<'_>,
) -> Result<(), RenderLimit> {
    let x = label.tile.0.wrapping_mul(TILE) + TILE / 2;
    let z = label.tile.1.wrapping_mul(TILE) + TILE / 2;
    let (px, py) = r.project_overlay(client, x, z, 0);
    if px == -1 {
        return Ok(());
    }
    let Some(font) = r.media.b12.as_ref() else {
        return Ok(());
    };
    let width = font.string_wid(Some(label.text));
    let height = font.height.max(12);
    let left = (px - width / 2 - 1) as f32 - 0.5;
    let top = (py - height - 1) as f32 - 0.5;
    let right = (px + width / 2 + 1) as f32 + 0.5;
    let bottom = (py + 1) as f32 + 0.5;
    for fill in fills {
        append_caption_fill(out, fill, left, top, right, bottom)?;
    }
    let start_x = px - width / 2;
    let shadow = StrokeStyle {
        colour: 0,
        alpha: 255,
    };
    let ink = StrokeStyle {
        colour: label.colour,
        alpha: STROKE_ALPHA,
    };
    append_font_text(out, font, label.text, (start_x + 1, py + 1), shadow)?;
    append_font_text(out, font, label.text, (start_x, py), ink)?;
    Ok(())
}

pub(super) fn append_font_text(
    out: &mut NavBuffer<'_, NavVertex>,
    font: &crate::graphics::PixFont,
    text: &str,
    origin: (i32, i32),
    style: StrokeStyle,
) -> Result<(), RenderLimit> {
    let (mut x, baseline_y) = origin;
    let y = baseline_y - font.height;
    for c in text.chars() {
        let code = c as usize;
        if code != 32 {
            append_font_glyph(out, font, code, (x, y), style)?;
        }
        x += font.char_advance.get(code).copied().unwrap_or(0);
    }
    Ok(())
}

fn append_font_glyph(
    out: &mut NavBuffer<'_, NavVertex>,
    font: &crate::graphics::PixFont,
    code: usize,
    origin: (i32, i32),
    style: StrokeStyle,
) -> Result<(), RenderLimit> {
    let mask = font.char_mask.get(code).map(Vec::as_slice).unwrap_or(&[]);
    let ox = font.char_offset_x.get(code).copied().unwrap_or(0);
    let oy = font.char_offset_y.get(code).copied().unwrap_or(0);
    let width = font.char_mask_width.get(code).copied().unwrap_or(0);
    let height = font.char_mask_height.get(code).copied().unwrap_or(0);
    for row in 0..height {
        for col in 0..width {
            let index = (col + row * width) as usize;
            if mask.get(index).copied().unwrap_or(0) != 0 {
                append_pixel(
                    out,
                    origin.0 + ox + col,
                    origin.1 + oy + row,
                    style.colour,
                    style.alpha,
                )?;
            }
        }
    }
    Ok(())
}

fn append_glyph(
    out: &mut NavBuffer<'_, NavVertex>,
    x: i32,
    y: i32,
    glyph: [u8; 5],
    colour: i32,
    alpha: i32,
) -> Result<(), RenderLimit> {
    for (row, bits) in glyph.iter().enumerate() {
        for col in 0..5u32 {
            if bits & (1 << (4 - col)) != 0 {
                append_pixel(out, x + col as i32, y + row as i32, colour, alpha)?;
            }
        }
    }
    Ok(())
}

pub(super) fn append_tile_stroke(
    client: &Client,
    r: &Renderer,
    out: &mut NavBuffer<'_, NavVertex>,
    tile: (i32, i32),
    style: StrokeStyle,
) -> Result<(), RenderLimit> {
    let x0 = tile.0.wrapping_mul(TILE);
    let z0 = tile.1.wrapping_mul(TILE);
    let p = [
        r.project_overlay(client, x0, z0, 0),
        r.project_overlay(client, x0 + TILE, z0, 0),
        r.project_overlay(client, x0 + TILE, z0 + TILE, 0),
        r.project_overlay(client, x0, z0 + TILE, 0),
    ];
    if p.iter().any(|&(px, _)| px == -1) {
        return Ok(());
    }
    for i in 0..4 {
        append_line(out, p[i], p[(i + 1) % 4], style.colour, style.alpha)?;
    }
    Ok(())
}
