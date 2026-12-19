// Port of `~/experiments/Server/webclient/src/config/LocType.ts` (decode and
// init plus the `getModel`/`buildModel` loc-model pipeline that
// `REBUILD_NORMAL` loc placement consumes). The TS statics `mc1`/`mc2` are
// process-wide `Mutex<LruCache>`es so the port stays `Send`.
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use crate::config::Cache;
use crate::dash3d::loc_angle::LocAngle;
use crate::dash3d::model::RenderModel;
use crate::dash3d::LocShape;
use crate::dash3d::{AnimFrame, Model};
use crate::datastruct::{LinkableTrait, Links, LruCache};
use crate::io::{JagFile, OnDemand, Packet};
use crate::render::budget::{ByteBudget, RenderLimit};

/// LRU payload: the loc transform cache stores an `Arc` so two heads share
/// the same decoded geometry instead of cloning `Model` on every `find`.
struct CachedLoc {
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

// Process-wide by design: LRUs of decoded, immutable loc models shared by
// every client (the TS `mc1`/`mc2` statics). Cache bookkeeping, not
// per-client draw state; eviction is LRU so clients only contend on the lock.
// Only a panic while a lock was held poisons it, and that panic carries on.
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

#[cfg(feature = "render-test-hooks")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderTestLocCacheLayout {
    pub raw_cache: super::RenderTestCacheLayout,
    pub transformed_cache: super::RenderTestCacheLayout,
    pub arc_header_bytes: usize,
    pub model_value_bytes: usize,
}

#[cfg(feature = "render-test-hooks")]
pub fn render_test_cache_layout() -> Option<RenderTestLocCacheLayout> {
    Some(RenderTestLocCacheLayout {
        raw_cache: super::render_test_cache_layout::<CachedLoc>(500)?,
        transformed_cache: super::render_test_cache_layout::<CachedLoc>(30)?,
        arc_header_bytes: 2 * std::mem::size_of::<usize>(),
        model_value_bytes: std::mem::size_of::<Model>(),
    })
}

/// `LocShape.CENTREPIECE_STRAIGHT` from `dash3d/LocShape.ts`; the only shape
/// the `active` fixup compares against.
const CENTREPIECE_STRAIGHT: i32 = 10;
/// A location morph selector shared by the legacy and revision-377 loaders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocMorph {
    pub varbit: i32,
    pub varp: i32,
    pub targets: Vec<i32>,
}

impl Cache {
    /// Resolve the current location form selected by its varbit or varp.
    pub fn resolve_loc(&self, id: usize, varps: &[i32]) -> Option<&LocType> {
        let loc = self.locs.get(id)?;
        let Ok(index) = self
            .loc_morphs
            .binary_search_by_key(&id, |(loc_id, _)| *loc_id)
        else {
            return Some(loc);
        };
        let morph = &self.loc_morphs[index].1;
        let selector = if morph.varbit != -1 {
            let bit = self.varbits.get(usize::try_from(morph.varbit).ok()?)?;
            if bit.startbit < 0 || bit.endbit < bit.startbit || bit.endbit > 31 {
                return None;
            }
            let value = *varps.get(usize::try_from(bit.basevar).ok()?)?;
            let mask = (u32::MAX >> (31 - (bit.endbit - bit.startbit))) as i32;
            (value >> bit.startbit) & mask
        } else {
            *varps.get(usize::try_from(morph.varp).ok()?)?
        };
        let target = *morph.targets.get(usize::try_from(selector).ok()?)?;
        self.locs.get(usize::try_from(target).ok()?)
    }

    /// Opcode 77 makes even an unanimated root a dynamic model source.
    pub fn loc_has_morph(&self, id: usize) -> bool {
        self.loc_morphs
            .binary_search_by_key(&id, |(loc_id, _)| *loc_id)
            .is_ok()
    }
}

