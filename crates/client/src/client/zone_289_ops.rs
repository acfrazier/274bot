use super::super::*;
use super::{shape_angle, tile, ZoneOperation};
use crate::dash3d::MapSpotAnimSpec;

impl ZoneOperation {
    pub(super) fn decode(id: i32, origin_x: i32, origin_z: i32, p: &mut Packet) -> Self {
        let pos = p.g1();
        let x = origin_x + ((pos >> 4) & 7);
        let z = origin_z + (pos & 7);
        match id {
            83 => decode_merge(x, z, p),
            106 => decode_loc_anim(x, z, p),
            87 => decode_projectile(x, z, p),
            233 => decode_map_anim(x, z, p),
            90 | 194 => decode_loc_change(id, x, z, p),
            60 | 176 | 71 | 117 | 91 => decode_object(id, x, z, p),
            _ => panic!("unknown enclosed zone operation {id}"),
        }
    }

    pub(super) fn validate(&self, c: &Client) {
        match *self {
            Self::ObjectAdd { id, .. } => {
                assert!((id as usize) < c.cache.objs.len(), "invalid zone object")
            }
            Self::Merge { id, .. } => {
                assert!((id as usize) < c.cache.locs.len(), "invalid merge loc")
            }
            Self::LocChange { id, .. } if id >= 0 => {
                assert!((id as usize) < c.cache.locs.len(), "invalid zone loc")
            }
            Self::LocAnim { seq, .. } => {
                assert!((seq as usize) < c.cache.seqs.len(), "invalid loc sequence")
            }
            Self::MapAnim { id, .. } | Self::Projectile { id, .. } => {
                assert!((id as usize) < c.cache.spots.len(), "invalid zone spotanim")
            }
            Self::AreaSound { id, .. } => {
                assert!((id as usize) < c.jagfx.delays.len(), "invalid area sound")
            }
            _ => {}
        }
    }

    pub(super) fn apply(self, c: &mut Client, publication: &mut R289Publication) {
        match self {
            op @ Self::Merge { .. } => op.apply_merge(c, publication),
            op @ Self::LocAnim { .. } => op.apply_loc_anim(c, publication),
            op @ Self::Projectile { .. } => op.apply_projectile(c, publication),
            op @ Self::MapAnim { .. } => op.apply_map_anim(c, publication),
            op @ Self::LocChange { .. } => op.apply_loc_change(c, publication),
            op @ Self::ObjectAdd { .. } => op.apply_object_add(c, publication),
            op @ Self::ObjectDelete { .. } => op.apply_object_delete(c, publication),
            op @ Self::ObjectCount { .. } => op.apply_object_count(c, publication),
            op @ Self::AreaSound { .. } => op.apply_area_sound(c, publication),
        }
    }

    fn apply_merge(self, c: &mut Client, publication: &mut R289Publication) {
        let params = match self {
            Self::Merge {
                x,
                z,
                shape,
                angle,
                id,
                t1,
                t2,
                pid,
                east,
                south,
                west,
                north,
            } => MergeParams {
                x,
                z,
                shape,
                angle,
                id,
                t1,
                t2,
                pid,
                east,
                south,
                west,
                north,
            },
            _ => unreachable!(),
        };
        publication.scene = true;
        apply_merge_params(c, publication, params);
    }

    fn apply_loc_anim(self, c: &mut Client, publication: &mut R289Publication) {
        let params = match self {
            Self::LocAnim {
                x,
                z,
                shape,
                angle,
                seq,
            } => LocAnimParams {
                x,
                z,
                shape,
                angle,
                seq,
            },
            _ => unreachable!(),
        };
        publication.scene = true;
        if !(0..103).contains(&params.x) || !(0..103).contains(&params.z) {
            return;
        }
        let level = c.minusedlevel;
        let h = &c.groundh[level as usize];
        let heights = CornerHeights {
            sw: h[params.x as usize][params.z as usize],
            se: h[params.x as usize + 1][params.z as usize],
            ne: h[params.x as usize + 1][params.z as usize + 1],
            nw: h[params.x as usize][params.z as usize + 1],
        };
        apply_loc_anim_layer(c, params, heights);
    }

