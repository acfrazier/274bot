//! The ground under the scene: the client's bilinear `get_av_h` over the
//! snapshot's height grid, lifted to the plane above where `LinkBelow` says
//! a tall loc's upper floor stands.

use std::sync::Arc;

use super::project::TILE;

/// Corners to a side of the height grid.
const CORNERS: usize = 105;
/// Tiles to a side of the scene.
const TILES: usize = 104;

/// Borrowed height grids of one scene: ground heights of the bot's plane,
/// the plane above, and the `LinkBelow` flags.
#[derive(Clone, Copy)]
pub struct Ground<'a> {
    pub heights: &'a [i32],
    pub above: &'a [i32],
    pub link_below: &'a [u8],
}

impl<'a> Ground<'a> {
    pub fn of(heights: &'a Arc<[i32]>, above: &'a Arc<[i32]>, link_below: &'a Arc<[u8]>) -> Self {
        Self {
            heights,
            above,
            link_below,
        }
    }

    /// Whether the grid is whole (a scene that has not built has none).
    pub fn available(&self) -> bool {
        self.heights.len() >= CORNERS * CORNERS
    }

    /// The grid a tile reads from: the plane above under a `LinkBelow` tile.
    fn plane(&self, tile_x: usize, tile_z: usize) -> &'a [i32] {
        let linked = self
            .link_below
            .get(tile_x * TILES + tile_z)
            .is_some_and(|flag| *flag != 0);
        if linked && self.above.len() >= CORNERS * CORNERS {
            self.above
        } else {
            self.heights
        }
    }

    /// The height at scene corner `(x, z)` of `plane`.
    fn at(plane: &[i32], x: i32, z: i32) -> f32 {
        let x = x.clamp(0, TILES as i32) as usize;
        let z = z.clamp(0, TILES as i32) as usize;
        plane.get(x * CORNERS + z).copied().unwrap_or(0) as f32
    }

    /// The plane the tile containing corner `(x, z)` reads from.
    fn tile_plane(&self, x: i32, z: i32) -> &'a [i32] {
        let tile = |v: i32| v.clamp(0, TILES as i32 - 1) as usize;
        self.plane(tile(x), tile(z))
    }

    /// The height at a scene corner `(x, z)`, in whole tiles.
    pub fn corner(&self, x: i32, z: i32) -> f32 {
        Self::at(self.tile_plane(x, z), x, z)
    }

    /// The bilinear ground height at scene position `(x, z)` in scene
    /// units; zero outside the grid or before it has built.
    pub fn height(&self, x: f32, z: f32) -> f32 {
        if !self.available() {
            return 0.0;
        }
        let (tx, tz) = ((x / TILE).floor() as i32, (z / TILE).floor() as i32);
        Self::bilinear(self.tile_plane(tx, tz), x, z)
    }

    /// The ground height of the plane above the bot's at `(x, z)`: where an
    /// upper floor's walls and furniture stand. `None` on the top plane (the
    /// snapshot carries no grid above it) or before the scene has built.
    pub fn height_above(&self, x: f32, z: f32) -> Option<f32> {
        (self.above.len() >= CORNERS * CORNERS).then(|| Self::bilinear(self.above, x, z))
    }

    fn bilinear(plane: &[i32], x: f32, z: f32) -> f32 {
        let (tx, tz) = ((x / TILE).floor(), (z / TILE).floor());
        let (fx, fz) = (x / TILE - tx, z / TILE - tz);
        let (tx, tz) = (tx as i32, tz as i32);
        let (y00, y10) = (Self::at(plane, tx, tz), Self::at(plane, tx + 1, tz));
        let (y01, y11) = (Self::at(plane, tx, tz + 1), Self::at(plane, tx + 1, tz + 1));
        let near = y00 + (y10 - y00) * fx;
        let far = y01 + (y11 - y01) * fx;
        near + (far - near) * fz
    }
}

#[cfg(test)]
#[path = "ground_tests.rs"]
mod tests;