pub struct LocType {
    pub id: i32,
    pub model: Option<Vec<i32>>,
    pub shape: Option<Vec<i32>>,
    pub name: String,
    pub desc: String,
    pub recol_s: Option<Vec<u16>>,
    pub recol_d: Option<Vec<u16>>,
    pub width: i32,
    pub length: i32,
    pub blockwalk: bool,
    pub blockrange: bool,
    pub active: bool,
    pub hillskew: bool,
    pub sharelight: bool,
    pub occlude: bool,
    pub anim: i32,
    pub wallwidth: i32,
    pub ambient: i32,
    pub contrast: i32,
    pub op: Vec<Option<String>>,
    pub mapfunction: i32,
    pub mapscene: i32,
    pub mirror: bool,
    pub shadow: bool,
    pub resizex: i32,
    pub resizey: i32,
    pub resizez: i32,
    pub offsetx: i32,
    pub offsety: i32,
    pub offsetz: i32,
    pub forceapproach: i32,
    pub forcedecor: bool,
    pub breakroutefinding: bool,
    pub raiseobject: i32,
}

impl Default for LocType {
    fn default() -> Self {
        LocType {
            id: -1,
            model: None,
            shape: None,
            name: String::new(),
            desc: String::new(),
            recol_s: None,
            recol_d: None,
            width: 1,
            length: 1,
            blockwalk: true,
            blockrange: true,
            active: false,
            hillskew: false,
            sharelight: false,
            occlude: false,
            anim: -1,
            wallwidth: 16,
            ambient: 0,
            contrast: 0,
            op: Vec::new(),
            mapfunction: -1,
            mapscene: -1,
            mirror: false,
            shadow: true,
            resizex: 128,
            resizey: 128,
            resizez: 128,
            offsetx: 0,
            offsety: 0,
            offsetz: 0,
            forceapproach: 0,
            forcedecor: false,
            breakroutefinding: false,
            raiseobject: -1,
        }
    }
}

impl LocType {
    /// Decode location definitions while keeping the morph sidecar internal.
    pub fn unpack(jag: &JagFile) -> Vec<LocType> {
        Self::unpack_locs_with_morphs(jag).0
    }

    /// Decode location definitions and the morph sidecar used by `Cache`.
    pub fn unpack_locs_with_morphs(jag: &JagFile) -> (Vec<LocType>, Vec<(usize, LocMorph)>) {
        let Some(data) = jag.read("loc.dat") else {
            return (Vec::new(), Vec::new());
        };
        let Some(idx_data) = jag.read("loc.idx") else {
            return (Vec::new(), Vec::new());
        };
        let mut dat = Packet::new(data);
        let mut idx = Packet::new(idx_data);
        let num = idx.g2();
        let mut list = Vec::with_capacity(num as usize);
        let mut loc_morphs = Vec::new();
        let mut offset = 2usize;
        for id in 0..num {
            let size = idx.g2();
            dat.pos = offset;
            let mut loc = LocType {
                id,
                ..LocType::default()
            };
            let morph = loc.decode(&mut dat);
            list.push(loc);
            if let Some(morph) = morph {
                loc_morphs.push((id as usize, morph));
            }
            offset += size as usize;
        }
        (list, loc_morphs)
    }

