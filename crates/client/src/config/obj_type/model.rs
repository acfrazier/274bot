use crate::config::Cache;
use crate::dash3d::model::RenderModel;
use crate::dash3d::Model;
use crate::render::budget::{ByteBudget, RenderLimit};

use super::{model_cache, ObjType};

impl ObjType {
    pub(super) fn count_variant_id(&self, count: i32) -> Option<usize> {
        if count <= 1 {
            return None;
        }
        let (Some(countobj), Some(countco)) = (&self.countobj, &self.countco) else {
            return None;
        };
        let mut variant = -1;
        for i in 0..10 {
            if count >= countco[i] as i32 && countco[i] != 0 {
                variant = countobj[i] as i32;
            }
        }
        (variant != -1).then_some(variant as usize)
    }

    fn apply_recolour(&self, model: &mut Model) {
        if let (Some(rs), Some(rd)) = (&self.recol_s, &self.recol_d) {
            for i in 0..rs.len() {
                model.recolour(rs[i] as i32, rd[i] as i32);
            }
        }
    }

    /// `getModelUnlit(count)` from client-ts (ObjType.ts 296-322): the
    /// un-lit model for interface/head rendering (`IfType.getModel` type 4).
    /// The count-co walk resolves stackable variants; no `calculate_normals`
    /// (that is the lit path).
    pub fn get_model_unlit(&self, cache: &Cache, count: i32) -> Option<Model> {
        if let Some(id) = self.count_variant_id(count) {
            return cache.objs.get(id)?.get_model_unlit(cache, 1);
        }

        let mut model = Model::load(self.model)?;
        self.apply_recolour(&mut model);
        Some(model)
    }

    /// `getModelLit(count)` from client-ts.
    pub fn get_model_lit(&self, cache: &Cache, count: i32) -> Option<Model> {
        if let Some(id) = self.count_variant_id(count) {
            return cache.obj(id).get_model_lit(cache, 1);
        }

        {
            let mut cache = model_cache();
            if let Some(model) = cache.find(self.id as i64) {
                return Some(model.as_ref().clone());
            }
        }

        let mut model = Model::load(self.model)?;

        if self.resizex != 128 || self.resizey != 128 || self.resizez != 128 {
            model.resize(self.resizex, self.resizey, self.resizez);
        }

        self.apply_recolour(&mut model);

        model.calculate_normals(self.ambient + 64, self.contrast + 768, -50, -10, -50, true);
        model.use_aabb_mouse_check = true;

        model_cache().put(model.clone().into(), self.id as i64);
        Some(model)
    }

    pub fn try_get_model_unlit_for_render(
        &self,
        cache: &Cache,
        count: i32,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        if let Some(id) = self.count_variant_id(count) {
            return match cache.objs.get(id) {
                Some(obj) => obj.try_get_model_unlit_for_render(cache, 1, budget),
                None => Ok(None),
            };
        }

        let Some(mut model) = Model::try_load_for_render(self.model, budget)? else {
            return Ok(None);
        };
        self.apply_recolour(&mut model);
        Ok(Some(model))
    }

    pub fn try_get_model_lit_for_render(
        &self,
        cache: &Cache,
        count: i32,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        if let Some(id) = self.count_variant_id(count) {
            return match cache.objs.get(id) {
                Some(obj) => obj.try_get_model_lit_for_render(cache, 1, budget),
                None => Ok(None),
            };
        }

        {
            let mut cache = model_cache();
            if let Some(model) = cache.find(self.id as i64) {
                return model.try_clone_for_render(budget).map(Some);
            }
        }

        let Some(mut model) = Model::try_load_for_render(self.model, budget)? else {
            return Ok(None);
        };
        if self.resizex != 128 || self.resizey != 128 || self.resizez != 128 {
            model.resize(self.resizex, self.resizey, self.resizez);
        }
        self.apply_recolour(&mut model);
        model.try_calculate_normals_for_render(
            self.ambient + 64,
            self.contrast + 768,
            [-50, -10, -50],
            true,
            budget,
        )?;
        model.use_aabb_mouse_check = true;

        let cache_budget = crate::dash3d::model_source::shared_model_budget(budget);
        let cached = model.try_clone_for_render(&cache_budget)?;
        model_cache().put(cached, self.id as i64);
        Ok(Some(model))
    }

    /// `checkWearModel(gender)` from client-ts.
    pub fn check_wear_model(&self, gender: i32) -> bool {
        let mut wear = self.manwear;
        let mut wear2 = self.manwear2;
        let mut wear3 = self.manwear3;
        if gender == 1 {
            wear = self.womanwear;
            wear2 = self.womanwear2;
            wear3 = self.womanwear3;
        }

        if wear == -1 {
            return true;
        }

        let mut ready = true;
        if !Model::request_download(wear) {
            ready = false;
        }
        if wear2 != -1 && !Model::request_download(wear2) {
            ready = false;
        }
        if wear3 != -1 && !Model::request_download(wear3) {
            ready = false;
        }
        ready
    }

