use crate::core::world::tile_at_mut;
use crate::dash3d::LocAngle;
use crate::render::budget::RenderLimit;

use super::super::super::constants::{
    DECORXOF, DECORXOF2, DECORZOF, DECORZOF2, MIDDEP_128, MIDDEP_16, MIDDEP_32, MIDDEP_64, MIDTAB,
    POSTTAB, PRETAB,
};
use super::super::super::diagnostics::render_trace;
use super::super::context::{
    DecorData, FillCtx, ObjectPhase, TilePos, WallData, WallSlot, WallTrace,
};

pub(super) fn front_blocked(ctx: &FillCtx<'_, '_>, pos: TilePos) -> bool {
    if pos.level > 0
        && ctx
            .tile(pos.level - 1, pos.x, pos.z)
            .is_some_and(|tile| tile.draw_back)
    {
        return true;
    }
    let spans = ctx
        .tile(pos.level, pos.x, pos.z)
        .map(|tile| tile.sprite_spans)
        .unwrap_or(0);
    adjacent_draw_back(ctx, pos, -1, 0, spans, 0x1)
        || adjacent_draw_back(ctx, pos, 1, 0, spans, 0x4)
        || adjacent_draw_back(ctx, pos, 0, -1, spans, 0x8)
        || adjacent_draw_back(ctx, pos, 0, 1, spans, 0x2)
}

fn adjacent_draw_back(
    ctx: &FillCtx<'_, '_>,
    pos: TilePos,
    dx: i32,
    dz: i32,
    spans: i32,
    mask: i32,
) -> bool {
    let x = pos.x + dx;
    let z = pos.z + dz;
    let in_bounds = match (dx, dz) {
        (-1, 0) => pos.x <= ctx.gx && pos.x > ctx.min_x,
        (1, 0) => pos.x >= ctx.gx && pos.x < ctx.max_x - 1,
        (0, -1) => pos.z <= ctx.gz && pos.z > ctx.min_z,
        (0, 1) => pos.z >= ctx.gz && pos.z < ctx.max_z - 1,
        _ => false,
    };
    in_bounds
        && ctx
            .tile(pos.level, x, z)
            .is_some_and(|tile| tile.draw_back && (tile.draw_front || (spans & mask) == 0))
}

pub(super) fn draw_linked_and_ground(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
) -> Result<(), RenderLimit> {
    draw_linked(ctx, pos)?;
    draw_linked_sprites(ctx, pos)?;
    ctx.tile_drawn = draw_own_ground(ctx, pos)?;
    Ok(())
}

fn draw_linked(ctx: &mut FillCtx<'_, '_>, pos: TilePos) -> Result<(), RenderLimit> {
    let linked_quick = ctx
        .tile(pos.level, pos.x, pos.z)
        .and_then(|tile| tile.linked_square.as_ref())
        .and_then(|square| square.quick_ground);
    if let Some(quick) = linked_quick {
        if !ctx.render.ground_occluded(ctx.world, 0, pos.x, pos.z) {
            ctx.render.render_quick_ground(
                ctx.world,
                ctx.pix,
                ctx.surface,
                quick,
                (0, pos.x, pos.z),
            )?;
        }
    } else {
        let has_ground = ctx
            .tile(pos.level, pos.x, pos.z)
            .and_then(|tile| tile.linked_square.as_ref())
            .is_some_and(|square| square.ground.is_some());
        if has_ground && !ctx.render.ground_occluded(ctx.world, 0, pos.x, pos.z) {
            ctx.render_ground(pos, true)?;
        }
    }
    let linked = ctx
        .tile(pos.level, pos.x, pos.z)
        .and_then(|tile| tile.linked_square.as_ref())
        .and_then(|square| square.wall.as_deref())
        .map(|wall| WallData {
            angle1: wall.angle1,
            angle2: wall.angle2,
            typecode: wall.typecode,
            x: wall.x - ctx.cx,
            y: wall.y - ctx.cy,
            z: wall.z - ctx.cz,
        });
    if let Some(wall) = linked {
        ctx.render_wall(pos, wall, WallSlot::LinkedFirst, WallTrace::None)?;
    }
    Ok(())
}

fn draw_linked_sprites(ctx: &mut FillCtx<'_, '_>, pos: TilePos) -> Result<(), RenderLimit> {
    let linked_sprites = linked_sprite_indices(ctx, pos);
    for index in linked_sprites.as_slice() {
        let Some(sprite) = ctx
            .world
            .sprites
            .get(*index)
            .and_then(|sprite| sprite.as_ref())
        else {
            continue;
        };
        let (yaw, typecode, x, y, z) = (sprite.yaw, sprite.typecode, sprite.x, sprite.y, sprite.z);
        ctx.render_sprite(
            *index,
            yaw,
            [x - ctx.cx, y - ctx.cy, z - ctx.cz],
            typecode,
            None,
        )?;
    }
    Ok(())
}