    fn apply_projectile(self, c: &mut Client, publication: &mut R289Publication) {
        let params = match self {
            Self::Projectile {
                x,
                z,
                x2,
                z2,
                target,
                id,
                h1,
                h2,
                t1,
                t2,
                angle,
                startpos,
            } => ProjectileParams {
                x,
                z,
                x2,
                z2,
                target,
                id,
                h1,
                h2,
                t1,
                t2,
                angle,
                startpos,
            },
            _ => unreachable!(),
        };
        publication.scene = true;
        if !tile(params.x, params.z) || !tile(params.x2, params.z2) {
            return;
        }
        let (x, z, x2, z2) = (
            params.x * 128 + 64,
            params.z * 128 + 64,
            params.x2 * 128 + 64,
            params.z2 * 128 + 64,
        );
        let mut proj = ClientProj::new(
            params.id,
            c.minusedlevel,
            ProjLaunch {
                src_x: x,
                h1: get_av_h(&c.groundh, &c.mapl, x, z, c.minusedlevel) - params.h1,
                src_z: z,
                t1: params.t1 + c.loop_cycle,
                t2: params.t2 + c.loop_cycle,
                angle: params.angle,
                startpos: params.startpos,
                target: params.target,
                h2: params.h2,
            },
        );
        proj.set_target(
            x2 as f64,
            (get_av_h(&c.groundh, &c.mapl, x2, z2, c.minusedlevel) - params.h2) as f64,
            z2 as f64,
            params.t1 + c.loop_cycle,
        );
        proj.bind_seq(&c.cache);
        c.projectiles.push(proj);
    }

    fn apply_map_anim(self, c: &mut Client, publication: &mut R289Publication) {
        let Self::MapAnim {
            x,
            z,
            id,
            height,
            time,
        } = self
        else {
            unreachable!()
        };
        publication.scene = true;
        if !tile(x, z) {
            return;
        }
        let (x, z) = (x * 128 + 64, z * 128 + 64);
        c.spotanims.push(MapSpotAnim::new(MapSpotAnimSpec {
            id,
            level: c.minusedlevel,
            x,
            z,
            y: get_av_h(&c.groundh, &c.mapl, x, z, c.minusedlevel) - height,
            cycle: c.loop_cycle,
            delay: time,
        }));
    }

    fn apply_loc_change(self, c: &mut Client, publication: &mut R289Publication) {
        let Self::LocChange {
            x,
            z,
            id,
            shape,
            angle,
        } = self
        else {
            unreachable!()
        };
        publication.scene = true;
        if tile(x, z) {
            let slot = LocSlot {
                level: c.minusedlevel,
                layer: LOC_SHAPE_TO_LAYER[shape as usize],
                x,
                z,
            };
            c.loc_change_create(slot, id, shape, angle, 0, -1);
        }
    }

    fn apply_object_add(self, c: &mut Client, publication: &mut R289Publication) {
        let Self::ObjectAdd {
            x,
            z,
            id,
            count,
            receiver,
        } = self
        else {
            unreachable!()
        };
        publication.scene = true;
        if tile(x, z) && receiver != Some(c.self_slot) {
            c.ground_obj
                .get_or_insert(c.minusedlevel, x, z)
                .push(ClientObj::new(id, count));
            c.show_object(x, z);
        }
    }

    fn apply_object_delete(self, c: &mut Client, publication: &mut R289Publication) {
        let Self::ObjectDelete { x, z, id } = self else {
            unreachable!()
        };
        publication.scene = true;
        if !tile(x, z) {
            return;
        }
        if let Some(objs) = c.ground_obj.get_mut(c.minusedlevel, x, z) {
            let mut node = objs.head();
            while let Some(obj) = node {
                if obj.id == id {
                    objs.unlink_last();
                    break;
                }
                node = objs.next_node();
            }
            if objs.head().is_none() {
                c.ground_obj.set(c.minusedlevel, x, z, None);
            }
            c.show_object(x, z);
        }
    }

    fn apply_object_count(self, c: &mut Client, publication: &mut R289Publication) {
        let Self::ObjectCount {
            x,
            z,
            id,
            old,
            count,
        } = self
        else {
            unreachable!()
        };
        publication.scene = true;
        if !tile(x, z) {
            return;
        }
        if let Some(objs) = c.ground_obj.get_mut(c.minusedlevel, x, z) {
            let mut node = objs.head();
            while let Some(obj) = node {
                if obj.id == id && obj.count == old {
                    obj.count = count;
                    break;
                }
                node = objs.next_node();
            }
            c.show_object(x, z);
        }
    }

    fn apply_area_sound(self, c: &mut Client, _publication: &mut R289Publication) {
        let Self::AreaSound {
            x,
            z,
            id,
            radius,
            loops,
        } = self
        else {
            unreachable!()
        };
        let in_range = c.local_player.as_ref().is_some_and(|p| {
            (x - radius..=x + radius).contains(&p.route_x[0])
                && (z - radius..=z + radius).contains(&p.route_z[0])
        });
        if in_range && c.wave_enabled && !c.config.lowmem && (0..50).contains(&c.wave_count) {
            let index = c.wave_count as usize;
            c.wave_ids[index] = id;
            c.wave_loops[index] = loops;
            c.wave_delay[index] = c.jagfx.delays.get(id as usize).copied().unwrap_or(0);
            c.wave_count += 1;
        }
    }
}

