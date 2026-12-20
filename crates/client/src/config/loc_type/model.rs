use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use crate::config::Cache;
use crate::dash3d::loc_angle::LocAngle;
use crate::dash3d::model::RenderModel;
use crate::dash3d::{AnimCopyFlags, AnimFrame, HillSkewCopyFlags, LocShape, Model};
use crate::datastruct::{LinkableTrait, Links, LruCache};
use crate::io::OnDemand;

use super::{CornerHeights, LocType, CENTREPIECE_STRAIGHT};

pub(super) struct CachedLoc {
    model: Arc<RenderModel>,
    links: Links,
}

impl LinkableTrait for CachedLoc {
    fn links(&self) -> &Links {
        &self.links
    }
    fn links_mut(&mut self) -> &mut Links {
        &mut self.links
    }
    fn sentinel() -> Self {
        CachedLoc {
            model: Arc::new(RenderModel::default()),
            links: Links::new(0),
        }
    }
}

fn mc1() -> MutexGuard<'static, LruCache<CachedLoc>> {
    static CACHE: LazyLock<Mutex<LruCache<CachedLoc>>> =
        LazyLock::new(|| Mutex::new(LruCache::new(500)));
    CACHE.lock().expect("LocType mc1 lock poisoned")
}

fn mc2() -> MutexGuard<'static, LruCache<CachedLoc>> {
    static CACHE: LazyLock<Mutex<LruCache<CachedLoc>>> =
        LazyLock::new(|| Mutex::new(LruCache::new(30)));
    CACHE.lock().expect("LocType mc2 lock poisoned")
}

fn find_mc2(typecode: i64) -> Option<Arc<RenderModel>> {
    mc2().find(typecode).map(|cached| Arc::clone(&cached.model))
}

fn store_mc2(typecode: i64, arc: &Arc<RenderModel>) {
    mc2().put(
        CachedLoc {
            model: Arc::clone(arc),
            links: Links::new(typecode),
        },
        typecode,
    );
}

fn load_cached_raw_model(mut model_id: i32, flip: bool) -> Option<Arc<RenderModel>> {
    if flip {
        model_id += 65536;
    }
    let mut cache = mc1();
    if let Some(m) = cache.find(model_id as i64) {
        return Some(Arc::clone(&m.model));
    }
    let mut m = Model::load(model_id & 0xffff)?;
    if flip {
        m.mirror();
    }
    let arc = Arc::new(m.into());
    cache.put(
        CachedLoc {
            model: Arc::clone(&arc),
            links: Links::new(model_id as i64),
        },
        model_id as i64,
    );
    Some(arc)
}

fn load_unshaped_base_model(model_ids: &[i32], flip: bool) -> Option<Arc<RenderModel>> {
    let model_count = model_ids.len();
    let mut temp: Vec<Option<Model>> = Vec::new();
    let mut model = None;
    for &model_id in model_ids {
        let loaded = load_cached_raw_model(model_id, flip)?;
        if model_count > 1 {
            temp.push(Some(loaded.as_ref().as_ref().clone()));
        } else {
            model = Some(loaded);
        }
    }
    if model_count > 1 {
        model = Some(Arc::new(Model::combine_for_anim(&temp, model_count).into()));
    }
    model
}

fn all_models_downloaded(model_ids: &[i32]) -> bool {
    let mut ready = true;
    for &model_id in model_ids {
        if !Model::request_download(model_id & 0xffff) {
            ready = false;
        }
    }
    ready
}

pub(super) fn apply_hill_skew(model: &mut Model, heights: CornerHeights) -> Option<()> {
    let CornerHeights {
        sw: height_sw,
        se: height_se,
        ne: height_ne,
        nw: height_nw,
    } = heights;
    let ground_y = (height_sw + height_se + height_ne + height_nw) / 4;
    let num_points = model.num_points as usize;
    let x = model.point_x.as_ref()?;
    let z = model.point_z.as_ref()?;
    let y = model.point_y.as_mut()?;
    for i in 0..num_points {
        let height_s = height_sw + (((height_se - height_sw) * (x[i] + 64)) / 128);
        let height_n = height_nw + (((height_ne - height_nw) * (x[i] + 64)) / 128);
        let height = height_s + (((height_n - height_s) * (z[i] + 64)) / 128);
        y[i] += height - ground_y;
    }
    model.recalc_bounding_cylinder();
    Some(())
}