/// Stack-resident sprite indices for one tile: `Square` has exactly five
/// sprite slots, so no heap allocation is needed.
#[derive(Clone, Copy)]
struct SpriteIndices {
    slots: [usize; 5],
    len: usize,
}

impl SpriteIndices {
    fn as_slice(&self) -> &[usize] {
        &self.slots[..self.len]
    }
}

fn linked_sprite_indices(ctx: &FillCtx<'_, '_>, pos: TilePos) -> SpriteIndices {
    let mut result = SpriteIndices {
        slots: [0; 5],
        len: 0,
    };
    let Some(square) = ctx
        .tile(pos.level, pos.x, pos.z)
        .and_then(|tile| tile.linked_square.as_ref())
    else {
        return result;
    };
    for index in 0..square.sprite_count.clamp(0, 5) as usize {
        if let Some(sprite_index) = square.sprite(index) {
            result.slots[result.len] = sprite_index;
            result.len += 1;
        }
    }
    result
}

fn draw_own_ground(ctx: &mut FillCtx<'_, '_>, pos: TilePos) -> Result<bool, RenderLimit> {
    let quick = ctx
        .tile(pos.level, pos.x, pos.z)
        .and_then(|tile| tile.quick_ground);
    if let Some(quick) = quick {
        if !ctx
            .render
            .ground_occluded(ctx.world, pos.original_level, pos.x, pos.z)
        {
            ctx.render.render_quick_ground(
                ctx.world,
                ctx.pix,
                ctx.surface,
                quick,
                (pos.original_level, pos.x, pos.z),
            )?;
            return Ok(true);
        }
        return Ok(false);
    }
    let has_ground = ctx
        .tile(pos.level, pos.x, pos.z)
        .is_some_and(|tile| tile.ground.is_some());
    if has_ground
        && !ctx
            .render
            .ground_occluded(ctx.world, pos.original_level, pos.x, pos.z)
    {
        ctx.render_ground(pos, false)?;
        return Ok(true);
    }
    Ok(false)
}

pub(super) fn prepare_tile(ctx: &mut FillCtx<'_, '_>, pos: TilePos) -> i32 {
    let mut direction = 0;
    let has_wall_or_decor = ctx
        .tile(pos.level, pos.x, pos.z)
        .is_some_and(|tile| tile.wall.is_some() || tile.decor.is_some());
    if has_wall_or_decor {
        if ctx.gx == pos.x {
            direction += 1;
        } else if ctx.gx < pos.x {
            direction += 2;
        }
        if ctx.gz == pos.z {
            direction += 3;
        } else if ctx.gz > pos.z {
            direction += 6;
        }
        if let Some(tile) = tile_at_mut(&mut ctx.world.squares, pos.level, pos.x, pos.z) {
            tile.back_wall_types =
                u8::try_from(POSTTAB.get(direction as usize).copied().unwrap_or(0))
                    .expect("POSTTAB wall mask fits u8");
        }
    }
    direction
}

