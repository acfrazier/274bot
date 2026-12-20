//! Lazy decoding and resolution of wall, decor, ground-decor, object, and sprite models.

use crate::config::{Cache, CornerHeights};
use crate::core::world::{tile_at, World};
use crate::dash3d::wall::{Wall, WallModel2State};
use crate::dash3d::{ClientLocAnim, ClientObj, LocAnimStart, LocShape, SceneModel};
use crate::render::budget::{RenderBudget, RenderLimit, RenderResource};

use super::super::diagnostics::DebugList;

use super::super::RenderWorld;

fn wall_loc_id(wall: &Wall) -> i32 {
    (wall.typecode >> 14) & 0x7fff
}

fn wall_angle(wall: &Wall) -> i32 {
    (wall.typecode2 & 0xff) >> 6
}

fn wall_shape(wall: &Wall) -> i32 {
    wall.typecode2 & 0x1f
}

fn wall_heights(wall: &Wall) -> [i32; 4] {
    [wall.h_sw, wall.h_se, wall.h_ne, wall.h_nw]
}

fn wall_corners(wall: &Wall) -> CornerHeights {
    CornerHeights {
        sw: wall.h_sw,
        se: wall.h_se,
        ne: wall.h_ne,
        nw: wall.h_nw,
    }
}

fn state_heights(state: WallModel2State) -> [i32; 4] {
    [state.h_sw, state.h_se, state.h_ne, state.h_nw]
}

fn state_corners(state: WallModel2State) -> CornerHeights {
    CornerHeights {
        sw: state.h_sw,
        se: state.h_se,
        ne: state.h_ne,
        nw: state.h_nw,
    }
}

fn wall_anim(
    cache: &Cache,
    loc_id: i32,
    shape: i32,
    angle: i32,
    corners: CornerHeights,
    start: LocAnimStart,
) -> SceneModel {
    SceneModel::LocAnim(ClientLocAnim::new(
        cache, loc_id, shape, angle, corners, start,
    ))
}

fn resolve_wall_pair(
    cache: &Cache,
    wall: &Wall,
    loop_cycle: i32,
    cached_model2: Option<SceneModel>,
) -> Result<(Option<SceneModel>, Option<SceneModel>), RenderLimit> {
    if wall.anim_seq != -1 {
        if wall.anim_shape == LocShape::WALL_L {
            Ok(resolve_animated_l_wall(cache, wall, loop_cycle))
        } else {
            resolve_animated_wall(cache, wall, loop_cycle, cached_model2)
        }
    } else {
        resolve_static_wall(cache, wall, loop_cycle)
    }
}

fn resolve_animated_l_wall(
    cache: &Cache,
    wall: &Wall,
    loop_cycle: i32,
) -> (Option<SceneModel>, Option<SceneModel>) {
    let loc_id = wall_loc_id(wall);
    let corners = wall_corners(wall);
    let retained = retained_wall_model2(cache, wall, loc_id);
    let model1 = Some(wall_anim(
        cache,
        loc_id,
        2,
        wall.anim_angle + 4,
        corners,
        LocAnimStart {
            seq: wall.anim_seq,
            random_frame: false,
            loop_cycle,
        },
    ));
    let model2 = Some(retained.unwrap_or_else(|| {
        wall_anim(
            cache,
            loc_id,
            2,
            (wall.anim_angle + 1) & 0x3,
            corners,
            LocAnimStart {
                seq: wall.anim_seq,
                random_frame: false,
                loop_cycle,
            },
        )
    }));
    (model1, model2)
}

fn retained_wall_model2(cache: &Cache, wall: &Wall, loc_id: i32) -> Option<SceneModel> {
    let state = wall.wall_model2_state?;
    let sequence = state.sequence?;
    Some(wall_anim(
        cache,
        loc_id,
        2,
        state.angle,
        state_corners(state),
        LocAnimStart {
            seq: sequence,
            random_frame: false,
            loop_cycle: state.start_cycle,
        },
    ))
}

fn resolve_animated_wall(
    cache: &Cache,
    wall: &Wall,
    loop_cycle: i32,
    cached_model2: Option<SceneModel>,
) -> Result<(Option<SceneModel>, Option<SceneModel>), RenderLimit> {
    let model2 = animated_second_model(cache, wall, loop_cycle, cached_model2)?;
    let model1 = Some(wall_anim(
        cache,
        wall_loc_id(wall),
        wall.anim_shape,
        wall.anim_angle,
        wall_corners(wall),
        LocAnimStart {
            seq: wall.anim_seq,
            random_frame: false,
            loop_cycle,
        },
    ));
    Ok((model1, model2))
}

