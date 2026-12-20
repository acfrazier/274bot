use crate::core::world::tile_at_mut;
use crate::render::budget::RenderLimit;

use super::super::context::{FillCtx, TilePos, WallData, WallSlot, WallTrace};

pub(super) fn draw_corner_wall(ctx: &mut FillCtx<'_, '_>, pos: TilePos) -> Result<(), RenderLimit> {
    let Some(tile) = ctx.tile(pos.level, pos.x, pos.z) else {
        return Ok(());
    };
    let corner_sides = i32::from(tile.corner_sides);
    let sprite_pairs = sprite_pairs(tile);
    let sides_before = i32::from(tile.sides_before_corner);
    if corner_sides == 0 {
        return Ok(());
    }
    if sprite_defers_corner(ctx, corner_sides, sprite_pairs, sides_before) {
        return Ok(());
    }
    if let Some(wall) = ctx.wall_data(pos) {
        draw_wall(ctx, pos, wall)?;
    }
    if let Some(tile) = tile_at_mut(&mut ctx.world.squares, pos.level, pos.x, pos.z) {
        tile.corner_sides = 0;
    }
    Ok(())
}

fn sprite_pairs(tile: &crate::dash3d::Square) -> [(Option<usize>, i32); 5] {
    std::array::from_fn(|index| {
        if index < tile.sprite_count as usize {
            (tile.sprite(index), tile.sprite_span[index])
        } else {
            (None, 0)
        }
    })
}

fn sprite_defers_corner(
    ctx: &FillCtx<'_, '_>,
    corner_sides: i32,
    sprite_pairs: [(Option<usize>, i32); 5],
    sides_before: i32,
) -> bool {
    for (sprite_index, span) in sprite_pairs {
        let Some(sprite_index) = sprite_index else {
            continue;
        };
        let Some(sprite) = ctx
            .world
            .sprites
            .get(sprite_index)
            .and_then(|sprite| sprite.as_ref())
        else {
            continue;
        };
        if sprite.cycle != ctx.cycle_no && (span & corner_sides) == sides_before {
            return true;
        }
    }
    false
}

fn draw_wall(ctx: &mut FillCtx<'_, '_>, pos: TilePos, wall: WallData) -> Result<(), RenderLimit> {
    let occluded =
        ctx.render
            .wall_occluded(ctx.world, pos.original_level, pos.x, pos.z, wall.angle1);
    if !occluded {
        ctx.render_wall(pos, wall, WallSlot::First, WallTrace::Record)?;
    }
    Ok(())
}
