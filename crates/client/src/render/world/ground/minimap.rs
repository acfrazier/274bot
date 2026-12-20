//! Minimap ground colour plotting.

use crate::core::world::{tile_at, World};
use crate::dash3d::Ground;

use super::super::constants::{MINIMAP_BUFFER_WIDTH, MINIMAP_ROTATE, MINIMAP_SHAPE};
use super::super::RenderWorld;

struct MinimapTarget<'a> {
    dst: &'a mut [i32],
    offset: i32,
}

impl MinimapTarget<'_> {
    fn row(&mut self) {
        self.offset += MINIMAP_BUFFER_WIDTH;
    }
}

impl RenderWorld {
    /// `render2DGround(level, x, z, dst, offset, step)` from World.ts
    /// 798-856: plot one tile's minimap colours into `dst` (the 512×512
    /// minimap buffer). A `QuickGround` tile fills a solid 4×4 block with
    /// `minimap_rgb`; a `Ground` tile plots the overlay/underlay through
    /// the `MINIMAP_SHAPE`/`MINIMAP_ROTATE` masks. `offset` is the first
    /// pixel; rows advance by the buffer width (the TS `step`, which every
    /// `minimapBuildBuffer` call passes as 512).
    pub fn render_2d_ground(
        &self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
        dst: &mut [i32],
        offset: i32,
    ) {
        let Some(tile) = tile_at(&world.squares, level, x, z) else {
            return;
        };
        let mut target = MinimapTarget { dst, offset };
        if let Some(quick_ground) = &tile.quick_ground {
            fill_quick_ground(&mut target, quick_ground.minimap_rgb);
            return;
        }
        if let Some(ground) = &tile.ground {
            draw_ground(&mut target, ground);
        }
    }
}

fn fill_quick_ground(target: &mut MinimapTarget<'_>, rgb: i32) {
    if rgb == 0 {
        return;
    }
    for _ in 0..4 {
        for column in 0..4 {
            target.dst[(target.offset + column) as usize] = rgb;
        }
        target.row();
    }
}

fn draw_ground(target: &mut MinimapTarget<'_>, ground: &Ground) {
    let minimap_shape = MINIMAP_SHAPE[ground.overlay_shape as usize];
    let minimap_rotation = MINIMAP_ROTATE[ground.overlay_rotation as usize];
    if ground.minimap_overlay != 0 {
        draw_overlay(target, ground, &minimap_shape, &minimap_rotation);
        return;
    }
    draw_underlay(target, ground, &minimap_shape, &minimap_rotation);
}

fn draw_overlay(
    target: &mut MinimapTarget<'_>,
    ground: &Ground,
    minimap_shape: &[i32; 16],
    minimap_rotation: &[usize; 16],
) {
    let mut off = 0;
    for _ in 0..4 {
        for column in 0..4 {
            target.dst[(target.offset + column) as usize] =
                if minimap_shape[minimap_rotation[off]] == 0 {
                    ground.minimap_overlay
                } else {
                    ground.minimap_underlay
                };
            off += 1;
        }
        target.row();
    }
}

fn draw_underlay(
    target: &mut MinimapTarget<'_>,
    ground: &Ground,
    minimap_shape: &[i32; 16],
    minimap_rotation: &[usize; 16],
) {
    let mut off = 0;
    for _ in 0..4 {
        for column in 0..4 {
            if minimap_shape[minimap_rotation[off]] != 0 {
                target.dst[(target.offset + column) as usize] = ground.minimap_underlay;
            }
            off += 1;
        }
        target.row();
    }
}
