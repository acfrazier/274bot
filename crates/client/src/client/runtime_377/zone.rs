//! Zone operation handlers for revision 377: ground object add/delete/
//! count/reveal, location add/delete/animate/merge, projectile and map
//! animations, and area sound.
use super::super::scene_residency::LocSlot;
use super::*;
use crate::client::packet_377::zone_377::ZoneOperation377 as Z;
use crate::dash3d::MapSpotAnimSpec;

/// The decoded parameters of a map projection animation.
struct ProjAnimParams {
    dst_x_offset: i32,
    dst_z_offset: i32,
    target: i32,
    spotanim: Option<i32>,
    source_height: i32,
    destination_height: i32,
    start_delay: i32,
    end_delay: i32,
    peak: i32,
    arc: i32,
}

/// The decoded parameters of a location merge operation.
struct LocMergeParams {
    shape: i32,
    angle: i32,
    location: i32,
    player_slot: i32,
    start_cycle: i32,
    end_cycle: i32,
    min_x_offset: i32,
    max_x_offset: i32,
    min_z_offset: i32,
    max_z_offset: i32,
}

/// The computed offsets and model for applying a location merge.
struct MergePlacement {
    model: crate::dash3d::Model,
    offset_x: i32,
    offset_y: i32,
    offset_z: i32,
    x: i32,
    z: i32,
}

impl Client {
    /// Apply a zone frame: optionally clear a zone area, then apply each
    /// enclosed operation at its tile offset.
    pub(super) fn apply_zone_377(
        &mut self,
        frame: &crate::client::packet_377::zone_377::ZoneFrame377,
        p: &mut R289Publication,
    ) {
        if let Some((x, z)) = frame.origin() {
            self.zone_update_x = x;
            self.zone_update_z = z;
            if frame.clear() {
                self.clear_zone_area(x, z);
            }
        }
        for operation in frame.operations() {
            self.apply_zone_operation(operation, p);
        }
        p.scene = true;
    }

    /// Clear ground objects and loc changes in an 8x8 zone area.
    fn clear_zone_area(&mut self, x: i32, z: i32) {
        for tx in x..x + 8 {
            for tz in z..z + 8 {
                if (0..104).contains(&tx)
                    && (0..104).contains(&tz)
                    && self.ground_obj.take(self.minusedlevel, tx, tz).is_some()
                {
                    self.show_object(tx, tz);
                }
            }
        }
        let mut node = self.loc_changes.head();
        while let Some(loc) = node {
            if loc.level == self.minusedlevel
                && (x..x + 8).contains(&loc.x)
                && (z..z + 8).contains(&loc.z)
            {
                loc.end_time = 0;
            }
            node = self.loc_changes.next_node();
        }
    }

    /// The tile coordinates of a zone operation, offset by the zone origin.
    fn zone_tile(&self, operation: &Z) -> Option<(i32, i32)> {
        let tile = match operation {
            Z::LocAddChange { tile, .. }
            | Z::LocDel { tile, .. }
            | Z::ObjAdd { tile, .. }
            | Z::ObjDel { tile, .. }
            | Z::ObjCount { tile, .. }
            | Z::ObjectReveal { tile, .. }
            | Z::LocAnim { tile, .. }
            | Z::MapProjAnim { tile, .. }
            | Z::MapAnim { tile, .. }
            | Z::SoundArea { tile, .. }
            | Z::LocMerge { tile, .. } => tile,
        };
        let x = self.zone_update_x + tile.x;
        let z = self.zone_update_z + tile.z;
        if !(0..104).contains(&x) || !(0..104).contains(&z) {
            return None;
        }
        Some((x, z))
    }

    /// Apply one zone operation at its resolved tile.
    fn apply_zone_operation(&mut self, operation: &Z, p: &mut R289Publication) {
        let Some((x, z)) = self.zone_tile(operation) else {
            return;
        };
        if self.apply_zone_objects_377(operation, x, z) {
            return;
        }
        if self.apply_zone_locations_377(operation, x, z, p) {
            return;
        }
        self.apply_zone_effects_377(operation, x, z);
    }

