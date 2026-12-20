//! Share-light merge across a model's tile neighborhood.

use crate::core::world::{ground_h, tile_at, World};
use crate::dash3d::{Model, SceneModel};
use crate::render::budget::RenderLimit;

use super::RenderWorld;

pub(super) struct ShareLocCandidateSpriteArgs<'a> {
    pub world: &'a World,
    pub model_a: &'a mut Model,
    pub level: i32,
    pub tile_x: i32,
    pub tile_z: i32,
    pub tile_size: (i32, i32),
    pub x: i32,
    pub z: i32,
    pub offset_y: i32,
    pub allow_face_removal: bool,
}

pub(super) struct ShareLocCandidateArgs<'a> {
    pub world: &'a World,
    pub model_a: &'a mut Model,
    pub level: i32,
    pub x: i32,
    pub z: i32,
    pub offset_x: i32,
    pub offset_y: i32,
    pub offset_z: i32,
    pub allow_face_removal: bool,
}

struct CornerDeltaArgs<'a> {
    world: &'a World,
    level: i32,
    base_level: i32,
    x: i32,
    z: i32,
    tile_x: i32,
    tile_z: i32,
}

impl RenderWorld {
    fn corner_height_delta(args: CornerDeltaArgs<'_>) -> i32 {
        let CornerDeltaArgs {
            world,
            level,
            base_level,
            x,
            z,
            tile_x,
            tile_z,
        } = args;
        let candidate_avg = (ground_h(world, level, x, z)
            + ground_h(world, level, x + 1, z)
            + ground_h(world, level, x, z + 1)
            + ground_h(world, level, x + 1, z + 1))
            / 4;
        let base_avg = (ground_h(world, base_level, tile_x, tile_z)
            + ground_h(world, base_level, tile_x + 1, tile_z)
            + ground_h(world, base_level, tile_x, tile_z + 1)
            + ground_h(world, base_level, tile_x + 1, tile_z + 1))
            / 4;
        candidate_avg - base_avg
    }
    fn share_loc_candidate_tile(
        &mut self,
        args: ShareLocCandidateArgs<'_>,
    ) -> Result<(), RenderLimit> {
        let ShareLocCandidateArgs {
            world,
            model_a,
            level,
            x,
            z,
            offset_x,
            offset_y,
            offset_z,
            allow_face_removal,
        } = args;
        let candidate_index = self.tile_index(world, level, x, z);
        let mut candidate = self.take_tile_model_box(candidate_index, false);
        if let Some(candidate) = candidate.as_mut() {
            for wall_model in [&mut candidate.wall_model1, &mut candidate.wall_model2] {
                if let Some(model_b) = wall_model
                    .as_mut()
                    .map(SceneModel::try_as_model_mut_for_render)
                    .transpose()?
                    .flatten()
                {
                    if model_b.point_normal.is_some() {
                        self.model_share_light(
                            model_a,
                            model_b,
                            offset_x,
                            offset_y,
                            offset_z,
                            allow_face_removal,
                        )?;
                    }
                }
            }
        }
        self.restore_tile_model_box(candidate_index, false, candidate);
        Ok(())
    }

    fn sprite_render_offset(
        world: &World,
        sprite_index: usize,
        tile_x: i32,
        tile_z: i32,
        tile_size: (i32, i32),
    ) -> (i32, i32) {
        let (tile_size_x, tile_size_z) = tile_size;
        let (min_sx, min_sz, size_x, size_z) =
            if let Some(s) = world.sprites.get(sprite_index).and_then(|s| s.as_ref()) {
                (
                    s.min_tile_x,
                    s.min_tile_z,
                    s.max_tile_x + 1 - s.min_tile_x,
                    s.max_tile_z + 1 - s.min_tile_z,
                )
            } else {
                (0, 0, 1, 1)
            };
        let sx = (min_sx - tile_x) * 128 + (size_x - tile_size_x) * 64;
        let sz = (min_sz - tile_z) * 128 + (size_z - tile_size_z) * 64;
        (sx, sz)
    }

