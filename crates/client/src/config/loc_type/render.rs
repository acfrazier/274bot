use std::sync::Arc;

use crate::config::Cache;
use crate::dash3d::model::RenderModel;
use crate::dash3d::{AnimCopyFlags, AnimFrame, HillSkewCopyFlags, Model};
use crate::render::budget::{ByteBudget, RenderLimit};

use super::model::{apply_anim_frame, apply_hill_skew};
use super::{CornerHeights, LocType};

impl LocType {
    pub fn try_get_model_for_render(
        &self,
        _cache: &Cache,
        shape: i32,
        angle: i32,
        heights: CornerHeights,
        transform_id: i32,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        let Some(model_ids) = self.resolve_shape_model_ids(shape) else {
            return Ok(None);
        };
        if model_ids.is_empty() {
            return Ok(None);
        }
        let Some(base) = self.load_base_model_for_render(model_ids, angle, budget)? else {
            return Ok(None);
        };
        let mut model = self.transform_model_for_render(&base, angle, transform_id, budget)?;
        if self.hillskew || self.sharelight {
            model = Model::try_hill_skew_copy(
                &model,
                HillSkewCopyFlags {
                    copy_vertex_y: self.hillskew,
                    copy_faces: self.sharelight,
                },
                budget,
            )?;
        }
        if self.hillskew {
            apply_hill_skew(&mut model, heights)
                .ok_or_else(|| RenderLimit::new(budget.resource(), usize::MAX, budget.maximum()))?;
        }
        Ok(Some(model))
    }

    pub fn try_get_model_shared_for_render(
        &self,
        cache: &Cache,
        shape: i32,
        angle: i32,
        heights: CornerHeights,
        transform_id: i32,
        budget: &ByteBudget,
    ) -> Result<Option<Arc<RenderModel>>, RenderLimit> {
        let Some(model) =
            self.try_get_model_for_render(cache, shape, angle, heights, transform_id, budget)?
        else {
            return Ok(None);
        };
        model.try_into_arc_for_render(budget).map(Some)
    }

    fn load_base_model_for_render(
        &self,
        model_ids: &[i32],
        angle: i32,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        let flip = self.mirror != (angle > 3);
        let (loaded, _loaded_charge) =
            crate::dash3d::model_source::try_load_models_for_render(model_ids, budget)?;
        let mut loaded = loaded;
        if loaded.iter().any(Option::is_none) {
            return Ok(None);
        }
        if flip {
            for model in loaded.iter_mut().flatten() {
                model.mirror();
            }
        }
        if loaded.len() == 1 {
            Ok(loaded.into_iter().next().flatten())
        } else {
            Ok(Some(Model::try_combine_for_anim(
                &loaded,
                loaded.len(),
                budget,
            )?))
        }
    }

    fn transform_model_for_render(
        &self,
        base: &RenderModel,
        angle: i32,
        transform_id: i32,
        budget: &ByteBudget,
    ) -> Result<RenderModel, RenderLimit> {
        let mut model = Model::try_copy_for_anim(
            base,
            AnimCopyFlags {
                share_colours: self.recol_s.is_none(),
                share_alpha: AnimFrame::animate_transparencies(transform_id),
                share_vertices: self.shares_vertex_arrays(angle, transform_id),
            },
            budget,
        )?;
        if transform_id != -1 {
            model.try_prepare_anim_for_render(budget)?;
            apply_anim_frame(&mut model, transform_id);
        }
        self.apply_geometry_transforms(&mut model, angle);
        let (ambient, contrast) = self.lighting_params();
        model.try_calculate_normals_for_render(
            ambient,
            contrast,
            [-50, -10, -50],
            !self.sharelight,
            budget,
        )?;
        self.apply_raise_object(&mut model);
        Ok(model)
    }
}
