//! Stationary ranged (projectile) hunters: the attack-intersection bounds, the
//! packable square around the spawn, and the visibility carves subtracting
//! cells hidden from the NPC's spawn tile.

use api_read::snapshot::WorldTile;
use nav_planner::collision::WorldCollision;
use nav_planner::zones::{Zone, ZoneClass};

/// West/south acquisition bound on `anchor`: the larger of the hunt-range and
/// attack-range subtractions, each overflow-checked.
fn lower_bound(anchor: i32, hunt_range: i32, attack_range: i32, axis: &str) -> Result<i32, String> {
    let hunt = anchor
        .checked_sub(hunt_range)
        .ok_or_else(|| format!("stationary hunter acquisition bounds overflow {axis}"))?;
    let attack = anchor
        .checked_sub(attack_range)
        .ok_or_else(|| format!("stationary hunter attack bounds overflow {axis}"))?;
    Ok(hunt.max(attack))
}

/// East/north acquisition bound on `anchor`: the smaller of the hunt-range
/// addition and the footprint-plus-attack-range addition, each overflow-checked.
fn upper_bound(
    anchor: i32,
    hunt_range: i32,
    attack_range: i32,
    footprint_max: i32,
    axis: &str,
) -> Result<i32, String> {
    let hunt = anchor
        .checked_add(hunt_range)
        .ok_or_else(|| format!("stationary hunter acquisition bounds overflow {axis}"))?;
    let attack = footprint_max
        .checked_add(attack_range)
        .ok_or_else(|| format!("stationary hunter attack bounds overflow {axis}"))?;
    Ok(hunt.min(attack))
}

pub(super) fn stationary_ranged_bounds(
    spawn: WorldTile,
    size: i32,
    hunt_range: i32,
    attack_range: i32,
) -> Result<(i32, i32, i32, i32), String> {
    let footprint_max_x = spawn
        .x
        .checked_add(size - 1)
        .ok_or_else(|| "stationary hunter footprint overflows x".to_string())?;
    let footprint_max_z = spawn
        .z
        .checked_add(size - 1)
        .ok_or_else(|| "stationary hunter footprint overflows z".to_string())?;
    let min_x = lower_bound(spawn.x, hunt_range, attack_range, "x")?;
    let min_z = lower_bound(spawn.z, hunt_range, attack_range, "z")?;
    let max_x = upper_bound(spawn.x, hunt_range, attack_range, footprint_max_x, "x")?;
    let max_z = upper_bound(spawn.z, hunt_range, attack_range, footprint_max_z, "z")?;
    if min_x > max_x || min_z > max_z {
        return Err("stationary hunter range intersection is empty".into());
    }
    Ok((min_x, min_z, max_x, max_z))
}

/// Pack an attack intersection as an unshaped square around the south-west
/// tile. A square is stored at its own radius. A wider east/north side, from
/// a multi-tile footprint, uses the smallest covering radius.
pub(super) fn packable_stationary_ranged_zone(
    spawn: WorldTile,
    bounds: (i32, i32, i32, i32),
    zone: (ZoneClass, u16, u16),
) -> Result<Zone, String> {
    let (min_x, min_z, max_x, max_z) = bounds;
    let (class, cap, kind) = zone;
    if min_x > spawn.x || min_z > spawn.z || max_x < spawn.x || max_z < spawn.z {
        return Err("stationary ranged bounds do not contain the spawn".into());
    }
    let west = spawn.x - min_x;
    let east = max_x - spawn.x;
    let south = spawn.z - min_z;
    let north = max_z - spawn.z;
    let radius = west.max(east).max(south).max(north);
    let radius = u8::try_from(radius)
        .map_err(|_| format!("stationary ranged covering radius {radius} exceeds the pack"))?;
    Ok(Zone::npc(spawn, radius, class, cap, kind))
}

/// Keep the range-derived index bounds, subtracting only cells hidden from the
/// NPC's spawn tile. The engine's HuntIterator casts from the player to the
/// NPC's current tile; the caller limits this spawn-centred approximation to
/// stationary NPCs. A zero-wander mobile NPC can still finish a chase elsewhere.
/// Horizontal runs keep the existing packed carve representation compact.
/// Mixed scripts also keep cardinal melee contact when projectile sight fails.
pub(super) fn append_ranged_visibility_carves(
    collision: &WorldCollision,
    zone: &Zone,
    index: usize,
    npc_size: i32,
    melee: bool,
    carves: &mut Vec<(u16, nav_planner::router::AvoidRect)>,
) -> Result<(), crate::GenerationError> {
    if collision.flags.is_none() {
        return Err(crate::GenerationError::RangedVisibilityNeedsRawFlags);
    }
    let index = u16::try_from(index)
        .map_err(|_| crate::GenerationError::ZoneCarveIndexOverflow { index })?;
    let level = i32::from(zone.level);
    let npc = api_read::line_of_sight::Footprint {
        lx: zone.spawn_x,
        lz: zone.spawn_z,
        size: npc_size,
    };
    for z in zone.min_z..=zone.max_z {
        let mut x = zone.min_x;
        while x <= zone.max_x {
            if cell_is_visible(collision, zone, &npc, melee, x, z) {
                x += 1;
                continue;
            }
            let min_x = x;
            while x < zone.max_x && !cell_is_visible(collision, zone, &npc, melee, x + 1, z) {
                x += 1;
            }
            carves.push((
                index,
                nav_planner::router::AvoidRect {
                    min_x,
                    max_x: x,
                    min_z: z,
                    max_z: z,
                    level: Some(level),
                },
            ));
            x += 1;
        }
    }
    Ok(())
}

/// Whether a player tile `(x, z)` is visible from the stationary NPC: cardinal
/// melee contact always counts, otherwise the projectile line-of-sight ray to
/// the NPC's footprint decides.
fn cell_is_visible(
    collision: &WorldCollision,
    zone: &Zone,
    npc: &api_read::line_of_sight::Footprint,
    melee: bool,
    x: i32,
    z: i32,
) -> bool {
    if melee {
        let dx = x - zone.spawn_x;
        let dz = z - zone.spawn_z;
        if (dx >= 0 && dx < npc.size && dz >= -1 && dz <= npc.size)
            || (dz >= 0 && dz < npc.size && dx >= -1 && dx <= npc.size)
        {
            return true;
        }
    }
    let level = i32::from(zone.level);
    api_read::line_of_sight::has_line_of_sight_local(
        &|x, z| Some(collision.flag(x, z, level) as i32),
        api_read::line_of_sight::Footprint {
            lx: x,
            lz: z,
            size: 1,
        },
        *npc,
    )
}
