use super::*;
use crate::dash3d::MapSpotAnimSpec;

#[derive(Clone, Copy)]
struct ZoneLocMerge {
    x: i32,
    z: i32,
    shape: i32,
    rotate: i32,
    id: i32,
    t1: i32,
    t2: i32,
    pid: i32,
    east: i32,
    south: i32,
    west: i32,
    north: i32,
}

#[derive(Clone, Copy)]
struct ZoneProjectile {
    x: i32,
    z: i32,
    x2: i32,
    z2: i32,
    spotanim: i32,
    target: i32,
    h1: i32,
    h2: i32,
    t1: i32,
    t2: i32,
    angle: i32,
    startpos: i32,
}

impl Client {
    pub(super) fn decode_zone_opcode(&mut self, opcode: i32, buf: &mut Packet, x: i32, z: i32) {
        match opcode {
            ServerProt::LOC_ADD_CHANGE | ServerProt::LOC_DEL | ServerProt::LOC_ANIM => {
                self.decode_zone_loc_opcode(opcode, buf, x, z);
            }
            ServerProt::OBJ_ADD => self.zone_obj_add(buf, x, z),
            ServerProt::OBJ_DEL => self.decode_zone_obj_delete(buf, x, z),
            ServerProt::MAP_PROJANIM => self.zone_map_projanim(buf, x, z),
            ServerProt::OBJ_REVEAL => self.zone_obj_reveal(buf, x, z),
            ServerProt::MAP_ANIM => self.decode_zone_map_anim(buf, x, z),
            ServerProt::P_LOCMERGE => self.decode_zone_loc_merge(buf, x, z),
            ServerProt::OBJ_COUNT => self.decode_zone_obj_count(buf, x, z),
            _ => {}
        }
    }

    fn decode_zone_loc_opcode(&mut self, opcode: i32, buf: &mut Packet, x: i32, z: i32) {
        match opcode {
            ServerProt::LOC_ADD_CHANGE => self.zone_loc_add_change(buf, x, z),
            ServerProt::LOC_DEL => self.zone_loc_delete(buf, x, z),
            ServerProt::LOC_ANIM => self.zone_loc_anim(buf, x, z),
            _ => {}
        }
    }

    fn zone_loc_add_change(&mut self, buf: &mut Packet, x: i32, z: i32) {
        let info = buf.g1();
        let id = buf.g2();
        self.apply_zone_loc_change(id, info >> 2, info & 0x3, x, z);
    }

    fn zone_loc_delete(&mut self, buf: &mut Packet, x: i32, z: i32) {
        let info = buf.g1();
        self.apply_zone_loc_change(-1, info >> 2, info & 0x3, x, z);
    }

    fn apply_zone_loc_change(&mut self, id: i32, shape: i32, rotate: i32, x: i32, z: i32) {
        // TS yields `undefined` for an out-of-range shape; skip the apply.
        if !self.zone_shape_in_bounds(shape, x, z) {
            return;
        }
        let slot = LocSlot {
            level: self.minusedlevel,
            layer: LOC_SHAPE_TO_LAYER[shape as usize],
            x,
            z,
        };
        self.loc_change_create(slot, id, shape, rotate, 0, -1);
    }

    fn zone_shape_in_bounds(&self, shape: i32, x: i32, z: i32) -> bool {
        shape < LOC_SHAPE_TO_LAYER.len() as i32
            && x >= 0
            && z >= 0
            && x < BuildArea::SIZE
            && z < BuildArea::SIZE
    }

    fn zone_loc_anim(&mut self, buf: &mut Packet, x: i32, z: i32) {
        // J274 Client.java:5606 requires x,z < 103 before height reads.
        let info = buf.g1();
        let seq = buf.g2();
        let shape = info >> 2;
        let rotate = info & 0x3;
        if shape >= LOC_SHAPE_TO_LAYER.len() as i32
            || x < 0
            || z < 0
            || x >= BuildArea::SIZE - 1
            || z >= BuildArea::SIZE - 1
        {
            return;
        }
        self.apply_zone_loc_anim(x, z, shape, rotate, seq);
    }

