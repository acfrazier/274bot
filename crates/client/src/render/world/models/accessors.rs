//! Model accessors and setters for resolved scene models.

use crate::config::Cache;
use crate::core::world::{tile_at, World};
use crate::dash3d::{model::RenderModel, LocLayer, SceneModel};
use crate::render::budget::RenderLimit;

use super::super::types::{ModelContext, ObjModelSlots, PlacedLocModel};
use super::super::RenderWorld;

struct LocModelArgs<'a> {
    world: &'a World,
    cache: &'a Cache,
    loop_cycle: i32,
    varps: &'a [i32],
    level: i32,
    tile_x: i32,
    tile_z: i32,
    loc_id: i32,
}

impl RenderWorld {
    /// The resolved wall models of a tile (resolving from the sim typecodes
    /// on first draw, re-resolving when the wall layer's stamp changes).
    /// Each loc layer refreshes alone, retaining its neighbours' light.
    pub(crate) fn wall_models_mut(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(&mut Option<SceneModel>, &mut Option<SceneModel>), RenderLimit> {
        let stamp = world.loc_model_stamp(level, x, z, LocLayer::WALL);
        if self.slot(world, level, x, z)?.wall_model_stamp != stamp {
            self.resolve_wall_models(world, cache, loop_cycle, level, x, z)?;
            self.slot(world, level, x, z)?.wall_model_stamp = stamp;
        }
        let slot = self.slot(world, level, x, z)?;
        Ok((&mut slot.wall_model1, &mut slot.wall_model2))
    }

    pub(crate) fn decor_model_mut(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<&mut Option<SceneModel>, RenderLimit> {
        let stamp = world.loc_model_stamp(level, x, z, LocLayer::WALL_DECOR);
        if self.slot(world, level, x, z)?.decor_model_stamp != stamp {
            self.resolve_decor_model(world, cache, loop_cycle, level, x, z)?;
            self.slot(world, level, x, z)?.decor_model_stamp = stamp;
        }
        Ok(&mut self.slot(world, level, x, z)?.decor_model)
    }

    pub(crate) fn gd_model_mut(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<&mut Option<SceneModel>, RenderLimit> {
        let stamp = world.loc_model_stamp(level, x, z, LocLayer::GROUND_DECOR);
        if self.slot(world, level, x, z)?.gd_model_stamp != stamp {
            self.resolve_gd_model(world, cache, loop_cycle, level, x, z)?;
            self.slot(world, level, x, z)?.gd_model_stamp = stamp;
        }
        Ok(&mut self.slot(world, level, x, z)?.gd_model)
    }

    /// The live loc model at scene tile (`tile_x`, `tile_z`) whose loc id
    /// is `loc_id` — the nav-debug hull target. Resolves the
    /// wall/decor/ground-decor slot *or* the tile's grounded scene loc
    /// (the entity-2 sprites `add_scenery` places, typical type-10
    /// scenery) exactly like the draw pass (Task 3b cache) and returns the
    /// placement scene position, the render yaw index and a copy of the
    /// current temp model. Reads the AABB only; the loc's
    /// `use_aabb_mouse_check` flag is never touched, so hull paint cannot
    /// change loc picking. `models.varps` are the live location selectors
    /// (empty for a client without varps).
    fn loc_wall_model_at(
        &mut self,
        args: LocModelArgs<'_>,
    ) -> Result<Option<PlacedLocModel>, RenderLimit> {
        let LocModelArgs {
            world,
            cache,
            loop_cycle,
            varps,
            level,
            tile_x,
            tile_z,
            loc_id,
        } = args;
        let tile = tile_at(&world.squares, level, tile_x, tile_z);
        let Some(wall) = tile.and_then(|t| t.wall.as_deref()) else {
            return Ok(None);
        };
        if (wall.typecode >> 14) & 0x7fff != loc_id {
            return Ok(None);
        }
        let (model1, model2) =
            self.wall_models_mut(world, cache, loop_cycle, level, tile_x, tile_z)?;
        for model in [model1, model2].into_iter().flatten() {
            if let Some(model) = model.try_get_temp_model_for_render(cache, loop_cycle, varps)? {
                return Ok(Some((wall.x, wall.y, wall.z, 0, model)));
            }
        }
        Ok(None)
    }

    fn loc_decor_model_at(
        &mut self,
        args: LocModelArgs<'_>,
    ) -> Result<Option<PlacedLocModel>, RenderLimit> {
        let LocModelArgs {
            world,
            cache,
            loop_cycle,
            varps,
            level,
            tile_x,
            tile_z,
            loc_id,
        } = args;
        let tile = tile_at(&world.squares, level, tile_x, tile_z);
        let Some(decor) = tile.and_then(|t| t.decor.as_deref()) else {
            return Ok(None);
        };
        if (decor.typecode >> 14) & 0x7fff != loc_id {
            return Ok(None);
        }
        if let Some(model) = self
            .decor_model_mut(world, cache, loop_cycle, level, tile_x, tile_z)?
            .as_mut()
        {
            if let Some(model) = model.try_get_temp_model_for_render(cache, loop_cycle, varps)? {
                return Ok(Some((decor.x, decor.y, decor.z, decor.angle, model)));
            }
        }
        Ok(None)
    }

    fn loc_gd_model_at(
        &mut self,
        args: LocModelArgs<'_>,
    ) -> Result<Option<PlacedLocModel>, RenderLimit> {
        let LocModelArgs {
            world,
            cache,
            loop_cycle,
            varps,
            level,
            tile_x,
            tile_z,
            loc_id,
        } = args;
        let tile = tile_at(&world.squares, level, tile_x, tile_z);
        let Some(gd) = tile.and_then(|t| t.ground_decor.as_deref()) else {
            return Ok(None);
        };
        if (gd.typecode >> 14) & 0x7fff != loc_id {
            return Ok(None);
        }
        if let Some(model) = self
            .gd_model_mut(world, cache, loop_cycle, level, tile_x, tile_z)?
            .as_mut()
        {
            if let Some(model) = model.try_get_temp_model_for_render(cache, loop_cycle, varps)? {
                return Ok(Some((gd.x, gd.y, gd.z, 0, model)));
            }
        }
        Ok(None)
    }

    fn loc_sprite_model_at(
        &mut self,
        args: LocModelArgs<'_>,
    ) -> Result<Option<PlacedLocModel>, RenderLimit> {
        let LocModelArgs {
            world,
            cache,
            loop_cycle,
            varps,
            level,
            tile_x,
            tile_z,
            loc_id,
        } = args;
        let tile = tile_at(&world.squares, level, tile_x, tile_z);
        let Some(tile) = tile else {
            return Ok(None);
        };
        for i in 0..tile.sprite_count as usize {
            let Some(index) = tile.sprite(i) else {
                continue;
            };
            let Some(sprite) = world.sprites.get(index).and_then(|s| s.as_ref()) else {
                continue;
            };
            if (sprite.typecode >> 29) & 0x3 != 2 || (sprite.typecode >> 14) & 0x7fff != loc_id {
                continue;
            }
            let (sx, sy, sz, yaw) = (sprite.x, sprite.y, sprite.z, sprite.yaw);
            if let Some(model) = self
                .sprite_model_mut(world, cache, loop_cycle, index)?
                .as_mut()
            {
                if let Some(model) =
                    model.try_get_temp_model_for_render(cache, loop_cycle, varps)?
                {
                    return Ok(Some((sx, sy, sz, yaw, model)));
                }
            }
        }
        Ok(None)
    }

    pub fn loc_model_at(
        &mut self,
        world: &World,
        models: ModelContext<'_>,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        loc_id: i32,
    ) -> Result<Option<PlacedLocModel>, RenderLimit> {
        let ModelContext {
            cache,
            loop_cycle,
            varps,
        } = models;
        if tile_at(&world.squares, level, tile_x, tile_z).is_none() {
            return Ok(None);
        }
        if let Some(result) = self.loc_wall_model_at(LocModelArgs {
            world,
            cache,
            loop_cycle,
            varps,
            level,
            tile_x,
            tile_z,
            loc_id,
        })? {
            return Ok(Some(result));
        }
        if let Some(result) = self.loc_decor_model_at(LocModelArgs {
            world,
            cache,
            loop_cycle,
            varps,
            level,
            tile_x,
            tile_z,
            loc_id,
        })? {
            return Ok(Some(result));
        }
        if let Some(result) = self.loc_gd_model_at(LocModelArgs {
            world,
            cache,
            loop_cycle,
            varps,
            level,
            tile_x,
            tile_z,
            loc_id,
        })? {
            return Ok(Some(result));
        }
        self.loc_sprite_model_at(LocModelArgs {
            world,
            cache,
            loop_cycle,
            varps,
            level,
            tile_x,
            tile_z,
            loc_id,
        })
    }

    pub(crate) fn obj_models_mut(
        &mut self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<ObjModelSlots<'_>, RenderLimit> {
        Ok({
            self.ensure_objs_resolved(world, level, x, z)?;
            let slot = self.slot(world, level, x, z)?;
            (
                &mut slot.obj_bottom,
                &mut slot.obj_middle,
                &mut slot.obj_top,
            )
        })
    }

    /// The linked square's wall models (resolved once — a linked square is
    /// never mutated after `push_down`).
    pub(crate) fn linked_wall_models_mut(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(&mut Option<SceneModel>, &mut Option<SceneModel>), RenderLimit> {
        Ok({
            let index = self.tile_index(world, level, x, z);
            self.grow_linked_models(index)?;
            let stale = self.linked_models[index]
                .as_ref()
                .is_none_or(|s| s.wall_model_stamp == i32::MIN);
            if stale {
                self.resolve_linked_wall(world, cache, loop_cycle, level, x, z)?;
            }
            let slot = self.linked_slot(index)?;
            (&mut slot.wall_model1, &mut slot.wall_model2)
        })
    }

    /// The resolved model of a sprite-arena slot (scene sprites decode on
    /// first draw; dynamic sprites were attached with `set_sprite_model`).
    pub(crate) fn sprite_model_mut(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        index: usize,
    ) -> Result<&mut Option<SceneModel>, RenderLimit> {
        Ok({
            self.grow_sprite_arrays(index)?;
            let stamp = world
                .sprites
                .get(index)
                .and_then(|s| s.as_ref())
                .map(|s| s.model_stamp)
                .unwrap_or(i32::MIN);
            if self.sprite_stamps[index] != stamp {
                self.resolve_sprite(world, cache, loop_cycle, index)?;
            }
            &mut self.sprite_models[index]
        })
    }

    /// The ground-object stack offset. The sim used to read it from the
    /// tile's sprite models at `setObj` time; now it is computed at draw
    /// time from the same lazily-resolved sprite models (`obj_raise` is
    /// non-zero only for locs with `raiseobject == 1`). The value is
    /// frozen per draw rather than per `setObj`; the common table-sprite
    /// case is identical.
    pub(crate) fn ground_object_height(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<i32, RenderLimit> {
        let mut stack_offset = 0;
        let Some(tile) = tile_at(&world.squares, level, x, z) else {
            return Ok(0);
        };
        for i in 0..tile.sprite_count as usize {
            let Some(index) = tile.sprite(i) else {
                continue;
            };
            if let Some(model) = self
                .sprite_model_mut(world, cache, loop_cycle, index)?
                .as_ref()
                .and_then(|s| s.as_model())
            {
                if model.obj_raise > stack_offset {
                    stack_offset = model.obj_raise;
                }
            }
        }
        Ok(stack_offset)
    }

    /// Attach a sprite model to the render-side arena (the entity passes
    /// and tests use this; scene sprites decode on first draw instead).
    pub fn set_sprite_model(
        &mut self,
        world: &World,
        index: usize,
        model: Option<SceneModel>,
    ) -> Result<(), RenderLimit> {
        self.grow_sprite_arrays(index)?;
        let stamp = world
            .sprites
            .get(index)
            .and_then(|s| s.as_ref())
            .map(|s| s.model_stamp)
            .unwrap_or(i32::MIN);
        self.sprite_stamps[index] = stamp;
        self.sprite_models[index] = model;
        Ok(())
    }

    /// Inject a wall's models on the render side (tests place synthetic
    /// models this way; production resolves from the sim typecodes).
    pub fn set_wall_model(
        &mut self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
        model1: Option<SceneModel>,
        model2: Option<SceneModel>,
    ) -> Result<(), RenderLimit> {
        let wall_model_key = tile_at(&world.squares, level, x, z)
            .and_then(|tile| tile.wall.as_deref())
            .map(|wall| (wall.typecode, wall.typecode2, wall.model2_state()));
        let slot = self.slot(world, level, x, z)?;
        slot.wall_model_stamp = world.loc_model_stamp(level, x, z, LocLayer::WALL);
        slot.wall_model1 = model1;
        slot.wall_model2 = model2;
        slot.wall_model_key = wall_model_key;
        Ok(())
    }

    /// Inject a decor's model on the render side (tests only).
    pub fn set_decor_model(
        &mut self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
        model: SceneModel,
    ) -> Result<(), RenderLimit> {
        let slot = self.slot(world, level, x, z)?;
        slot.decor_model_stamp = world.loc_model_stamp(level, x, z, LocLayer::WALL_DECOR);
        slot.decor_model = Some(model);
        Ok(())
    }

    /// Inject a ground-decor's model on the render side (tests only).
    pub fn set_gd_model(
        &mut self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
        model: Option<SceneModel>,
    ) -> Result<(), RenderLimit> {
        let slot = self.slot(world, level, x, z)?;
        slot.gd_model_stamp = world.loc_model_stamp(level, x, z, LocLayer::GROUND_DECOR);
        slot.gd_model = model;
        Ok(())
    }

    /// Read accessors (the draw tests assert on the resolved models after
    /// `share_light`).
    pub fn wall_model1(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<Option<&SceneModel>, RenderLimit> {
        let (model1, _) = self.wall_models_mut(world, cache, loop_cycle, level, x, z)?;
        Ok(model1.as_ref())
    }

    pub fn wall_model2(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<Option<&SceneModel>, RenderLimit> {
        let (_, model2) = self.wall_models_mut(world, cache, loop_cycle, level, x, z)?;
        Ok(model2.as_ref())
    }

    pub fn gd_model(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<Option<&SceneModel>, RenderLimit> {
        Ok(self
            .gd_model_mut(world, cache, loop_cycle, level, x, z)?
            .as_ref())
    }

    pub fn decor_model(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<Option<&SceneModel>, RenderLimit> {
        Ok(self
            .decor_model_mut(world, cache, loop_cycle, level, x, z)?
            .as_ref())
    }

    pub fn sprite_model(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        index: usize,
    ) -> Result<Option<&SceneModel>, RenderLimit> {
        Ok({
            self.sprite_model_mut(world, cache, loop_cycle, index)?
                .as_ref()
        })
    }

    /// Materialise a sprite's current frame model exactly as the draw path
    /// does (`SceneModel::worldRender` → `ClientLocAnim::get_temp_model`).
    /// The tests read the animated-loc frames back through this to assert
    /// the share-light pass lit them (the `LocAnim` descriptor itself holds
    /// no `Model` to inspect).
    pub fn sprite_frame_model(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        index: usize,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        match self
            .sprite_model_mut(world, cache, loop_cycle, index)?
            .as_mut()
        {
            Some(model @ SceneModel::LocAnim(_)) => {
                model.try_get_temp_model_for_render(cache, loop_cycle, &[])
            }
            _ => Ok(None),
        }
    }
}
