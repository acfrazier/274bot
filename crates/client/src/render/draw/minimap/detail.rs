use crate::config::Cache;
use crate::core::World;
use crate::dash3d::{BuildArea, LocAngle, LocShape};
use crate::graphics::{Pix2D, Pix8};

#[derive(Clone, Copy)]
pub(super) struct MinimapDetail<'a> {
    pub(super) world: &'a World,
    pub(super) cache: &'a Cache,
    pub(super) mapscene: &'a [Option<Pix8>],
    pub(super) inactive_rgb: i32,
    pub(super) active_rgb: i32,
}

#[derive(Clone, Copy)]
struct WallLines {
    offset: i32,
    angle: i32,
    shape: i32,
    rgb: i32,
}

pub(super) fn draw_detail(
    detail: MinimapDetail<'_>,
    surface: &mut Pix2D,
    level: i32,
    tile_x: i32,
    tile_z: i32,
) {
    draw_wall_detail(detail, surface, level, tile_x, tile_z);
    draw_scene_detail(detail, surface, level, tile_x, tile_z);
    draw_ground_decor_detail(detail, surface, level, tile_x, tile_z);
}

fn draw_wall_detail(
    detail: MinimapDetail<'_>,
    surface: &mut Pix2D,
    level: i32,
    tile_x: i32,
    tile_z: i32,
) {
    let wall_type = detail.world.wall_type(level, tile_x, tile_z);
    if wall_type == 0 || plot_mapscene(detail, surface, tile_x, tile_z, wall_type) {
        return;
    }
    let info = detail.world.type_code2(level, tile_x, tile_z, wall_type);
    let angle = (info >> 6) & 0x3;
    let shape = info & 0x1f;
    let rgb = if wall_type > 0 {
        detail.active_rgb
    } else {
        detail.inactive_rgb
    };
    let lines = WallLines {
        offset: tile_x * 4 + (103 - tile_z) * 512 * 4 + 24624,
        angle,
        shape,
        rgb,
    };
    draw_wall_lines(surface.pixels, lines);
}

fn draw_scene_detail(
    detail: MinimapDetail<'_>,
    surface: &mut Pix2D,
    level: i32,
    tile_x: i32,
    tile_z: i32,
) {
    let scene_type = detail.world.scene_type(level, tile_x, tile_z);
    if scene_type == 0 || plot_mapscene(detail, surface, tile_x, tile_z, scene_type) {
        return;
    }
    let info = detail.world.type_code2(level, tile_x, tile_z, scene_type);
    let angle = (info >> 6) & 0x3;
    let shape = info & 0x1f;
    if shape != LocShape::WALL_DIAGONAL {
        return;
    }
    let rgb = if scene_type > 0 { 0xee0000 } else { 0xeeeeee };
    let offset = tile_x * 4 + (BuildArea::SIZE - 1 - tile_z) * 512 * 4 + 24624;
    draw_diagonal_lines(surface.pixels, offset, angle, rgb);
}

fn draw_ground_decor_detail(
    detail: MinimapDetail<'_>,
    surface: &mut Pix2D,
    level: i32,
    tile_x: i32,
    tile_z: i32,
) {
    let gd_type = detail.world.gd_type(level, tile_x, tile_z);
    if gd_type != 0 {
        plot_mapscene(detail, surface, tile_x, tile_z, gd_type);
    }
}

fn plot_mapscene(
    detail: MinimapDetail<'_>,
    surface: &mut Pix2D,
    tile_x: i32,
    tile_z: i32,
    typecode: i32,
) -> bool {
    let loc_id = (typecode >> 14) & 0x7fff;
    let loc = detail.cache.loc(loc_id as usize);
    if loc.mapscene == -1 {
        return false;
    }
    if let Some(scene) = detail
        .mapscene
        .get(loc.mapscene as usize)
        .and_then(|sprite| sprite.as_ref())
    {
        let offset_x = (loc.width * 4 - scene.wi) / 2;
        let offset_y = (loc.length * 4 - scene.hi) / 2;
        scene.plot_sprite(
            surface,
            tile_x * 4 + 48 + offset_x,
            (BuildArea::SIZE - tile_z - loc.length) * 4 + offset_y + 48,
        );
    }
    true
}

fn draw_wall_lines(pixels: &mut [i32], lines: WallLines) {
    if lines.shape == LocShape::WALL_STRAIGHT || lines.shape == LocShape::WALL_L {
        draw_straight_lines(pixels, lines);
    }
    if lines.shape == LocShape::WALL_SQUARE_CORNER {
        draw_square_corner(pixels, lines);
    }
    if lines.shape == LocShape::WALL_L {
        draw_l_lines(pixels, lines);
    }
}

fn draw_straight_lines(pixels: &mut [i32], lines: WallLines) {
    match lines.angle {
        LocAngle::WEST => vertical_line(pixels, lines.offset, lines.rgb),
        LocAngle::NORTH => horizontal_line(pixels, lines.offset, lines.rgb),
        LocAngle::EAST => vertical_line(pixels, lines.offset + 3, lines.rgb),
        LocAngle::SOUTH => horizontal_line(pixels, lines.offset + 1536, lines.rgb),
        _ => {}
    }
}

fn draw_square_corner(pixels: &mut [i32], lines: WallLines) {
    let offset = match lines.angle {
        LocAngle::WEST => lines.offset,
        LocAngle::NORTH => lines.offset + 3,
        LocAngle::EAST => lines.offset + 3 + 1536,
        LocAngle::SOUTH => lines.offset + 1536,
        _ => return,
    };
    pixels[offset as usize] = lines.rgb;
}

fn draw_l_lines(pixels: &mut [i32], lines: WallLines) {
    match lines.angle {
        LocAngle::SOUTH => vertical_line(pixels, lines.offset, lines.rgb),
        LocAngle::WEST => horizontal_line(pixels, lines.offset, lines.rgb),
        LocAngle::NORTH => vertical_line(pixels, lines.offset + 3, lines.rgb),
        LocAngle::EAST => horizontal_line(pixels, lines.offset + 1536, lines.rgb),
        _ => {}
    }
}

fn draw_diagonal_lines(pixels: &mut [i32], offset: i32, angle: i32, rgb: i32) {
    let base = offset as usize;
    if angle == LocAngle::WEST || angle == LocAngle::EAST {
        pixels[base + 1536] = rgb;
        pixels[base + 1024 + 1] = rgb;
        pixels[base + 512 + 2] = rgb;
        pixels[base + 3] = rgb;
    } else {
        pixels[base] = rgb;
        pixels[base + 512 + 1] = rgb;
        pixels[base + 1024 + 2] = rgb;
        pixels[base + 1536 + 3] = rgb;
    }
}

fn vertical_line(pixels: &mut [i32], offset: i32, rgb: i32) {
    let base = offset as usize;
    pixels[base] = rgb;
    pixels[base + 512] = rgb;
    pixels[base + 1024] = rgb;
    pixels[base + 1536] = rgb;
}

fn horizontal_line(pixels: &mut [i32], offset: i32, rgb: i32) {
    let base = offset as usize;
    pixels[base] = rgb;
    pixels[base + 1] = rgb;
    pixels[base + 2] = rgb;
    pixels[base + 3] = rgb;
}
