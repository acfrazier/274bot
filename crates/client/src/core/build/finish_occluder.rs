use super::*;

pub(super) fn run(build: &mut ClientBuild, world: &mut World, groundh: &LevelHeightmaps) {
    OccluderPass::new(build, world, groundh).run();
}

struct OccluderPass<'a> {
    build: &'a mut ClientBuild,
    world: &'a mut World,
    groundh: &'a LevelHeightmaps,
    top_level: i32,
    wall0: i32,
    wall1: i32,
    floor: i32,
}

impl<'a> OccluderPass<'a> {
    fn new(build: &'a mut ClientBuild, world: &'a mut World, groundh: &'a LevelHeightmaps) -> Self {
        Self {
            build,
            world,
            groundh,
            top_level: 0,
            wall0: 0x1,
            wall1: 0x2,
            floor: 0x4,
        }
    }

    fn run(&mut self) {
        for top_level in 0..BuildArea::LEVELS {
            self.top_level = top_level;
            if top_level > 0 {
                self.shift_bits();
            }
            self.process_levels();
        }
    }

    fn shift_bits(&mut self) {
        self.wall0 <<= 3;
        self.wall1 <<= 3;
        self.floor <<= 3;
    }

    fn process_levels(&mut self) {
        for level in 0..=self.top_level {
            self.process_level(level);
        }
    }

    fn process_level(&mut self, level: i32) {
        for tile_z in 0..=BuildArea::SIZE {
            for tile_x in 0..=BuildArea::SIZE {
                self.process_tile(level, tile_z, tile_x);
            }
        }
    }

    fn process_tile(&mut self, level: i32, tile_z: i32, tile_x: i32) {
        self.process_wall_z(level, tile_z, tile_x);
        self.process_wall_x(level, tile_z, tile_x);
        self.process_floor(level, tile_z, tile_x);
    }

    fn process_wall_z(&mut self, level: i32, tile_z: i32, tile_x: i32) {
        if self.mapo(level, tile_x, tile_z) & self.wall0 == 0 {
            return;
        }
        let (min_z, max_z) = self.expand_z(level, tile_x, tile_z, tile_z, self.wall0);
        let min_level = self.expand_down_z(level, tile_x, min_z, max_z, self.wall0);
        let max_level = self.expand_up_z(level, tile_x, min_z, max_z, self.wall0);
        self.emit_wall_z(tile_x, min_z, max_z, min_level, max_level);
    }

    fn process_wall_x(&mut self, level: i32, tile_z: i32, tile_x: i32) {
        if self.mapo(level, tile_x, tile_z) & self.wall1 == 0 {
            return;
        }
        let (min_x, max_x) = self.expand_x(level, tile_z, tile_x, tile_x, self.wall1);
        let min_level = self.expand_down_x(level, tile_z, min_x, max_x, self.wall1);
        let max_level = self.expand_up_x(level, tile_z, min_x, max_x, self.wall1);
        self.emit_wall_x(tile_z, min_x, max_x, min_level, max_level);
    }

    fn process_floor(&mut self, level: i32, tile_z: i32, tile_x: i32) {
        if self.mapo(level, tile_x, tile_z) & self.floor == 0 {
            return;
        }
        let (min_z, max_z) = self.expand_z(level, tile_x, tile_z, tile_z, self.floor);
        let (min_x, max_x) = self.expand_floor_x(level, min_z, max_z, tile_x, tile_x);
        self.emit_floor(level, min_x, max_x, min_z, max_z);
    }

    fn mapo(&self, level: i32, x: i32, z: i32) -> i32 {
        self.build.mapo[level as usize][x as usize][z as usize]
    }

    fn expand_z(&self, level: i32, x: i32, mut min: i32, mut max: i32, bit: i32) -> (i32, i32) {
        while min > 0 && self.mapo(level, x, min - 1) & bit != 0 {
            min -= 1;
        }
        while max < BuildArea::SIZE && self.mapo(level, x, max + 1) & bit != 0 {
            max += 1;
        }
        (min, max)
    }

    fn expand_x(&self, level: i32, z: i32, mut min: i32, mut max: i32, bit: i32) -> (i32, i32) {
        while min > 0 && self.mapo(level, min - 1, z) & bit != 0 {
            min -= 1;
        }
        while max < BuildArea::SIZE && self.mapo(level, max + 1, z) & bit != 0 {
            max += 1;
        }
        (min, max)
    }

    fn z_blocked(&self, level: i32, x: i32, min_z: i32, max_z: i32, bit: i32) -> bool {
        for z in min_z..=max_z {
            if self.mapo(level, x, z) & bit == 0 {
                return true;
            }
        }
        false
    }

