//! Share-light pass: merges touching vertices' normals across walls,
//! sprites, and ground-decor, then runs `Model.light` over every placed
//! model. Ported from the original Java/TS `World.shareLight`.

use crate::config::Cache;
use crate::core::world::{tile_at, World};
use crate::dash3d::SceneModel;
use crate::render::budget::RenderLimit;

use super::RenderWorld;

pub(super) struct ShareLightParams {
    pub ambient: i32,
    pub attenuation: i32,
    pub light_src_x: i32,
    pub light_src_y: i32,
    pub light_src_z: i32,
}

mod apply;
mod loc;
mod model;

fn count_nonzero(colours: &Option<Vec<i32>>) -> usize {
    let Some(f) = colours.as_ref() else {
        return 0;
    };
    let mut count = 0;
    for &c in f {
        if c != 0 {
            count += 1;
        }
    }
    count
}

fn count_zero(colours: &Option<Vec<i32>>) -> usize {
    let Some(f) = colours.as_ref() else {
        return 0;
    };
    let mut count = 0;
    for &c in f {
        if c == 0 {
            count += 1;
        }
    }
    count
}

fn count_hidden(render_types: &Option<Vec<i32>>) -> usize {
    let Some(rt) = render_types.as_ref() else {
        return 0;
    };
    let mut count = 0;
    for &t in rt {
        if t == -1 {
            count += 1;
        }
    }
    count
}

impl RenderWorld {
    fn debug_tile_wall_faces(tile: &super::types::TileModels, tile_x: i32, tile_z: i32) {
        let Some(model) = tile.wall_model1.as_ref().and_then(SceneModel::as_model) else {
            eprintln!("[share-light] tile ({tile_x},{tile_z}) wall faces=0 lit=0 hidden=0 unlit=0");
            return;
        };
        let lit = count_nonzero(&model.face_colour_a);
        let hidden = count_hidden(&model.face_render_type);
        let unlit = count_zero(&model.face_colour_a);
        eprintln!(
            "[share-light] tile ({tile_x},{tile_z}) wall faces={} lit={lit} hidden={hidden} unlit={unlit}",
            lit + hidden + unlit
        );
    }

    fn share_tile_models(
        &mut self,
        world: &World,
        params: &ShareLightParams,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        tile: &mut super::types::TileModels,
    ) -> Result<(), RenderLimit> {
        if let Some(model1) = tile
            .wall_model1
            .as_mut()
            .map(SceneModel::try_as_model_mut_for_render)
            .transpose()?
            .flatten()
        {
            if model1.point_normal.is_some() {
                self.share_light_loc(world, level, tile_x, tile_z, (1, 1), model1)?;
                if let Some(model2) = tile
                    .wall_model2
                    .as_mut()
                    .map(SceneModel::try_as_model_mut_for_render)
                    .transpose()?
                    .flatten()
                {
                    if model2.point_normal.is_some() {
                        self.share_light_loc(world, level, tile_x, tile_z, (1, 1), model2)?;
                        self.model_share_light(model1, model2, 0, 0, 0, false)?;
                        model2.light(
                            params.ambient,
                            params.attenuation,
                            params.light_src_x,
                            params.light_src_y,
                            params.light_src_z,
                        );
                    }
                }
                model1.light(
                    params.ambient,
                    params.attenuation,
                    params.light_src_x,
                    params.light_src_y,
                    params.light_src_z,
                );
            }
        }

        if let Some(model) = tile
            .gd_model
            .as_mut()
            .map(SceneModel::try_as_model_mut_for_render)
            .transpose()?
            .flatten()
        {
            if model.point_normal.is_some() {
                self.share_light_gd(world, level, tile_x, tile_z, model)?;
                model.light(
                    params.ambient,
                    params.attenuation,
                    params.light_src_x,
                    params.light_src_y,
                    params.light_src_z,
                );
            }
        }
        Ok(())
    }