pub(super) fn draw_walls_and_decor(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
    direction: i32,
) -> Result<(), RenderLimit> {
    let front_wall_types = PRETAB.get(direction as usize).copied().unwrap_or(0);
    update_corner_sides(ctx, pos, direction);
    if let Some(wall) = ctx.wall_data(pos) {
        draw_wall_pair(ctx, pos, wall, front_wall_types, Pass::Front)?;
    }
    if let Some(decor) = ctx.decor_data(pos) {
        draw_decor(ctx, pos, decor, front_wall_types, Pass::Front)?;
    }
    if ctx.tile_drawn {
        draw_ground_decor(ctx, pos)?;
        draw_ground_object(ctx, pos, ObjectPhase::Flat)?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pass {
    Front,
    Back,
}

impl Pass {
    pub(super) fn name(self) -> &'static str {
        match self {
            Pass::Front => "front",
            Pass::Back => "back",
        }
    }

    pub(super) fn front(self) -> bool {
        matches!(self, Pass::Front)
    }
}

fn update_corner_sides(ctx: &mut FillCtx<'_, '_>, pos: TilePos, direction: i32) {
    let Some(wall) = ctx.wall_data(pos) else {
        return;
    };
    let Some(tile) = tile_at_mut(&mut ctx.world.squares, pos.level, pos.x, pos.z) else {
        return;
    };
    if (wall.angle1 & MIDTAB[direction as usize]) == 0 {
        tile.corner_sides = 0;
        return;
    }
    let (corner, depth) = match wall.angle1 {
        16 => (3, MIDDEP_16[direction as usize]),
        32 => (6, MIDDEP_32[direction as usize]),
        64 => (12, MIDDEP_64[direction as usize]),
        _ => (9, MIDDEP_128[direction as usize]),
    };
    tile.corner_sides = corner as u8;
    tile.sides_before_corner = u8::try_from(depth).expect("MIDDEP mask fits u8");
    tile.sides_after_corner = (corner as u8) - tile.sides_before_corner;
}

pub(super) fn draw_wall_pair(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
    wall: WallData,
    wall_types: i32,
    pass: Pass,
) -> Result<(), RenderLimit> {
    let original_level = ctx.original_level(pos);
    let slots = if pass.front() {
        [
            (wall.angle1, WallSlot::First),
            (wall.angle2, WallSlot::Second),
        ]
    } else {
        [
            (wall.angle2, WallSlot::Second),
            (wall.angle1, WallSlot::First),
        ]
    };
    for (angle, slot) in slots {
        if (angle & wall_types) == 0 {
            continue;
        }
        let occluded = ctx
            .render
            .wall_occluded(ctx.world, original_level, pos.x, pos.z, angle);
        let mut submitted = false;
        if !occluded {
            submitted = ctx.render_wall(pos, wall, slot, WallTrace::Shades)?;
        }
        render_trace!(wall(WallEvent {
            local_x: pos.x,
            local_z: pos.z,
            typecode: wall.typecode,
            pass: pass.name(),
            occluded,
            submitted,
        }));
    }
    Ok(())
}

pub(super) fn draw_decor(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
    decor: DecorData,
    wall_types: i32,
    pass: Pass,
) -> Result<(), RenderLimit> {
    let min_y = ctx
        .render
        .decor_model_mut(
            ctx.world,
            ctx.cache,
            ctx.loop_cycle,
            pos.level,
            pos.x,
            pos.z,
        )?
        .as_ref()
        .map(|model| model.min_y())
        .unwrap_or(1000);
    let occluded = ctx
        .render
        .sprite_occluded(ctx.world, pos.original_level, pos.x, pos.z, min_y);
    if occluded {
        trace_decor(DecorTraceArgs {
            pos,
            decor,
            pass,
            occluded: true,
            branch: "occluded",
            model: "n/a",
            submitted: false,
        });
        return Ok(());
    }
    if (decor.wshape & wall_types) != 0 {
        let branch = if pass.front() {
            "front-wall"
        } else {
            "back-wall"
        };
        let submitted = ctx.render_decor(pos, decor, decor.angle, [decor.x, decor.y, decor.z])?;
        trace_decor(DecorTraceArgs {
            pos,
            decor,
            pass,
            occluded: false,
            branch,
            model: if submitted { "resolved" } else { "missing" },
            submitted,
        });
        return Ok(());
    }
    if (decor.wshape & 0x300) == 0 {
        trace_decor(DecorTraceArgs {
            pos,
            decor,
            pass,
            occluded: false,
            branch: "wshape-miss",
            model: "n/a",
            submitted: false,
        });
        return Ok(());
    }
    draw_offset_decor(ctx, pos, decor, pass)
}

fn draw_offset_decor(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
    decor: DecorData,
    pass: Pass,
) -> Result<(), RenderLimit> {
    let nearest_x = if decor.angle == LocAngle::NORTH || decor.angle == LocAngle::EAST {
        -decor.x
    } else {
        decor.x
    };
    let nearest_z = if decor.angle == LocAngle::EAST || decor.angle == LocAngle::SOUTH {
        -decor.z
    } else {
        decor.z
    };
    let first = (decor.wshape & 0x100) != 0
        && if pass.front() {
            nearest_z < nearest_x
        } else {
            nearest_z >= nearest_x
        };
    let second = (decor.wshape & 0x200) != 0
        && if pass.front() {
            nearest_z > nearest_x
        } else {
            nearest_z <= nearest_x
        };
    let mut submitted = false;
    if first {
        let x = decor.x + DECORXOF.get(decor.angle as usize).copied().unwrap_or(0);
        let z = decor.z + DECORZOF.get(decor.angle as usize).copied().unwrap_or(0);
        submitted |= ctx.render_decor(pos, decor, decor.angle * 512 + 256, [x, decor.y, z])?;
    }
    if second {
        let x = decor.x + DECORXOF2.get(decor.angle as usize).copied().unwrap_or(0);
        let z = decor.z + DECORZOF2.get(decor.angle as usize).copied().unwrap_or(0);
        submitted |= ctx.render_decor(
            pos,
            decor,
            (decor.angle * 512 + 1280) & 0x7ff,
            [x, decor.y, z],
        )?;
    }
    let missing = first || second;
    trace_decor(DecorTraceArgs {
        pos,
        decor,
        pass,
        occluded: false,
        branch: "offset",
        model: if submitted {
            "resolved"
        } else if missing {
            "missing"
        } else {
            "n/a"
        },
        submitted,
    });
    Ok(())
}

struct DecorTraceArgs {
    pos: TilePos,
    decor: DecorData,
    pass: Pass,
    occluded: bool,
    branch: &'static str,
    model: &'static str,
    submitted: bool,
}

#[cfg(feature = "render-diagnostics")]
fn trace_decor(args: DecorTraceArgs) {
    crate::render::diagnostics::decor(crate::render::diagnostics::DecorTrace {
        local_x: args.pos.x,
        local_z: args.pos.z,
        typecode: args.decor.typecode,
        wshape: args.decor.wshape,
        angle: args.decor.angle,
        pass: args.pass.name(),
        occluded: args.occluded,
        branch: args.branch,
        model: args.model,
        submitted: args.submitted,
    });
}

#[cfg(not(feature = "render-diagnostics"))]
fn trace_decor(args: DecorTraceArgs) {
    let _ = (
        args.pos,
        args.decor,
        args.pass,
        args.occluded,
        args.branch,
        args.model,
        args.submitted,
    );
}

pub(super) fn draw_ground_decor(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
) -> Result<(), RenderLimit> {
    let data = ctx
        .tile(pos.level, pos.x, pos.z)
        .and_then(|tile| tile.ground_decor.as_deref())
        .map(|ground| {
            (
                ground.typecode,
                ground.x - ctx.cx,
                ground.y - ctx.cy,
                ground.z - ctx.cz,
            )
        });
    if let Some((typecode, x, y, z)) = data {
        ctx.render_ground_decor(pos, typecode, [x, y, z])?;
    }
    Ok(())
}

pub(super) fn draw_ground_object(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
    phase: ObjectPhase,
) -> Result<(), RenderLimit> {
    let data = ctx
        .tile(pos.level, pos.x, pos.z)
        .and_then(|tile| tile.ground_object.as_deref())
        .map(|object| {
            (
                object.typecode,
                object.x - ctx.cx,
                object.y - ctx.cy,
                object.z - ctx.cz,
            )
        });
    if let Some((typecode, x, y, z)) = data {
        ctx.render_ground_object(pos, typecode, [x, y, z], phase)?;
    }
    Ok(())
}

pub(super) fn queue_sprite_spans(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
) -> Result<(), RenderLimit> {
    let spans = ctx
        .tile(pos.level, pos.x, pos.z)
        .map(|tile| tile.sprite_spans)
        .unwrap_or(0);
    if spans == 0 {
        return Ok(());
    }
    queue_span(
        ctx,
        pos,
        SpanQueue {
            condition: pos.x < ctx.gx,
            x: pos.x + 1,
            z: pos.z,
            mask: 0x4,
        },
        spans,
    )?;
    queue_span(
        ctx,
        pos,
        SpanQueue {
            condition: pos.z < ctx.gz,
            x: pos.x,
            z: pos.z + 1,
            mask: 0x2,
        },
        spans,
    )?;
    queue_span(
        ctx,
        pos,
        SpanQueue {
            condition: pos.x > ctx.gx,
            x: pos.x - 1,
            z: pos.z,
            mask: 0x1,
        },
        spans,
    )?;
    queue_span(
        ctx,
        pos,
        SpanQueue {
            condition: pos.z > ctx.gz,
            x: pos.x,
            z: pos.z - 1,
            mask: 0x8,
        },
        spans,
    )
}

struct SpanQueue {
    condition: bool,
    x: i32,
    z: i32,
    mask: i32,
}

fn queue_span(
    ctx: &mut FillCtx<'_, '_>,
    pos: TilePos,
    queue: SpanQueue,
    spans: i32,
) -> Result<(), RenderLimit> {
    if queue.condition && (spans & queue.mask) != 0 {
        let adjacent = ctx.tile(pos.level, queue.x, queue.z);
        if adjacent.is_some_and(|tile| tile.draw_back) {
            ctx.enqueue(pos.level, queue.x, queue.z)?;
        }
    }
    Ok(())
}
