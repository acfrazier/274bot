use super::super::*;
use super::{copy_text, item_def_view, local_world_tile, track};
use client::config::LocType;
use client::dash3d::MapFlag;
pub(in crate::snapshot) use loc_rows::LocRows;
use placement::projected_placement;
pub(in crate::snapshot) use projection::ProjectionDefCache;
use projection::{projection_loc_view, ProjectionLocSource};

mod loc_rows;
mod placement;
mod projection;

impl GameSnapshot {
    fn loc_bits(&self, client: &Client) -> (u64, u64) {
        self.loc_bits_prelude
            .unwrap_or_else(|| loc_dirty_bits(client))
    }

    fn publish_scene_from_client(&mut self, client: &Client) {
        self.projection_scene_wanted = self.projection_locs_wanted;
        if !client.ingame || client.scene_state != 2 {
            self.scene = SceneView::default();
            self.projection_scene = ProjectionSceneView::default();
            self.projection_def_cache = None;
            self.projection_locs_built = false;
            return;
        }
        let prev_locs = std::mem::take(&mut self.projection_scene.locs);
        self.projection_scene = if self.projection_locs_wanted {
            let mut view = Self::projection_scene_view(client).unwrap_or_default();
            if view.available {
                view.locs = prev_locs;
            } else {
                self.projection_def_cache = None;
            }
            view
        } else {
            self.projection_def_cache = None;
            ProjectionSceneView::default()
        };
        self.projection_locs_built = false;
        let level = client.minusedlevel;
        match client.collision.get(level as usize) {
            Some(cmap) => {
                self.scene = SceneView {
                    available: true,
                    base_x: client.map_build_base_x,
                    base_z: client.map_build_base_z,
                    level,
                    width: cmap.size_x,
                    height: cmap.size_z,
                    collision_flags: CollisionFlags::Shared(cmap.clone()),
                };
            }
            None => {
                self.scene = SceneView {
                    available: false,
                    base_x: client.map_build_base_x,
                    base_z: client.map_build_base_z,
                    level,
                    ..SceneView::default()
                };
            }
        }
    }

    fn projection_scene_view(client: &Client) -> Option<ProjectionSceneView> {
        let level = client.minusedlevel;
        if !(0..=3).contains(&level) {
            return None;
        }
        let heights = plane_heights(client.groundh.get(level as usize)?)?;
        let mut heights_above = Vec::new();
        if level < 3 {
            heights_above.reserve(105 * 105);
            heights_above.extend(plane_heights(client.groundh.get((level + 1) as usize)?)?);
        }
        let link_map = client.mapl.get(1)?;
        let mut link_below = Vec::with_capacity(104 * 104);
        for x in 0..104 {
            let row = link_map.get(x)?;
            for z in 0..104 {
                let flags = *row.get(z)?;
                link_below.push(u8::from(flags & (MapFlag::LINK_BELOW as u8) != 0));
            }
        }
        Some(ProjectionSceneView {
            available: true,
            level,
            camera_x: client.cam_x,
            camera_y: client.cam_y,
            camera_z: client.cam_z,
            sin_pitch: client::graphics::Pix3D::sin_table()[(client.cam_pitch & 0x7ff) as usize],
            cos_pitch: client::graphics::Pix3D::cos_table()[(client.cam_pitch & 0x7ff) as usize],
            sin_yaw: client::graphics::Pix3D::sin_table()[(client.cam_yaw & 0x7ff) as usize],
            cos_yaw: client::graphics::Pix3D::cos_table()[(client.cam_yaw & 0x7ff) as usize],
            heights: heights.into(),
            heights_above: heights_above.into(),
            link_below: link_below.into(),
            locs: std::sync::Arc::from([]),
        })
    }