pub(super) fn apply_hill_skew_shared(
    model: &mut Arc<RenderModel>,
    heights: CornerHeights,
) -> Option<()> {
    let model = Arc::make_mut(model);
    let points = model.point_y.as_ref()?.clone();
    let CornerHeights {
        sw: height_sw,
        se: height_se,
        ne: height_ne,
        nw: height_nw,
    } = heights;
    let ground_y = (height_sw + height_se + height_ne + height_nw) / 4;
    let mut points = points;
    let num_points = model.num_points as usize;
    let x = model.point_x.as_ref()?;
    let z = model.point_z.as_ref()?;
    for i in 0..num_points {
        let height_s = height_sw + (((height_se - height_sw) * (x[i] + 64)) / 128);
        let height_n = height_nw + (((height_ne - height_nw) * (x[i] + 64)) / 128);
        let height = height_s + (((height_n - height_s) * (z[i] + 64)) / 128);
        points[i] += height - ground_y;
    }
    model.point_y = Some(points);
    model.recalc_bounding_cylinder();
    Some(())
}

pub(super) fn apply_anim_frame(model: &mut Model, transform_id: i32) {
    model.animate(transform_id);
    model.label_faces = None;
    model.label_vertices = None;
}

impl LocType {
    /// `getModel`-availability gate without decoding (Task 3b): the sim
    /// build still skips a loc whose model `getModel` would return `None`
    /// for — no model table, a shape the table does not cover, a `-1`
    /// model id, or model data not yet downloaded — exactly as the TS
    /// null-model placement paths do, but without building the geometry
    /// (the render side decodes lazily). Mirrors `buildModel`'s control
    /// flow; `angle` only flips the mirror model id, which requests the
    /// same file, so it is not consulted.
    pub fn get_model_available(&self, shape: i32, _angle: i32) -> bool {
        if self.anim != -1 {
            return true;
        }
        let Some(model_ids) = self.resolve_shape_model_ids(shape) else {
            return false;
        };
        all_models_downloaded(model_ids)
    }

    /// `checkModel(shape)` from client-ts (LocType.ts 270-294): whether the
    /// model for one shape is downloaded. No `shape` remap — that lives in
    /// `ClientBuild.changeLocAvailable`. A loc with no model table is ready;
    /// with a `shape` table, the first shape match decides (the decode keeps
    /// the `shape` and `model` arrays parallel); a shape-10 loc with no
    /// `shape` table needs every model, and the TS keeps calling
    /// `requestDownload` for the remaining ids instead of short-circuiting.
    pub fn check_model(&self, shape: i32) -> bool {
        let Some(models) = &self.model else {
            return true;
        };

        if let Some(shapes) = &self.shape {
            if let Some(index) = shapes.iter().position(|&s| s == shape) {
                return Model::request_download(models[index] & 0xffff);
            }
            true
        } else if shape == CENTREPIECE_STRAIGHT {
            all_models_downloaded(models)
        } else {
            true
        }
    }

    /// `checkModelAll()` from client-ts (LocType.ts 296-309): every model id
    /// must already be downloaded. Deliberately not short-circuiting — the
    /// TS keeps calling `requestDownload` for the remaining ids.
    pub fn check_model_all(&self) -> bool {
        let Some(models) = &self.model else {
            return true;
        };
        all_models_downloaded(models)
    }

    /// `prefetchModelAll(od)` from client-ts (LocType.ts 312-323).
    pub fn prefetch_model_all(&self, od: &mut OnDemand) {
        let Some(models) = &self.model else {
            return;
        };
        for &model in models {
            if model != -1 {
                od.prefetch(0, model & 0xffff);
            }
        }
    }

    /// `getModel(shape, angle, heightSW, heightSE, heightNE, heightNW,
    /// transformId)` from client-ts; `heights` carries the four corner
    /// heights.
    pub fn get_model(
        &self,
        _cache: &Cache,
        shape: i32,
        angle: i32,
        heights: CornerHeights,
        transform_id: i32,
    ) -> Option<Model> {
        self.get_model_shared(_cache, shape, angle, heights, transform_id)
            .map(|shared| shared.as_ref().as_ref().clone())
    }

    /// Shared form of `get_model`: hill-skew/sharelight still copy, but a
    /// plain loc hits the process LRU as an `Arc` so two heads share it.
    pub fn get_model_shared(
        &self,
        _cache: &Cache,
        shape: i32,
        angle: i32,
        heights: CornerHeights,
        transform_id: i32,
    ) -> Option<Arc<RenderModel>> {
        let mut modified = self.build_model(shape, angle, transform_id)?;

        if self.hillskew || self.sharelight {
            modified = Arc::new(
                Model::hill_skew_copy(
                    &modified,
                    HillSkewCopyFlags {
                        copy_vertex_y: self.hillskew,
                        copy_faces: self.sharelight,
                    },
                )
                .into(),
            );
        }

        if self.hillskew {
            apply_hill_skew_shared(&mut modified, heights)?;
        }

        Some(modified)
    }