    fn apply_zone_loc_anim(&mut self, x: i32, z: i32, shape: i32, rotate: i32, seq: i32) {
        match LOC_SHAPE_TO_LAYER[shape as usize] {
            LocLayer::WALL => {
                let h = self.zone_corner_heights(x, z);
                self.animate_wall(x, z, shape, rotate, seq, (h.sw, h.se, h.ne, h.nw));
            }
            LocLayer::WALL_DECOR => self.animate_zone_wall_decor(x, z, seq),
            LocLayer::GROUND => self.animate_zone_ground(x, z, shape, rotate, seq),
            LocLayer::GROUND_DECOR => self.animate_zone_ground_decor(x, z, rotate, seq),
            _ => {}
        }
    }

    fn zone_corner_heights(&self, x: i32, z: i32) -> CornerHeights {
        let level = self.minusedlevel as usize;
        CornerHeights {
            sw: self.groundh[level][x as usize][z as usize],
            se: self.groundh[level][x as usize + 1][z as usize],
            ne: self.groundh[level][x as usize + 1][z as usize + 1],
            nw: self.groundh[level][x as usize][z as usize + 1],
        }
    }

    fn animate_zone_wall_decor(&mut self, x: i32, z: i32, seq: i32) {
        let h = self.zone_corner_heights(x, z);
        if let Some(decor) = self
            .world
            .as_deref_mut()
            .and_then(|w| w.get_decor_mut(self.minusedlevel, x, z))
        {
            decor.anim_seq = seq;
            decor.anim_shape = 4;
            decor.anim_angle = 0;
            // J274 Client.java:5607-5610,5626 keeps each corner height.
            decor.h_sw = h.sw;
            decor.h_se = h.se;
            decor.h_ne = h.ne;
            decor.h_nw = h.nw;
            if let Some(w) = self.world.as_deref_mut() {
                w.bump_loc_stamp(self.minusedlevel, x, z, LocLayer::WALL_DECOR);
            }
        }
    }

    fn animate_zone_ground(&mut self, x: i32, z: i32, shape: i32, rotate: i32, seq: i32) {
        let h = self.zone_corner_heights(x, z);
        let shape = if shape == 11 { 10 } else { shape };
        if let Some(sprite) = self
            .world
            .as_deref_mut()
            .and_then(|w| w.get_scene_mut(self.minusedlevel, x, z))
        {
            sprite.anim_seq = seq;
            sprite.anim_shape = shape;
            sprite.anim_angle = rotate;
            sprite.h_sw = h.sw;
            sprite.h_se = h.se;
            sprite.h_ne = h.ne;
            sprite.h_nw = h.nw;
            sprite.model_stamp = sprite.model_stamp.wrapping_add(1);
        }
    }

    fn animate_zone_ground_decor(&mut self, x: i32, z: i32, rotate: i32, seq: i32) {
        let h = self.zone_corner_heights(x, z);
        if let Some(decor) = self
            .world
            .as_deref_mut()
            .and_then(|w| w.get_gd_mut(self.minusedlevel, x, z))
        {
            decor.anim_seq = seq;
            decor.anim_shape = LocShape::GROUND_DECOR;
            decor.anim_angle = rotate;
            decor.h_sw = h.sw;
            decor.h_se = h.se;
            decor.h_ne = h.ne;
            decor.h_nw = h.nw;
            if let Some(w) = self.world.as_deref_mut() {
                w.bump_loc_stamp(self.minusedlevel, x, z, LocLayer::GROUND_DECOR);
            }
        }
    }

    fn zone_obj_add(&mut self, buf: &mut Packet, x: i32, z: i32) {
        let obj_type = buf.g2();
        let count = buf.g2();
        if !self.zone_tile_in_bounds(x, z) {
            return;
        }
        let level = self.minusedlevel as usize;
        self.ground_obj
            .get_or_insert(level as i32, x, z)
            .push(ClientObj::new(obj_type, count));
        self.show_object(x, z);
    }

    fn zone_tile_in_bounds(&self, x: i32, z: i32) -> bool {
        x >= 0 && z >= 0 && x < BuildArea::SIZE && z < BuildArea::SIZE
    }

