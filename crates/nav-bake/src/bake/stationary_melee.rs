//! Stationary melee hunters: the footprint-and-cardinal-neighbour collision
//! mask, and the raw walk-byte query it reads.

use std::collections::HashSet;

use api::snapshot::WorldTile;
use client_adapter::dash3d::CollisionFlag;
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
    is_door || collision.walk_face(x, z, level) & wall_flag == 0
}
