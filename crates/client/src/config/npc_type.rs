// Port of `~/experiments/Server/webclient/src/config/NpcType.ts`. The eager
// `unpack` replaces the lazy `init` + `list(id)` ring buffer: `npc.idx`
// offsets the entries concatenated in `npc.dat` (both files lead with a g2
// count, so entry `id` starts at `2 + sum(idx[0..id])`).
use std::sync::{LazyLock, Mutex, MutexGuard};

use crate::config::Cache;
use crate::dash3d::model::RenderModel;
use crate::dash3d::{AnimFrame, Model};
use crate::datastruct::LruCache;
use crate::io::{JagFile, Packet};
use crate::render::budget::{ByteBudget, RenderLimit};

// Process-wide by design: an LRU of decoded, immutable models shared by
// every client (the TS `modelCache` static). Cache bookkeeping, not
// per-client draw state; eviction is LRU so clients only contend on the lock.
// Only a panic while the lock was held poisons it, and that panic carries on.
fn model_cache() -> MutexGuard<'static, LruCache<RenderModel>> {
    static CACHE: LazyLock<Mutex<LruCache<RenderModel>>> =
        LazyLock::new(|| Mutex::new(LruCache::new(30)));
    CACHE.lock().expect("NpcType model cache lock poisoned")
}

#[cfg(feature = "render-test-hooks")]
pub fn render_test_cache_layout() -> Option<super::RenderTestCacheLayout> {
    super::render_test_cache_layout::<Model>(30)
}

pub struct NpcType {
    pub id: i32,
    pub name: String,
    pub desc: String,
    pub size: i32,
    pub model: Option<Vec<i32>>,
    pub head: Option<Vec<i32>>,
    pub readyanim: i32,
    pub walkanim: i32,
    pub walkanim_b: i32,
    pub walkanim_r: i32,
    pub walkanim_l: i32,
    pub recol_s: Option<Vec<u16>>,
    pub recol_d: Option<Vec<u16>>,
    pub op: Vec<Option<String>>,
    pub minimap: bool,
    pub vislevel: i32,
    pub resizeh: i32,
    pub resizev: i32,
    pub alwaysontop: bool,
    pub ambient: i32,
    pub contrast: i32,
    pub headicon: i32,
    pub turnspeed: i32,
}

impl Default for NpcType {
    fn default() -> Self {
        NpcType {
            id: -1,
            name: String::new(),
            desc: String::new(),
            size: 1,
            model: None,
            head: None,
            readyanim: -1,
            walkanim: -1,
            walkanim_b: -1,
            walkanim_r: -1,
            walkanim_l: -1,
            recol_s: None,
            recol_d: None,
            op: Vec::new(),
            minimap: true,
            vislevel: -1,
            resizeh: 128,
            resizev: 128,
            alwaysontop: false,
            ambient: 0,
            contrast: 0,
            headicon: -1,
            turnspeed: 32,
        }
    }
}

impl NpcType {
    pub fn unpack(jag: &JagFile) -> Vec<NpcType> {
        let Some(data) = jag.read("npc.dat") else {
            return Vec::new();
        };
        let Some(idx_data) = jag.read("npc.idx") else {
            return Vec::new();
        };
        let mut dat = Packet::new(data);
        let mut idx = Packet::new(idx_data);
        let num = idx.g2();
        let mut list = Vec::with_capacity(num as usize);
        let mut offset = 2usize;
        for id in 0..num {
            let size = idx.g2();
            dat.pos = offset;
            let mut npc = NpcType {
                id,
                ..NpcType::default()
            };
            npc.decode(&mut dat);
            list.push(npc);
            offset += size as usize;
        }
        list
    }

    fn decode(&mut self, dat: &mut Packet) {
        loop {
            let code = dat.g1();
            match code {
                0 => break,
                1 => self.model = Some(read_model_ids(dat)),
                2 => self.name = dat.gjstr(),
                3 => self.desc = dat.gjstr(),
                12 => self.size = dat.g1b(),
                13 => self.readyanim = dat.g2(),
                14 => self.walkanim = dat.g2(),
                17 => {
                    self.walkanim = dat.g2();
                    self.walkanim_b = dat.g2();
                    self.walkanim_r = dat.g2();
                    self.walkanim_l = dat.g2();
                }
                _ => self.decode_extended_opcode(code, dat),
            }
        }
    }

