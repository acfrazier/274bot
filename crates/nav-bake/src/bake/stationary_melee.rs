//! Stationary melee hunters: the footprint-and-cardinal-neighbour collision
//! mask, and the raw walk-byte query it reads.

use std::collections::HashSet;

use api_read::snapshot::WorldTile;
use client_data::dash3d::CollisionFlag;
use nav_planner::collision::WorldCollision;

/// The melee collision mask of a stationary hunter: its full footprint plus
/// every cardinal attack neighbour whose facing wall is open (or an openable
/// door). A `size`×`size` footprint packs into a `(size+2)`-wide bit grid.
pub(super) fn stationary_melee_shape(
    collision: &WorldCollision,
    spawn: WorldTile,
    size: u8,
    openable_door_faces: &HashSet<(i32, i32, i32, u8)>,
) -> Result<u64, crate::GenerationError> {
    let side = u32::from(size) + 2;
    if side * side > u64::BITS {
        return Err(crate::GenerationError::StationaryMeleeFootprintTooLarge);
    }
    let mut mask = 0u64;
    for dz in 0..u32::from(size) {
        for dx in 0..u32::from(size) {
            set_shape_cell(&mut mask, dx + 1, dz + 1, side)?;
        }
    }
    stamp_open_faces(collision, spawn, size, side, openable_door_faces, &mut mask)?;
    Ok(mask)
}

/// Stamp the footprint's four cardinal attack-neighbour cells whose facing
/// wall is open or an openable door, into the melee mask.
fn stamp_open_faces(
    collision: &WorldCollision,
    spawn: WorldTile,
    size: u8,
    side: u32,
    openable_door_faces: &HashSet<(i32, i32, i32, u8)>,
    mask: &mut u64,
) -> Result<(), crate::GenerationError> {
    let size_i32 = i32::from(size);
    let east_x = spawn
        .x
        .checked_add(size_i32 - 1)
        .ok_or(crate::GenerationError::StationaryMeleeFootprintOverflow { axis: "x" })?;
    let north_z = spawn
        .z
        .checked_add(size_i32 - 1)
        .ok_or(crate::GenerationError::StationaryMeleeFootprintOverflow { axis: "z" })?;
    for offset in 0..size_i32 {
        let row = u32::try_from(offset + 1).expect("Offset is bounded by the u8 hunter size");
        let west_z = spawn
            .z
            .checked_add(offset)
            .ok_or(crate::GenerationError::StationaryMeleeFootprintOverflow { axis: "z" })?;
        if face_is_open(
            collision,
            openable_door_faces,
            spawn.x,
            west_z,
            spawn.level,
            CollisionFlag::W_W as u8,
        ) {
            set_shape_cell(mask, 0, row, side)?;
        }
        if face_is_open(
            collision,
            openable_door_faces,
            east_x,
            west_z,
            spawn.level,
            CollisionFlag::W_E as u8,
        ) {
            set_shape_cell(mask, u32::from(size) + 1, row, side)?;
        }
        let south_x = spawn
            .x
            .checked_add(offset)
            .ok_or(crate::GenerationError::StationaryMeleeFootprintOverflow { axis: "x" })?;
        if face_is_open(
            collision,
            openable_door_faces,
            south_x,
            spawn.z,
            spawn.level,
            CollisionFlag::W_S as u8,
        ) {
            set_shape_cell(mask, row, 0, side)?;
        }
        if face_is_open(
            collision,
            openable_door_faces,
            south_x,
            north_z,
            spawn.level,
            CollisionFlag::W_N as u8,
        ) {
            set_shape_cell(mask, row, u32::from(size) + 1, side)?;
        }
    }
    Ok(())
}

fn set_shape_cell(
    mask: &mut u64,
    x: u32,
    z: u32,
    width: u32,
) -> Result<(), crate::GenerationError> {
    let bit = z
        .checked_mul(width)
        .and_then(|row| row.checked_add(x))
        .filter(|bit| *bit < u64::BITS)
        .ok_or(crate::GenerationError::StationaryMeleeMaskBitOutOfRange)?;
    *mask |= 1u64 << bit;
    Ok(())
}

fn face_is_open(
    collision: &WorldCollision,
    openable_door_faces: &HashSet<(i32, i32, i32, u8)>,
    x: i32,
    z: i32,
    level: i32,
    wall_flag: u8,
) -> bool {
    let is_door = openable_door_faces.contains(&(x, z, level, wall_flag));
    is_door || collision_walk_byte(collision, x, z, level) & wall_flag == 0
}

/// The raw walk byte at `(x, z, level)`, or `0` when the tile is off-grid, on
/// an unknown plane, or outside the collision bounding box.
pub(super) fn collision_walk_byte(c: &WorldCollision, x: i32, z: i32, level: i32) -> u8 {
    let Some(plane) = usize::try_from(level).ok().filter(|&plane| plane < 4) else {
        return 0;
    };
    let Some(local) = local_tile(c, x, z) else {
        return 0;
    };
    let Some(index) = plane_index(c, plane, local.0, local.1) else {
        return 0;
    };
    c.walk.get(index).copied().unwrap_or(0)
}

/// The origin-relative tile coordinates, or `None` when they fall outside the
/// grid or cannot be represented.
fn local_tile(c: &WorldCollision, x: i32, z: i32) -> Option<(usize, usize)> {
    let local_x = x.checked_sub(c.origin.x)?;
    let local_z = z.checked_sub(c.origin.z)?;
    let local_x = usize::try_from(local_x).ok()?;
    let local_z = usize::try_from(local_z).ok()?;
    if local_x >= c.width || local_z >= c.height {
        return None;
    }
    Some((local_x, local_z))
}

/// The flat walk-array index of a tile on `plane`, or `None` on overflow.
fn plane_index(c: &WorldCollision, plane: usize, local_x: usize, local_z: usize) -> Option<usize> {
    let plane_base = plane.checked_mul(c.width.saturating_mul(c.height))?;
    let row = local_z.checked_mul(c.width)?.checked_add(plane_base)?;
    row.checked_add(local_x)
}