    fn share_loc_candidate_sprites(
        &mut self,
        args: ShareLocCandidateSpriteArgs<'_>,
    ) -> Result<(), RenderLimit> {
        let ShareLocCandidateSpriteArgs {
            world,
            model_a,
            level,
            tile_x,
            tile_z,
            tile_size,
            x,
            z,
            offset_y,
            allow_face_removal,
        } = args;
        let Some(t) = tile_at(&world.squares, level, x, z) else {
            return Ok(());
        };
        for i in 0..t.sprite_count as usize {
            let Some(sprite_index) = t.sprite(i) else {
                continue;
            };
            let mut sprite = self
                .sprite_models
                .get_mut(sprite_index)
                .and_then(|s| s.take());
            if let Some(model_b) = sprite
                .as_mut()
                .map(SceneModel::try_as_model_mut_for_render)
                .transpose()?
                .flatten()
            {
                if model_b.point_normal.is_some() {
                    let (sx, sz) =
                        Self::sprite_render_offset(world, sprite_index, tile_x, tile_z, tile_size);
                    self.model_share_light(model_a, model_b, sx, offset_y, sz, allow_face_removal)?;
                }
            }
            self.grow_sprite_arrays(sprite_index)?;
            self.sprite_models[sprite_index] = sprite;
        }
        Ok(())
    }
    /// `shareLightLoc(level, tileX, tileZ, tileSizeX, tileSizeZ, model)`
    /// from World.ts 660-719 (`tile_size` is the `(tileSizeX, tileSizeZ)`
    /// footprint): merge `model`'s normals with every wall and
    /// sprite model in the 3×3(+1) neighbourhood (the current tile itself
    /// is always skipped by the `allowFaceRemoval` gate, and the second
    /// pass runs on `level + 1`). Candidate tiles and arena sprites are
    /// taken out for the duration of their own merge, mirroring the TS
    /// object aliasing with disjoint borrows.
    pub(crate) fn share_light_loc(
        &mut self,
        world: &World,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        tile_size: (i32, i32),
        model_a: &mut Model,
    ) -> Result<(), RenderLimit> {
        let (tile_size_x, tile_size_z) = tile_size;
        let mut allow_face_removal = true;

        let mut min_tile_x = tile_x;
        let max_tile_x = tile_x + tile_size_x;
        let min_tile_z = tile_z - 1;
        let max_tile_z = tile_z + tile_size_z;

        for l in level..=level + 1 {
            if l == world.max_tile_level {
                continue;
            }

            for x in min_tile_x..=max_tile_x {
                if x < 0 || x >= world.max_tile_x {
                    continue;
                }

                for z in min_tile_z..=max_tile_z {
                    if z < 0
                        || z >= world.max_tile_z
                        || (allow_face_removal
                            && x < max_tile_x
                            && z < max_tile_z
                            && (z >= tile_z || x == tile_x))
                    {
                        continue;
                    }

                    let offset_x = (x - tile_x) * 128 + (1 - tile_size_x) * 64;
                    let offset_z = (z - tile_z) * 128 + (1 - tile_size_z) * 64;
                    let offset_y = Self::corner_height_delta(CornerDeltaArgs {
                        world,
                        level: l,
                        base_level: level,
                        x,
                        z,
                        tile_x,
                        tile_z,
                    });

                    self.share_loc_candidate_tile(ShareLocCandidateArgs {
                        world,
                        model_a,
                        level: l,
                        x,
                        z,
                        offset_x,
                        offset_y,
                        offset_z,
                        allow_face_removal,
                    })?;
                    self.share_loc_candidate_sprites(ShareLocCandidateSpriteArgs {
                        world,
                        model_a,
                        level: l,
                        tile_x,
                        tile_z,
                        tile_size,
                        x,
                        z,
                        offset_y,
                        allow_face_removal,
                    })?;
                }
            }

            min_tile_x -= 1;
            allow_face_removal = false;
        }
        Ok(())
    }
}