    /// Apply ground object zone operations: add, reveal, count, delete.
    /// Returns `true` when the operation was handled.
    fn apply_zone_objects_377(&mut self, operation: &Z, x: i32, z: i32) -> bool {
        match operation {
            // Java 8658: the receiver already has the private object.
            Z::ObjectReveal { receiver_id, .. } if *receiver_id == self.self_slot => {}
            Z::ObjAdd { object, count, .. } | Z::ObjectReveal { object, count, .. } => {
                // Java 8659-8666 and 8717-8733: append and sort.
                self.ground_obj
                    .get_or_insert(self.minusedlevel, x, z)
                    .push(ClientObj::new(*object, *count));
                self.show_object(x, z);
            }
            Z::ObjCount {
                object,
                old_count,
                new_count,
                ..
            } => {
                self.zone_obj_count(x, z, *object, *old_count, *new_count);
            }
            Z::ObjDel { object, .. } => {
                self.zone_obj_delete(x, z, *object);
            }
            _ => return false,
        }
        true
    }

    /// Apply location zone operations: add/change, delete, animate, merge.
    /// Returns `true` when the operation was handled.
    fn apply_zone_locations_377(
        &mut self,
        operation: &Z,
        x: i32,
        z: i32,
        p: &mut R289Publication,
    ) -> bool {
        match operation {
            Z::LocAnim {
                shape,
                angle,
                sequence,
                ..
            } => {
                self.animate_location_377(x, z, *shape, *angle, *sequence);
            }
            Z::LocAddChange {
                shape,
                angle,
                location,
                ..
            } => {
                let slot = LocSlot {
                    level: self.minusedlevel,
                    layer: LOC_SHAPE_TO_LAYER[*shape as usize],
                    x,
                    z,
                };
                self.loc_change_create(slot, *location, *shape, *angle, 0, -1);
            }
            Z::LocDel { shape, angle, .. } => {
                let slot = LocSlot {
                    level: self.minusedlevel,
                    layer: LOC_SHAPE_TO_LAYER[*shape as usize],
                    x,
                    z,
                };
                self.loc_change_create(slot, -1, *shape, *angle, 0, -1);
            }
            Z::LocMerge { .. } => {
                self.zone_loc_merge(operation, x, z, p);
            }
            _ => return false,
        }
        true
    }

    /// Apply effect zone operations: projectile animation, map animation,
    /// area sound.
    fn apply_zone_effects_377(&mut self, operation: &Z, x: i32, z: i32) {
        match operation {
            Z::MapProjAnim { .. } => {
                self.zone_map_proj_anim(operation, x, z);
            }
            Z::MapAnim {
                spotanim,
                height,
                delay,
                ..
            } => {
                self.zone_map_anim(x, z, *spotanim, *height, *delay);
            }
            Z::SoundArea {
                sound,
                radius,
                loops,
                ..
            } => {
                self.zone_sound_area(x, z, *sound, *radius, *loops);
            }
            _ => {}
        }
    }

    /// Java Client.java:8734-8753: update the first matching object's count,
    /// then re-show the tile.
    fn zone_obj_count(&mut self, x: i32, z: i32, object: i32, old_count: i32, new_count: i32) {
        if let Some(objects) = self.ground_obj.get_mut(self.minusedlevel, x, z) {
            let mut node = objects.head();
            while let Some(obj) = node {
                if obj.id == object && obj.count == old_count {
                    obj.count = new_count;
                    break;
                }
                node = objects.next_node();
            }
            self.show_object(x, z);
        }
    }

    /// Java Client.java:8822-8842: remove the first matching object id, then
    /// clear an empty stack and re-show the tile.
    fn zone_obj_delete(&mut self, x: i32, z: i32, object: i32) {
        if let Some(objects) = self.ground_obj.get_mut(self.minusedlevel, x, z) {
            let mut node = objects.head();
            while let Some(obj) = node {
                if obj.id == object {
                    objects.unlink_last();
                    break;
                }
                node = objects.next_node();
            }
            if objects.head().is_none() {
                self.ground_obj.set(self.minusedlevel, x, z, None);
            }
            self.show_object(x, z);
        }
    }

