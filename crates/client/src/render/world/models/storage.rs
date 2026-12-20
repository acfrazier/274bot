//! Per-tile model storage, budget charges, and cached model retention.

use crate::config::Cache;
#[cfg(feature = "render-diagnostics")]
use crate::core::world::tile_at;
use crate::core::world::World;
use crate::dash3d::SceneModel;
use crate::render::budget::{reserve_vec, BudgetCharge, RenderBudget, RenderLimit, RenderResource};

use super::super::types::{DetachedTileModels, TileModels};
use super::super::RenderWorld;

impl RenderWorld {
    pub(crate) fn retained_scene_models(&self) -> impl Iterator<Item = &SceneModel> {
        self.tile_models
            .iter()
            .chain(&self.linked_models)
            .flatten()
            .flat_map(|tile| {
                [
                    &tile.wall_model1,
                    &tile.wall_model2,
                    &tile.decor_model,
                    &tile.gd_model,
                    &tile.obj_bottom,
                    &tile.obj_middle,
                    &tile.obj_top,
                ]
                .into_iter()
                .flatten()
            })
            .chain(self.sprite_models.iter().flatten())
    }

    /// Actual retained capacities, independent of budget reservations. Inline
    /// model storage belongs to its container; only nested owned geometry is
    /// added again. Shared process geometry is excluded; head-owned Arcs are
    /// counted once by exact identity without allocating census scratch.
    pub(crate) fn retained_render_bytes(&self) -> (usize, usize) {
        use crate::render::budget::vec_capacity_bytes as bytes;
        let mut models = 0;
        let mut misc = bytes(&self.vis_backing)
            + bytes(&self.active_occluders)
            + bytes(&self.occlusion_cycle)
            + bytes(&self.sprite_buffer)
            + bytes(&self.tile_models)
            + bytes(&self.linked_models)
            + bytes(&self.sprite_models)
            + bytes(&self.sprite_stamps)
            + bytes(&self.share_map)
            + bytes(&self.share_map2)
            + self.fill_queue.capacity() * std::mem::size_of::<(i32, i32, i32, i32)>();
        for (index, model) in self.retained_scene_models().enumerate() {
            models += model.retained_bytes() - std::mem::size_of::<SceneModel>();
            if let SceneModel::Shared(shared) = model {
                if !crate::render::store::model_is_shared_process_owner(shared)
                    && !self.retained_scene_models().take(index).any(|previous| {
                        matches!(previous, SceneModel::Shared(previous) if std::sync::Arc::ptr_eq(previous, shared))
                    })
                {
                    models += shared.retained_bytes() + 2 * std::mem::size_of::<usize>();
                }
            }
        }
        misc += self
            .tile_models
            .iter()
            .chain(&self.linked_models)
            .flatten()
            .count()
            * std::mem::size_of::<TileModels>();
        (models, misc)
    }

    pub(crate) fn materialize_overlay(&mut self, world: &mut World) -> Result<(), RenderLimit> {
        self.bind_head_budget()?;
        if let Some(budget) = self.head_misc.as_ref() {
            let bytes = world
                .overlay_heap_allocations(true)
                .checked_mul(std::mem::size_of::<crate::dash3d::Ground>())
                .ok_or_else(|| {
                    RenderLimit::new(RenderResource::HeadMisc, usize::MAX, budget.maximum())
                })?;
            match self.storage_charges.overlays.as_mut() {
                Some(charge) => charge.resize(bytes)?,
                None => self.storage_charges.overlays = Some(budget.reserve(bytes)?),
            }
        }
        world.materialize_overlay();
        world.overlay_pending = false;
        Ok(())
    }

    pub(crate) fn prepare_dynamic_storage(&mut self, world: &mut World) -> Result<(), RenderLimit> {
        self.bind_head_budget()?;
        let Some(budget) = self.head_misc.as_ref() else {
            return Ok(());
        };
        if world.dynamic_count as usize >= crate::core::world::MAX_DYNAMIC_SPRITES {
            return Err(RenderLimit::new(
                RenderResource::HeadMisc,
                (world.dynamic_count as usize + 1) * std::mem::size_of::<Option<usize>>(),
                crate::core::world::MAX_DYNAMIC_SPRITES * std::mem::size_of::<Option<usize>>(),
            ));
        }
        let additional =
            crate::core::world::MAX_DYNAMIC_SPRITES.saturating_sub(world.dynamic_sprites.len());
        reserve_vec(
            &mut world.dynamic_sprites,
            additional,
            &mut self.storage_charges.dynamic_indices,
            Some(budget),
        )?;
        world
            .dynamic_sprites
            .resize(crate::core::world::MAX_DYNAMIC_SPRITES, None);
        // Cleanup of every admitted sprite must be allocation-free, including
        // the typed-error path that removes an interrupted frame's sprites.
        reserve_vec(
            &mut world.free_dynamic_sprites,
            world.dynamic_count as usize + 1,
            &mut self.storage_charges.dynamic_free,
            Some(budget),
        )?;
        if world.free_dynamic_sprites.is_empty() {
            reserve_vec(
                &mut world.sprites,
                1,
                &mut self.storage_charges.sprite_arena,
                Some(budget),
            )?;
        }
        Ok(())
    }