    fn decode_zone_obj_delete(&mut self, buf: &mut Packet, x: i32, z: i32) {
        let obj_type = buf.g2();
        if !self.zone_tile_in_bounds(x, z) {
            return;
        }
        let level = self.minusedlevel as usize;
        let (had_list, emptied) = {
            let objs = self.ground_obj.get_mut(level as i32, x, z);
            if let Some(objs) = objs {
                let mut node = objs.head();
                while let Some(o) = node {
                    if o.id == (obj_type & 0x7fff) {
                        objs.unlink_last();
                        break;
                    }
                    node = objs.next_node();
                }
                (true, objs.head().is_none())
            } else {
                (false, false)
            }
        };
        // TS keeps `showObject` inside the existing-list branch.
        if had_list {
            if emptied {
                self.ground_obj.set(level as i32, x, z, None);
            }
            self.show_object(x, z);
        }
    }

    fn zone_map_projanim(&mut self, buf: &mut Packet, x: i32, z: i32) {
        // TS 7265-7266: projectile `h1`/`h2` are `g1() * 4`.
        let x2 = x + buf.g1b();
        let z2 = z + buf.g1b();
        let target = buf.g2b();
        let spotanim = buf.g2();
        let h1 = buf.g1() * 4;
        let h2 = buf.g1() * 4;
        let t1 = buf.g2();
        let t2 = buf.g2();
        let angle = buf.g1();
        let startpos = buf.g1();
        let params = ZoneProjectile {
            x,
            z,
            x2,
            z2,
            spotanim,
            target,
            h1,
            h2,
            t1,
            t2,
            angle,
            startpos,
        };
        if self.zone_projectile_in_bounds(&params) {
            self.apply_zone_projectile(params);
        }
    }

    // TS 7271-7279: both tiles must be inside `0..104`.
    fn zone_projectile_in_bounds(&self, p: &ZoneProjectile) -> bool {
        self.zone_tile_in_bounds(p.x, p.z) && self.zone_tile_in_bounds(p.x2, p.z2)
    }

    fn apply_zone_projectile(&mut self, p: ZoneProjectile) {
        let x = p.x * 128 + 64;
        let z = p.z * 128 + 64;
        let x2 = p.x2 * 128 + 64;
        let z2 = p.z2 * 128 + 64;
        let mut proj = ClientProj::new(
            p.spotanim,
            self.minusedlevel,
            ProjLaunch {
                src_x: x,
                h1: get_av_h(&self.groundh, &self.mapl, x, z, self.minusedlevel) - p.h1,
                src_z: z,
                t1: p.t1 + self.loop_cycle,
                t2: p.t2 + self.loop_cycle,
                angle: p.angle,
                startpos: p.startpos,
                target: p.target,
                h2: p.h2,
            },
        );
        proj.set_target(
            x2 as f64,
            (get_av_h(&self.groundh, &self.mapl, x2, z2, self.minusedlevel) - p.h2) as f64,
            z2 as f64,
            p.t1 + self.loop_cycle,
        );
        proj.bind_seq(&self.cache);
        self.projectiles.push(proj);
    }

    fn zone_obj_reveal(&mut self, buf: &mut Packet, x: i32, z: i32) {
        let id = buf.g2();
        let count = buf.g2();
        let pid = buf.g2();
        if !self.zone_tile_in_bounds(x, z) || pid == self.self_slot {
            return;
        }
        let level = self.minusedlevel as usize;
        self.ground_obj
            .get_or_insert(level as i32, x, z)
            .push(ClientObj::new(id, count));
        self.show_object(x, z);
    }

    fn decode_zone_map_anim(&mut self, buf: &mut Packet, x: i32, z: i32) {
        // TS 7284: map animation `height` is plain `g1()`, not ×4.
        let spotanim = buf.g2();
        let height = buf.g1();
        let time = buf.g2();
        if !self.zone_tile_in_bounds(x, z) {
            return;
        }
        let x = x * 128 + 64;
        let z = z * 128 + 64;
        self.spotanims.push(MapSpotAnim::new(MapSpotAnimSpec {
            id: spotanim,
            level: self.minusedlevel,
            x,
            z,
            y: get_av_h(&self.groundh, &self.mapl, x, z, self.minusedlevel) - height,
            cycle: self.loop_cycle,
            delay: time,
        }));
    }

