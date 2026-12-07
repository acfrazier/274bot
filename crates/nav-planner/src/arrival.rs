//! Arrival detection: standing on the destination, or adjacent to a solid
//! (unwalkable) destination such as a door or wall tile.

use crate::tile::{chebyshev, Tile};
/// Native walk arrival rule. `Reach` preserves the traditional requirement
/// that the destination itself be reachable (or a solid target be approached);
/// `Area` accepts any standable tile in the requested Chebyshev radius.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArrivalKind {
    #[default]
    Reach,
    Area,
}

/// Area arrival has no path-to-centre requirement. The caller supplies
/// current, loaded-scene standability; packed route goals are not proof.
/// The rule is [`api_read::query::arrived_in_area`] (one implementation for the
/// bake and the scene); this is its packed-bake entry.
pub fn arrived_in_area(
    here: api_read::snapshot::WorldTile,
    centre: api_read::snapshot::WorldTile,
    radius: i32,
    standable: impl FnOnce(api_read::snapshot::WorldTile) -> bool,
) -> bool {
    api_read::query::arrived_in_area(here, centre, radius, standable)
}

/// Packed Area goals are every standable tile in the Chebyshev neighbourhood
/// (`WorldCollision::standable`, not the stricter walk word). Empty means a
/// Walk has no Area goals. Radius is capped at 104, matching packed approach.
pub fn area_has_standable_goal(
    centre: api_read::snapshot::WorldTile,
    radius: i32,
    mut standable: impl FnMut(api_read::snapshot::WorldTile) -> bool,
) -> bool {
    let Ok(radius) = u32::try_from(radius) else {
        return false;
    };
    let radius = i32::try_from(radius.min(104)).unwrap_or(0);
    for dx in -radius..=radius {
        for dz in -radius..=radius {
            if standable(api_read::snapshot::WorldTile {
                x: centre.x + dx,
                z: centre.z + dz,
                level: centre.level,
            }) {
                return true;
            }
        }
    }
    false
}

/// True when the bot has arrived at `dest`: either standing on it, or
/// standing one tile away on the same level while `dest` is solid (so the
/// bot cannot step onto it).
pub fn arrived(here: Tile, dest: Tile, dest_walkable: bool) -> bool {
    here == dest || (!dest_walkable && chebyshev(here, dest) == 1 && here.level == dest.level)
}