    /// Scene-family rebuild: `ingame` + `scene_state`, always fresh —
    /// these flip locally (`check_scene` sets `scene_state = 2` on the SIM
    /// loop with no gen bump), so a gen-gated copy would pin the snapshot
    /// in a stale "loading" state. The `SceneView` (build base, level and
    /// the collision grid) only changes on a world build, so it rebuilds
    /// when the scene gen moves. A session reset clears the host-owned grid,
    /// though response-15 reconnect retains the client's current map; once
    /// that client is scene-ready, materialize the missing host view exactly
    /// once without inventing a generation move. The return value still
    /// tracks the gen for the harness's dirty/tick semantics.
    pub(in crate::snapshot) fn rebuild_scene(&mut self, client: &Client) -> bool {
        let moved = track(client.gens.scene, &mut self.gens.scene);
        if !client.ingame {
            self.last_scene_rebuild_tick = None;
        } else if self.last_scene_rebuild_tick.is_none()
            || (client.scene_state == 1 && self.scene_state != 1)
            || (self.scene.available
                && (self.scene.base_x != client.map_build_base_x
                    || self.scene.base_z != client.map_build_base_z
                    || self.scene.level != client.minusedlevel))
        {
            self.last_scene_rebuild_tick = Some(self.tick);
        }
        self.ingame = client.ingame;
        self.scene_state = client.scene_state;
        self.attached = client.stream.is_some();
        let (stamp, static_gen) = self.loc_bits(client);
        let publishable = client.ingame && client.scene_state == 2;
        if !publishable {
            if self.scene.available || !self.scene.collision_flags.is_empty() {
                self.scene = SceneView::default();
            }
            return moved;
        }
        let loc_dirty = stamp != self.loc_model_stamp || static_gen != self.loc_static_gen;
        let identity_stale = !self.scene.available
            || self.scene.level != client.minusedlevel
            || self.scene.base_x != client.map_build_base_x
            || self.scene.base_z != client.map_build_base_z;
        let projection_stale = self.projection_locs_wanted != self.projection_scene_wanted;
        if moved || loc_dirty || identity_stale || projection_stale {
            self.publish_scene_from_client(client);
        }
        moved
    }

    /// Loc-family rebuild: sweep the scene's four loc layers at
    /// `minusedlevel` (locs sit on scene tiles, so the world tile is
    /// `base + scene` with no pixel conversion). Gated on the scene gen,
    /// the client's loc-change generation and its region build generation
    /// — typecodes can change after the observer already consumed that gen
    /// (map restamp, a door multiloc, or a queued LOC_DEL/add applied
    /// without another packet), so a gen-only gate leaves nav reading the
    /// previous build's door or flax.
    pub(in crate::snapshot) fn rebuild_loc(&mut self, client: &Client) -> bool {
        let moved = track(client.gens.scene, &mut self.loc_gen);
        let morph_changed = client.revision() == client::io::ClientRevision::R377
            && track(client.gens.varp, &mut self.loc_varp_gen);
        let standalone = self.loc_bits_prelude.is_none();
        let (stamp, static_gen) = self.loc_bits(client);
        let projection_state_dirty = self.projection_locs_wanted != self.projection_locs_built;
        if !moved
            && !morph_changed
            && stamp == self.loc_model_stamp
            && static_gen == self.loc_static_gen
            && !projection_state_dirty
        {
            return false;
        }
        let dirty = moved
            || morph_changed
            || stamp != self.loc_model_stamp
            || static_gen != self.loc_static_gen;
        self.loc_model_stamp = stamp;
        self.loc_static_gen = static_gen;
        if standalone && client.ingame && client.scene_state == 2 {
            self.publish_scene_from_client(client);
        }
        self.publish_loc_rows(client);
        self.rebuild_projection_locs(client);
        dirty
    }