fn animated_second_model(
    cache: &Cache,
    wall: &Wall,
    loop_cycle: i32,
    cached_model2: Option<SceneModel>,
) -> Result<Option<SceneModel>, RenderLimit> {
    if let Some(model) = cached_model2 {
        return Ok(Some(model));
    }
    let loc_id = wall_loc_id(wall);
    let shape = wall_shape(wall);
    let angle = wall_angle(wall);
    let heights = wall_heights(wall);
    match wall.wall_model2_state {
        Some(state) => match state.sequence {
            Some(sequence) => Ok(Some(wall_anim(
                cache,
                loc_id,
                2,
                state.angle,
                state_corners(state),
                LocAnimStart {
                    seq: sequence,
                    random_frame: false,
                    loop_cycle: state.start_cycle,
                },
            ))),
            None => RenderWorld::decode_loc_model(
                loc_id,
                cache,
                2,
                state.angle,
                state_heights(state),
                loop_cycle,
            ),
        },
        None if shape == LocShape::WALL_L => {
            RenderWorld::decode_loc_model(loc_id, cache, 2, (angle + 1) & 0x3, heights, loop_cycle)
        }
        None => Ok(None),
    }
}

fn resolve_static_wall(
    cache: &Cache,
    wall: &Wall,
    loop_cycle: i32,
) -> Result<(Option<SceneModel>, Option<SceneModel>), RenderLimit> {
    let loc_id = wall_loc_id(wall);
    let shape = wall_shape(wall);
    let angle = wall_angle(wall);
    let heights = wall_heights(wall);
    match shape {
        LocShape::WALL_L => {
            let offset = (angle + 1) & 0x3;
            Ok((
                RenderWorld::decode_loc_model(loc_id, cache, 2, angle + 4, heights, loop_cycle)?,
                RenderWorld::decode_loc_model(loc_id, cache, 2, offset, heights, loop_cycle)?,
            ))
        }
        LocShape::WALL_STRAIGHT | LocShape::WALL_DIAGONAL_CORNER | LocShape::WALL_SQUARE_CORNER => {
            Ok((
                RenderWorld::decode_loc_model(loc_id, cache, shape, angle, heights, loop_cycle)?,
                None,
            ))
        }
        _ => Ok((None, None)),
    }
}

impl RenderWorld {
    /// Mirror of the `addLoc` model branches for one wall/decor/scenery
    /// slot: the base model, or a `ClientLocAnim` when the loc is
    /// animated. `heights` are the `[sw, se, ne, nw]` corner heights. An id
    /// outside the cache decodes nothing.
    pub(crate) fn decode_loc_model(
        loc_id: i32,
        cache: &Cache,
        shape: i32,
        angle: i32,
        heights: [i32; 4],
        loop_cycle: i32,
    ) -> Result<Option<SceneModel>, RenderLimit> {
        let [sw, se, ne, nw] = heights;
        let corners = CornerHeights { sw, se, ne, nw };
        Ok({
            let Some(loc) = Self::loc_at(cache, loc_id) else {
                return Ok(None);
            };
            if loc.anim == -1 && !cache.loc_has_morph(loc_id as usize) {
                let model = if let Some(budget) =
                    RenderBudget::current_resource(RenderResource::HeadModels)
                {
                    loc.try_get_model_shared_for_render(cache, shape, angle, corners, -1, &budget)?
                } else {
                    loc.get_model_shared(cache, shape, angle, corners, -1)
                };
                if crate::render_debug_enabled() {
                    if let Some(m) = &model {
                        if let (Some(rt), Some(fc)) = (&m.face_render_type, &m.face_colour) {
                            let textured = DebugList(
                                rt.iter()
                                    .enumerate()
                                    .filter(|&(_, &t)| (t & 0x3 == 2) || (t & 0x3 == 3))
                                    .map(|(f, &t)| (t & 0x3, fc.get(f).copied().unwrap_or(-1))),
                            );
                            eprintln!(
                                "[render] loc {loc_id} ({}) sharelight={} model textured={:?}",
                                loc.name, loc.sharelight, textured
                            );
                        }
                    }
                }
                model.map(SceneModel::Shared)
            } else {
                Some(SceneModel::LocAnim(ClientLocAnim::new(
                    cache,
                    loc_id,
                    shape,
                    angle,
                    corners,
                    LocAnimStart {
                        seq: loc.anim,
                        random_frame: true,
                        loop_cycle,
                    },
                )))
            }
        })
    }

    /// Resolve (and cache) every model the sim tile's typecodes decode to.
    /// The tests drive this to inspect the lazily-materialised models.
    pub fn resolve_tile(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        self.wall_models_mut(world, cache, loop_cycle, level, x, z)?;
        self.decor_model_mut(world, cache, loop_cycle, level, x, z)?;
        self.gd_model_mut(world, cache, loop_cycle, level, x, z)?;
        self.ensure_objs_resolved(world, level, x, z)?;
        Ok(())
    }