    pub(super) fn resolve_shape_model_ids(&self, shape: i32) -> Option<&[i32]> {
        let model_ids = self.model.as_deref()?;
        if let Some(shapes) = self.shape.as_deref() {
            let index = shapes.iter().position(|&candidate| candidate == shape)?;
            let &id = model_ids.get(index)?;
            if id == -1 {
                return None;
            }
            Some(&model_ids[index..index + 1])
        } else if shape == CENTREPIECE_STRAIGHT {
            Some(model_ids)
        } else {
            None
        }
    }

    pub(super) fn is_scaled(&self) -> bool {
        self.resizex != 128 || self.resizey != 128 || self.resizez != 128
    }

    pub(super) fn is_translated(&self) -> bool {
        self.offsetx != 0 || self.offsety != 0 || self.offsetz != 0
    }

    pub(super) fn shares_vertex_arrays(&self, angle: i32, transform_id: i32) -> bool {
        angle == LocAngle::WEST && transform_id == -1 && !self.is_scaled() && !self.is_translated()
    }

    pub(super) fn lighting_params(&self) -> (i32, i32) {
        ((self.ambient & 0xff) + 64, (self.contrast & 0xff) * 5 + 768)
    }

    pub(super) fn apply_geometry_transforms(&self, model: &mut Model, angle: i32) {
        for _ in 0..angle {
            model.rotate90();
        }
        if let (Some(rs), Some(rd)) = (&self.recol_s, &self.recol_d) {
            for i in 0..rs.len() {
                model.recolour(rs[i] as i32, rd[i] as i32);
            }
        }
        if self.is_scaled() {
            model.resize(self.resizex, self.resizey, self.resizez);
        }
        if self.is_translated() {
            model.translate(self.offsety, self.offsetx, self.offsetz);
        }
    }

    pub(super) fn apply_raise_object(&self, model: &mut Model) {
        if self.raiseobject == 1 {
            model.obj_raise = model.min_y;
        }
    }

    fn build_typecode(
        &self,
        shape: i32,
        angle: i32,
        transform_id: i32,
    ) -> Option<(i64, Option<usize>)> {
        if let Some(shapes) = self.shape.as_deref() {
            let index = shapes.iter().position(|&s| s == shape)?;
            let typecode = (((transform_id as i64) + 1) << 32)
                + ((self.id as i64) << 6)
                + ((index as i64) << 3)
                + angle as i64;
            Some((typecode, Some(index)))
        } else if shape == LocShape::CENTREPIECE_STRAIGHT {
            let typecode =
                (((transform_id as i64) + 1) << 32) + ((self.id as i64) << 6) + angle as i64;
            Some((typecode, None))
        } else {
            None
        }
    }

    fn load_base_model(&self, shape_index: Option<usize>, angle: i32) -> Option<Arc<RenderModel>> {
        let model_ids = self.model.as_ref()?;
        let flip = self.mirror != (angle > 3);
        if let Some(index) = shape_index {
            let &model_id = model_ids.get(index)?;
            if model_id == -1 {
                return None;
            }
            return load_cached_raw_model(model_id, flip);
        }
        load_unshaped_base_model(model_ids, flip)
    }

    fn finalize_built_model(&self, base: &RenderModel, angle: i32, transform_id: i32) -> Model {
        let mut modified = Model::copy_for_anim(
            base,
            AnimCopyFlags {
                share_colours: self.recol_s.is_none(),
                share_alpha: AnimFrame::animate_transparencies(transform_id),
                share_vertices: self.shares_vertex_arrays(angle, transform_id),
            },
        );
        if transform_id != -1 {
            modified.prepare_anim();
            apply_anim_frame(&mut modified, transform_id);
        }
        self.apply_geometry_transforms(&mut modified, angle);
        let (ambient, contrast) = self.lighting_params();
        modified.calculate_normals(ambient, contrast, -50, -10, -50, !self.sharelight);
        self.apply_raise_object(&mut modified);
        modified
    }

    fn build_model(&self, shape: i32, angle: i32, transform_id: i32) -> Option<Arc<RenderModel>> {
        let (typecode, shape_index) = self.build_typecode(shape, angle, transform_id)?;
        if let Some(cached) = find_mc2(typecode) {
            return Some(cached);
        }
        if let Some(index) = shape_index {
            let model_ids = self.model.as_ref()?;
            if index >= model_ids.len() {
                return None;
            }
        }
        let base = self.load_base_model(shape_index, angle)?;
        let modified = self.finalize_built_model(&base, angle, transform_id);
        let arc = Arc::new(modified.into());
        store_mc2(typecode, &arc);
        Some(arc)
    }
}
