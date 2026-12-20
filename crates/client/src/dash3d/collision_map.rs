// Port of `~/experiments/Server/webclient/src/dash3d/CollisionMap.ts`. The TS
// `flags` is a flat `Int32Array` indexed `x * SIZE + z`; this port stores the
// same row-major layout as `Vec<[i32; SIZE]>` so callers (and the Task 15
// test) can index `flags[x][z]` directly.
use crate::dash3d::CollisionFlag;
use crate::dash3d::DirectionFlag;
use crate::dash3d::LocAngle;
use crate::dash3d::LocShape;

// a standard build area is 4x13x13 zones, or 4x104x104 tiles
pub struct BuildArea;

impl BuildArea {
    pub const LEVELS: i32 = 4;
    pub const SIZE: i32 = 13 << 3;
}

const SIZE: i32 = BuildArea::SIZE;

#[derive(Clone, Copy, PartialEq, Eq)]
enum WallOp {
    Add,
    Remove,
}

/// The loc [`CollisionMap::test_loc`] approaches: its south-west tile, its
/// size in tiles and the `forceapproach` mask of [`DirectionFlag`] sides a
/// route may not arrive from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocTarget {
    pub x: i32,
    pub z: i32,
    pub size_x: i32,
    pub size_z: i32,
    pub forceapproach: i32,
}
#[derive(Clone, Copy)]
struct LocRegion {
    tile_x: i32,
    tile_z: i32,
    size_x: i32,
    size_z: i32,
    angle: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollisionMap {
    pub start_x: i32,
    pub start_z: i32,
    pub size_x: i32,
    pub size_z: i32,
    pub flags: Vec<[i32; SIZE as usize]>,
}

impl CollisionMap {
    /// The flags as one flat row-major `x * SIZE + z` slice.
    pub fn flat_flags(&self) -> &[i32] {
        self.flags.as_flattened()
    }

    pub fn index(x: i32, z: i32) -> usize {
        (x * SIZE + z) as usize
    }

    pub fn new() -> Self {
        let mut map = CollisionMap {
            start_x: 0,
            start_z: 0,
            size_x: SIZE,
            size_z: SIZE,
            flags: vec![[0i32; SIZE as usize]; SIZE as usize],
        };
        map.reset();
        map
    }

    pub fn reset(&mut self) {
        for x in 0..self.size_x {
            for z in 0..self.size_z {
                if x == 0 || z == 0 || x == self.size_x - 1 || z == self.size_z - 1 {
                    self.flags[x as usize][z as usize] = CollisionFlag::_BOUNDS;
                } else {
                    self.flags[x as usize][z as usize] = CollisionFlag::_OPEN;
                }
            }
        }
    }

    pub fn block_ground(&mut self, tile_x: i32, tile_z: i32) {
        let x = (tile_x - self.start_x) as usize;
        let z = (tile_z - self.start_z) as usize;
        self.flags[x][z] |= CollisionFlag::WR_GRND;
    }

    pub fn unblock_ground(&mut self, tile_x: i32, tile_z: i32) {
        let x = (tile_x - self.start_x) as usize;
        let z = (tile_z - self.start_z) as usize;
        self.flags[x][z] &= !CollisionFlag::WR_GRND;
    }

    fn loc_flags(blockrange: bool) -> i32 {
        let mut flags = CollisionFlag::WALK_SCENERY;
        if blockrange {
            flags |= CollisionFlag::VIS_SCENERY;
        }
        flags
    }

    fn loc_region(
        &self,
        tile_x: i32,
        tile_z: i32,
        mut size_x: i32,
        mut size_z: i32,
        angle: i32,
    ) -> (i32, i32, i32, i32) {
        let x = tile_x - self.start_x;
        let z = tile_z - self.start_z;
        if angle == LocAngle::NORTH || angle == LocAngle::SOUTH {
            std::mem::swap(&mut size_x, &mut size_z);
        }
        (x, z, size_x, size_z)
    }

    pub fn add_loc(
        &mut self,
        tile_x: i32,
        tile_z: i32,
        size_x: i32,
        size_z: i32,
        angle: i32,
        blockrange: bool,
    ) {
        self.update_loc(
            LocRegion {
                tile_x,
                tile_z,
                size_x,
                size_z,
                angle,
            },
            blockrange,
            WallOp::Add,
        );
    }

    pub fn del_loc(
        &mut self,
        tile_x: i32,
        tile_z: i32,
        size_x: i32,
        size_z: i32,
        angle: i32,
        blockrange: bool,
    ) {
        self.update_loc(
            LocRegion {
                tile_x,
                tile_z,
                size_x,
                size_z,
                angle,
            },
            blockrange,
            WallOp::Remove,
        );
    }