    pub(crate) fn resolve_wall_models(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        let Some(wall) = tile_at(&world.squares, level, x, z).and_then(|t| t.wall.as_deref())
        else {
            let slot = self.slot(world, level, x, z)?;
            slot.wall_model1 = None;
            slot.wall_model2 = None;
            slot.wall_model_key = None;
            return Ok(());
        };
        let wall_key = (wall.typecode, wall.typecode2, wall.model2_state());
        let cached_model2 = if wall.anim_seq != -1 && wall.anim_shape != LocShape::WALL_L {
            let slot = self.slot(world, level, x, z)?;
            if slot.wall_model_key == Some(wall_key) {
                slot.wall_model2.take()
            } else {
                None
            }
        } else {
            None
        };
        let (model1, model2) = resolve_wall_pair(cache, wall, loop_cycle, cached_model2)?;

        let slot = self.slot(world, level, x, z)?;
        slot.wall_model1 = model1;
        slot.wall_model2 = model2;
        slot.wall_model_key = Some(wall_key);
        Ok(())
    }

    pub(crate) fn resolve_decor_model(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        let Some(decor) = tile_at(&world.squares, level, x, z).and_then(|t| t.decor.as_deref())
        else {
            self.slot(world, level, x, z)?.decor_model = None;
            return Ok(());
        };
        let loc_id = (decor.typecode >> 14) & 0x7fff;
        let model = if decor.anim_seq != -1 {
            // LOC_ANIM: shape 4, angle 0; the [sic] NE-in-SE height
            // transpose was applied when the sim recorded the heights.
            Some(SceneModel::LocAnim(ClientLocAnim::new(
                cache,
                loc_id,
                4,
                0,
                CornerHeights {
                    sw: decor.h_sw,
                    se: decor.h_se,
                    ne: decor.h_ne,
                    nw: decor.h_nw,
                },
                LocAnimStart {
                    seq: decor.anim_seq,
                    random_frame: false,
                    loop_cycle,
                },
            )))
        } else {
            Self::decode_loc_model(
                loc_id,
                cache,
                4,
                0,
                [decor.h_sw, decor.h_se, decor.h_ne, decor.h_nw],
                loop_cycle,
            )?
        };
        self.slot(world, level, x, z)?.decor_model = model;
        Ok(())
    }

    pub(crate) fn resolve_gd_model(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        let Some(gd) = tile_at(&world.squares, level, x, z).and_then(|t| t.ground_decor.as_deref())
        else {
            self.slot(world, level, x, z)?.gd_model = None;
            return Ok(());
        };
        let loc_id = (gd.typecode >> 14) & 0x7fff;
        let info = gd.typecode2 & 0xff;
        let angle = info >> 6;
        let model = if gd.anim_seq != -1 {
            Some(SceneModel::LocAnim(ClientLocAnim::new(
                cache,
                loc_id,
                LocShape::GROUND_DECOR,
                gd.anim_angle,
                CornerHeights {
                    sw: gd.h_sw,
                    se: gd.h_se,
                    ne: gd.h_ne,
                    nw: gd.h_nw,
                },
                LocAnimStart {
                    seq: gd.anim_seq,
                    random_frame: false,
                    loop_cycle,
                },
            )))
        } else if let Some(loc) = Self::loc_at(cache, loc_id) {
            if loc.anim == -1 && !cache.loc_has_morph(loc_id as usize) {
                Self::decode_loc_model(
                    loc_id,
                    cache,
                    LocShape::GROUND_DECOR,
                    angle,
                    [gd.h_sw, gd.h_se, gd.h_ne, gd.h_nw],
                    loop_cycle,
                )?
            } else {
                // Java passes the placement angle for animated ground decor.
                Some(SceneModel::LocAnim(ClientLocAnim::new(
                    cache,
                    loc_id,
                    LocShape::GROUND_DECOR,
                    angle,
                    CornerHeights {
                        sw: gd.h_sw,
                        se: gd.h_se,
                        ne: gd.h_ne,
                        nw: gd.h_nw,
                    },
                    LocAnimStart {
                        seq: loc.anim,
                        random_frame: true,
                        loop_cycle,
                    },
                )))
            }
        } else {
            None
        };
        self.slot(world, level, x, z)?.gd_model = model;
        Ok(())
    }