    /// Rebuild the projection loc rows. Names and model extents come from
    /// the per-scene definition cache, and an unchanged row list keeps the
    /// published `Arc`.
    fn rebuild_projection_locs(&mut self, client: &Client) {
        if !(self.projection_scene.available && self.projection_locs_wanted) {
            if !self.projection_scene.locs.is_empty() {
                self.projection_scene.locs = std::sync::Arc::from([]);
            }
            self.projection_def_cache = None;
            self.projection_locs_built = self.projection_locs_wanted;
            return;
        }
        let defs = self.projection_def_cache.get_or_insert_with(Box::default);
        defs.enter_scene((
            client.cache.locs.as_ptr() as usize,
            client.map_build_base_x,
            client.map_build_base_z,
        ));
        let mut locs = Vec::with_capacity(self.projection_scene.locs.len());
        let cache = &client.cache;
        for level in 0..4 {
            client.for_each_loc_on_level(level, |sx, sz, layer, word| {
                let (pos, extent) = projected_placement(client, level, (sx, sz), layer, word);
                locs.push(projection_loc_view(
                    defs,
                    ProjectionLocSource {
                        cache,
                        word: LocWord {
                            typecode: word.typecode,
                            info: i32::from(word.info),
                        },
                        layer: api_layer(layer),
                        level,
                        pos,
                        extent,
                    },
                ));
            });
        }
        if *self.projection_scene.locs != *locs {
            self.projection_scene.locs = locs.into();
        }
        self.projection_locs_built = self.projection_locs_wanted && self.projection_scene.available;
    }

    /// Ground-item rebuild: iterate each `ground_obj` list at
    /// `minusedlevel` into a `GroundItemView` (obj definition, stack
    /// count, ground ops). The `LinkList`'s shared `for_each` iterator
    /// needs no mutable cursor. Gated on the scene gen — object packets
    /// bump it.
    pub(in crate::snapshot) fn rebuild_ground_items(&mut self, client: &Client) -> bool {
        if !track(client.gens.scene, &mut self.ground_item_gen) {
            return false;
        }
        let base = (client.map_build_base_x, client.map_build_base_z);
        let level = client.minusedlevel;
        let local_tile = local_world_tile(client);
        self.ground_item.clear();
        for (x, z) in client.ground_obj.tiles_on_level(level) {
            {
                let Some(list) = client.ground_obj.get(level, x, z) else {
                    continue;
                };
                let tile = WorldTile {
                    x: base.0 + x,
                    z: base.1 + z,
                    level,
                };
                let distance = local_tile
                    .map(|(lx, lz)| tile.chebyshev_xz(WorldTile::new(lx, lz, tile.level)))
                    .unwrap_or(0);
                list.for_each(|obj| {
                    self.ground_item.push(GroundItemView {
                        def: item_def_view(&client.cache, obj.id),
                        count: obj.count,
                        actions: ground_ops(&client.cache, obj.id),
                        tile,
                        distance,
                    });
                });
            }
        }
        true
    }

    /// World-state rebuild: the client's world scalars. Cheap reads copy
    /// every rebuild (like the scene status), so counts stay fresh between
    /// world-gen bumps; the return value tracks the gen for the harness.
    pub(in crate::snapshot) fn rebuild_world(&mut self, client: &Client) -> bool {
        let moved = track(client.gens.world, &mut self.gens.world);
        self.world = WorldStateView {
            map_base_x: client.map_build_base_x,
            map_base_z: client.map_build_base_z,
            level: client.minusedlevel,
            members: client.members_account != 0,
            multi_combat: client.in_multizone != 0,
            player_count: client.player_count,
            npc_count: client.npc_count,
            cycle: client.loop_cycle,
        };
        moved
    }

    /// Camera rebuild: the follow-camera eye, the orbit target and the
    /// cinematic flag. The follow camera eases every frame with no packet,
    /// so the cheap fields copy every rebuild; the return value tracks the
    /// gen.
    pub(in crate::snapshot) fn rebuild_camera(&mut self, client: &Client) -> bool {
        let moved = track(client.gens.camera, &mut self.gens.camera);
        self.camera = CameraView {
            x: client.cam_x,
            y: client.cam_y,
            z: client.cam_z,
            pitch: client.cam_pitch,
            yaw: client.cam_yaw,
            orbit_pitch: client.orbit_camera_pitch,
            orbit_yaw: client.orbit_camera_yaw,
            cinematic: client.cinema_cam,
        };
        if self.projection_scene.available {
            self.projection_scene.camera_x = client.cam_x;
            self.projection_scene.camera_y = client.cam_y;
            self.projection_scene.camera_z = client.cam_z;
            self.projection_scene.sin_pitch =
                ::client::graphics::Pix3D::sin_table()[(client.cam_pitch & 0x7ff) as usize];
            self.projection_scene.cos_pitch =
                ::client::graphics::Pix3D::cos_table()[(client.cam_pitch & 0x7ff) as usize];
            self.projection_scene.sin_yaw =
                ::client::graphics::Pix3D::sin_table()[(client.cam_yaw & 0x7ff) as usize];
            self.projection_scene.cos_yaw =
                ::client::graphics::Pix3D::cos_table()[(client.cam_yaw & 0x7ff) as usize];
        }
        moved
    }

