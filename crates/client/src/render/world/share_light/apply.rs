//! Apply share-light across tiles, linked squares, and ground-decor neighbors.

use crate::core::world::{tile_at, World};
use crate::dash3d::{Model, SceneModel};
use crate::render::budget::RenderLimit;

use super::super::types::TileModels;
use super::RenderWorld;
use super::ShareLightParams;

pub(super) struct ShareGdNeighborArgs<'a> {
    pub world: &'a World,
    pub level: i32,
    pub neighbor_x: i32,
    pub neighbor_z: i32,
    pub model: &'a mut Model,
    pub offset_x: i32,
    pub offset_z: i32,
}

impl RenderWorld {
    fn apply_share_light_to_tile(
        &mut self,
        world: &World,
        params: &ShareLightParams,
        level: i32,
        tile_x: i32,
        tile_z: i32,
    ) -> Result<(), RenderLimit> {
        let index = self.tile_index(world, level, tile_x, tile_z);
        let mut tile = self.take_tile_model_box(index, false);

        if let Some(tile) = tile.as_mut() {
            self.share_tile_models(world, params, level, tile_x, tile_z, tile)?;
            if crate::render_debug_enabled() {
                Self::debug_tile_wall_faces(tile, tile_x, tile_z);
            }
        }
        self.restore_tile_model_box(index, false, tile);
        self.share_tile_sprites(world, params, level, tile_x, tile_z)?;
        Ok(())
    }

    pub(crate) fn apply_share_light(
        &mut self,
        world: &World,
        ambient: i32,
        contrast: i32,
        light_src_x: i32,
        light_src_y: i32,
        light_src_z: i32,
    ) -> Result<(), RenderLimit> {
        let light_magnitude = ((light_src_x * light_src_x
            + light_src_y * light_src_y
            + light_src_z * light_src_z) as f64)
            .sqrt() as i32;
        let attenuation = (contrast * light_magnitude) >> 8;
        let params = ShareLightParams {
            ambient,
            attenuation,
            light_src_x,
            light_src_y,
            light_src_z,
        };

        for level in 0..world.max_tile_level {
            for tile_x in 0..world.max_tile_x {
                for tile_z in 0..world.max_tile_z {
                    self.apply_share_light_to_tile(world, &params, level, tile_x, tile_z)?;
                }
            }
        }

        self.share_linked_squares(world, &params)?;
        Ok(())
    }

    fn share_linked_squares(
        &mut self,
        world: &World,
        params: &ShareLightParams,
    ) -> Result<(), RenderLimit> {
        for tile_x in 0..world.max_tile_x {
            for tile_z in 0..world.max_tile_z {
                self.share_linked_square(world, params, tile_x, tile_z)?;
            }
        }
        Ok(())
    }

    fn share_linked_walls(
        &mut self,
        world: &World,
        params: &ShareLightParams,
        tile: &mut TileModels,
        tile_x: i32,
        tile_z: i32,
    ) -> Result<(), RenderLimit> {
        let Some(model1) = tile
            .wall_model1
            .as_mut()
            .map(SceneModel::try_as_model_mut_for_render)
            .transpose()?
            .flatten()
        else {
            return Ok(());
        };
        if model1.point_normal.is_none() {
            return Ok(());
        }
        self.share_light_loc(world, 0, tile_x, tile_z, (1, 1), model1)?;
        let Some(model2) = tile
            .wall_model2
            .as_mut()
            .map(SceneModel::try_as_model_mut_for_render)
            .transpose()?
            .flatten()
        else {
            model1.light(
                params.ambient,
                params.attenuation,
                params.light_src_x,
                params.light_src_y,
                params.light_src_z,
            );
            return Ok(());
        };
        if model2.point_normal.is_some() {
            self.share_light_loc(world, 0, tile_x, tile_z, (1, 1), model2)?;
            self.model_share_light(model1, model2, 0, 0, 0, false)?;
            model2.light(
                params.ambient,
                params.attenuation,
                params.light_src_x,
                params.light_src_y,
                params.light_src_z,
            );
        }
        model1.light(
            params.ambient,
            params.attenuation,
            params.light_src_x,
            params.light_src_y,
            params.light_src_z,
        );
        Ok(())
    }

    fn share_linked_square(
        &mut self,
        world: &World,
        params: &ShareLightParams,
        tile_x: i32,
        tile_z: i32,
    ) -> Result<(), RenderLimit> {
        let Some(linked) =
            tile_at(&world.squares, 0, tile_x, tile_z).and_then(|t| t.linked_square.as_ref())
        else {
            return Ok(());
        };

        let index = self.tile_index(world, 0, tile_x, tile_z);
        let mut tile = self.take_tile_model_box(index, true);
        if let Some(tile) = tile.as_mut() {
            self.share_linked_walls(world, params, tile, tile_x, tile_z)?;
        }
        self.restore_tile_model_box(index, true, tile);

        for i in 0..linked.sprite_count as usize {
            let Some(sprite_index) = linked.sprite(i) else {
                continue;
            };
            self.share_sprite_model(world, params, 0, tile_x, tile_z, sprite_index)?;
        }
        Ok(())
    }
    fn share_gd_neighbor(&mut self, args: ShareGdNeighborArgs<'_>) -> Result<(), RenderLimit> {
        let ShareGdNeighborArgs {
            world,
            level,
            neighbor_x,
            neighbor_z,
            model,
            offset_x,
            offset_z,
        } = args;
        let index = self.tile_index(world, level, neighbor_x, neighbor_z);
        let mut tile = self.take_tile_model_box(index, false);
        if let Some(model_b) = tile
            .as_mut()
            .and_then(|t| t.gd_model.as_mut())
            .map(SceneModel::try_as_model_mut_for_render)
            .transpose()?
            .flatten()
        {
            if model_b.point_normal.is_some() {
                self.model_share_light(model, model_b, offset_x, 0, offset_z, true)?;
            }
        }
        self.restore_tile_model_box(index, false, tile);
        Ok(())
    }

    pub(crate) fn share_light_gd(
        &mut self,
        world: &World,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        model: &mut Model,
    ) -> Result<(), RenderLimit> {
        if tile_x < world.max_tile_x {
            self.share_gd_neighbor(ShareGdNeighborArgs {
                world,
                level,
                neighbor_x: tile_x + 1,
                neighbor_z: tile_z,
                model,
                offset_x: 128,
                offset_z: 0,
            })?;
        }
        if tile_z < world.max_tile_x {
            self.share_gd_neighbor(ShareGdNeighborArgs {
                world,
                level,
                neighbor_x: tile_x,
                neighbor_z: tile_z + 1,
                model,
                offset_x: 0,
                offset_z: 128,
            })?;
        }
        if tile_x < world.max_tile_x && tile_z < world.max_tile_z {
            self.share_gd_neighbor(ShareGdNeighborArgs {
                world,
                level,
                neighbor_x: tile_x + 1,
                neighbor_z: tile_z + 1,
                model,
                offset_x: 128,
                offset_z: 128,
            })?;
        }
        if tile_x < world.max_tile_x && tile_z > 0 {
            self.share_gd_neighbor(ShareGdNeighborArgs {
                world,
                level,
                neighbor_x: tile_x + 1,
                neighbor_z: tile_z - 1,
                model,
                offset_x: 128,
                offset_z: -128,
            })?;
        }
        Ok(())
    }
}
