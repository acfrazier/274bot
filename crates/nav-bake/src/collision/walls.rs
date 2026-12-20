//! Wall-stamping mirrors of the client's `CollisionMap.add_wall`: direction
//! flags for straight, diagonal/square-corner and L walls, stamped onto the
//! wall tile and the tiles it borders.

use client_adapter::dash3d::{CollisionFlag, LocAngle, LocShape};

use super::{set_at, Grid, Place};

/// Client `CollisionMap.add_wall` mirror: stamp wall direction flags on the
/// wall tile and the tiles it borders, exactly like the client.
pub(crate) fn add_wall(grid: Grid<'_>, place: Place, shape: i32, angle: i32, blockrange: bool) {
    let (west, east, north, south) = wall_dirs(blockrange);
    let (north_west, south_east, north_east, south_west) = wall_diag_dirs(blockrange);
    let mut wall = Wall::new(grid, place);
    match shape {
        LocShape::WALL_STRAIGHT => {
            stamp_straight_wall(&mut wall, angle, (west, east, north, south));
        }
        LocShape::WALL_DIAGONAL_CORNER | LocShape::WALL_SQUARE_CORNER => {
            stamp_corner_wall(
                &mut wall,
                angle,
                (north_west, south_east, north_east, south_west),
            );
        }
        LocShape::WALL_L => {
            stamp_l_wall(&mut wall, angle, (west, east, north, south));
        }
        _ => {}
    }
    if blockrange {
        add_wall(wall.grid, wall.place, shape, angle, false);
    }
}

/// Wall-stamp context: the grid plus the wall's own tile and level, so the
/// per-shape stampers can offset from the wall tile.
struct Wall<'a> {
    grid: Grid<'a>,
    place: Place,
}

impl<'a> Wall<'a> {
    fn new(grid: Grid<'a>, place: Place) -> Self {
        Self { grid, place }
    }

    /// Stamp `f` at the tile offset `(dx, dz)` from the wall's own tile.
    fn stamp(&mut self, dx: i32, dz: i32, f: u32) {
        let place = self.place;
        set_at(
            &mut *self.grid.flags,
            self.grid.width,
            self.grid.height,
            Place {
                x: place.x + dx,
                z: place.z + dz,
                level: place.level,
            },
            f,
        );
    }
}

/// Straight-wall direction flags: blocking (range) or walkable.
fn wall_dirs(blockrange: bool) -> (u32, u32, u32, u32) {
    if blockrange {
        (
            CollisionFlag::V_W as u32,
            CollisionFlag::V_E as u32,
            CollisionFlag::V_N as u32,
            CollisionFlag::V_S as u32,
        )
    } else {
        (
            CollisionFlag::W_W as u32,
            CollisionFlag::W_E as u32,
            CollisionFlag::W_N as u32,
            CollisionFlag::W_S as u32,
        )
    }
}

/// Diagonal-wall direction flags: blocking (range) or walkable.
fn wall_diag_dirs(blockrange: bool) -> (u32, u32, u32, u32) {
    if blockrange {
        (
            CollisionFlag::V_NW as u32,
            CollisionFlag::V_SE as u32,
            CollisionFlag::V_NE as u32,
            CollisionFlag::V_SW as u32,
        )
    } else {
        (
            CollisionFlag::W_NW as u32,
            CollisionFlag::W_SE as u32,
            CollisionFlag::W_NE as u32,
            CollisionFlag::W_SW as u32,
        )
    }
}

/// Stamp a straight wall facing `angle`: its tile plus the tile it borders.
fn stamp_straight_wall(wall: &mut Wall<'_>, angle: i32, dirs: (u32, u32, u32, u32)) {
    let (west, east, north, south) = dirs;
    match angle {
        LocAngle::WEST => {
            wall.stamp(0, 0, west);
            wall.stamp(-1, 0, east);
        }
        LocAngle::NORTH => {
            wall.stamp(0, 0, north);
            wall.stamp(0, 1, south);
        }
        LocAngle::EAST => {
            wall.stamp(0, 0, east);
            wall.stamp(1, 0, west);
        }
        LocAngle::SOUTH => {
            wall.stamp(0, 0, south);
            wall.stamp(0, -1, north);
        }
        _ => {}
    }
}

/// Stamp a diagonal/square corner wall facing `angle`.
fn stamp_corner_wall(wall: &mut Wall<'_>, angle: i32, dirs: (u32, u32, u32, u32)) {
    let (north_west, south_east, north_east, south_west) = dirs;
    match angle {
        LocAngle::WEST => {
            wall.stamp(0, 0, north_west);
            wall.stamp(-1, 1, south_east);
        }
        LocAngle::NORTH => {
            wall.stamp(0, 0, north_east);
            wall.stamp(1, 1, south_west);
        }
        LocAngle::EAST => {
            wall.stamp(0, 0, south_east);
            wall.stamp(1, -1, north_west);
        }
        LocAngle::SOUTH => {
            wall.stamp(0, 0, south_west);
            wall.stamp(-1, -1, north_east);
        }
        _ => {}
    }
}

/// Stamp an L wall facing `angle`: the corner tile carries two combined
/// direction flags plus the two tiles it borders.
fn stamp_l_wall(wall: &mut Wall<'_>, angle: i32, dirs: (u32, u32, u32, u32)) {
    let (west, east, north, south) = dirs;
    match angle {
        LocAngle::WEST => {
            wall.stamp(0, 0, north | west);
            wall.stamp(-1, 0, east);
            wall.stamp(0, 1, south);
        }
        LocAngle::NORTH => {
            wall.stamp(0, 0, north | east);
            wall.stamp(0, 1, south);
            wall.stamp(1, 0, west);
        }
        LocAngle::EAST => {
            wall.stamp(0, 0, south | east);
            wall.stamp(1, 0, west);
            wall.stamp(0, -1, north);
        }
        LocAngle::SOUTH => {
            wall.stamp(0, 0, south | west);
            wall.stamp(0, -1, north);
            wall.stamp(-1, 0, east);
        }
        _ => {}
    }
}