    fn share_sprite_model(
        &mut self,
        world: &World,
        params: &ShareLightParams,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        sprite_index: usize,
    ) -> Result<(), RenderLimit> {
        let mut sprite = self
            .sprite_models
            .get_mut(sprite_index)
            .and_then(|s| s.take());
        if let Some(model) = sprite
            .as_mut()
            .map(SceneModel::try_as_model_mut_for_render)
            .transpose()?
            .flatten()
        {
            if model.point_normal.is_some() {
                if let Some(s) = world.sprites.get(sprite_index).and_then(|s| s.as_ref()) {
                    let size_x = s.max_tile_x + 1 - s.min_tile_x;
                    let size_z = s.max_tile_z + 1 - s.min_tile_z;
                    self.share_light_loc(world, level, tile_x, tile_z, (size_x, size_z), model)?;
                }
                model.light(
                    params.ambient,
                    params.attenuation,
                    params.light_src_x,
                    params.light_src_y,
                    params.light_src_z,
                );
            }
        }
        self.grow_sprite_arrays(sprite_index)?;
        self.sprite_models[sprite_index] = sprite;
        Ok(())
    }

    fn share_tile_sprites(
        &mut self,
        world: &World,
        params: &ShareLightParams,
        level: i32,
        tile_x: i32,
        tile_z: i32,
    ) -> Result<(), RenderLimit> {
        let Some(t) = tile_at(&world.squares, level, tile_x, tile_z) else {
            return Ok(());
        };
        for i in 0..t.sprite_count as usize {
            let Some(sprite_index) = t.sprite(i) else {
                continue;
            };
            self.share_sprite_model(world, params, level, tile_x, tile_z, sprite_index)?;
        }
        Ok(())
    }

    /// `shareLight(ambient, contrast, lightSrcX, lightSrcY, lightSrcZ)`
    /// from World.ts 589-628, moved here with the models (Task 3b): resolve
    /// every tile's models, merge touching vertices' normals across
    /// walls/sprites/ground-decor and then run `Model.light` over every
    /// placed model. The sim's `finishBuild` flags the pass and the first
    /// `render_all` after a build runs it; the draw tests call it directly
    /// with their injected models.
    pub fn share_light(
        &mut self,
        world: &mut World,
        ambient: i32,
        contrast: i32,
        light_src_x: i32,
        light_src_y: i32,
        light_src_z: i32,
    ) -> Result<(), RenderLimit> {
        self.run_share_light(world, &Cache::default(), 0)?;
        self.apply_share_light(
            world,
            ambient,
            contrast,
            light_src_x,
            light_src_y,
            light_src_z,
        )?;
        Ok(())
    }

    fn resolve_tile_sprites(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        let Some(t) = tile_at(&world.squares, level, x, z) else {
            return Ok(());
        };
        self.resolve_tile(world, cache, loop_cycle, level, x, z)?;
        for i in 0..t.sprite_count as usize {
            if let Some(index) = t.sprite(i) {
                self.sprite_model_mut(world, cache, loop_cycle, index)?;
            }
        }
        Ok(())
    }

    fn resolve_all_tile_models(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
    ) -> Result<(), RenderLimit> {
        for level in 0..world.max_tile_level {
            for x in 0..world.max_tile_x {
                for z in 0..world.max_tile_z {
                    self.resolve_tile_sprites(world, cache, loop_cycle, level, x, z)?;
                }
            }
        }
        Ok(())
    }

    fn resolve_all_linked_models(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
    ) -> Result<(), RenderLimit> {
        for x in 0..world.max_tile_x {
            for z in 0..world.max_tile_z {
                let Some(linked) =
                    tile_at(&world.squares, 0, x, z).and_then(|t| t.linked_square.as_ref())
                else {
                    continue;
                };
                let index = self.tile_index(world, 0, x, z);
                self.grow_linked_models(index)?;
                if self.linked_models[index]
                    .as_ref()
                    .is_none_or(|s| s.wall_model_stamp == i32::MIN)
                {
                    self.resolve_linked_wall(world, cache, loop_cycle, 0, x, z)?;
                }
                for i in 0..linked.sprite_count as usize {
                    if let Some(sprite_index) = linked.sprite(i) {
                        self.sprite_model_mut(world, cache, loop_cycle, sprite_index)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Resolve every tile's models and sprites (and the linked-square
    /// walls/sprites) ahead of the share-light merge. `render_all` runs
    /// this once per build; the tests' injected models are already current
    /// and are left untouched. Scene sprites must be resolved here: the
    /// merge pass below runs before the lazy per-draw resolution, and the
    /// original `finishBuild` shared light over every placed sprite.
    pub(crate) fn run_share_light(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
    ) -> Result<(), RenderLimit> {
        self.resolve_all_tile_models(world, cache, loop_cycle)?;
        self.resolve_all_linked_models(world, cache, loop_cycle)?;
        Ok(())
    }
}