    /// Materialise the ground-object stack's `ClientObj` models from the
    /// `(id, count)` descriptors `showObject` stored on the sim tile.
    pub(crate) fn ensure_objs_resolved(
        &mut self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        let tile = tile_at(&world.squares, level, x, z);
        let stamp = tile.map_or(0, |t| t.obj_model_stamp);
        if self.slot(world, level, x, z)?.obj_model_stamp == stamp {
            return Ok(());
        }
        let go = tile.and_then(|t| t.ground_object.as_deref());
        let bottom = go
            .and_then(|go| go.bottom)
            .map(|(id, count)| SceneModel::Obj(ClientObj::new(id, count)));
        let middle = go
            .and_then(|go| go.middle)
            .map(|(id, count)| SceneModel::Obj(ClientObj::new(id, count)));
        let top = go
            .and_then(|go| go.top)
            .map(|(id, count)| SceneModel::Obj(ClientObj::new(id, count)));
        let slot = self.slot(world, level, x, z)?;
        slot.obj_bottom = bottom;
        slot.obj_middle = middle;
        slot.obj_top = top;
        slot.obj_model_stamp = stamp;
        Ok(())
    }

    pub(crate) fn resolve_sprite(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        index: usize,
    ) -> Result<(), RenderLimit> {
        // Only scene sprites (bit 30) decode from a loc typecode; dynamic
        // sprites (players/npcs/projectiles/spot-anims) get their models
        // attached by the entity passes in `render/draw.rs`.
        let Some(sprite) = world.sprites.get(index).and_then(|s| s.as_ref()) else {
            return Ok(());
        };
        if (sprite.typecode >> 29) & 0x3 != 2 {
            return Ok(());
        }
        let loc_id = (sprite.typecode >> 14) & 0x7fff;
        if crate::render_debug_enabled() {
            let name = Self::loc_at(cache, loc_id)
                .map(|l| l.name.as_str())
                .unwrap_or("");
            eprintln!(
                "[sprite] loc {loc_id} ({name}) tiles ({},{})..({},{})",
                sprite.min_tile_x, sprite.min_tile_z, sprite.max_tile_x, sprite.max_tile_z
            );
        }
        let info = sprite.typecode2 & 0xff;
        let mut shape = info & 0x1f;
        if shape == LocShape::CENTREPIECE_DIAGONAL {
            shape = LocShape::CENTREPIECE_STRAIGHT;
        }
        let angle = info >> 6;
        let model = if sprite.anim_seq != -1 {
            Some(SceneModel::LocAnim(ClientLocAnim::new(
                cache,
                loc_id,
                sprite.anim_shape,
                sprite.anim_angle,
                CornerHeights {
                    sw: sprite.h_sw,
                    se: sprite.h_se,
                    ne: sprite.h_ne,
                    nw: sprite.h_nw,
                },
                LocAnimStart {
                    seq: sprite.anim_seq,
                    random_frame: false,
                    loop_cycle,
                },
            )))
        } else {
            Self::decode_loc_model(
                loc_id,
                cache,
                shape,
                angle,
                [sprite.h_sw, sprite.h_se, sprite.h_ne, sprite.h_nw],
                loop_cycle,
            )?
        };
        self.grow_sprite_arrays(index)?;
        self.sprite_models[index] = model;
        if self.sprite_stamps.len() <= index {
            self.sprite_stamps.resize(index + 1, i32::MIN);
        }
        self.sprite_stamps[index] = sprite.model_stamp;
        Ok(())
    }

    pub(crate) fn resolve_linked_wall(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        let Some(wall) = tile_at(&world.squares, level, x, z)
            .and_then(|t| t.linked_square.as_ref())
            .and_then(|ls| ls.wall.as_deref())
        else {
            return Ok(());
        };
        let loc_id = (wall.typecode >> 14) & 0x7fff;
        let info = wall.typecode2 & 0xff;
        let angle = info >> 6;
        let shape = info & 0x1f;
        let heights = [wall.h_sw, wall.h_se, wall.h_ne, wall.h_nw];
        let (model1, model2) = match shape {
            LocShape::WALL_L => {
                let offset = (angle + 1) & 0x3;
                (
                    Self::decode_loc_model(loc_id, cache, 2, angle + 4, heights, loop_cycle)?,
                    Self::decode_loc_model(loc_id, cache, 2, offset, heights, loop_cycle)?,
                )
            }
            LocShape::WALL_STRAIGHT
            | LocShape::WALL_DIAGONAL_CORNER
            | LocShape::WALL_SQUARE_CORNER => (
                Self::decode_loc_model(loc_id, cache, shape, angle, heights, loop_cycle)?,
                None,
            ),
            _ => (None, None),
        };
        let index = self.tile_index(world, level, x, z);
        self.grow_linked_models(index)?;
        let slot = self.linked_slot(index)?;
        slot.wall_model_stamp = 0;
        slot.wall_model1 = model1;
        slot.wall_model2 = model2;
        Ok(())
    }
}