    fn update_loc(&mut self, region: LocRegion, blockrange: bool, op: WallOp) {
        let flags = Self::loc_flags(blockrange);
        let (x, z, size_x, size_z) = self.loc_region(
            region.tile_x,
            region.tile_z,
            region.size_x,
            region.size_z,
            region.angle,
        );
        for tx in x..x + size_x {
            if !(tx >= 0 && tx < self.size_x) {
                continue;
            }
            for tz in z..z + size_z {
                if !(tz >= 0 && tz < self.size_z) {
                    continue;
                }
                self.set_cmap(tx, tz, flags, op);
            }
        }
    }

    fn wall_flags(blockrange: bool) -> [i32; 8] {
        if blockrange {
            [
                CollisionFlag::V_W,
                CollisionFlag::V_E,
                CollisionFlag::V_N,
                CollisionFlag::V_S,
                CollisionFlag::V_NW,
                CollisionFlag::V_SE,
                CollisionFlag::V_NE,
                CollisionFlag::V_SW,
            ]
        } else {
            [
                CollisionFlag::W_W,
                CollisionFlag::W_E,
                CollisionFlag::W_N,
                CollisionFlag::W_S,
                CollisionFlag::W_NW,
                CollisionFlag::W_SE,
                CollisionFlag::W_NE,
                CollisionFlag::W_SW,
            ]
        }
    }

    fn set_cmap(&mut self, x: i32, z: i32, flags: i32, op: WallOp) {
        if op == WallOp::Add {
            self.add_cmap(x, z, flags);
        } else {
            self.rem_cmap(x, z, flags);
        }
    }

    fn update_straight_wall(&mut self, x: i32, z: i32, angle: i32, f: &[i32; 8], op: WallOp) {
        let (a, b, c, d) = match angle {
            LocAngle::WEST => (x, z, x - 1, z),
            LocAngle::NORTH => (x, z, x, z + 1),
            LocAngle::EAST => (x, z, x + 1, z),
            LocAngle::SOUTH => (x, z, x, z - 1),
            _ => return,
        };
        let (flags1, flags2) = match angle {
            LocAngle::WEST => (f[0], f[1]),
            LocAngle::NORTH => (f[2], f[3]),
            LocAngle::EAST => (f[1], f[0]),
            LocAngle::SOUTH => (f[3], f[2]),
            _ => return,
        };
        self.set_cmap(a, b, flags1, op);
        self.set_cmap(c, d, flags2, op);
    }

    fn update_corner_wall(&mut self, x: i32, z: i32, angle: i32, f: &[i32; 8], op: WallOp) {
        let (a, b, c, d, flags1, flags2) = match angle {
            LocAngle::WEST => (x, z, x - 1, z + 1, f[4], f[5]),
            LocAngle::NORTH => (x, z, x + 1, z + 1, f[6], f[7]),
            LocAngle::EAST => (x, z, x + 1, z - 1, f[5], f[4]),
            LocAngle::SOUTH => (x, z, x - 1, z - 1, f[7], f[6]),
            _ => return,
        };
        self.set_cmap(a, b, flags1, op);
        self.set_cmap(c, d, flags2, op);
    }

    fn update_l_wall(&mut self, x: i32, z: i32, angle: i32, f: &[i32; 8], op: WallOp) {
        let (a, b, c, d, e, g, flags1, flags2, flags3) = match angle {
            LocAngle::WEST => (x, z, x - 1, z, x, z + 1, f[2] | f[0], f[1], f[3]),
            LocAngle::NORTH => (x, z, x, z + 1, x + 1, z, f[2] | f[1], f[3], f[0]),
            LocAngle::EAST => (x, z, x + 1, z, x, z - 1, f[3] | f[1], f[0], f[2]),
            LocAngle::SOUTH => (x, z, x, z - 1, x - 1, z, f[3] | f[0], f[2], f[1]),
            _ => return,
        };
        self.set_cmap(a, b, flags1, op);
        self.set_cmap(c, d, flags2, op);
        self.set_cmap(e, g, flags3, op);
    }

    fn update_wall(
        &mut self,
        tile_x: i32,
        tile_z: i32,
        shape: i32,
        angle: i32,
        blockrange: bool,
        op: WallOp,
    ) {
        let x = tile_x - self.start_x;
        let z = tile_z - self.start_z;
        let f = Self::wall_flags(blockrange);

        if shape == LocShape::WALL_STRAIGHT {
            self.update_straight_wall(x, z, angle, &f, op);
        } else if shape == LocShape::WALL_DIAGONAL_CORNER || shape == LocShape::WALL_SQUARE_CORNER {
            self.update_corner_wall(x, z, angle, &f, op);
        } else if shape == LocShape::WALL_L {
            self.update_l_wall(x, z, angle, &f, op);
        }

        if blockrange {
            self.update_wall(tile_x, tile_z, shape, angle, false, op);
        }
    }