    /// Map-flag rebuild: the minimap destination flag, `Some` only while
    /// it is set. The flag flips on minimap clicks with no packet, so the
    /// view copies every rebuild; the return value tracks the gen.
    pub(in crate::snapshot) fn rebuild_map_flag(&mut self, client: &Client) -> bool {
        let moved = track(client.gens.map_flag, &mut self.gens.map_flag);
        self.map_flag = (client.minimap_flag_x != 0).then_some(MapFlagView {
            lx: client.minimap_flag_x,
            lz: client.minimap_flag_z,
        });
        moved
    }
}

/// The packed typecode and info words one loc layer reads.
#[derive(Clone, Copy)]
struct LocWord {
    typecode: i32,
    info: i32,
}

/// A square's offset inside the 104x104 scene.
#[derive(Clone, Copy)]
struct SceneSquare {
    sx: i32,
    sz: i32,
}

/// A loc row's scene-local anchor.
#[derive(Clone, Copy)]
struct ScenePos {
    scene_x: i32,
    scene_z: i32,
}

/// The tile bounds, wall angle and corner heights a projected loc spans.
#[derive(Clone, Copy)]
struct LocExtent {
    tiles: (i32, i32, i32, i32),
    wall_angle: Option<i32>,
    heights: [i32; 4],
}

/// Borrowed decode context for one placed loc layer.
#[derive(Clone, Copy)]
struct LocViewRequest<'a> {
    word: LocWord,
    layer: LocLayer,
    base: (i32, i32),
    level: i32,
    square: SceneSquare,
    local_tile: Option<(i32, i32)>,
    client: &'a Client,
}

/// One `LocView` from a placed layer: decode the loc id and the
/// shape/angle info byte, then resolve the definition from the loc table.
/// An unloaded loc id reads the `LocType` defaults (the m8aq `LocType.list`
/// dummy type). `reuse` is the row it replaces; its text buffers are kept.
fn loc_view(request: LocViewRequest<'_>, reuse: Option<&mut LocView>) -> LocView {
    let id = (request.word.typecode >> 14) & 0x7fff;
    let shape = request.word.info & 0x1f;
    let angle = (request.word.info >> 6) & 0x3;
    let x = request.base.0 + request.square.sx;
    let z = request.base.1 + request.square.sz;
    let base_loc = request.client.cache.locs.get(id as usize);
    let display_loc = if request.client.revision() == client::io::ClientRevision::R377 {
        request
            .client
            .cache
            .resolve_loc(id as usize, &request.client.var)
    } else {
        base_loc
    };
    let (name, description, actions) = loc_texts(display_loc, reuse);
    let placement = loc_placement(base_loc);
    LocView {
        typecode: request.word.typecode,
        info: request.word.info,
        id,
        name,
        description,
        actions,
        tile: WorldTile {
            x,
            z,
            level: request.level,
        },
        distance: request
            .local_tile
            .map(|(lx, lz)| {
                WorldTile::new(x, z, request.level).chebyshev_xz(WorldTile::new(
                    lx,
                    lz,
                    request.level,
                ))
            })
            .unwrap_or(0),
        layer: request.layer,
        shape,
        angle,
        width: placement.width,
        length: placement.length,
        footprint_width: if angle == 1 || angle == 3 {
            placement.length
        } else {
            placement.width
        },
        footprint_length: if angle == 1 || angle == 3 {
            placement.width
        } else {
            placement.length
        },
        block_walk: placement.block_walk,
        block_range: placement.block_range,
        active: placement.active,
        animation: placement.animation,
        map_function: placement.map_function,
        map_scene: placement.map_scene,
        force_approach: placement.force_approach,
    }
}