    /// Java Client.java:8754-8777: consume the 65535 sentinel and require
    /// both endpoints in the scene before creating a projectile.
    fn zone_map_proj_anim(&mut self, operation: &Z, x: i32, z: i32) {
        let Z::MapProjAnim {
            destination_x_offset,
            destination_z_offset,
            target,
            spotanim,
            source_height,
            destination_height,
            start_delay,
            end_delay,
            peak,
            arc,
            ..
        } = operation
        else {
            return;
        };
        let params = ProjAnimParams {
            dst_x_offset: *destination_x_offset,
            dst_z_offset: *destination_z_offset,
            target: *target,
            spotanim: *spotanim,
            source_height: *source_height,
            destination_height: *destination_height,
            start_delay: *start_delay,
            end_delay: *end_delay,
            peak: *peak,
            arc: *arc,
        };
        let (dx, dz) = (x + params.dst_x_offset, z + params.dst_z_offset);
        let Some(spotanim) = params
            .spotanim
            .filter(|_| (0..104).contains(&dx) && (0..104).contains(&dz))
        else {
            return;
        };
        let projectile = self.build_projectile(x, z, dx, dz, spotanim, &params);
        self.projectiles.push(projectile);
    }

    /// Build a projectile from a map projection animation's parameters.
    fn build_projectile(
        &self,
        src_x: i32,
        src_z: i32,
        dst_x: i32,
        dst_z: i32,
        spotanim: i32,
        params: &ProjAnimParams,
    ) -> ClientProj {
        let (sx, sz, dx, dz) = (
            src_x * 128 + 64,
            src_z * 128 + 64,
            dst_x * 128 + 64,
            dst_z * 128 + 64,
        );
        let start = self.loop_cycle + params.start_delay;
        let mut projectile = ClientProj::new(
            spotanim,
            self.minusedlevel,
            ProjLaunch {
                src_x: sx,
                h1: get_av_h(&self.groundh, &self.mapl, sx, sz, self.minusedlevel)
                    - params.source_height,
                src_z: sz,
                t1: start,
                t2: self.loop_cycle + params.end_delay,
                angle: params.peak,
                startpos: params.arc,
                target: params.target,
                h2: params.destination_height,
            },
        );
        projectile.set_target(
            f64::from(dx),
            f64::from(
                get_av_h(&self.groundh, &self.mapl, dx, dz, self.minusedlevel)
                    - params.destination_height,
            ),
            f64::from(dz),
            start,
        );
        projectile.bind_seq(&self.cache);
        projectile
    }

    /// Java Client.java:8795-8808: tile center, plain byte height (not
    /// projectile height * 4), constructor start cycle = loop cycle + delay.
    fn zone_map_anim(&mut self, x: i32, z: i32, spotanim: i32, height: i32, delay: i32) {
        let (x, z) = (x * 128 + 64, z * 128 + 64);
        self.spotanims.push(MapSpotAnim::new(MapSpotAnimSpec {
            id: spotanim,
            level: self.minusedlevel,
            x,
            z,
            y: get_av_h(&self.groundh, &self.mapl, x, z, self.minusedlevel) - height,
            cycle: self.loop_cycle,
            delay,
        }));
    }

    /// Java Client.java:8779-8793: inclusive square radius around the local
    /// player, gated on wave enabled, lowmem, and the 50-wave capacity.
    fn zone_sound_area(&mut self, x: i32, z: i32, sound: i32, radius: i32, loops: i32) {
        if self.wave_enabled
            && !self.config.lowmem
            && self.wave_count < 50
            && self.local_player.as_ref().is_some_and(|player| {
                (x - radius..=x + radius).contains(&player.route_x[0])
                    && (z - radius..=z + radius).contains(&player.route_z[0])
            })
        {
            let slot = self.wave_count as usize;
            self.wave_ids[slot] = sound;
            self.wave_loops[slot] = loops;
            self.wave_delay[slot] = self.jagfx.delays[sound as usize];
            self.wave_count += 1;
        }
    }

    /// Java Client.java:8606-8646: merge a location onto a player. No model,
    /// no merge when the player is absent or the model cannot be built.
    fn zone_loc_merge(&mut self, operation: &Z, x: i32, z: i32, p: &mut R289Publication) {
        let Z::LocMerge { .. } = operation else {
            return;
        };
        let Some(params) = Self::loc_merge_params(operation) else {
            return;
        };
        self.apply_loc_merge(x, z, &params, p);
    }