    fn decode(&mut self, dat: &mut Packet) -> Option<LocMorph> {
        let mut active = -1;
        let mut morph = None;
        loop {
            let code = dat.g1();
            if code == 0 {
                break;
            }
            match code {
                1 => {
                    let count = dat.g1();
                    let mut model = Vec::with_capacity(count as usize);
                    let mut shape = Vec::with_capacity(count as usize);
                    for _ in 0..count {
                        model.push(dat.g2());
                        shape.push(dat.g1());
                    }
                    self.model = Some(model);
                    self.shape = Some(shape);
                }
                2 => self.name = dat.gjstr(),
                3 => self.desc = dat.gjstr(),
                5 => {
                    let count = dat.g1();
                    let mut model = Vec::with_capacity(count as usize);
                    for _ in 0..count {
                        model.push(dat.g2());
                    }
                    self.model = Some(model);
                    self.shape = None;
                }
                14 => self.width = dat.g1(),
                15 => self.length = dat.g1(),
                17 => self.blockwalk = false,
                18 => self.blockrange = false,
                19 => {
                    active = dat.g1();
                    if active == 1 {
                        self.active = true;
                    }
                }
                21 => self.hillskew = true,
                22 => self.sharelight = true,
                23 => self.occlude = true,
                24 => {
                    self.anim = dat.g2();
                    if self.anim == 65535 {
                        self.anim = -1;
                    }
                }
                28 => self.wallwidth = dat.g1(),
                29 => self.ambient = dat.g1b(),
                39 => self.contrast = dat.g1b(),
                30..=38 => {
                    // TS array grows past its initial 5 slots on write
                    let index = (code - 30) as usize;
                    if self.op.len() <= index {
                        self.op.resize(index + 1, None);
                    }
                    let s = dat.gjstr();
                    self.op[index] = if s.eq_ignore_ascii_case("hidden") {
                        None
                    } else {
                        Some(s)
                    };
                }
                40 => {
                    let count = dat.g1();
                    let mut recol_s = Vec::with_capacity(count as usize);
                    let mut recol_d = Vec::with_capacity(count as usize);
                    for _ in 0..count {
                        recol_s.push(dat.g2() as u16);
                        recol_d.push(dat.g2() as u16);
                    }
                    self.recol_s = Some(recol_s);
                    self.recol_d = Some(recol_d);
                }
                60 => self.mapfunction = dat.g2(),
                62 => self.mirror = true,
                64 => self.shadow = false,
                65 => self.resizex = dat.g2(),
                66 => self.resizey = dat.g2(),
                67 => self.resizez = dat.g2(),
                68 => self.mapscene = dat.g2(),
                69 => self.forceapproach = dat.g1(),
                70 => self.offsetx = dat.g2b(),
                71 => self.offsety = dat.g2b(),
                72 => self.offsetz = dat.g2b(),
                73 => self.forcedecor = true,
                74 => self.breakroutefinding = true,
                75 => self.raiseobject = dat.g1(),
                77 => {
                    let varbit = dat.g2();
                    let count = dat.g1() as usize;
                    let mut targets = Vec::with_capacity(count + 1);
                    for _ in 0..=count {
                        let target = dat.g2();
                        targets.push(if target == 65535 { -1 } else { target });
                    }
                    morph = Some(LocMorph {
                        varbit: if varbit == 65535 { -1 } else { varbit },
                        varp: -1,
                        targets,
                    });
                }
                _ => eprintln!("Error unrecognised loc config code: {code}"),
            }
        }

        if active == -1 {
            self.active = false;
            let straight = self
                .shape
                .as_ref()
                .map(|s| s.first() == Some(&CENTREPIECE_STRAIGHT))
                .unwrap_or(false);
            if self.model.is_some() && (!self.shape.is_some() || straight) {
                self.active = true;
            }
            if !self.op.is_empty() {
                self.active = true;
            }
        }

        if self.breakroutefinding {
            self.blockwalk = false;
            self.blockrange = false;
        }

        if self.raiseobject == -1 {
            self.raiseobject = if self.blockwalk { 1 } else { 0 };
        }
        morph
    }

    /// `getModel`-availability gate without decoding (Task 3b): the sim
    /// build still skips a loc whose model `getModel` would return `None`
    /// for — no model table, a shape the table does not cover, a `-1`
    /// model id, or model data not yet downloaded — exactly as the TS
    /// null-model placement paths do, but without building the geometry
    /// (the render side decodes lazily). Mirrors `buildModel`'s control
    /// flow; `angle` only flips the mirror model id, which requests the
    /// same file, so it is not consulted.
    pub fn get_model_available(&self, shape: i32, _angle: i32) -> bool {
        // Animated locs place unconditionally: `addLoc` records a
        // `ClientLocAnim` descriptor (the geometry materialises at render
        // time), so no model table is consulted for them.
        if self.anim != -1 {
            return true;
        }
        if let Some(shapes) = &self.shape {
            let mut index = -1;
            for (i, &s) in shapes.iter().enumerate() {
                if s == shape {
                    index = i as i64;
                    break;
                }
            }
            if index == -1 {
                return false;
            }
            let Some(model_ids) = &self.model else {
                return false;
            };
            if index as usize >= model_ids.len() {
                return false;
            }
            let model_id = model_ids[index as usize];
            if model_id == -1 {
                return false;
            }
            Model::request_download(model_id & 0xffff)
        } else {
            if shape != CENTREPIECE_STRAIGHT {
                return false;
            }
            let Some(model_ids) = &self.model else {
                return false;
            };
            let mut ready = true;
            for &model_id in model_ids {
                if !Model::request_download(model_id & 0xffff) {
                    ready = false;
                }
            }
            ready
        }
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
            for (i, &s) in shapes.iter().enumerate() {
                if s == shape {
                    return Model::request_download(models[i] & 0xffff);
                }
            }
            return true;
        } else if shape == CENTREPIECE_STRAIGHT {
            let mut ready = true;
            for &model in models {
                if !Model::request_download(model & 0xffff) {
                    ready = false;
                }
            }
            return ready;
        }