    pub fn render_count(&self) -> i32 {
        self.cycle_no
    }

    /// `removeSprites` from client-ts: delete every dynamic sprite and
    /// clear the dynamic arena (run once per frame by the render pass, the
    /// TS `gameDrawMain`).
    pub fn remove_sprites(&mut self, world: &mut World) {
        for i in 0..world.dynamic_count as usize {
            let Some(index) = world.dynamic_sprites[i].take() else {
                continue;
            };
            world.release_dynamic_sprite(index);
            if let Some(stamp) = self.sprite_stamps.get_mut(index) {
                *stamp = i32::MIN;
            }
            if let Some(slot) = self.sprite_models.get_mut(index) {
                *slot = None;
            }
        }
        world.dynamic_count = 0;
    }

    /// Flat index into `tile_models`/`linked_models` for a tile.
    pub(crate) fn tile_index(&self, world: &World, level: i32, x: i32, z: i32) -> usize {
        ((level * world.max_tile_x + x) * world.max_tile_z + z) as usize
    }

    /// Read already-resolved loc models without refreshing any layer.
    #[cfg(feature = "render-diagnostics")]
    pub(crate) fn dump_resolved_loc_shades(
        &self,
        world: &World,
        level: i32,
        tile_x: i32,
        tile_z: i32,
    ) {
        use super::super::diagnostics::dump_loc_shades;
        let index = self.tile_index(world, level, tile_x, tile_z);
        let Some(slot) = self.tile_models.get(index).and_then(|t| t.as_ref()) else {
            return;
        };
        if let Some(tile) = tile_at(&world.squares, level, tile_x, tile_z) {
            if let Some(wall) = tile.wall.as_deref() {
                let typecode = wall.typecode;
                if let Some(model) = slot.wall_model1.as_ref() {
                    dump_loc_shades(tile_x, tile_z, typecode, "wall", model);
                }
                if let Some(model) = slot.wall_model2.as_ref() {
                    dump_loc_shades(tile_x, tile_z, typecode, "wall2", model);
                }
            }
            if let Some(decor) = tile.decor.as_deref() {
                if let Some(model) = slot.decor_model.as_ref() {
                    dump_loc_shades(tile_x, tile_z, decor.typecode, "decor", model);
                }
            }
        }
    }

    pub(crate) fn grow_tile_models(&mut self, index: usize) -> Result<(), RenderLimit> {
        self.bind_head_budget()?;
        let additional = index
            .saturating_add(1)
            .saturating_sub(self.tile_models.len());
        reserve_vec(
            &mut self.tile_models,
            additional,
            &mut self.storage_charges.tiles,
            self.head_misc.as_ref(),
        )?;
        self.tile_models
            .resize_with(self.tile_models.len().max(index + 1), || None);
        Ok(())
    }

    pub(crate) fn grow_linked_models(&mut self, index: usize) -> Result<(), RenderLimit> {
        self.bind_head_budget()?;
        let additional = index
            .saturating_add(1)
            .saturating_sub(self.linked_models.len());
        reserve_vec(
            &mut self.linked_models,
            additional,
            &mut self.storage_charges.linked,
            self.head_misc.as_ref(),
        )?;
        self.linked_models
            .resize_with(self.linked_models.len().max(index + 1), || None);
        Ok(())
    }

    pub(crate) fn grow_sprite_arrays(&mut self, index: usize) -> Result<(), RenderLimit> {
        self.bind_head_budget()?;
        let additional = index
            .saturating_add(1)
            .saturating_sub(self.sprite_models.len());
        reserve_vec(
            &mut self.sprite_models,
            additional,
            &mut self.storage_charges.sprite_models,
            self.head_misc.as_ref(),
        )?;
        let additional = index
            .saturating_add(1)
            .saturating_sub(self.sprite_stamps.len());
        reserve_vec(
            &mut self.sprite_stamps,
            additional,
            &mut self.storage_charges.sprite_stamps,
            self.head_misc.as_ref(),
        )?;
        self.sprite_models
            .resize_with(self.sprite_models.len().max(index + 1), || None);
        self.sprite_stamps
            .resize(self.sprite_stamps.len().max(index + 1), i32::MIN);
        Ok(())
    }

