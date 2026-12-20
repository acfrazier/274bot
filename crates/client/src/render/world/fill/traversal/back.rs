use crate::core::world::tile_at_mut;
use crate::render::budget::RenderLimit;

use super::super::context::{FillCtx, ObjectPhase, TilePos};
use super::front::{draw_decor, draw_ground_object, draw_wall_pair, Pass};

pub(super) fn complete_back_tile(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
) -> Result<bool, RenderLimit> {
    let (draw_back, corner_sides) = ctx
        .tile(pos.level, pos.x, pos.z)
        .map(|tile| (tile.draw_back, tile.corner_sides))
        .unwrap_or((false, 0));
    if !draw_back || corner_sides != 0 || back_blocked(ctx, pos) {
        return Ok(false);
    }
    if let Some(tile) = tile_at_mut(&mut ctx.world.squares, pos.level, pos.x, pos.z) {
        tile.draw_back = false;
    }
    ctx.render.fill_left -= 1;
    Ok(true)
}

fn back_blocked(ctx: &FillCtx<'_, '_>, pos: TilePos) -> bool {
    if pos.x <= ctx.gx
        && pos.x > ctx.min_x
        && ctx
            .tile(pos.level, pos.x - 1, pos.z)
            .is_some_and(|tile| tile.draw_back)
    {
        return true;
    }
    if pos.x >= ctx.gx
        && pos.x < ctx.max_x - 1
        && ctx
            .tile(pos.level, pos.x + 1, pos.z)
            .is_some_and(|tile| tile.draw_back)
    {
        return true;
    }
    if pos.z <= ctx.gz
        && pos.z > ctx.min_z
        && ctx
            .tile(pos.level, pos.x, pos.z - 1)
            .is_some_and(|tile| tile.draw_back)
    {
        return true;
    }
    pos.z >= ctx.gz
        && pos.z < ctx.max_z - 1
        && ctx
            .tile(pos.level, pos.x, pos.z + 1)
            .is_some_and(|tile| tile.draw_back)
}

pub(super) fn draw_back_pass(ctx: &mut FillCtx<'_, '_>, pos: TilePos) -> Result<(), RenderLimit> {
    draw_ground_object(ctx, pos, ObjectPhase::Stacked)?;
    let back_wall_types = ctx
        .tile(pos.level, pos.x, pos.z)
        .map(|tile| i32::from(tile.back_wall_types))
        .unwrap_or(0);
    if back_wall_types == 0 {
        return queue_neighbours(ctx, pos);
    }
    if let Some(decor) = ctx.decor_data(pos) {
        draw_decor(ctx, pos, decor, back_wall_types, Pass::Back)?;
    }
    if let Some(wall) = ctx.wall_data(pos) {
        draw_wall_pair(ctx, pos, wall, back_wall_types, Pass::Back)?;
    }
    queue_neighbours(ctx, pos)
}

fn queue_neighbours(ctx: &mut FillCtx<'_, '_>, pos: TilePos) -> Result<(), RenderLimit> {
    if pos.level < ctx.world.max_tile_level - 1
        && ctx
            .tile(pos.level + 1, pos.x, pos.z)
            .is_some_and(|tile| tile.draw_back)
    {
        ctx.enqueue(pos.level + 1, pos.x, pos.z)?;
    }
    queue_neighbour(ctx, pos, pos.x < ctx.gx, pos.x + 1, pos.z)?;
    queue_neighbour(ctx, pos, pos.z < ctx.gz, pos.x, pos.z + 1)?;
    queue_neighbour(ctx, pos, pos.x > ctx.gx, pos.x - 1, pos.z)?;
    queue_neighbour(ctx, pos, pos.z > ctx.gz, pos.x, pos.z - 1)
}

fn queue_neighbour(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
    condition: bool,
    x: i32,
    z: i32,
) -> Result<(), RenderLimit> {
    if condition && ctx.tile(pos.level, x, z).is_some_and(|tile| tile.draw_back) {
        ctx.enqueue(pos.level, x, z)?;
    }
    Ok(())
}