    fn expand_floor_x(
        &self,
        level: i32,
        min_z: i32,
        max_z: i32,
        mut min_x: i32,
        mut max_x: i32,
    ) -> (i32, i32) {
        while min_x > 0 && !self.z_blocked(level, min_x - 1, min_z, max_z, self.floor) {
            min_x -= 1;
        }
        while max_x < BuildArea::SIZE && !self.z_blocked(level, max_x + 1, min_z, max_z, self.floor)
        {
            max_x += 1;
        }
        (min_x, max_x)
    }

    fn x_blocked(&self, level: i32, z: i32, min_x: i32, max_x: i32, bit: i32) -> bool {
        for x in min_x..=max_x {
            if self.mapo(level, x, z) & bit == 0 {
                return true;
            }
        }
        false
    }

    fn expand_down_z(&self, level: i32, x: i32, min_z: i32, max_z: i32, bit: i32) -> i32 {
        let mut min_level = level;
        while min_level > 0 && !self.z_blocked(min_level - 1, x, min_z, max_z, bit) {
            min_level -= 1;
        }
        min_level
    }

    fn expand_up_z(&self, level: i32, x: i32, min_z: i32, max_z: i32, bit: i32) -> i32 {
        let mut max_level = level;
        while max_level < self.top_level && !self.z_blocked(max_level + 1, x, min_z, max_z, bit) {
            max_level += 1;
        }
        max_level
    }

    fn expand_down_x(&self, level: i32, z: i32, min_x: i32, max_x: i32, bit: i32) -> i32 {
        let mut min_level = level;
        while min_level > 0 && !self.x_blocked(min_level - 1, z, min_x, max_x, bit) {
            min_level -= 1;
        }
        min_level
    }

    fn expand_up_x(&self, level: i32, z: i32, min_x: i32, max_x: i32, bit: i32) -> i32 {
        let mut max_level = level;
        while max_level < self.top_level && !self.x_blocked(max_level + 1, z, min_x, max_x, bit) {
            max_level += 1;
        }
        max_level
    }

    fn emit_wall_z(&mut self, tile_x: i32, min_z: i32, max_z: i32, min_level: i32, max_level: i32) {
        let area = (max_level + 1 - min_level) * (max_z + 1 - min_z);
        if area < 8 {
            return;
        }
        let min_y = self.groundh[max_level as usize][tile_x as usize][min_z as usize] - 240;
        let max_x = self.groundh[min_level as usize][tile_x as usize][min_z as usize];
        self.world.set_occlude(
            self.top_level,
            1,
            OccludeBounds {
                min_x: tile_x * 128,
                min_y,
                min_z: min_z * 128,
                max_x: tile_x * 128,
                max_y: max_x,
                max_z: max_z * 128 + 128,
            },
        );
        for level in min_level..=max_level {
            for z in min_z..=max_z {
                self.build.mapo[level as usize][tile_x as usize][z as usize] &= !self.wall0;
            }
        }
    }

    fn emit_wall_x(&mut self, tile_z: i32, min_x: i32, max_x: i32, min_level: i32, max_level: i32) {
        let area = (max_level + 1 - min_level) * (max_x + 1 - min_x);
        if area < 8 {
            return;
        }
        let min_y = self.groundh[max_level as usize][min_x as usize][tile_z as usize] - 240;
        let max_y = self.groundh[min_level as usize][min_x as usize][tile_z as usize];
        self.world.set_occlude(
            self.top_level,
            2,
            OccludeBounds {
                min_x: min_x * 128,
                min_y,
                min_z: tile_z * 128,
                max_x: max_x * 128 + 128,
                max_y,
                max_z: tile_z * 128,
            },
        );
        for level in min_level..=max_level {
            for x in min_x..=max_x {
                self.build.mapo[level as usize][x as usize][tile_z as usize] &= !self.wall1;
            }
        }
    }

    fn emit_floor(&mut self, level: i32, min_x: i32, max_x: i32, min_z: i32, max_z: i32) {
        if (max_x + 1 - min_x) * (max_z + 1 - min_z) < 4 {
            return;
        }
        let y = self.groundh[level as usize][min_x as usize][min_z as usize];
        self.world.set_occlude(
            self.top_level,
            4,
            OccludeBounds {
                min_x: min_x * 128,
                min_y: y,
                min_z: min_z * 128,
                max_x: max_x * 128 + 128,
                max_y: y,
                max_z: max_z * 128 + 128,
            },
        );
        for x in min_x..=max_x {
            for z in min_z..=max_z {
                self.build.mapo[level as usize][x as usize][z as usize] &= !self.floor;
            }
        }
    }
}