    pub fn add_wall(&mut self, tile_x: i32, tile_z: i32, shape: i32, angle: i32, blockrange: bool) {
        self.update_wall(tile_x, tile_z, shape, angle, blockrange, WallOp::Add);
    }

    pub fn del_wall(&mut self, tile_x: i32, tile_z: i32, shape: i32, angle: i32, blockrange: bool) {
        self.update_wall(tile_x, tile_z, shape, angle, blockrange, WallOp::Remove);
    }

    fn source_open(&self, sx: i32, sz: i32, mask: i32) -> bool {
        (self.flags[sx as usize][sz as usize] & mask) == CollisionFlag::_OPEN
    }

    fn test_straight_wall(&self, sx: i32, sz: i32, dx: i32, dz: i32, angle: i32) -> bool {
        self.test_orthogonal_wall(sx, sz, dx, dz, angle, false)
    }

    fn test_l_wall(&self, sx: i32, sz: i32, dx: i32, dz: i32, angle: i32) -> bool {
        self.test_orthogonal_wall(sx, sz, dx, dz, angle, true)
    }

    fn test_orthogonal_wall(
        &self,
        sx: i32,
        sz: i32,
        dx: i32,
        dz: i32,
        angle: i32,
        l_wall: bool,
    ) -> bool {
        let ox = sx - dx;
        let oz = sz - dz;
        match angle {
            LocAngle::WEST => {
                (ox == -1 && oz == 0)
                    || (ox == 0
                        && oz == 1
                        && (l_wall || self.source_open(sx, sz, CollisionFlag::PL_WALK_S)))
                    || (ox == 0 && oz == -1 && self.source_open(sx, sz, CollisionFlag::PL_WALK_N))
                    || (l_wall
                        && ox == 1
                        && oz == 0
                        && self.source_open(sx, sz, CollisionFlag::PL_WALK_W))
            }
            LocAngle::NORTH => {
                (ox == 0 && oz == 1)
                    || (ox == -1 && oz == 0 && self.source_open(sx, sz, CollisionFlag::PL_WALK_E))
                    || (ox == 1
                        && oz == 0
                        && (l_wall || self.source_open(sx, sz, CollisionFlag::PL_WALK_W)))
                    || (l_wall
                        && ox == 0
                        && oz == -1
                        && self.source_open(sx, sz, CollisionFlag::PL_WALK_N))
            }
            LocAngle::EAST => {
                (ox == 1 && oz == 0)
                    || (l_wall
                        && ox == -1
                        && oz == 0
                        && self.source_open(sx, sz, CollisionFlag::PL_WALK_E))
                    || (ox == 0 && oz == 1 && self.source_open(sx, sz, CollisionFlag::PL_WALK_S))
                    || (ox == 0
                        && oz == -1
                        && (l_wall || self.source_open(sx, sz, CollisionFlag::PL_WALK_N)))
            }
            LocAngle::SOUTH => {
                (ox == 0 && oz == -1)
                    || (l_wall && ox == -1 && oz == 0)
                    || (l_wall
                        && ox == 0
                        && oz == 1
                        && self.source_open(sx, sz, CollisionFlag::PL_WALK_S))
                    || (!l_wall
                        && ox == -1
                        && oz == 0
                        && self.source_open(sx, sz, CollisionFlag::PL_WALK_E))
                    || (ox == 1 && oz == 0 && self.source_open(sx, sz, CollisionFlag::PL_WALK_W))
            }
            _ => false,
        }
    }

    fn test_diagonal_wall(&self, sx: i32, sz: i32, dx: i32, dz: i32) -> bool {
        (sx == dx && sz == dz + 1 && self.source_open(sx, sz, CollisionFlag::W_S))
            || (sx == dx && sz == dz - 1 && self.source_open(sx, sz, CollisionFlag::W_N))
            || (sx == dx - 1 && sz == dz && self.source_open(sx, sz, CollisionFlag::W_E))
            || (sx == dx + 1 && sz == dz && self.source_open(sx, sz, CollisionFlag::W_W))
    }

    pub fn test_wall(
        &self,
        src_x: i32,
        src_z: i32,
        dst_x: i32,
        dst_z: i32,
        shape: i32,
        angle: i32,
    ) -> bool {
        if src_x == dst_x && src_z == dst_z {
            return true;
        }

        let sx = src_x - self.start_x;
        let sz = src_z - self.start_z;
        let dx = dst_x - self.start_x;
        let dz = dst_z - self.start_z;

        if shape == LocShape::WALL_STRAIGHT {
            self.test_straight_wall(sx, sz, dx, dz, angle)
        } else if shape == LocShape::WALL_L {
            self.test_l_wall(sx, sz, dx, dz, angle)
        } else if shape == LocShape::WALL_DIAGONAL {
            self.test_diagonal_wall(sx, sz, dx, dz)
        } else {
            false
        }
    }

