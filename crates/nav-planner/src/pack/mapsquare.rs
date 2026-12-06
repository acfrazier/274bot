use super::*;

/// All walkable tiles of `grid` on `level`, in row-major (z then x) order.
/// Tiles off `grid`'s own level yield an empty iterator.
pub fn walkable_dots(grid: &StepGrid, level: i32) -> impl Iterator<Item = Tile> + '_ {
    let (ox, oz) = (grid.origin.x, grid.origin.z);
    (0..grid.height)
        .flat_map(move |z| row_tiles(grid.width, ox, oz, z, level))
        .filter(move |t| grid.walkable(*t))
}

/// The tiles of one grid row `z`, left to right.
fn row_tiles(width: usize, ox: i32, oz: i32, z: usize, level: i32) -> impl Iterator<Item = Tile> {
    (0..width).map(move |x| Tile {
        x: ox + x as i32,
        z: oz + z as i32,
        level,
    })
}