    pub(crate) fn slot(
        &mut self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<&mut TileModels, RenderLimit> {
        let index = self.tile_index(world, level, x, z);
        self.grow_tile_models(index)?;
        if self.tile_models[index].is_none() {
            let tile = self.new_tile_model_box()?;
            self.tile_models[index] = Some(tile);
        }
        Ok(self.tile_models[index]
            .as_deref_mut()
            .expect("initialized tile slot"))
    }

    pub(crate) fn new_tile_model_box(&mut self) -> Result<Box<TileModels>, RenderLimit> {
        let charge = self
            .head_misc
            .as_ref()
            .map(|budget| budget.reserve(std::mem::size_of::<TileModels>()))
            .transpose()?;
        let tile = Box::new(TileModels::default());
        if let Some(charge) = charge {
            self.merge_tile_model_charge(charge);
        }
        Ok(tile)
    }

    pub(crate) fn merge_tile_model_charge(&mut self, charge: BudgetCharge) {
        if let Some(existing) = self.tile_model_charge.as_mut() {
            existing.absorb(charge);
        } else {
            self.tile_model_charge = Some(charge);
        }
    }

    pub(crate) fn bind_head_budget(&mut self) -> Result<(), RenderLimit> {
        if self.head_misc.is_some() {
            return Ok(());
        }
        let Some(budget) = RenderBudget::current_resource(RenderResource::HeadMisc) else {
            return Ok(());
        };
        let boxes = self
            .tile_models
            .iter()
            .chain(&self.linked_models)
            .flatten()
            .count();
        if boxes != 0 {
            let bytes = boxes
                .checked_mul(std::mem::size_of::<TileModels>())
                .ok_or_else(|| {
                    RenderLimit::new(RenderResource::HeadMisc, usize::MAX, budget.maximum())
                })?;
            match self.tile_model_charge.as_mut() {
                Some(charge) => charge.resize(bytes)?,
                None => self.tile_model_charge = Some(budget.reserve(bytes)?),
            }
        }
        self.head_misc = Some(budget);
        Ok(())
    }

    pub(crate) fn clear_tile_models(&mut self) {
        self.tile_models.clear();
        self.linked_models.clear();
        self.tile_model_charge = None;
    }

    pub(crate) fn take_tile_model_box(&mut self, index: usize, linked: bool) -> DetachedTileModels {
        let present = if linked {
            self.linked_models
                .get(index)
                .is_some_and(|slot| slot.is_some())
        } else {
            self.tile_models
                .get(index)
                .is_some_and(|slot| slot.is_some())
        };
        if !present {
            return DetachedTileModels::empty();
        }
        let charge = self
            .tile_model_charge
            .as_mut()
            .map(|charge| charge.split(std::mem::size_of::<TileModels>()));
        let tile = if linked {
            self.linked_models.get_mut(index).and_then(Option::take)
        } else {
            self.tile_models.get_mut(index).and_then(Option::take)
        };
        match tile {
            Some(tile) => DetachedTileModels {
                tile: Some(tile),
                charge,
            },
            None => {
                if let Some(charge) = charge {
                    self.merge_tile_model_charge(charge);
                }
                DetachedTileModels::empty()
            }
        }
    }

    pub(crate) fn restore_tile_model_box(
        &mut self,
        index: usize,
        linked: bool,
        mut detached: DetachedTileModels,
    ) {
        let Some(tile) = detached.tile.take() else {
            return;
        };
        if let Some(charge) = detached.charge.take() {
            self.merge_tile_model_charge(charge);
        }
        let slot = if linked {
            &mut self.linked_models[index]
        } else {
            &mut self.tile_models[index]
        };
        debug_assert!(slot.is_none());
        *slot = Some(tile);
    }

    pub(crate) fn linked_slot(&mut self, index: usize) -> Result<&mut TileModels, RenderLimit> {
        self.grow_linked_models(index)?;
        if self.linked_models[index].is_none() {
            let tile = self.new_tile_model_box()?;
            self.linked_models[index] = Some(tile);
        }
        Ok(self.linked_models[index]
            .as_deref_mut()
            .expect("initialized linked tile slot"))
    }

    pub(crate) fn loc_at(cache: &Cache, id: i32) -> Option<&crate::config::LocType> {
        if id < 0 || id as usize >= cache.locs.len() {
            return None;
        }
        Some(&cache.locs[id as usize])
    }
}