    fn test_w_decor_diagonal(&self, sx: i32, sz: i32, dx: i32, dz: i32, angle: i32) -> bool {
        match angle {
            LocAngle::WEST => {
                (sx == dx + 1 && sz == dz && self.source_open(sx, sz, CollisionFlag::W_W))
                    || (sx == dx && sz == dz - 1 && self.source_open(sx, sz, CollisionFlag::W_N))
            }
            LocAngle::NORTH => {
                (sx == dx - 1 && sz == dz && self.source_open(sx, sz, CollisionFlag::W_E))
                    || (sx == dx && sz == dz - 1 && self.source_open(sx, sz, CollisionFlag::W_N))
            }
            LocAngle::EAST => {
                (sx == dx - 1 && sz == dz && self.source_open(sx, sz, CollisionFlag::W_E))
                    || (sx == dx && sz == dz + 1 && self.source_open(sx, sz, CollisionFlag::W_S))
            }
            LocAngle::SOUTH => {
                (sx == dx + 1 && sz == dz && self.source_open(sx, sz, CollisionFlag::W_W))
                    || (sx == dx && sz == dz + 1 && self.source_open(sx, sz, CollisionFlag::W_S))
            }
            _ => false,
        }
    }

    pub fn test_w_decor(
        &self,
        src_x: i32,
        src_z: i32,
        dst_x: i32,
        dst_z: i32,
        shape: i32,
        mut angle: i32,
    ) -> bool {
        if src_x == dst_x && src_z == dst_z {
            return true;
        }

        let sx = src_x - self.start_x;
        let sz = src_z - self.start_z;
        let dx = dst_x - self.start_x;
        let dz = dst_z - self.start_z;

        if shape == LocShape::WALLDECOR_DIAGONAL_OFFSET
            || shape == LocShape::WALLDECOR_DIAGONAL_NOOFFSET
        {
            if shape == LocShape::WALLDECOR_DIAGONAL_NOOFFSET {
                angle = (angle + 2) & 0x3;
            }
            self.test_w_decor_diagonal(sx, sz, dx, dz, angle)
        } else if shape == LocShape::WALLDECOR_DIAGONAL_BOTH {
            self.test_diagonal_wall(sx, sz, dx, dz)
        } else {
            false
        }
    }

    /// TS `CollisionMap.testLoc(srcX, srcZ, dstX, dstZ, dstSizeX, dstSizeZ,
    /// forceapproach)`: whether `src_x`, `src_z` reaches the loc `dst`.
    pub fn test_loc(&self, src_x: i32, src_z: i32, dst: LocTarget) -> bool {
        let LocTarget {
            x: dst_x,
            z: dst_z,
            size_x: dst_size_x,
            size_z: dst_size_z,
            forceapproach,
        } = dst;
        let max_x = dst_x + dst_size_x - 1;
        let max_z = dst_z + dst_size_z - 1;
        let flag = self.flags[(src_x - self.start_x) as usize][(src_z - self.start_z) as usize];

        (src_x >= dst_x && src_x <= max_x && src_z >= dst_z && src_z <= max_z)
            || (src_x == dst_x - 1
                && src_z >= dst_z
                && src_z <= max_z
                && flag & CollisionFlag::W_E == CollisionFlag::_OPEN
                && forceapproach & DirectionFlag::WEST == CollisionFlag::_OPEN)
            || (src_x == max_x + 1
                && src_z >= dst_z
                && src_z <= max_z
                && flag & CollisionFlag::W_W == CollisionFlag::_OPEN
                && forceapproach & DirectionFlag::EAST == CollisionFlag::_OPEN)
            || (src_z == dst_z - 1
                && src_x >= dst_x
                && src_x <= max_x
                && flag & CollisionFlag::W_N == CollisionFlag::_OPEN
                && forceapproach & DirectionFlag::SOUTH == CollisionFlag::_OPEN)
            || (src_z == max_z + 1
                && src_x >= dst_x
                && src_x <= max_x
                && flag & CollisionFlag::W_S == CollisionFlag::_OPEN
                && forceapproach & DirectionFlag::NORTH == CollisionFlag::_OPEN)
    }

    fn add_cmap(&mut self, x: i32, z: i32, flags: i32) {
        self.flags[x as usize][z as usize] |= flags;
    }

    fn rem_cmap(&mut self, x: i32, z: i32, flags: i32) {
        self.flags[x as usize][z as usize] &= CollisionFlag::_BOUNDS - flags;
    }
}

impl Default for CollisionMap {
    fn default() -> Self {
        Self::new()
    }
}
