//! Where a projected loc sits: its scene position, tile span, wall angle and
//! corner heights.
use super::super::*;
use super::{LocExtent, ScenePos};
use client::core::region_cache::LocWord;
use client::core::World;
use client::dash3d::{LocLayer as L, LocShape, MapFlag};

/// `ClientBuild` wall angle bits for straight and L walls, and for corners.
const WSHAPE0: [i32; 4] = [1, 2, 4, 8];
const WSHAPE1: [i32; 4] = [16, 32, 64, 128];
/// `ClientBuild` offset wall-decoration direction per angle.
const DECORXOF: [i32; 4] = [1, 0, -1, 0];
const DECORZOF: [i32; 4] = [0, -1, 0, 1];

/// The placement of one loc layer. A resident 3D world records it on its
/// tiles; without one it follows from the placement rules `ClientBuild`
/// applies: the tile centre (wall decoration moved off the wall by the
/// wall's width), the sprite footprint, and the corner heights of the level
/// the loc was built on (the level above a `LINK_BELOW` bridge tile),
/// hill-skewed for wall decoration.
pub(in crate::snapshot) fn projected_placement(
    client: &Client,
    level: i32,
    (sx, sz): (i32, i32),
    layer: i32,
    word: LocWord,
) -> (ScenePos, LocExtent) {
    client
        .world()
        .and_then(|world| world_placement(world, level, sx, sz, layer))
        .unwrap_or_else(|| derived_placement(client, level, (sx, sz), layer, word))
}

fn placed(
    pos: (i32, i32),
    tiles: (i32, i32, i32, i32),
    wall_angle: Option<i32>,
    heights: [i32; 4],
) -> (ScenePos, LocExtent) {
    (
        ScenePos {
            scene_x: pos.0,
            scene_z: pos.1,
        },
        LocExtent {
            tiles,
            wall_angle,
            heights,
        },
    )
}

/// The placement a 3D world recorded.
fn world_placement(
    world: &World,
    level: i32,
    sx: i32,
    sz: i32,
    layer: i32,
) -> Option<(ScenePos, LocExtent)> {
    let tile = (sx, sx, sz, sz);
    match layer {
        L::WALL => world.get_wall(level, sx, sz).map(|w| {
            placed(
                (w.x, w.z),
                tile,
                Some(w.angle1),
                [w.h_sw, w.h_se, w.h_ne, w.h_nw],
            )
        }),
        L::GROUND => world.get_scene(level, sx, sz).map(|s| {
            placed(
                (s.x, s.z),
                (s.min_tile_x, s.max_tile_x, s.min_tile_z, s.max_tile_z),
                None,
                [s.h_sw, s.h_se, s.h_ne, s.h_nw],
            )
        }),
        L::GROUND_DECOR => world
            .get_gd(level, sx, sz)
            .map(|g| placed((g.x, g.z), tile, None, [g.h_sw, g.h_se, g.h_ne, g.h_nw])),
        _ => world
            .get_decor(level, sx, sz)
            .map(|d| placed((d.x, d.z), tile, None, [d.h_sw, d.h_se, d.h_ne, d.h_nw])),
    }
}

/// `projected_placement` without a 3D world.
fn derived_placement(
    client: &Client,
    level: i32,
    (sx, sz): (i32, i32),
    layer: i32,
    word: LocWord,
) -> (ScenePos, LocExtent) {
    let info = i32::from(word.info);
    let (shape, angle) = (info & 0x1f, (info >> 6) & 0x3);
    let corners = built_corners(client, level, sx, sz);
    let centre = (sx * 128 + 64, sz * 128 + 64);
    let tile = (sx, sx, sz, sz);
    match layer {
        L::WALL => placed(centre, tile, Some(wall_angle(shape, angle)), corners),
        L::GROUND => sprite_placement(client, level, (sx, sz), corners),
        L::GROUND_DECOR => placed(centre, tile, None, corners),
        _ => placed(
            decor_position(client, level, (sx, sz), shape, angle),
            tile,
            None,
            decor_heights(client, word, angle, corners),
        ),
    }
}

