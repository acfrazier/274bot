// Port of `~/experiments/Server/webclient/src/config/SpotType.ts`. `seq` is
// resolved by `Cache::unpack` once the seq table is loaded (TS links it in
// `init` when `SeqType.list` exists).
use std::sync::{LazyLock, Mutex, MutexGuard};

use crate::dash3d::model::RenderModel;
use crate::dash3d::Model;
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
    CACHE.lock().expect("SpotType model cache lock poisoned")
}

#[cfg(feature = "render-test-hooks")]
pub fn render_test_cache_layout() -> Option<crate::config::RenderTestCacheLayout> {
    crate::config::render_test_cache_layout::<Model>(30)
}

pub struct SpotType {
    pub id: i32,
    pub model: i32,
    pub anim: i32,
    pub seq: Option<usize>,
    pub recol_s: [u16; 6],
    pub recol_d: [u16; 6],
    pub resizeh: i32,
    pub resizev: i32,
    pub angle: i32,
    pub ambient: i32,
    pub contrast: i32,
}

impl Default for SpotType {
    fn default() -> Self {
        SpotType {
            id: 0,
            model: 0,
            anim: -1,
            seq: None,
            recol_s: [0; 6],
            recol_d: [0; 6],
            resizeh: 128,
            resizev: 128,
            angle: 0,
            ambient: 0,
            contrast: 0,
        }
    }
}

impl SpotType {
    pub fn unpack(jag: &JagFile) -> Vec<SpotType> {
        let Some(data) = jag.read("spotanim.dat") else {
            return Vec::new();
        };
        let mut dat = Packet::new(data);
        let num = dat.g2();
        let mut list = Vec::with_capacity(num as usize);
        for id in 0..num {
            let mut spot = SpotType {
                id,
                ..SpotType::default()
            };
            spot.decode(&mut dat);
            list.push(spot);
        }
        list
    }

    fn decode(&mut self, dat: &mut Packet) {
        loop {
            let code = dat.g1();
            match code {
                0 => break,
                1 => self.model = dat.g2(),
                2 => self.anim = dat.g2(),
                4 => self.resizeh = dat.g2(),
                5 => self.resizev = dat.g2(),
                6 => self.angle = dat.g2(),
                7 => self.ambient = dat.g1(),
                8 => self.contrast = dat.g1(),
                40..=59 => self.decode_recol(code, dat),
                _ => eprintln!("Error unrecognised spotanim config code: {code}"),
            }
        }
    }

    fn decode_recol(&mut self, code: i32, dat: &mut Packet) {
        if code < 50 {
            self.recol_s[(code - 40) as usize] = dat.g2() as u16;
        } else {
            self.recol_d[(code - 50) as usize] = dat.g2() as u16;
        }
    }

    /// `getTempModel2()` from client-ts.
    pub fn get_temp_model2(&self, _cache: &crate::config::Cache) -> Option<Model> {
        {
            let mut cache = model_cache();
            if let Some(model) = cache.find(self.id as i64) {
                return Some(model.as_ref().clone());
            }
        }

        let mut model = Model::load(self.model)?;

        // The guard is `recol_s[0] != 0`, matching `SpotType.ts` `getTempModel2`
        // and the Java 274 client (`SpotType.java`): if the first recolor
        // source is set, ALL six pairs are applied. Deliberately not per-index
        // — that would deviate from both sources of truth.
        for i in 0..6 {
            if self.recol_s[0] != 0 {
                model.recolour(self.recol_s[i] as i32, self.recol_d[i] as i32);
            }
        }

        model_cache().put(model.clone().into(), self.id as i64);
        Some(model)
    }

    pub fn try_get_temp_model2_for_render(
        &self,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        {
            let mut cache = model_cache();
            if let Some(model) = cache.find(self.id as i64) {
                return model.try_clone_for_render(budget).map(Some);
            }
        }

        let Some(mut model) = Model::try_load_for_render(self.model, budget)? else {
            return Ok(None);
        };

        for i in 0..6 {
            if self.recol_s[0] != 0 {
                model.recolour(self.recol_s[i] as i32, self.recol_d[i] as i32);
            }
        }

        let cached = model
            .try_clone_for_render(&crate::dash3d::model_source::shared_model_budget(budget))?;
        model_cache().put(cached, self.id as i64);
        Ok(Some(model))
    }
}