struct MergeParams {
    x: i32,
    z: i32,
    shape: i32,
    angle: i32,
    id: i32,
    t1: i32,
    t2: i32,
    pid: i32,
    east: i32,
    south: i32,
    west: i32,
    north: i32,
}

struct MergeModel {
    model: Model,
    width: i32,
    length: i32,
    slot: LocSlot,
}

struct LocAnimParams {
    x: i32,
    z: i32,
    shape: i32,
    angle: i32,
    seq: i32,
}

struct ProjectileParams {
    x: i32,
    z: i32,
    x2: i32,
    z2: i32,
    target: i32,
    id: i32,
    h1: i32,
    h2: i32,
    t1: i32,
    t2: i32,
    angle: i32,
    startpos: i32,
}

fn decode_merge(x: i32, z: i32, p: &mut Packet) -> ZoneOperation {
    let (shape, angle) = shape_angle(p);
    let op = ZoneOperation::Merge {
        x,
        z,
        shape,
        angle,
        id: p.g2(),
        t1: p.g2(),
        t2: p.g2(),
        pid: p.g2(),
        east: p.g1b(),
        south: p.g1b(),
        west: p.g1b(),
        north: p.g1b(),
    };
    if let ZoneOperation::Merge { pid, .. } = op {
        assert!(pid < 2048, "invalid merge player slot");
    }
    assert!(tile(x, z), "invalid merge tile");
    op
}

fn decode_loc_anim(x: i32, z: i32, p: &mut Packet) -> ZoneOperation {
    let (shape, angle) = shape_angle(p);
    ZoneOperation::LocAnim {
        x,
        z,
        shape,
        angle,
        seq: p.g2(),
    }
}

fn decode_projectile(x: i32, z: i32, p: &mut Packet) -> ZoneOperation {
    ZoneOperation::Projectile {
        x,
        z,
        x2: x + p.g1b(),
        z2: z + p.g1b(),
        target: p.g2b(),
        id: p.g2(),
        h1: p.g1() * 4,
        h2: p.g1() * 4,
        t1: p.g2(),
        t2: p.g2(),
        angle: p.g1(),
        startpos: p.g1(),
    }
}

fn decode_map_anim(x: i32, z: i32, p: &mut Packet) -> ZoneOperation {
    ZoneOperation::MapAnim {
        x,
        z,
        id: p.g2(),
        height: p.g1(),
        time: p.g2(),
    }
}

fn decode_loc_change(id: i32, x: i32, z: i32, p: &mut Packet) -> ZoneOperation {
    let (shape, angle) = shape_angle(p);
    ZoneOperation::LocChange {
        x,
        z,
        shape,
        angle,
        id: if id == 194 { -1 } else { p.g2() },
    }
}

fn decode_object(id: i32, x: i32, z: i32, p: &mut Packet) -> ZoneOperation {
    match id {
        60 | 176 => ZoneOperation::ObjectAdd {
            x,
            z,
            id: p.g2(),
            count: p.g2(),
            receiver: (id == 176).then(|| p.g2()),
        },
        71 => ZoneOperation::ObjectDelete {
            x,
            z,
            id: p.g2() & 32767,
        },
        117 => ZoneOperation::ObjectCount {
            x,
            z,
            id: p.g2() & 32767,
            old: p.g2(),
            count: p.g2(),
        },
        91 => {
            let id = p.g2();
            let info = p.g1();
            ZoneOperation::AreaSound {
                x,
                z,
                id,
                radius: (info >> 4) & 15,
                loops: info & 7,
            }
        }
        _ => unreachable!(),
    }
}

fn merge_player(c: &Client, pid: i32) -> Option<&ClientPlayer> {
    if pid == c.self_slot {
        c.local_player.as_ref()
    } else {
        c.players.get(pid as usize).and_then(|p| p.as_deref())
    }
}

fn merge_player_mut(c: &mut Client, pid: i32) -> Option<&mut ClientPlayer> {
    if pid == c.self_slot {
        c.local_player.as_mut()
    } else {
        c.players
            .get_mut(pid as usize)
            .and_then(|p| p.as_deref_mut())
    }
}

fn prepare_merge(c: &Client, params: &MergeParams) -> Option<MergeModel> {
    merge_player(c, params.pid)?;
    let level = c.minusedlevel;
    let h = &c.groundh[level as usize];
    let loc = c.cache.loc(params.id as usize);
    let model = loc.get_model(
        &c.cache,
        params.shape,
        params.angle,
        CornerHeights {
            sw: h[params.x as usize][params.z as usize],
            se: h[params.x as usize + 1][params.z as usize],
            ne: h[params.x as usize + 1][params.z as usize + 1],
            nw: h[params.x as usize][params.z as usize + 1],
        },
        -1,
    )?;
    let (width, length) = if params.angle == 1 || params.angle == 3 {
        (loc.length, loc.width)
    } else {
        (loc.width, loc.length)
    };
    let slot = LocSlot {
        level,
        layer: LOC_SHAPE_TO_LAYER[params.shape as usize],
        x: params.x,
        z: params.z,
    };
    Some(MergeModel {
        model,
        width,
        length,
        slot,
    })
}

