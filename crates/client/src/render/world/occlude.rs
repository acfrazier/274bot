//! Occlusion calculation and testing: `calcOcclude`, `occluded`,
//! `groundOccluded`, `wallOccluded`, `spriteOccluded`, and related
//! methods from the original Java/TS `World` implementation.

use crate::core::world::{ground_h, World, MAX_OCCLUDERS, OCCLUDER_LEVELS};

use super::diagnostics::DebugList;
use super::RenderWorld;

#[derive(Default)]
struct OccluderDelta {
    mode: i32,
    min_delta_x: i32,
    max_delta_x: i32,
    min_delta_z: i32,
    max_delta_z: i32,
    min_delta_y: i32,
    max_delta_y: i32,
    active: bool,
}

struct OccluderBounds {
    min_tile_x: i32,
    max_tile_x: i32,
    min_tile_z: i32,
    max_tile_z: i32,
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
    min_y: i32,
    max_y: i32,
}

struct WallScene {
    x: i32,
    y: i32,
    z: i32,
    y0: i32,
    y1: i32,
    y2: i32,
}

impl RenderWorld {
    fn wall_type1_visible(&self, world: &World, level: i32, s: &WallScene) -> bool {
        if s.x > self.cx {
            if !self.occluded(world, s.x, s.y, s.z) {
                return false;
            }
            if !self.occluded(world, s.x, s.y, s.z + 128) {
                return false;
            }
        }
        if level > 0 {
            if !self.occluded(world, s.x, s.y0, s.z) {
                return false;
            }
            if !self.occluded(world, s.x, s.y0, s.z + 128) {
                return false;
            }
        }
        if !self.occluded(world, s.x, s.y1, s.z) {
            return false;
        }
        self.occluded(world, s.x, s.y1, s.z + 128)
    }

    fn wall_type2_visible(&self, world: &World, level: i32, s: &WallScene) -> bool {
        if s.z < self.cz {
            if !self.occluded(world, s.x, s.y, s.z + 128) {
                return false;
            }
            if !self.occluded(world, s.x + 128, s.y, s.z + 128) {
                return false;
            }
        }
        if level > 0 {
            if !self.occluded(world, s.x, s.y0, s.z + 128) {
                return false;
            }
            if !self.occluded(world, s.x + 128, s.y0, s.z + 128) {
                return false;
            }
        }
        if !self.occluded(world, s.x, s.y1, s.z + 128) {
            return false;
        }
        self.occluded(world, s.x + 128, s.y1, s.z + 128)
    }

    fn wall_type4_visible(&self, world: &World, level: i32, s: &WallScene) -> bool {
        if s.x < self.cx {
            if !self.occluded(world, s.x + 128, s.y, s.z) {
                return false;
            }
            if !self.occluded(world, s.x + 128, s.y, s.z + 128) {
                return false;
            }
        }
        if level > 0 {
            if !self.occluded(world, s.x + 128, s.y0, s.z) {
                return false;
            }
            if !self.occluded(world, s.x + 128, s.y0, s.z + 128) {
                return false;
            }
        }
        if !self.occluded(world, s.x + 128, s.y1, s.z) {
            return false;
        }
        self.occluded(world, s.x + 128, s.y1, s.z + 128)
    }

    fn wall_type8_visible(&self, world: &World, level: i32, s: &WallScene) -> bool {
        if s.z > self.cz {
            if !self.occluded(world, s.x, s.y, s.z) {
                return false;
            }
            if !self.occluded(world, s.x + 128, s.y, s.z) {
                return false;
            }
        }
        if level > 0 {
            if !self.occluded(world, s.x, s.y0, s.z) {
                return false;
            }
            if !self.occluded(world, s.x + 128, s.y0, s.z) {
                return false;
            }
        }
        if !self.occluded(world, s.x, s.y1, s.z) {
            return false;
        }
        self.occluded(world, s.x + 128, s.y1, s.z)
    }