    fn decode_extended_opcode(&mut self, code: i32, dat: &mut Packet) {
        match code {
            30..=39 => {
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
            60 => self.head = Some(read_model_ids(dat)),
            // 90, 91, 92 are unused client-side model fields
            90..=92 => dat.pos += 2,
            93 => self.minimap = false,
            95 => self.vislevel = dat.g2(),
            _ => self.decode_appearance_opcode(code, dat),
        }
    }

    fn decode_appearance_opcode(&mut self, code: i32, dat: &mut Packet) {
        match code {
            97 => self.resizeh = dat.g2(),
            98 => self.resizev = dat.g2(),
            99 => self.alwaysontop = true,
            100 => self.ambient = dat.g1b(),
            101 => self.contrast = dat.g1b() * 5,
            102 => self.headicon = dat.g2(),
            103 => self.turnspeed = dat.g2(),
            _ => eprintln!("Error unrecognised npc config code: {code}"),
        }
    }

    fn load_recoloured_models(&self, ids: &[i32]) -> Option<Model> {
        let mut loaded = Vec::with_capacity(ids.len());
        for &id in ids {
            loaded.push(Model::load(id));
        }
        let mut model = if ids.len() == 1 {
            loaded.into_iter().next().flatten()
        } else {
            Some(Model::combine_for_anim(&loaded, loaded.len()))
        };
        self.recolour_loaded_model(model.as_mut());
        model
    }

    fn try_load_recoloured_models_for_render(
        &self,
        ids: &[i32],
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        let (loaded, _loaded_charge) =
            crate::dash3d::model_source::try_load_models_for_render(ids, budget)?;
        let mut model = if ids.len() == 1 {
            loaded.into_iter().next().flatten()
        } else {
            Some(Model::try_combine_for_anim(&loaded, loaded.len(), budget)?)
        };
        self.recolour_render_model(model.as_mut());
        Ok(model)
    }

    fn recolour_loaded_model(&self, model: Option<&mut Model>) {
        if let (Some(model), Some(rs), Some(rd)) = (model, &self.recol_s, &self.recol_d) {
            for i in 0..rs.len() {
                model.recolour(rs[i] as i32, rd[i] as i32);
            }
        }
    }

    fn recolour_render_model(&self, model: Option<&mut RenderModel>) {
        if let (Some(model), Some(rs), Some(rd)) = (model, &self.recol_s, &self.recol_d) {
            for i in 0..rs.len() {
                model.recolour(rs[i] as i32, rd[i] as i32);
            }
        }
    }

    fn load_base_model(&self) -> Option<Model> {
        let cached = {
            let mut model_cache = model_cache();
            model_cache.find(self.id as i64).map(|m| m.as_ref().clone())
        };
        if let Some(model) = cached {
            return Some(model);
        }
        let models = self.model.as_ref()?;
        let mut ready = false;
        for &id in models {
            if !Model::request_download(id) {
                ready = true;
            }
        }
        if ready {
            return None;
        }
        let mut model = self.load_recoloured_models(models);
        if let Some(model) = model.as_mut() {
            model.prepare_anim();
            model.calculate_normals(64, 850, -30, -50, -30, true);
            model_cache().put(model.clone().into(), self.id as i64);
        }
        model
    }

    fn try_load_base_model_for_render(
        &self,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        let cached = {
            let mut model_cache = model_cache();
            model_cache
                .find(self.id as i64)
                .map(|model| model.try_clone_for_render(budget))
        };
        if let Some(model) = cached {
            return Ok(Some(model?));
        }
        let Some(ids) = self.model.as_deref() else {
            return Ok(None);
        };
        let mut missing = false;
        for &id in ids {
            if !Model::request_download(id) {
                missing = true;
            }
        }
        if missing {
            return Ok(None);
        }
        let mut model = self.try_load_recoloured_models_for_render(ids, budget)?;
        if let Some(model) = model.as_mut() {
            model.try_prepare_anim_for_render(budget)?;
            model.try_calculate_normals_for_render(64, 850, [-30, -50, -30], true, budget)?;
            let cached = model
                .try_clone_for_render(&crate::dash3d::model_source::shared_model_budget(budget))?;
            model_cache().put(cached, self.id as i64);
        }
        Ok(model)
    }

    fn finish_temp_model(
        &self,
        tmp: &mut Model,
        primary_transform_id: i32,
        secondary_transform_id: i32,
        seq_mask: Option<&[i32]>,
    ) {
        if primary_transform_id != -1 && secondary_transform_id != -1 {
            tmp.mask_animate(primary_transform_id, secondary_transform_id, seq_mask);
        } else if primary_transform_id != -1 {
            tmp.animate(primary_transform_id);
        }

        if self.resizeh != 128 || self.resizev != 128 {
            tmp.resize(self.resizeh, self.resizev, self.resizeh);
        }

        tmp.calc_bounding_cylinder();
        tmp.label_faces = None;
        tmp.label_vertices = None;

        if self.size == 1 {
            tmp.use_aabb_mouse_check = true;
        }
    }

    /// `getTempModel(primaryTransformId, secondaryTransformId, seqMask)`
    /// from client-ts.
    pub fn get_temp_model(
        &self,
        _cache: &Cache,
        primary_transform_id: i32,
        secondary_transform_id: i32,
        seq_mask: Option<&[i32]>,
    ) -> Option<Model> {
        let base = self.load_base_model()?;

        let mut tmp = Model::temp_model();
        tmp.set(
            &base,
            AnimFrame::animate_transparencies(primary_transform_id)
                && AnimFrame::animate_transparencies(secondary_transform_id),
        );
        self.finish_temp_model(
            &mut tmp,
            primary_transform_id,
            secondary_transform_id,
            seq_mask,
        );
        Some(tmp)
    }

    pub fn try_get_temp_model_for_render(
        &self,
        primary_transform_id: i32,
        secondary_transform_id: i32,
        seq_mask: Option<&[i32]>,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        let Some(base) = self.try_load_base_model_for_render(budget)? else {
            return Ok(None);
        };

        let mut tmp = Model::try_temp_model_for_render(budget)?;
        tmp.try_set_for_render(
            &base,
            AnimFrame::animate_transparencies(primary_transform_id)
                && AnimFrame::animate_transparencies(secondary_transform_id),
            budget,
        )?;
        self.finish_temp_model(
            &mut tmp,
            primary_transform_id,
            secondary_transform_id,
            seq_mask,
        );
        Ok(Some(tmp))
    }

    pub fn try_get_head_for_render(
        &self,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        let Some(heads) = self.head.as_deref() else {
            return Ok(None);
        };
        let mut missing = false;
        for &id in heads {
            if !Model::request_download(id) {
                missing = true;
            }
        }
        if missing {
            return Ok(None);
        }
        self.try_load_recoloured_models_for_render(heads, budget)
    }

    /// `getHead()` from client-ts (NpcType.ts 233-267): the NPC's head
    /// models for the chat-head interface (`IfType.getModel` type 2). Every
    /// head id is queued through `request_download` first (a missing one
    /// sets the flag, so later ids still queue); only when all are
    /// downloaded do the models load and combine, recoloured.
    pub fn get_head(&self) -> Option<Model> {
        let heads = self.head.as_ref()?;
        let mut missing = false;
        for &id in heads {
            if !Model::request_download(id) {
                missing = true;
            }
        }
        if missing {
            return None;
        }
        self.load_recoloured_models(heads)
    }
}

fn read_model_ids(dat: &mut Packet) -> Vec<i32> {
    let count = dat.g1();
    let mut ids = Vec::with_capacity(count as usize);
    for _ in 0..count {
        ids.push(dat.g2());
    }
    ids
}
