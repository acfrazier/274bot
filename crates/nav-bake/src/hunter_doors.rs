//! Movable collision inputs for hunter reach, independent of route door edges.

use std::collections::HashSet;

use api::snapshot::WorldTile;
use client::dash3d::LocShape;
use nav_planner::collision::WorldCollision;
use nav_planner::zones::{ThreatEnvelope, Zone};

use super::hunter_reach::MobileReach;
use super::stationary_melee::stationary_melee_shape;

/// Non-straight leaves need the old conservative rectangle. Their collision
/// can cover a corner, diagonal or scenery tile, not one straight wall face.
pub(super) fn needs_conservative_reach(
    inputs: &crate::services::HunterBakeInputs,
    zone: &Zone,
    reach: MobileReach,
) -> bool {
    non_straight_nearby(
        inputs,
        i32::from(zone.level),
        zone.spawn_x,
        zone.spawn_z,
        reach.move_radius + reach.size + 1,
    )
}

pub(super) fn stationary_shape(
    inputs: &crate::services::HunterBakeInputs,
    collision: &WorldCollision,
    spawn: WorldTile,
    size: u8,
    faces: &HashSet<(i32, i32, i32, u8)>,
) -> Result<u64, crate::GenerationError> {
    if !non_straight_nearby(inputs, spawn.level, spawn.x, spawn.z, i32::from(size) + 1) {
        return stationary_melee_shape(collision, spawn, size, faces);
    }
    // Keep the footprint and every cardinal attack neighbour. Mutable corner
    // or diagonal collision must not remove any of those neighbours.
    let side = u32::from(size) + 2;
    let bits = side * side;
    if bits > u64::BITS {
        return Err(crate::GenerationError::StationaryMeleeFootprintTooLarge);
    }
    let mask = if bits == u64::BITS {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    let corners = 1 | (1u64 << (side - 1)) | (1u64 << (bits - side)) | (1u64 << (bits - 1));
    Ok(mask & !corners)
}

fn non_straight_nearby(
    inputs: &crate::services::HunterBakeInputs,
    level: i32,
    x: i32,
    z: i32,
    radius: i32,
) -> bool {
    inputs
        .openable_doors
        .iter()
        .chain(&inputs.opened_doors)
        .any(|door| {
            i32::from(door.shape) != LocShape::WALL_STRAIGHT
                && door.level == level
                && door.x.abs_diff(x) <= radius as u32
                && door.z.abs_diff(z) <= radius as u32
        })
}

pub(super) fn conservative_threat(
    zone: &Zone,
    reach: MobileReach,
    index: usize,
) -> Result<ThreatEnvelope, crate::GenerationError> {
    let side = (2 * reach.target_radius + 1) as usize;
    let bits = side * side;
    let mut words = vec![u64::MAX; bits.div_ceil(64)];
    if !bits.is_multiple_of(64) {
        *words.last_mut().expect("the target square is nonempty") = (1 << (bits % 64)) - 1;
    }
    Ok(ThreatEnvelope {
        zone: u16::try_from(index)
            .map_err(|_| crate::GenerationError::ZoneCarveIndexOverflow { index })?,
        min_x: zone.spawn_x - reach.target_radius,
        min_z: zone.spawn_z - reach.target_radius,
        max_x: zone.spawn_x + reach.target_radius,
        max_z: zone.spawn_z + reach.target_radius,
        words: words.into_boxed_slice(),
    })
}
