//! Loc changes: reconcile the pending loc-change queue with the fresh
//! scene, create queued changes, delete layers, and apply unchecked loc
//! changes to both the overlay and the 3D world.
use super::types::*;
use super::*;
use crate::core::build::{LocChangeSpec, LocInstance};
use crate::core::region_cache::OverlaySink;

/// The old loc's decoded parts, for collision removal when replacing it.
struct OldLoc {
    id: i32,
    shape: i32,
    angle: i32,
}

/// Collision-relevant properties of a loc type.
struct LocCollision {
    blockwalk: bool,
    active: bool,
    width: i32,
    length: i32,
    blockrange: bool,
}

impl Client {
    /// `locChangePostBuildCorrect()` from client-ts (7422): reconcile the
    /// pending loc-change queue with the fresh scene. Permanent changes
    /// (`end_time == -1`) re-snapshot the old appearance and become due
    /// next tick; timed ones are dropped.
    pub(crate) fn loc_change_post_build(&mut self) {
        let mut changes = std::mem::take(&mut self.loc_changes);
        let mut node = changes.head();
        while let Some(loc) = node {
            if loc.end_time == -1 {
                loc.start_time = 0;
                self.loc_change_set_old(loc);
            } else {
                changes.unlink_last();
            }
            node = changes.next_node();
        }
        self.loc_changes = changes;
    }

    /// `locChangeSetOld(loc)` from client-ts (7433): snapshot the tile's
    /// current appearance onto a loc-change node.
    fn loc_change_set_old(&self, loc: &mut LocChange) {
        let typecode = self.layer_type(loc.level, loc.x, loc.z, loc.layer);
        let (mut other_id, mut other_shape, mut other_angle) = (-1, 0, 0);
        if typecode != 0 {
            let other_info = self.type_code2(loc.level, loc.x, loc.z, typecode);
            other_id = (typecode >> 14) & 0x7fff;
            other_shape = other_info & 0x1f;
            other_angle = other_info >> 6;
        }
        loc.old_type = other_id;
        loc.old_shape = other_shape;
        loc.old_angle = other_angle;
    }

    /// `locChangeCreate(level, x, z, layer, type, shape, angle, startTime,
    /// endTime)` from client-ts (7396): reuse the tile's queued node when
    /// one exists, otherwise snapshot the old appearance and push a new one.
    /// The queued-node match compares `minusedlevel`, not `slot.level`, as
    /// TS does.
    pub(in crate::client::client) fn loc_change_create(
        &mut self,
        slot: LocSlot,
        r#type: i32,
        shape: i32,
        angle: i32,
        start_time: i32,
        end_time: i32,
    ) {
        let mut next = self.loc_changes.head();
        while let Some(loc) = next {
            if loc.level == self.minusedlevel
                && loc.x == slot.x
                && loc.z == slot.z
                && loc.layer == slot.layer
            {
                loc.new_type = r#type;
                loc.new_shape = shape;
                loc.new_angle = angle;
                loc.start_time = start_time;
                loc.end_time = end_time;
                return;
            }
            next = self.loc_changes.next_node();
        }

        let mut loc = LocChange {
            level: slot.level,
            layer: slot.layer,
            x: slot.x,
            z: slot.z,
            new_type: r#type,
            new_shape: shape,
            new_angle: angle,
            start_time,
            end_time,
            ..LocChange::default()
        };
        self.loc_change_set_old(&mut loc);
        self.loc_changes.push(loc);
    }

    /// Delete one layer's occupant from the overlay and the 3D world.
    fn del_layer(&mut self, level: i32, x: i32, z: i32, layer: i32) {
        let mut sink = OverlaySink {
            base: &self.region,
            overlay: &mut self.loc_overlay,
        };
        let world = self.world.as_deref_mut();
        match layer {
            LocLayer::WALL => {
                sink.del_wall(level, x, z);
                if let Some(world) = world {
                    world.del_wall(level, x, z);
                }
            }
            LocLayer::WALL_DECOR => {
                sink.del_decor(level, x, z);
                if let Some(world) = world {
                    world.del_decor(level, x, z);
                }
            }
            LocLayer::GROUND => {
                sink.del_loc(level, x, z);
                if let Some(world) = world {
                    world.del_loc(level, x, z);
                }
            }
            _ => {
                sink.del_ground_decor(level, x, z);
                if let Some(world) = world {
                    world.del_ground_decor(level, x, z);
                }
            }
        }
    }

    /// The `(other_id, other_shape, other_angle)` decoded from a loc word's
    /// typecode and typecode2 info byte.
    fn old_loc_parts(&self, level: i32, x: i32, z: i32, typecode: i32) -> (i32, i32, i32) {
        let other_info = self.type_code2(level, x, z, typecode);
        (
            (typecode >> 14) & 0x7fff,
            other_info & 0x1f,
            other_info >> 6,
        )
    }

