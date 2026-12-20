use crate::core::world::tile_at_mut;
use crate::render::budget::RenderLimit;

use super::super::super::types::{sprite_farther_than, SpriteRank};
use super::super::context::{FillCtx, TilePos};

pub(super) fn draw_sprites(ctx: &mut FillCtx<'_, '_>, pos: TilePos) -> Result<bool, RenderLimit> {
    let draw_sprites = ctx
        .tile(pos.level, pos.x, pos.z)
        .map(|tile| tile.draw_sprites)
        .unwrap_or(false);
    if !draw_sprites {
        return Ok(false);
    }
    let (deferred, buffer_size) = buffer_sprites(ctx, pos)?;
    draw_buffered_sprites(ctx, pos, buffer_size)?;
    Ok(deferred)
}

fn buffer_sprites(ctx: &mut FillCtx<'_, '_>, pos: TilePos) -> Result<(bool, usize), RenderLimit> {
    if let Some(tile) = tile_at_mut(&mut ctx.world.squares, pos.level, pos.x, pos.z) {
        tile.draw_sprites = false;
    }
    // Snapshot the tile's read-only slot data in one borrow; `Square` has
    // at most five slots, so the loop below needs no further tile lookups.
    let (sprite_count, slots, sides_after) = match ctx.tile(pos.level, pos.x, pos.z) {
        Some(tile) => {
            let mut slots = [None; 5];
            let count = tile.sprite_count.clamp(0, 5) as usize;
            for (index, slot) in slots.iter_mut().take(count).enumerate() {
                *slot = tile.sprite(index);
            }
            (count, slots, i32::from(tile.sides_after_corner))
        }
        None => (0, [None; 5], 0),
    };
    let mut deferred = false;
    let mut buffer_size = 0;
    for sprite_index in slots.into_iter().take(sprite_count).flatten() {
        let (cycle, min_tile_x, max_tile_x, min_tile_z, max_tile_z) = {
            let Some(sprite) = ctx
                .world
                .sprites
                .get(sprite_index)
                .and_then(|sprite| sprite.as_ref())
            else {
                continue;
            };
            (
                sprite.cycle,
                sprite.min_tile_x,
                sprite.max_tile_x,
                sprite.min_tile_z,
                sprite.max_tile_z,
            )
        };
        if cycle == ctx.cycle_no {
            continue;
        }
        let bounds = (min_tile_x, max_tile_x, min_tile_z, max_tile_z);
        if sprite_deferred(ctx, pos, bounds, sides_after)? {
            trace_sprite(ctx, sprite_index, "deferred", false);
            deferred = true;
            continue;
        }
        buffer_slot(ctx, sprite_index, buffer_size)?;
        #[cfg(test)]
        super::super::fill_trace::record(
            pos.x,
            pos.z,
            super::super::fill_trace::FillKind::Buffered,
            ctx.world.sprites[sprite_index].as_ref().unwrap().typecode,
        );
        trace_sprite(ctx, sprite_index, "buffered", false);
        update_distance(ctx, sprite_index);
        buffer_size += 1;
    }
    Ok((deferred, buffer_size))
}