    fn occluder_type1_delta(&self, b: &OccluderBounds) -> Option<OccluderDelta> {
        let delta_max_y = b.min_tile_x + 25 - self.gx;
        if !(0..=50).contains(&delta_max_y) {
            return None;
        }
        let mut delta_min_tile_z = (b.min_tile_z + 25 - self.gz).max(0);
        let delta_max_tile_z = (b.max_tile_z + 25 - self.gz).min(50);

        let mut ok = false;
        while delta_min_tile_z <= delta_max_tile_z {
            if super::visibility::vis_backing_at(self, delta_max_y, delta_min_tile_z) {
                ok = true;
                break;
            }
            delta_min_tile_z += 1;
        }
        if !ok {
            return None;
        }

        let mut delta = OccluderDelta::default();
        let mut delta_max_tile_x = self.cx - b.min_x;
        if delta_max_tile_x > 32 {
            delta.mode = 1;
        } else {
            if delta_max_tile_x >= -32 {
                return None;
            }
            delta.mode = 2;
            delta_max_tile_x = -delta_max_tile_x;
        }

        delta.min_delta_z = ((b.min_z - self.cz).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
        delta.max_delta_z = ((b.max_z - self.cz).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
        delta.min_delta_y = ((b.min_y - self.cy).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
        delta.max_delta_y = ((b.max_y - self.cy).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
        delta.active = true;
        Some(delta)
    }

    fn occluder_type2_delta(&self, b: &OccluderBounds) -> Option<OccluderDelta> {
        let delta_max_y = b.min_tile_z + 25 - self.gz;
        if !(0..=50).contains(&delta_max_y) {
            return None;
        }
        let mut delta_min_tile_z = (b.min_tile_x + 25 - self.gx).max(0);
        let delta_max_tile_z = (b.max_tile_x + 25 - self.gx).min(50);

        let mut ok = false;
        while delta_min_tile_z <= delta_max_tile_z {
            if super::visibility::vis_backing_at(self, delta_min_tile_z, delta_max_y) {
                ok = true;
                break;
            }
            delta_min_tile_z += 1;
        }
        if !ok {
            return None;
        }

        let mut delta = OccluderDelta::default();
        let mut delta_max_tile_x = self.cz - b.min_z;
        if delta_max_tile_x > 32 {
            delta.mode = 3;
        } else {
            if delta_max_tile_x >= -32 {
                return None;
            }
            delta.mode = 4;
            delta_max_tile_x = -delta_max_tile_x;
        }

        delta.min_delta_x = ((b.min_x - self.cx).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
        delta.max_delta_x = ((b.max_x - self.cx).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
        delta.min_delta_y = ((b.min_y - self.cy).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
        delta.max_delta_y = ((b.max_y - self.cy).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
        delta.active = true;
        Some(delta)
    }

    fn occluder_type4_delta(&self, b: &OccluderBounds) -> Option<OccluderDelta> {
        let delta_max_y = b.min_y - self.cy;
        if delta_max_y <= 128 {
            return None;
        }
        let delta_min_tile_z = (b.min_tile_z + 25 - self.gz).max(0);
        let delta_max_tile_z = (b.max_tile_z + 25 - self.gz).min(50);
        if delta_min_tile_z > delta_max_tile_z {
            return None;
        }
        let delta_min_tile_x = (b.min_tile_x + 25 - self.gx).max(0);
        let delta_max_tile_x = (b.max_tile_x + 25 - self.gx).min(50);

        let mut ok = false;
        'find_visible_tile: for x in delta_min_tile_x..=delta_max_tile_x {
            for z in delta_min_tile_z..=delta_max_tile_z {
                if super::visibility::vis_backing_at(self, x, z) {
                    ok = true;
                    break 'find_visible_tile;
                }
            }
        }
        if !ok {
            return None;
        }

        let delta = OccluderDelta {
            mode: 5,
            min_delta_x: ((b.min_x - self.cx).wrapping_shl(8)).wrapping_div(delta_max_y),
            max_delta_x: ((b.max_x - self.cx).wrapping_shl(8)).wrapping_div(delta_max_y),
            min_delta_z: ((b.min_z - self.cz).wrapping_shl(8)).wrapping_div(delta_max_y),
            max_delta_z: ((b.max_z - self.cz).wrapping_shl(8)).wrapping_div(delta_max_y),
            active: true,
            ..Default::default()
        };
        Some(delta)
    }
    /// `calcOcclude()` from client-ts: pick the occluders whose tiles are
    /// visible this frame and pre-compute their frustum-edge deltas. The TS
    /// `World.activeOccluders` holds object references; here they are arena
    /// indices into the sim world's `occluders`.
    pub(crate) fn calc_occlude(&mut self, world: &mut World) {
        let level = self.max_level;
        if level < 0 || level as usize >= OCCLUDER_LEVELS {
            return;
        }
        let count = world.num_occluders[level as usize];
        self.num_active_occluders = 0;

        for i in 0..count as usize {
            let index = level as usize * MAX_OCCLUDERS + i;
            let Some(occluder) = world.occluders.get(index).and_then(|o| o.as_ref()) else {
                continue;
            };
            let bounds = OccluderBounds {
                min_tile_x: occluder.min_tile_x,
                max_tile_x: occluder.max_tile_x,
                min_tile_z: occluder.min_tile_z,
                max_tile_z: occluder.max_tile_z,
                min_x: occluder.min_x,
                max_x: occluder.max_x,
                min_z: occluder.min_z,
                max_z: occluder.max_z,
                min_y: occluder.min_y,
                max_y: occluder.max_y,
            };
            let delta = match occluder.r#type {
                1 => self.occluder_type1_delta(&bounds),
                2 => self.occluder_type2_delta(&bounds),
                4 => self.occluder_type4_delta(&bounds),
                _ => None,
            };
            let Some(delta) = delta else {
                continue;
            };

            if let Some(occluder) = world.occluders.get_mut(index).and_then(|o| o.as_mut()) {
                occluder.mode = delta.mode;
                occluder.min_delta_x = delta.min_delta_x;
                occluder.max_delta_x = delta.max_delta_x;
                occluder.min_delta_z = delta.min_delta_z;
                occluder.max_delta_z = delta.max_delta_z;
                occluder.min_delta_y = delta.min_delta_y;
                occluder.max_delta_y = delta.max_delta_y;
            }
            if let Some(slot) = self
                .active_occluders
                .get_mut(self.num_active_occluders as usize)
            {
                *slot = Some(index);
            }
            self.num_active_occluders += 1;
        }

        if crate::render_debug_enabled() {
            let tiles = DebugList(
                self.active_occluders[..self.num_active_occluders as usize]
                    .iter()
                    .flatten()
                    .filter_map(|&index| world.occluders.get(index)?.as_ref())
                    .map(|o| (o.min_tile_x, o.min_tile_z, o.max_tile_x, o.max_tile_z)),
            );
            eprintln!(
                "[occluder] active={} tiles={tiles:?}",
                self.num_active_occluders
            );
        }
    }

    /// `groundOccluded(level, x, z)` from client-ts 2189-2215.
    pub(crate) fn ground_occluded(
        &mut self,
        world: &mut World,
        level: i32,
        x: i32,
        z: i32,
    ) -> bool {
        let stride_z = world.max_tile_z + 1;
        let stride_x = world.max_tile_x + 1;
        let index = (level * stride_x + x) * stride_z + z;
        let cycle = self
            .occlusion_cycle
            .get(index as usize)
            .copied()
            .unwrap_or(0);
        if cycle == -self.cycle_no {
            false
        } else if cycle == self.cycle_no {
            true
        } else {
            let sx = x << 7;
            let sz = z << 7;
            if self.occluded(world, sx + 1, ground_h(world, level, x, z), sz + 1)
                && self.occluded(
                    world,
                    sx + 128 - 1,
                    ground_h(world, level, x + 1, z),
                    sz + 1,
                )
                && self.occluded(
                    world,
                    sx + 128 - 1,
                    ground_h(world, level, x + 1, z + 1),
                    sz + 128 - 1,
                )
                && self.occluded(
                    world,
                    sx + 1,
                    ground_h(world, level, x, z + 1),
                    sz + 128 - 1,
                )
            {
                if let Some(slot) = self.occlusion_cycle.get_mut(index as usize) {
                    *slot = self.cycle_no;
                }
                true
            } else {
                if let Some(slot) = self.occlusion_cycle.get_mut(index as usize) {
                    *slot = -self.cycle_no;
                }
                false
            }
        }
    }

    /// `wallOccluded(level, x, z, type)` from client-ts 2216-2310.
    pub(crate) fn wall_occluded(
        &mut self,
        world: &mut World,
        level: i32,
        x: i32,
        z: i32,
        r#type: i32,
    ) -> bool {
        if !self.ground_occluded(world, level, x, z) {
            return false;
        }

        let scene_x = x << 7;
        let scene_z = z << 7;
        let scene_y = ground_h(world, level, x, z) - 1;
        let scene = WallScene {
            x: scene_x,
            y: scene_y,
            z: scene_z,
            y0: scene_y - 120,
            y1: scene_y - 230,
            y2: scene_y - 238,
        };
        if r#type < 16 {
            let visible = match r#type {
                1 => self.wall_type1_visible(world, level, &scene),
                2 => self.wall_type2_visible(world, level, &scene),
                4 => self.wall_type4_visible(world, level, &scene),
                8 => self.wall_type8_visible(world, level, &scene),
                _ => true,
            };
            if !visible {
                return false;
            }
        }

        if !self.occluded(world, scene_x + 64, scene.y2, scene_z + 64) {
            return false;
        }
        self.wall_top_corner_occluded(world, r#type, &scene)
    }

    fn wall_top_corner_occluded(&self, world: &World, r#type: i32, scene: &WallScene) -> bool {
        match r#type {
            16 => self.occluded(world, scene.x, scene.y1, scene.z + 128),
            32 => self.occluded(world, scene.x + 128, scene.y1, scene.z + 128),
            64 => self.occluded(world, scene.x + 128, scene.y1, scene.z),
            128 => self.occluded(world, scene.x, scene.y1, scene.z),
            _ => true,
        }
    }

    /// `spriteOccluded(level, tileX, tileZ, y)` from client-ts 2311-2328.
    pub(crate) fn sprite_occluded(
        &mut self,
        world: &mut World,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        y: i32,
    ) -> bool {
        if self.ground_occluded(world, level, tile_x, tile_z) {
            let x = tile_x << 7;
            let z = tile_z << 7;
            return self.occluded(
                world,
                x + 1,
                ground_h(world, level, tile_x, tile_z) - y,
                z + 1,
            ) && self.occluded(
                world,
                x + 128 - 1,
                ground_h(world, level, tile_x + 1, tile_z) - y,
                z + 1,
            ) && self.occluded(
                world,
                x + 128 - 1,
                ground_h(world, level, tile_x + 1, tile_z + 1) - y,
                z + 128 - 1,
            ) && self.occluded(
                world,
                x + 1,
                ground_h(world, level, tile_x, tile_z + 1) - y,
                z + 128 - 1,
            );
        }
        false
    }

    /// `spriteOccluded2(level, minX, maxX, minZ, maxZ, y)` from client-ts
    /// 2329-2373; `bounds` is the sprite's inclusive `(minX, maxX, minZ,
    /// maxZ)` tile span. The TS `z` local holds the min-x scene coordinate;
    /// kept verbatim.
    fn sprite_single_tile_occluded(
        &self,
        world: &World,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        y: i32,
    ) -> bool {
        let x = tile_x << 7;
        let z = tile_z << 7;
        self.occluded(
            world,
            x + 1,
            ground_h(world, level, tile_x, tile_z) - y,
            z + 1,
        ) && self.occluded(
            world,
            x + 128 - 1,
            ground_h(world, level, tile_x + 1, tile_z) - y,
            z + 1,
        ) && self.occluded(
            world,
            x + 128 - 1,
            ground_h(world, level, tile_x + 1, tile_z + 1) - y,
            z + 128 - 1,
        ) && self.occluded(
            world,
            x + 1,
            ground_h(world, level, tile_x, tile_z + 1) - y,
            z + 128 - 1,
        )
    }

    fn sprite_span_occluded(
        &self,
        world: &World,
        level: i32,
        bounds: (i32, i32, i32, i32),
        y: i32,
    ) -> bool {
        let (min_x, max_x, min_z, max_z) = bounds;
        let z = (min_x << 7) + 1;
        let z0 = (min_z << 7) + 2;
        let y0 = ground_h(world, level, min_x, min_z) - y;
        if !self.occluded(world, z, y0, z0) {
            return false;
        }
        let x1 = (max_x << 7) - 1;
        if !self.occluded(world, x1, y0, z0) {
            return false;
        }
        let z1 = (max_z << 7) - 1;
        if !self.occluded(world, z, y0, z1) {
            return false;
        }
        self.occluded(world, x1, y0, z1)
    }

    pub(crate) fn sprite_occluded2(
        &mut self,
        world: &mut World,
        level: i32,
        bounds: (i32, i32, i32, i32),
        y: i32,
    ) -> bool {
        let (min_x, max_x, min_z, max_z) = bounds;
        if min_x != max_x || min_z != max_z {
            for x0 in min_x..=max_x {
                for z0 in min_z..=max_z {
                    if self.occ_cycle(world, level, x0, z0) == -self.cycle_no {
                        return false;
                    }
                }
            }
            return self.sprite_span_occluded(world, level, bounds, y);
        }
        if self.ground_occluded(world, level, min_x, min_z) {
            return self.sprite_single_tile_occluded(world, level, min_x, min_z, y);
        }
        false
    }

    /// `occlusionCycle[level][x][z]` read (guarded; TS typed-array OOB is 0).
    pub(crate) fn occ_cycle(&self, world: &World, level: i32, x: i32, z: i32) -> i32 {
        let stride_z = world.max_tile_z + 1;
        let stride_x = world.max_tile_x + 1;
        let index = (level * stride_x + x) * stride_z + z;
        self.occlusion_cycle
            .get(index as usize)
            .copied()
            .unwrap_or(0)
    }

    fn point_in_occluder_x_mode(
        occluder: &crate::dash3d::Occlude,
        x: i32,
        y: i32,
        z: i32,
        forward: bool,
    ) -> bool {
        let dx = if forward {
            occluder.min_x - x
        } else {
            x - occluder.min_x
        };
        if dx <= 0 {
            return false;
        }
        let min_z = occluder.min_z + ((occluder.min_delta_z.wrapping_mul(dx)) >> 8);
        let max_z = occluder.max_z + ((occluder.max_delta_z.wrapping_mul(dx)) >> 8);
        let min_y = occluder.min_y + ((occluder.min_delta_y.wrapping_mul(dx)) >> 8);
        let max_y = occluder.max_y + ((occluder.max_delta_y.wrapping_mul(dx)) >> 8);
        z >= min_z && z <= max_z && y >= min_y && y <= max_y
    }

    fn point_in_occluder_z_mode(
        occluder: &crate::dash3d::Occlude,
        x: i32,
        y: i32,
        z: i32,
        forward: bool,
    ) -> bool {
        let dz = if forward {
            occluder.min_z - z
        } else {
            z - occluder.min_z
        };
        if dz <= 0 {
            return false;
        }
        let min_x = occluder.min_x + ((occluder.min_delta_x.wrapping_mul(dz)) >> 8);
        let max_x = occluder.max_x + ((occluder.max_delta_x.wrapping_mul(dz)) >> 8);
        let min_y = occluder.min_y + ((occluder.min_delta_y.wrapping_mul(dz)) >> 8);
        let max_y = occluder.max_y + ((occluder.max_delta_y.wrapping_mul(dz)) >> 8);
        x >= min_x && x <= max_x && y >= min_y && y <= max_y
    }

    fn point_in_occluder_mode5(occluder: &crate::dash3d::Occlude, x: i32, y: i32, z: i32) -> bool {
        let dy = y - occluder.min_y;
        if dy <= 0 {
            return false;
        }
        let min_x = occluder.min_x + ((occluder.min_delta_x.wrapping_mul(dy)) >> 8);
        let max_x = occluder.max_x + ((occluder.max_delta_x.wrapping_mul(dy)) >> 8);
        let min_z = occluder.min_z + ((occluder.min_delta_z.wrapping_mul(dy)) >> 8);
        let max_z = occluder.max_z + ((occluder.max_delta_z.wrapping_mul(dy)) >> 8);
        x >= min_x && x <= max_x && z >= min_z && z <= max_z
    }

    /// `occluded(x, y, z)` from client-ts 2374-2442: test a point against
    /// every active occluder frustum.
    pub(crate) fn occluded(&self, world: &World, x: i32, y: i32, z: i32) -> bool {
        for i in 0..self.num_active_occluders as usize {
            let Some(occluder_index) = self.active_occluders.get(i).copied().flatten() else {
                continue;
            };
            let Some(occluder) = world.occluders.get(occluder_index).and_then(|o| o.as_ref())
            else {
                continue;
            };

            let hit = match occluder.mode {
                1 => Self::point_in_occluder_x_mode(occluder, x, y, z, true),
                2 => Self::point_in_occluder_x_mode(occluder, x, y, z, false),
                3 => Self::point_in_occluder_z_mode(occluder, x, y, z, true),
                4 => Self::point_in_occluder_z_mode(occluder, x, y, z, false),
                5 => Self::point_in_occluder_mode5(occluder, x, y, z),
                _ => false,
            };
            if hit {
                return true;
            }
        }
        false
    }
}
