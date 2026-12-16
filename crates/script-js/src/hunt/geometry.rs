//! Tile geometry the hunt steppers read: the frozen `Tile.distanceTo` and
//! the proximity and nearest-spot picks over posted tiles.

use crate::hunt::fight::Tile;

/// Live proximity: Chebyshev xz, and a different level is unreachable.
pub(super) fn live_dist(here: Tile, tile: Tile) -> i32 {
    if here.level != tile.level {
        return 1_000_000;
    }
    (here.x - tile.x).abs().max((here.z - tile.z).abs())
}

/// Frozen `Tile.distanceTo`: Chebyshev xz, different level is `1_000_000 + xz`.
pub(super) fn distance_to(a: Tile, b: Tile) -> i32 {
    let xz = (a.x - b.x).abs().max((a.z - b.z).abs());
    if a.level != b.level {
        1_000_000 + xz
    } else {
        xz
    }
}

/// The index of the closest spot, `0` for an empty list.
pub(super) fn nearest_spot(from: Tile, spots: &[Tile]) -> i32 {
    let mut best = 0i32;
    let mut best_dist = i32::MAX;
    for (i, spot) in spots.iter().enumerate() {
        let dist = (spot.x - from.x).abs().max((spot.z - from.z).abs());
        if dist < best_dist {
            best_dist = dist;
            best = i as i32;
        }
    }
    best
}