    /// Remove collision contributed by the loc being replaced on a wall.
    fn remove_wall_collision(&mut self, level: i32, x: i32, z: i32, old: &OldLoc) {
        let r#type = self.cache.loc(old.id as usize);
        if r#type.blockwalk {
            Arc::make_mut(&mut self.collision[level as usize]).del_wall(
                x,
                z,
                old.shape,
                old.angle,
                r#type.blockrange,
            );
        }
    }

    /// Remove collision contributed by a ground loc being replaced.
    /// Returns `false` when a GROUND overflow check aborts the change.
    fn remove_ground_collision(
        &mut self,
        level: i32,
        x: i32,
        z: i32,
        angle: i32,
        props: &LocCollision,
    ) -> bool {
        if x + props.width > BuildArea::SIZE - 1
            || z + props.width > BuildArea::SIZE - 1
            || x + props.length > BuildArea::SIZE - 1
            || z + props.length > BuildArea::SIZE - 1
        {
            return false;
        }
        if props.blockwalk {
            Arc::make_mut(&mut self.collision[level as usize]).del_loc(
                x,
                z,
                props.width,
                props.length,
                angle,
                props.blockrange,
            );
        }
        true
    }

    /// Remove collision contributed by a ground decoration being replaced.
    fn remove_gd_collision(&mut self, level: i32, x: i32, z: i32, props: &LocCollision) {
        if props.blockwalk && props.active {
            Arc::make_mut(&mut self.collision[level as usize]).unblock_ground(x, z);
        }
    }

    /// Remove collision contributed by the loc being replaced on a layer.
    /// Returns `false` when a GROUND overflow check aborts the change.
    fn remove_old_collision(
        &mut self,
        level: i32,
        x: i32,
        z: i32,
        layer: i32,
        old: OldLoc,
    ) -> bool {
        let r#type = self.cache.loc(old.id as usize);
        let props = LocCollision {
            blockwalk: r#type.blockwalk,
            active: r#type.active,
            width: r#type.width,
            length: r#type.length,
            blockrange: r#type.blockrange,
        };
        match layer {
            LocLayer::WALL => {
                self.remove_wall_collision(level, x, z, &old);
                true
            }
            LocLayer::GROUND => self.remove_ground_collision(level, x, z, old.angle, &props),
            LocLayer::GROUND_DECOR => {
                self.remove_gd_collision(level, x, z, &props);
                true
            }
            _ => true,
        }
    }

    /// Compute the effective tile level for placement, honoring LINK_BELOW.
    fn placement_level(&self, level: i32, x: i32, z: i32) -> i32 {
        if level < 3 && (self.mapl[1][x as usize][z as usize] as i32 & MapFlag::LINK_BELOW) != 0 {
            level + 1
        } else {
            level
        }
    }

    /// Place a loc on the overlay sink and, when a world is resident, on
    /// the world too.
    fn place_loc_change(
        &mut self,
        slot: LocSlot,
        id: i32,
        shape: i32,
        angle: i32,
        tile_level: i32,
    ) {
        let LocSlot { level, x, z, .. } = slot;
        let cmap = if self.cache.loc(id as usize).blockwalk {
            Some(Arc::make_mut(&mut self.collision[level as usize]))
        } else {
            None
        };
        let mut sink = OverlaySink {
            base: &self.region,
            overlay: &mut self.loc_overlay,
        };
        let instance = LocInstance {
            level,
            x,
            z,
            id,
            shape,
            angle,
        };
        let spec = LocChangeSpec {
            placed: instance,
            true_level: tile_level,
            loop_cycle: self.loop_cycle,
        };
        ClientBuild::change_loc_unchecked(&self.cache, &mut sink, cmap, &self.groundh, spec);
        if let Some(world) = self.world.as_deref_mut() {
            ClientBuild::change_loc_unchecked(&self.cache, world, None, &self.groundh, spec);
        }
    }

    /// `locChangeUnchecked(level, layer, x, z, id, shape, angle)` from
    /// client-ts (7497): delete whatever occupies the tile on that layer
    /// (plus its collision), then place `id` when non-negative. The GROUND
    /// overflow check returns after the delete, before any collision or
    /// placement work. The change lands in the loc overlay (and the 3D
    /// world when one is resident); a collision edit copies only its plane.
    pub(in crate::client::client) fn loc_change_unchecked(
        &mut self,
        slot: LocSlot,
        id: i32,
        shape: i32,
        angle: i32,
    ) {
        let LocSlot { level, layer, x, z } = slot;
        if x < 1 || z < 1 || x > 102 || z > 102 {
            return;
        }

        if self.config.lowmem && level != self.minusedlevel {
            return;
        }

        self.loc_generation = self.loc_generation.wrapping_add(1);
        let typecode = self.layer_type(level, x, z, layer);
        if typecode != 0 {
            let (other_id, other_shape, other_angle) = self.old_loc_parts(level, x, z, typecode);
            self.del_layer(level, x, z, layer);
            let old = OldLoc {
                id: other_id,
                shape: other_shape,
                angle: other_angle,
            };
            if !self.remove_old_collision(level, x, z, layer, old) {
                return;
            }
        }

        if id >= 0 {
            let tile_level = self.placement_level(level, x, z);
            self.place_loc_change(slot, id, shape, angle, tile_level);
        }
    }
}
