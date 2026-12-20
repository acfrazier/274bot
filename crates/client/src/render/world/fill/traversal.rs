use crate::core::world::{tile_at, tile_at_mut};
use crate::render::budget::RenderLimit;

use super::context::{FillCtx, TilePos};

pub(super) fn fill(
    ctx: &mut FillCtx<'_, '_>,
    next: (i32, i32, i32),
    mut check_adjacent: bool,
) -> Result<(), RenderLimit> {
    ctx.enqueue(next.0, next.1, next.2)?;
    loop {
        let Some(pos) = next_tile(ctx) else {
            return Ok(());
        };
        #[cfg(test)]
        super::fill_trace::begin_tile(pos.x, pos.z);
        check_adjacent = diagnostics(ctx, pos, check_adjacent);
        if ctx
            .tile(pos.level, pos.x, pos.z)
            .is_some_and(|tile| tile.draw_front)
        {
            if check_adjacent && front::front_blocked(ctx, pos) {
                continue;
            }
            if !check_adjacent {
                check_adjacent = true;
            }
            if let Some(tile) = tile_at_mut(&mut ctx.world.squares, pos.level, pos.x, pos.z) {
                tile.draw_front = false;
            }
            front::draw_linked_and_ground(ctx, pos)?;
            let direction = front::prepare_tile(ctx, pos);
            front::draw_walls_and_decor(ctx, pos, direction)?;
            front::queue_sprite_spans(ctx, pos)?;
        }
        corner::draw_corner_wall(ctx, pos)?;
        if sprites::draw_sprites(ctx, pos)? {
            continue;
        }
        if back::complete_back_tile(ctx, pos)? {
            back::draw_back_pass(ctx, pos)?;
        }
    }
}

fn next_tile(ctx: &mut FillCtx<'_, '_>) -> Option<TilePos> {
    loop {
        let (level, x, z, stamp) = ctx.render.fill_queue.pop_front()?;
        let tile = tile_at(&ctx.world.squares, level, x, z);
        if !tile.is_some_and(|tile| tile.draw_back && tile.fill_stamp == stamp) {
            continue;
        }
        let original_level = tile.map(|tile| tile.original_level).unwrap_or(level);
        if let Some(tile) = tile_at_mut(&mut ctx.world.squares, level, x, z) {
            tile.fill_stamp = 0;
        }
        return Some(TilePos {
            level,
            x,
            z,
            original_level,
        });
    }
}

fn diagnostics(ctx: &FillCtx<'_, '_>, pos: TilePos, check_adjacent: bool) -> bool {
    #[cfg(not(feature = "render-diagnostics"))]
    let _ = (ctx, pos);
    #[cfg(feature = "render-diagnostics")]
    {
        crate::render::diagnostics::visit(
            pos.x,
            pos.z,
            pos.level,
            ctx.tile(pos.level, pos.x, pos.z),
            check_adjacent,
        );
        super::super::diagnostics::dump_ground_shades(ctx.world, pos.level, pos.x, pos.z);
        ctx.render
            .dump_resolved_loc_shades(ctx.world, pos.level, pos.x, pos.z);
    }
    check_adjacent
}

mod back;
mod corner;
mod front;
mod sprites;