        true
    }

    /// `checkModelAll()` from client-ts (LocType.ts 296-309): every model id
    /// must already be downloaded. Deliberately not short-circuiting — the
    /// TS keeps calling `requestDownload` for the remaining ids.
    pub fn check_model_all(&self) -> bool {
        let Some(models) = &self.model else {
            return true;
        };
        let mut ready = true;
        for &model in models {
            if !Model::request_download(model & 0xffff) {
                ready = false;
            }
        }
        ready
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
    /// transformId)` from client-ts.
    #[expect(
        clippy::too_many_arguments,
        reason = "client-ts `getModel` signature; public API called from client, dash3d, render, client-adapter and the tests"
    )]
    pub fn get_model(
        &self,
        _cache: &Cache,
        shape: i32,
        angle: i32,
        height_sw: i32,
        height_se: i32,
        height_ne: i32,
        height_nw: i32,
        transform_id: i32,
    ) -> Option<Model> {
        self.get_model_shared(
            _cache,
            shape,
            angle,
            height_sw,
            height_se,
            height_ne,
            height_nw,
            transform_id,
        )
        .map(|shared| shared.as_ref().as_ref().clone())
    }

    /// Shared form of `get_model`: hill-skew/sharelight still copy, but a
    /// plain loc hits the process LRU as an `Arc` so two heads share it.
    #[expect(
        clippy::too_many_arguments,
        reason = "client-ts `getModel` signature; public API called from render and client-adapter"
    )]
    pub fn get_model_shared(
        &self,
        _cache: &Cache,
        shape: i32,
        angle: i32,
        height_sw: i32,
        height_se: i32,
        height_ne: i32,
        height_nw: i32,
        transform_id: i32,
    ) -> Option<Arc<RenderModel>> {
        let mut modified = self.build_model(shape, angle, transform_id)?;

        if self.hillskew || self.sharelight {
            modified =
                Arc::new(Model::hill_skew_copy(&modified, self.hillskew, self.sharelight).into());
        }

        if self.hillskew {
            let ground_y = (height_sw + height_se + height_ne + height_nw) / 4;
            let m = Arc::make_mut(&mut modified);
            let points = m.point_y.as_ref()?;
            let mut points = points.clone();
            let num_points = m.num_points as usize;
            let x = m.point_x.as_ref()?;
            let z = m.point_z.as_ref()?;

            for i in 0..num_points {
                let height_s = height_sw + (((height_se - height_sw) * (x[i] + 64)) / 128);
                let height_n = height_nw + (((height_ne - height_nw) * (x[i] + 64)) / 128);
                let y = height_s + (((height_n - height_s) * (z[i] + 64)) / 128);
                points[i] += y - ground_y;
            }

            m.point_y = Some(points);
            m.recalc_bounding_cylinder();
        }

        Some(modified)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "client-ts `getModel` signature plus the render budget; public API called from dash3d"
    )]
    pub fn try_get_model_for_render(
        &self,
        _cache: &Cache,
        shape: i32,
        angle: i32,
        height_sw: i32,
        height_se: i32,
        height_ne: i32,
        height_nw: i32,
        transform_id: i32,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        let Some(model_ids) = self.model.as_deref() else {
            return Ok(None);
        };
        let model_ids = if let Some(shapes) = self.shape.as_deref() {
            let Some(index) = shapes.iter().position(|&candidate| candidate == shape) else {
                return Ok(None);
            };
            let Some(&id) = model_ids.get(index) else {
                return Ok(None);
            };
            if id == -1 {
                return Ok(None);
            }
            &model_ids[index..index + 1]
        } else {
            if shape != LocShape::CENTREPIECE_STRAIGHT {
                return Ok(None);
            }
            model_ids
        };
        if model_ids.is_empty() {
            return Ok(None);
        }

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
        let Some(base) = (if loaded.len() == 1 {
            loaded.into_iter().next().flatten()
        } else {
            Some(Model::try_combine_for_anim(&loaded, loaded.len(), budget)?)
        }) else {
            return Ok(None);
        };

        let scaled = self.resizex != 128 || self.resizey != 128 || self.resizez != 128;
        let translated = self.offsetx != 0 || self.offsety != 0 || self.offsetz != 0;
        let mut model = Model::try_copy_for_anim(
            &base,
            self.recol_s.is_none(),
            AnimFrame::animate_transparencies(transform_id),
            angle == LocAngle::WEST && transform_id == -1 && !scaled && !translated,
            budget,
        )?;
        if transform_id != -1 {
            model.try_prepare_anim_for_render(budget)?;
            model.animate(transform_id);
            model.label_faces = None;
            model.label_vertices = None;
        }
        for _ in 0..angle {
            model.rotate90();
        }
        if let (Some(rs), Some(rd)) = (&self.recol_s, &self.recol_d) {
            for i in 0..rs.len() {
                model.recolour(rs[i] as i32, rd[i] as i32);
            }
        }
        if scaled {
            model.resize(self.resizex, self.resizey, self.resizez);
        }
        if translated {
            model.translate(self.offsety, self.offsetx, self.offsetz);
        }
        model.try_calculate_normals_for_render(
            (self.ambient & 0xff) + 64,
            (self.contrast & 0xff) * 5 + 768,
            -50,
            -10,
            -50,
            !self.sharelight,
            budget,
        )?;
        if self.raiseobject == 1 {
            model.obj_raise = model.min_y;
        }
        if self.hillskew || self.sharelight {
            model = Model::try_hill_skew_copy(&model, self.hillskew, self.sharelight, budget)?;
        }
        if self.hillskew {
            let model: &mut Model = &mut model;
            let ground_y = (height_sw + height_se + height_ne + height_nw) / 4;
            let num_points = model.num_points as usize;
            let x = model
                .point_x
                .as_ref()
                .ok_or_else(|| RenderLimit::new(budget.resource(), usize::MAX, budget.maximum()))?;
            let z = model
                .point_z
                .as_ref()
                .ok_or_else(|| RenderLimit::new(budget.resource(), usize::MAX, budget.maximum()))?;
            let y = model
                .point_y
                .as_mut()
                .ok_or_else(|| RenderLimit::new(budget.resource(), usize::MAX, budget.maximum()))?;
            for i in 0..num_points {
                let height_s = height_sw + (((height_se - height_sw) * (x[i] + 64)) / 128);
                let height_n = height_nw + (((height_ne - height_nw) * (x[i] + 64)) / 128);
                let height = height_s + (((height_n - height_s) * (z[i] + 64)) / 128);
                y[i] += height - ground_y;
            }
            model.recalc_bounding_cylinder();
        }
        Ok(Some(model))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "client-ts `getModel` signature plus the render budget; public API called from render"
    )]
    pub fn try_get_model_shared_for_render(
        &self,
        cache: &Cache,
        shape: i32,
        angle: i32,
        height_sw: i32,
        height_se: i32,
        height_ne: i32,
        height_nw: i32,
        transform_id: i32,
        budget: &ByteBudget,
    ) -> Result<Option<Arc<RenderModel>>, RenderLimit> {
        let Some(model) = self.try_get_model_for_render(
            cache,
            shape,
            angle,
            height_sw,
            height_se,
            height_ne,
            height_nw,
            transform_id,
            budget,
        )?
        else {
            return Ok(None);
        };
        model.try_into_arc_for_render(budget).map(Some)
    }

    /// `buildModel(shape, angle, transformId)` from client-ts. `typecode`
    /// (the `mc2` key) is computed once up front; the TS computes it in each
    /// branch with the same result.
    fn build_model(&self, shape: i32, angle: i32, transform_id: i32) -> Option<Arc<RenderModel>> {
        let typecode = if let Some(shapes) = &self.shape {
            let mut index = 0i64;
            for (i, &s) in shapes.iter().enumerate() {
                if s == shape {
                    index = i as i64;
                    break;
                }
            }
            (((transform_id as i64) + 1) << 32)
                + ((self.id as i64) << 6)
                + (index << 3)
                + angle as i64
        } else {
            (((transform_id as i64) + 1) << 32) + ((self.id as i64) << 6) + angle as i64
        };

        let mut model: Option<Arc<RenderModel>> = None;

        if self.shape.is_none() {
            if shape != LocShape::CENTREPIECE_STRAIGHT {
                return None;
            }

            {
                let mut cache = mc2();
                if let Some(cached) = cache.find(typecode) {
                    return Some(Arc::clone(&cached.model));
                }
            }

            let model_ids = self.model.as_ref()?;
            let model_count = model_ids.len();
            let flip = self.mirror != (angle > 3);
            let mut temp: Vec<Option<Model>> = Vec::new();

            for mut model_id in model_ids.iter().copied() {
                if flip {
                    model_id += 65536;
                }

                let loaded = {
                    let mut cache = mc1();
                    if let Some(m) = cache.find(model_id as i64) {
                        Arc::clone(&m.model)
                    } else {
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
                        arc
                    }
                };

                if model_count > 1 {
                    temp.push(Some(loaded.as_ref().as_ref().clone()));
                } else {
                    model = Some(loaded);
                }
            }

            if model_count > 1 {
                model = Some(Arc::new(Model::combine_for_anim(&temp, model_count).into()));
            }
        } else {
            let mut index = -1;
            let shapes = self.shape.as_ref()?;
            for (i, &s) in shapes.iter().enumerate() {
                if s == shape {
                    index = i as i32;
                    break;
                }
            }
            if index == -1 {
                return None;
            }

            {
                let mut cache = mc2();
                if let Some(cached) = cache.find(typecode) {
                    return Some(Arc::clone(&cached.model));
                }
            }

            let model_ids = self.model.as_ref()?;
            if index as usize >= model_ids.len() {
                return None;
            }

            let mut model_id = model_ids[index as usize];
            if model_id == -1 {
                return None;
            }

            let flip = self.mirror != (angle > 3);
            if flip {
                model_id += 65536;
            }

            {
                let mut cache = mc1();
                if let Some(m) = cache.find(model_id as i64) {
                    model = Some(Arc::clone(&m.model));
                } else {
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
                    model = Some(arc);
                }
            }
        }

        let model = model?;

        let scaled = self.resizex != 128 || self.resizey != 128 || self.resizez != 128;
        let translated = self.offsetx != 0 || self.offsety != 0 || self.offsetz != 0;

        let mut modified = Model::copy_for_anim(
            &model,
            self.recol_s.is_none(),
            AnimFrame::animate_transparencies(transform_id),
            angle == LocAngle::WEST && transform_id == -1 && !scaled && !translated,
        );

        if transform_id != -1 {
            modified.prepare_anim();
            modified.animate(transform_id);
            modified.label_faces = None;
            modified.label_vertices = None;
        }

        for _ in 0..angle {
            modified.rotate90();
        }

        if let (Some(rs), Some(rd)) = (&self.recol_s, &self.recol_d) {
            for i in 0..rs.len() {
                modified.recolour(rs[i] as i32, rd[i] as i32);
            }
        }

        if scaled {
            modified.resize(self.resizex, self.resizey, self.resizez);
        }

        if translated {
            modified.translate(self.offsety, self.offsetx, self.offsetz);
        }

        modified.calculate_normals(
            (self.ambient & 0xff) + 64,
            (self.contrast & 0xff) * 5 + 768,
            -50,
            -10,
            -50,
            !self.sharelight,
        );

        if self.raiseobject == 1 {
            modified.obj_raise = modified.min_y;
        }

        let arc = Arc::new(modified.into());
        mc2().put(
            CachedLoc {
                model: Arc::clone(&arc),
                links: Links::new(typecode),
            },
            typecode,
        );
        Some(arc)
    }
}