    /// `getWearModelNoCheck(gender)` from client-ts.
    pub fn get_wear_model_no_check(&self, gender: i32) -> Option<Model> {
        let mut id1 = self.manwear;
        if gender == 1 {
            id1 = self.womanwear;
        }

        if id1 == -1 {
            return None;
        }

        let mut id2 = self.manwear2;
        let mut id3 = self.manwear3;
        if gender == 1 {
            id2 = self.womanwear2;
            id3 = self.womanwear3;
        }

        let mut model = Model::load(id1)?;

        if id2 != -1 {
            let model2 = Model::load(id2)?;

            if id3 == -1 {
                let models = [Some(model), Some(model2)];
                model = Model::combine_for_anim(&models, 2);
            } else {
                let model3 = Model::load(id3)?;
                let models = [Some(model), Some(model2), Some(model3)];
                model = Model::combine_for_anim(&models, 3);
            }
        }

        if gender == 0 && self.manwear_offset != 0 {
            model.translate(self.manwear_offset, 0, 0);
        } else if gender == 1 && self.womanwear_offset != 0 {
            model.translate(self.womanwear_offset, 0, 0);
        }

        self.apply_recolour(&mut model);

        Some(model)
    }

    pub fn try_get_wear_model_no_check_for_render(
        &self,
        gender: i32,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        let id1 = if gender == 1 {
            self.womanwear
        } else {
            self.manwear
        };
        if id1 == -1 {
            return Ok(None);
        }
        let (id2, id3) = if gender == 1 {
            (self.womanwear2, self.womanwear3)
        } else {
            (self.manwear2, self.manwear3)
        };
        let ids = [id1, id2, id3];
        let count = if id2 == -1 {
            1
        } else if id3 == -1 {
            2
        } else {
            3
        };
        let (loaded, _loaded_charge) =
            crate::dash3d::model_source::try_load_models_for_render(&ids[..count], budget)?;
        let model = if count == 1 {
            loaded.into_iter().next().flatten()
        } else {
            Some(Model::try_combine_for_anim(&loaded, loaded.len(), budget)?)
        };
        let Some(mut model) = model else {
            return Ok(None);
        };
        let offset = if gender == 0 {
            self.manwear_offset
        } else {
            self.womanwear_offset
        };
        if offset != 0 {
            model.translate(offset, 0, 0);
        }
        self.apply_recolour(&mut model);
        Ok(Some(model))
    }

    /// `checkHeadModel(gender)` from client-ts.
    pub fn check_head_model(&self, gender: i32) -> bool {
        let mut head = self.manhead;
        let mut head2 = self.manhead2;
        if gender == 1 {
            head = self.womanhead;
            head2 = self.womanhead2;
        }

        if head == -1 {
            return true;
        }

        let mut ready = true;
        if !Model::request_download(head) {
            ready = false;
        }
        if head2 != -1 && !Model::request_download(head2) {
            ready = false;
        }
        ready
    }

    /// `getHeadModelNoCheck(gender)` from client-ts.
    pub fn get_head_model_no_check(&self, gender: i32) -> Option<Model> {
        let mut head1 = self.manhead;
        if gender == 1 {
            head1 = self.womanhead;
        }

        if head1 == -1 {
            return None;
        }

        let mut head2 = self.manhead2;
        if gender == 1 {
            head2 = self.womanhead2;
        }

        let mut model = Model::load(head1)?;

        if head2 != -1 {
            let model2 = Model::load(head2)?;
            let models = [Some(model), Some(model2)];
            model = Model::combine_for_anim(&models, 2);
        }

        self.apply_recolour(&mut model);

        Some(model)
    }

    pub fn try_get_head_model_no_check_for_render(
        &self,
        gender: i32,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        let (head1, head2) = if gender == 1 {
            (self.womanhead, self.womanhead2)
        } else {
            (self.manhead, self.manhead2)
        };
        if head1 == -1 {
            return Ok(None);
        }
        let ids = [head1, head2];
        let count = if head2 == -1 { 1 } else { 2 };
        let (loaded, _loaded_charge) =
            crate::dash3d::model_source::try_load_models_for_render(&ids[..count], budget)?;
        let model = if count == 1 {
            loaded.into_iter().next().flatten()
        } else {
            Some(Model::try_combine_for_anim(&loaded, loaded.len(), budget)?)
        };
        let Some(mut model) = model else {
            return Ok(None);
        };
        self.apply_recolour(&mut model);
        Ok(Some(model))
    }
}