    fn decode_zone_loc_merge(&mut self, buf: &mut Packet, x: i32, z: i32) {
        let info = buf.g1();
        let shape = info >> 2;
        let rotate = info & 0x3;
        let id = buf.g2();
        let t1 = buf.g2();
        let t2 = buf.g2();
        let pid = buf.g2();
        let east = buf.g1b();
        let south = buf.g1b();
        let west = buf.g1b();
        let north = buf.g1b();
        self.apply_zone_loc_merge(ZoneLocMerge {
            x,
            z,
            shape,
            rotate,
            id,
            t1,
            t2,
            pid,
            east,
            south,
            west,
            north,
        });
    }

    fn apply_zone_loc_merge(&mut self, p: ZoneLocMerge) {
        // TS yields `undefined` for an out-of-range shape; skip the apply.
        if !self.zone_shape_in_bounds(p.shape, p.x, p.z) || !self.zone_merge_has_player(p.pid) {
            return;
        }
        let layer = LOC_SHAPE_TO_LAYER[p.shape as usize];
        let h = self.zone_corner_heights(p.x, p.z);
        // TS 7333-7336: stop when the loc model is unavailable.
        let Some(model) =
            self.cache
                .loc(p.id as usize)
                .get_model(&self.cache, p.shape, p.rotate, h, -1)
        else {
            return;
        };
        let slot = LocSlot {
            level: self.minusedlevel,
            layer,
            x: p.x,
            z: p.z,
        };
        self.loc_change_create(slot, -1, 0, 0, p.t1 + 1, p.t2 + 1);
        self.apply_zone_loc_merge_player(&p, model);
    }

    // TS 7328-7331: a missing player stops the merge.
    fn zone_merge_has_player(&self, pid: i32) -> bool {
        if pid == self.self_slot {
            self.local_player.is_some()
        } else {
            self.players
                .get(pid as usize)
                .and_then(|p| p.as_ref())
                .is_some()
        }
    }

    fn apply_zone_loc_merge_player(&mut self, p: &ZoneLocMerge, model: Model) {
        let loc = self.cache.loc(p.id as usize);
        let mut width = loc.width;
        let mut length = loc.length;
        if p.rotate == LocAngle::NORTH || p.rotate == LocAngle::SOUTH {
            width = loc.length;
            length = loc.width;
        }
        let player = if p.pid == self.self_slot {
            self.local_player.as_mut()
        } else {
            self.players
                .get_mut(p.pid as usize)
                .and_then(|p| p.as_deref_mut())
        };
        if let Some(player) = player {
            player.loc_start_cycle = p.t1 + self.loop_cycle;
            player.loc_stop_cycle = p.t2 + self.loop_cycle;
            player.loc_model = Some(Box::new(model.into()));
            player.loc_offset_x = p.x * 128 + width * 64;
            player.loc_offset_z = p.z * 128 + length * 64;
            player.loc_offset_y = get_av_h(
                &self.groundh,
                &self.mapl,
                player.loc_offset_x,
                player.loc_offset_z,
                self.minusedlevel,
            );
            let (east, west) = if p.east > p.west {
                (p.west, p.east)
            } else {
                (p.east, p.west)
            };
            let (south, north) = if p.south > p.north {
                (p.north, p.south)
            } else {
                (p.south, p.north)
            };
            player.min_tile_x = p.x + east;
            player.max_tile_x = p.x + west;
            player.min_tile_z = p.z + south;
            player.max_tile_z = p.z + north;
        }
    }

    fn decode_zone_obj_count(&mut self, buf: &mut Packet, x: i32, z: i32) {
        let obj_type = buf.g2();
        let ocount = buf.g2();
        let count = buf.g2();
        if !self.zone_tile_in_bounds(x, z) {
            return;
        }
        let level = self.minusedlevel as usize;
        let had_list = {
            let objs = self.ground_obj.get_mut(level as i32, x, z);
            if let Some(objs) = objs {
                let mut node = objs.head();
                while let Some(o) = node {
                    if o.id == (obj_type & 0x7fff) && o.count == ocount {
                        o.count = count;
                        break;
                    }
                    node = objs.next_node();
                }
                true
            } else {
                false
            }
        };
        if had_list {
            self.show_object(x, z);
        }
    }
}