/// `setWall`'s first angle mask for a wall shape.
fn wall_angle(shape: i32, angle: i32) -> i32 {
    if shape == LocShape::WALL_DIAGONAL_CORNER || shape == LocShape::WALL_SQUARE_CORNER {
        WSHAPE1[angle as usize]
    } else {
        WSHAPE0[angle as usize]
    }
}

/// The tile's corner heights `(sw, se, ne, nw)` on the level its locs were
/// built on.
fn built_corners(client: &Client, level: i32, sx: i32, sz: i32) -> [i32; 4] {
    let link_below = client
        .mapl
        .get(1)
        .and_then(|plane| plane.get(sx as usize))
        .and_then(|row| row.get(sz as usize))
        .is_some_and(|flags| i32::from(*flags) & MapFlag::LINK_BELOW != 0);
    let built = if link_below && level < 3 {
        level + 1
    } else {
        level
    };
    [
        height(client, built, sx, sz),
        height(client, built, sx + 1, sz),
        height(client, built, sx + 1, sz + 1),
        height(client, built, sx, sz + 1),
    ]
}

fn height(client: &Client, level: i32, x: i32, z: i32) -> i32 {
    client
        .groundh
        .get(level as usize)
        .and_then(|plane| plane.get(x as usize))
        .and_then(|row| row.get(z as usize))
        .copied()
        .unwrap_or(0)
}

/// A scenery sprite: centred on its footprint.
fn sprite_placement(
    client: &Client,
    level: i32,
    (sx, sz): (i32, i32),
    corners: [i32; 4],
) -> (ScenePos, LocExtent) {
    let (min_x, max_x, min_z, max_z) =
        client
            .scene_sprite(level, sx, sz)
            .map_or((sx, sx, sz, sz), |s| {
                (
                    i32::from(s.min_x),
                    i32::from(s.max_x),
                    i32::from(s.min_z),
                    i32::from(s.max_z),
                )
            });
    placed(
        (
            min_x * 128 + (max_x - min_x + 1) * 64,
            min_z * 128 + (max_z - min_z + 1) * 64,
        ),
        (min_x, max_x, min_z, max_z),
        None,
        corners,
    )
}

/// A wall decoration's position: the tile centre, pushed off an offset
/// decoration's wall by that wall's width.
fn decor_position(
    client: &Client,
    level: i32,
    (sx, sz): (i32, i32),
    shape: i32,
    angle: i32,
) -> (i32, i32) {
    let centre = (sx * 128 + 64, sz * 128 + 64);
    if shape != LocShape::WALLDECOR_STRAIGHT_OFFSET {
        return centre;
    }
    let wall = client.wall_type(level, sx, sz);
    let wallwidth = (wall > 0)
        .then(|| client.cache.locs.get(((wall >> 14) & 0x7fff) as usize))
        .flatten()
        .map_or(16, |wall| wall.wallwidth);
    (
        centre.0 + DECORXOF[angle as usize] * wallwidth,
        centre.1 + DECORZOF[angle as usize] * wallwidth,
    )
}

/// A wall decoration's corner heights, rotated for a hill-skewed loc.
fn decor_heights(client: &Client, word: LocWord, angle: i32, corners: [i32; 4]) -> [i32; 4] {
    let hillskew = client
        .cache
        .locs
        .get(((word.typecode >> 14) & 0x7fff) as usize)
        .is_some_and(|def| def.hillskew);
    let [sw, se, ne, nw] = corners;
    match (hillskew, angle) {
        (true, 1) => [nw, sw, se, ne],
        (true, 2) => [ne, nw, sw, se],
        (true, 3) => [se, ne, nw, sw],
        _ => corners,
    }
}