/// The loc's published name, description and menu ops, written into the
/// buffers of the row they replace.
fn loc_texts(
    loc: Option<&LocType>,
    reuse: Option<&mut LocView>,
) -> (Option<String>, Option<String>, Vec<Option<String>>) {
    let (mut name, mut description, mut actions) = reuse.map_or_else(Default::default, |row| {
        (
            std::mem::take(&mut row.name),
            std::mem::take(&mut row.description),
            std::mem::take(&mut row.actions),
        )
    });
    copy_text(&mut name, loc.map(|loc| loc.name.as_str()).filter(has_text));
    copy_text(
        &mut description,
        loc.map(|loc| loc.desc.as_str()).filter(has_text),
    );
    loc.map_or(&[][..], |loc| &loc.op).clone_into(&mut actions);
    (name, description, actions)
}

fn has_text(text: &&str) -> bool {
    !text.is_empty()
}

/// The snapshot layer of a client `LocLayer` constant.
fn api_layer(layer: i32) -> LocLayer {
    match layer {
        client::dash3d::LocLayer::WALL => LocLayer::Wall,
        client::dash3d::LocLayer::WALL_DECOR => LocLayer::WallDecoration,
        client::dash3d::LocLayer::GROUND => LocLayer::Ground,
        _ => LocLayer::GroundDecoration,
    }
}

/// The collision/animation fields one loc's definition contributes; an
/// unloaded id reads the m8aq `LocType.list` defaults.
struct LocPlacement {
    width: i32,
    length: i32,
    block_walk: bool,
    block_range: bool,
    active: bool,
    animation: i32,
    map_function: i32,
    map_scene: i32,
    force_approach: i32,
}

fn loc_placement(loc: Option<&LocType>) -> LocPlacement {
    match loc {
        Some(loc) => LocPlacement {
            width: loc.width,
            length: loc.length,
            block_walk: loc.blockwalk,
            block_range: loc.blockrange,
            active: loc.active,
            animation: loc.anim,
            map_function: loc.mapfunction,
            map_scene: loc.mapscene,
            force_approach: loc.forceapproach,
        },
        None => LocPlacement {
            width: 1,
            length: 1,
            block_walk: true,
            block_range: true,
            active: false,
            animation: -1,
            map_function: -1,
            map_scene: -1,
            force_approach: 0,
        },
    }
}

/// Cheap dirty bits for loc rebuilds: the client's loc-change generation
/// (every applied LOC_ADD_CHANGE/LOC_DEL, folded with the current level)
/// and its region build generation (every map build and logout). Two
/// integer reads; no tile walk.
pub(in crate::snapshot) fn loc_dirty_bits(client: &Client) -> (u64, u64) {
    (
        client
            .loc_generation()
            .wrapping_add((client.minusedlevel as u64) << 56),
        client.region_build_generation(),
    )
}

/// `loc_dirty_bits` of a client that never built a scene.
pub(in crate::snapshot) const fn empty_loc_model_stamp() -> u64 {
    0
}

/// The ground menu ops for an obj: the type's `op` table padded to five
/// slots with a `Take` default filling an empty third (m8aq `groundOps`).
fn ground_ops(cache: &Cache, id: i32) -> Vec<Option<String>> {
    let mut ops = cache
        .objs
        .get(id as usize)
        .map(|o| o.op.to_vec())
        .unwrap_or_else(|| vec![None; 5]);
    if ops.len() < 3 {
        ops.resize(3, None);
    }
    if ops[2].is_none() {
        ops[2] = Some("Take".into());
    }
    ops
}

/// One plane's flattened 105x105 height grid; `None` when the plane's map
/// is missing or a row is short.
fn plane_heights(ground: &[Vec<i32>]) -> Option<Vec<i32>> {
    let mut heights = Vec::with_capacity(105 * 105);
    for x in 0..=104 {
        let row = ground.get(x)?;
        for z in 0..=104 {
            heights.push(*row.get(z)?);
        }
    }
    Some(heights)
}