    /// Extract the merge parameters from a LocMerge operation.
    fn loc_merge_params(operation: &Z) -> Option<LocMergeParams> {
        let Z::LocMerge {
            shape,
            angle,
            location,
            player_slot,
            start_cycle,
            end_cycle,
            min_x_offset,
            max_x_offset,
            min_z_offset,
            max_z_offset,
            ..
        } = operation
        else {
            return None;
        };
        Some(LocMergeParams {
            shape: *shape,
            angle: *angle,
            location: *location,
            player_slot: *player_slot,
            start_cycle: *start_cycle,
            end_cycle: *end_cycle,
            min_x_offset: *min_x_offset,
            max_x_offset: *max_x_offset,
            min_z_offset: *min_z_offset,
            max_z_offset: *max_z_offset,
        })
    }

    /// Apply a location merge at the given tile.
    fn apply_loc_merge(
        &mut self,
        x: i32,
        z: i32,
        params: &LocMergeParams,
        p: &mut R289Publication,
    ) {
        if !self.merge_player_present(params.player_slot) {
            return;
        }
        let Some((model, width, length)) =
            self.build_merge_model(params.location, params.shape, params.angle, x, z)
        else {
            return;
        };
        let (width, length) = if params.angle == 1 || params.angle == 3 {
            (length, width)
        } else {
            (width, length)
        };
        let slot = LocSlot {
            level: self.minusedlevel,
            layer: LOC_SHAPE_TO_LAYER[params.shape as usize],
            x,
            z,
        };
        self.loc_change_create(slot, -1, 0, 0, params.start_cycle + 1, params.end_cycle + 1);
        let offset_x = x * 128 + width * 64;
        let offset_z = z * 128 + length * 64;
        let offset_y = get_av_h(
            &self.groundh,
            &self.mapl,
            offset_x,
            offset_z,
            self.minusedlevel,
        );
        let placement = MergePlacement {
            model,
            offset_x,
            offset_y,
            offset_z,
            x,
            z,
        };
        self.apply_merge_to_player(params.player_slot, placement, params);
        p.player = true;
    }

    /// Check whether the merge target player is present.
    fn merge_player_present(&self, player_slot: i32) -> bool {
        if player_slot == self.self_slot {
            self.local_player.is_some()
        } else {
            self.players
                .get(player_slot as usize)
                .is_some_and(Option::is_some)
        }
    }

    /// Apply a merged location model to the target player.
    fn apply_merge_to_player(
        &mut self,
        player_slot: i32,
        placement: MergePlacement,
        params: &LocMergeParams,
    ) {
        let player = if player_slot == self.self_slot {
            self.local_player.as_mut()
        } else {
            self.players
                .get_mut(player_slot as usize)
                .and_then(Option::as_deref_mut)
        }
        .expect("merge target was resolved before building its model");
        player.loc_start_cycle = self.loop_cycle.wrapping_add(params.start_cycle);
        player.loc_stop_cycle = self.loop_cycle.wrapping_add(params.end_cycle);
        player.loc_model = Some(Box::new(placement.model.into()));
        player.loc_offset_x = placement.offset_x;
        player.loc_offset_z = placement.offset_z;
        player.loc_offset_y = placement.offset_y;
        player.min_tile_x = placement.x + params.min_x_offset;
        player.max_tile_x = placement.x + params.max_x_offset;
        player.min_tile_z = placement.z + params.min_z_offset;
        player.max_tile_z = placement.z + params.max_z_offset;
    }

    /// Build the model for a loc merge, returning `(model, width, length)`.
    fn build_merge_model(
        &self,
        location: i32,
        shape: i32,
        angle: i32,
        x: i32,
        z: i32,
    ) -> Option<(crate::dash3d::Model, i32, i32)> {
        let level = self.minusedlevel as usize;
        let loc = self.cache.loc(location as usize);
        let model = loc.get_model(
            &self.cache,
            shape,
            angle,
            CornerHeights {
                sw: self.groundh[level][x as usize][z as usize],
                se: self.groundh[level][x as usize + 1][z as usize],
                ne: self.groundh[level][x as usize + 1][z as usize + 1],
                nw: self.groundh[level][x as usize][z as usize + 1],
            },
            -1,
        )?;
        Some((model, loc.width, loc.length))
    }
}