fn sprite_deferred(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
    bounds: (i32, i32, i32, i32),
    sides_after: i32,
) -> Result<bool, RenderLimit> {
    let (min_x, max_x, min_z, max_z) = bounds;
    for x in min_x..=max_x {
        for z in min_z..=max_z {
            let Some(other) = ctx.tile(pos.level, x, z) else {
                continue;
            };
            if other.draw_front {
                defer_sprite(ctx, pos)?;
                return Ok(true);
            }
            if other.corner_sides == 0 {
                continue;
            }
            let spans = span_mask(min_x, max_x, min_z, max_z, x, z);
            if (spans & i32::from(other.corner_sides)) == sides_after {
                defer_sprite(ctx, pos)?;
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn span_mask(min_x: i32, max_x: i32, min_z: i32, max_z: i32, x: i32, z: i32) -> i32 {
    let mut spans = 0;
    if x > min_x {
        spans += 1;
    }
    if x < max_x {
        spans += 4;
    }
    if z > min_z {
        spans += 8;
    }
    if z < max_z {
        spans += 2;
    }
    spans
}

fn defer_sprite(ctx: &mut FillCtx<'_, '_>, pos: TilePos) -> Result<(), RenderLimit> {
    if let Some(tile) = tile_at_mut(&mut ctx.world.squares, pos.level, pos.x, pos.z) {
        tile.draw_sprites = true;
    }
    Ok(())
}

fn buffer_slot(
    ctx: &mut FillCtx<'_, '_>,
    sprite_index: usize,
    buffer_size: usize,
) -> Result<(), RenderLimit> {
    if let Some(slot) = ctx.render.sprite_buffer.get_mut(buffer_size) {
        *slot = Some(sprite_index);
    }
    Ok(())
}

fn update_distance(ctx: &mut FillCtx<'_, '_>, sprite_index: usize) {
    let Some(sprite) = ctx
        .world
        .sprites
        .get_mut(sprite_index)
        .and_then(|sprite| sprite.as_mut())
    else {
        return;
    };
    let mut min_distance_x = ctx.gx - sprite.min_tile_x;
    let max_distance_x = sprite.max_tile_x - ctx.gx;
    if max_distance_x > min_distance_x {
        min_distance_x = max_distance_x;
    }
    let min_distance_z = ctx.gz - sprite.min_tile_z;
    let max_distance_z = sprite.max_tile_z - ctx.gz;
    sprite.distance = if max_distance_z > min_distance_z {
        min_distance_x + max_distance_z
    } else {
        min_distance_x + min_distance_z
    };
}

fn draw_buffered_sprites(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
    buffer_size: usize,
) -> Result<(), RenderLimit> {
    while let Some(farthest) = farthest_sprite(ctx, buffer_size) {
        if let Some(sprite) = ctx
            .world
            .sprites
            .get_mut(farthest)
            .and_then(|sprite| sprite.as_mut())
        {
            sprite.cycle = ctx.cycle_no;
        }
        draw_sprite(ctx, pos, farthest)?;
    }
    Ok(())
}

fn farthest_sprite(ctx: &FillCtx<'_, '_>, buffer_size: usize) -> Option<usize> {
    let mut farthest_rank = SpriteRank {
        distance: -50,
        x: 0,
        z: 0,
    };
    let mut farthest = None;
    for index in 0..buffer_size {
        let Some(arena_index) = ctx.render.sprite_buffer.get(index).copied().flatten() else {
            continue;
        };
        let Some(sprite) = ctx
            .world
            .sprites
            .get(arena_index)
            .and_then(|sprite| sprite.as_ref())
        else {
            continue;
        };
        if sprite.cycle == ctx.cycle_no {
            continue;
        }
        let rank = SpriteRank {
            distance: sprite.distance,
            x: sprite.x,
            z: sprite.z,
        };
        if sprite_farther_than(rank, farthest_rank, ctx.cx, ctx.cz) {
            farthest_rank = rank;
            farthest = Some(arena_index);
        }
    }
    farthest
}

fn draw_sprite(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
    sprite_index: usize,
) -> Result<(), RenderLimit> {
    let Some(sprite) = ctx
        .world
        .sprites
        .get(sprite_index)
        .and_then(|sprite| sprite.as_ref())
    else {
        return Ok(());
    };
    let bounds = (
        sprite.min_tile_x,
        sprite.max_tile_x,
        sprite.min_tile_z,
        sprite.max_tile_z,
    );
    let (yaw, typecode, x, y, z) = (sprite.yaw, sprite.typecode, sprite.x, sprite.y, sprite.z);
    let distance = sprite.distance;
    let min_y = ctx
        .render
        .sprite_model_mut(ctx.world, ctx.cache, ctx.loop_cycle, sprite_index)?
        .as_ref()
        .map(|model| model.min_y())
        .unwrap_or(0);
    let occluded = ctx
        .render
        .sprite_occluded2(ctx.world, pos.original_level, bounds, min_y);
    let submitted = if occluded {
        false
    } else {
        ctx.render_sprite(
            sprite_index,
            yaw,
            [x - ctx.cx, y - ctx.cy, z - ctx.cz],
            typecode,
            Some(pos),
        )?
    };
    #[cfg(feature = "render-diagnostics")]
    {
        let action = if occluded {
            "occluded"
        } else if submitted {
            "submitted"
        } else {
            "missing"
        };
        crate::render::diagnostics::sprite(crate::render::diagnostics::SpriteTrace {
            min_x: bounds.0,
            min_z: bounds.2,
            max_x: bounds.1,
            max_z: bounds.3,
            typecode,
            distance,
            action,
            occluded,
        });
    }
    #[cfg(not(feature = "render-diagnostics"))]
    let _ = (typecode, distance, submitted, occluded);
    queue_sprite_tiles(ctx, pos, bounds)
}

fn queue_sprite_tiles(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
    bounds: (i32, i32, i32, i32),
) -> Result<(), RenderLimit> {
    let (min_x, max_x, min_z, max_z) = bounds;
    for x in min_x..=max_x {
        for z in min_z..=max_z {
            let Some(occupied) = ctx.tile(pos.level, x, z) else {
                continue;
            };
            let corner_sides = occupied.corner_sides;
            let draw_back = occupied.draw_back;
            if corner_sides != 0 || ((x != pos.x || z != pos.z) && draw_back) {
                ctx.enqueue(pos.level, x, z)?;
            }
        }
    }
    Ok(())
}

#[cfg(feature = "render-diagnostics")]
fn trace_sprite(ctx: &FillCtx<'_, '_>, sprite_index: usize, action: &'static str, occluded: bool) {
    let Some(sprite) = ctx
        .world
        .sprites
        .get(sprite_index)
        .and_then(|sprite| sprite.as_ref())
    else {
        return;
    };
    crate::render::diagnostics::sprite(crate::render::diagnostics::SpriteTrace {
        min_x: sprite.min_tile_x,
        min_z: sprite.min_tile_z,
        max_x: sprite.max_tile_x,
        max_z: sprite.max_tile_z,
        typecode: sprite.typecode,
        distance: 0,
        action,
        occluded,
    });
}

#[cfg(not(feature = "render-diagnostics"))]
fn trace_sprite(
    _ctx: &FillCtx<'_, '_>,
    _sprite_index: usize,
    _action: &'static str,
    _occluded: bool,
) {
}