fn apply_merge_params(c: &mut Client, publication: &mut R289Publication, params: MergeParams) {
    let Some(model) = prepare_merge(c, &params) else {
        return;
    };
    c.loc_change_create(model.slot, -1, 0, 0, params.t1 + 1, params.t2 + 1);
    update_merge_player(c, &params, model);
    publication.player = true;
}

fn update_merge_player(c: &mut Client, params: &MergeParams, model: MergeModel) {
    let loop_cycle = c.loop_cycle;
    let minusedlevel = c.minusedlevel;
    let offset_x = params.x * 128 + model.width * 64;
    let offset_z = params.z * 128 + model.length * 64;
    let offset_y = get_av_h(&c.groundh, &c.mapl, offset_x, offset_z, minusedlevel);
    let player =
        merge_player_mut(c, params.pid).expect("merge target player was checked present above");
    player.loc_start_cycle = params.t1 + loop_cycle;
    player.loc_stop_cycle = params.t2 + loop_cycle;
    player.loc_model = Some(Box::new(model.model.into()));
    player.loc_offset_x = offset_x;
    player.loc_offset_z = offset_z;
    player.loc_offset_y = offset_y;
    player.min_tile_x = params.x + params.east.min(params.west);
    player.max_tile_x = params.x + params.east.max(params.west);
    player.min_tile_z = params.z + params.south.min(params.north);
    player.max_tile_z = params.z + params.south.max(params.north);
}

fn apply_loc_anim_layer(c: &mut Client, params: LocAnimParams, heights: CornerHeights) {
    match LOC_SHAPE_TO_LAYER[params.shape as usize] {
        LocLayer::WALL => apply_loc_anim_wall(c, params, heights),
        LocLayer::WALL_DECOR => apply_loc_anim_wall_decor(c, params, heights),
        LocLayer::GROUND => apply_loc_anim_ground(c, params, heights),
        LocLayer::GROUND_DECOR => apply_loc_anim_ground_decor(c, params, heights),
        _ => unreachable!(),
    }
}

fn apply_loc_anim_wall(c: &mut Client, params: LocAnimParams, heights: CornerHeights) {
    c.animate_wall(
        params.x,
        params.z,
        params.shape,
        params.angle,
        params.seq,
        (heights.sw, heights.se, heights.ne, heights.nw),
    );
}

fn apply_loc_anim_wall_decor(c: &mut Client, params: LocAnimParams, heights: CornerHeights) {
    let level = c.minusedlevel;
    if let Some(w) = c
        .world
        .as_deref_mut()
        .and_then(|w| w.get_decor_mut(level, params.x, params.z))
    {
        w.anim_seq = params.seq;
        w.anim_shape = 4;
        w.anim_angle = 0;
        w.h_sw = heights.sw;
        w.h_se = heights.se;
        w.h_ne = heights.ne;
        w.h_nw = heights.nw;
        if let Some(w) = c.world.as_deref_mut() {
            w.bump_loc_stamp(level, params.x, params.z, LocLayer::WALL_DECOR);
        }
    }
}

fn apply_loc_anim_ground(c: &mut Client, params: LocAnimParams, heights: CornerHeights) {
    let level = c.minusedlevel;
    if let Some(w) = c
        .world
        .as_deref_mut()
        .and_then(|w| w.get_scene_mut(level, params.x, params.z))
    {
        w.anim_seq = params.seq;
        w.anim_shape = if params.shape == 11 { 10 } else { params.shape };
        w.anim_angle = params.angle;
        w.h_sw = heights.sw;
        w.h_se = heights.se;
        w.h_ne = heights.ne;
        w.h_nw = heights.nw;
        w.model_stamp = w.model_stamp.wrapping_add(1);
    }
}

fn apply_loc_anim_ground_decor(c: &mut Client, params: LocAnimParams, heights: CornerHeights) {
    let level = c.minusedlevel;
    if let Some(w) = c
        .world
        .as_deref_mut()
        .and_then(|w| w.get_gd_mut(level, params.x, params.z))
    {
        w.anim_seq = params.seq;
        w.anim_shape = 22;
        w.anim_angle = params.angle;
        w.h_sw = heights.sw;
        w.h_se = heights.se;
        w.h_ne = heights.ne;
        w.h_nw = heights.nw;
        if let Some(w) = c.world.as_deref_mut() {
            w.bump_loc_stamp(level, params.x, params.z, LocLayer::GROUND_DECOR);
        }
    }
}
