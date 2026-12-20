// Port of `~/experiments/Server/webclient/src/config/ObjType.ts` (decode,
// reset and `genCert`, plus the wear/head model methods and the 2D
// `getSprite` render).
use std::sync::{LazyLock, Mutex, MutexGuard};

use crate::dash3d::model::RenderModel;
use crate::datastruct::LruCache;

mod decode;
mod model;
mod sprite;

pub(crate) use sprite::BudgetedSprite;

// Process-wide by design: an LRU of decoded, immutable models shared by
// every client (the TS `modelCache` static). Cache bookkeeping, not
// per-client draw state; eviction is LRU so clients only contend on the lock.
// Only a panic while the lock was held poisons it, and that panic carries on.
fn model_cache() -> MutexGuard<'static, LruCache<RenderModel>> {
    static CACHE: LazyLock<Mutex<LruCache<RenderModel>>> =
        LazyLock::new(|| Mutex::new(LruCache::new(50)));
    CACHE.lock().expect("ObjType model cache lock poisoned")
}

#[cfg(feature = "render-test-hooks")]
pub fn render_test_cache_layout() -> Option<super::RenderTestCacheLayout> {
    super::render_test_cache_layout::<crate::dash3d::Model>(50)
}

#[derive(Clone)]
pub struct ObjType {
    pub id: i32,
    pub model: i32,
    pub name: String,
    pub desc: String,
    pub recol_s: Option<Vec<u16>>,
    pub recol_d: Option<Vec<u16>>,
    pub zoom2d: i32,
    pub xan2d: i32,
    pub yan2d: i32,
    pub zan2d: i32,
    pub xof2d: i32,
    pub yof2d: i32,
    pub stackable: bool,
    pub cost: i32,
    pub members: bool,
    pub op: [Option<String>; 5],
    pub iop: [Option<String>; 5],
    pub manwear: i32,
    pub manwear2: i32,
    pub manwear_offset: i32,
    pub womanwear: i32,
    pub womanwear2: i32,
    pub womanwear_offset: i32,
    pub manwear3: i32,
    pub womanwear3: i32,
    pub manhead: i32,
    pub manhead2: i32,
    pub womanhead: i32,
    pub womanhead2: i32,
    pub countobj: Option<Vec<u16>>,
    pub countco: Option<Vec<u16>>,
    pub certlink: i32,
    pub certtemplate: i32,
    pub resizex: i32,
    pub resizey: i32,
    pub resizez: i32,
    pub ambient: i32,
    pub contrast: i32,
    /// Client config code 115, used by player equipment teams.
    pub team: i32,
}

impl Default for ObjType {
    fn default() -> Self {
        ObjType {
            id: -1,
            model: 0,
            name: String::new(),
            desc: String::new(),
            recol_s: None,
            recol_d: None,
            zoom2d: 2000,
            xan2d: 0,
            yan2d: 0,
            zan2d: 0,
            xof2d: 0,
            yof2d: 0,
            stackable: false,
            cost: 1,
            members: false,
            op: Default::default(),
            iop: Default::default(),
            manwear: -1,
            manwear2: -1,
            manwear_offset: 0,
            womanwear: -1,
            womanwear2: -1,
            womanwear_offset: 0,
            manwear3: -1,
            womanwear3: -1,
            manhead: -1,
            manhead2: -1,
            womanhead: -1,
            womanhead2: -1,
            countobj: None,
            countco: None,
            certlink: -1,
            certtemplate: -1,
            resizex: 128,
            resizey: 128,
            resizez: 128,
            ambient: 0,
            contrast: 0,
            team: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sprite::pix32_bytes_for_pixels;
    use super::*;
    use crate::config::Cache;
    use crate::dash3d::store::tests::CACHE_LOCK;
    use crate::dash3d::store::ModelStore;
    use crate::dash3d::Model;
    use crate::graphics::{Pix3D, Pix3DDraw};
    use crate::io::Packet;
    use crate::render::budget::{RenderBudget, RenderBudgetLimits, RenderResource};

    #[test]
    fn decode_team_code_consumes_payload_and_preserves_alignment() {
        // LostCity 289 ObjType.ts:282-283: code 115 is a one-byte team
        // value. Keep a following known field in the oracle so a decoder that
        // merely ignores 115 cannot pass this framing regression test.
        let mut obj = ObjType::default();
        let mut packet = Packet::new(vec![115, 42, 114, 7, 0]);
        obj.decode(&mut packet);
        assert_eq!(obj.team, 42);
        assert_eq!(obj.contrast, 35);
        assert_eq!(packet.pos, 5);
    }

    /// The sprite/model caches are process-wide statics shared by every test
    /// in this binary, so tests that clear them or depend on their contents
    /// must not interleave (a concurrent clear would evict a hit mid-test).
    /// A failed test poisons the lock; recover so one failure does not
    /// cascade into the rest. The lock is shared with the `ModelStore`
    /// tests (the sprite cache now lives in the store).
    fn lock_caches() -> MutexGuard<'static, ()> {
        CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One 3-vertex, 1-face triangle: v0=(0,40,0), v1=(40,40,0),
    /// v2=(0,0,0). Under `get_sprite` (zoom2d 2000, eye_z 2000, identity
    /// rotations) it projects to screen (16,26)/(26,26)/(16,16) — a ~10x10
    /// front-facing triangle fully inside the 32x32 sprite — with the face
    /// normal (-z) pointing at the light so the shade is bright.
    const MODEL: &[u8] = &[
        7, 7, 7, // vertex order: x+y+z deltas for each of 3 vertices
        1, // face index order: a,b,c are all deltas
        0x40, 0x41, 0x41, // face index deltas: a=0, b=1, c=2 (cumulative)
        0x00, 0xFF, // face colour (HSL 255)
        0x40, 0x68, 0x18, // vertexX deltas: 0, +40, -40
        0x68, 0x40, 0x18, // vertexY deltas: +40, 0, -40
        0x40, 0x40, 0x40, // vertexZ deltas: 0, 0, 0
        0, 3, 0, 1, 0, 0, 0, 0, 0, 0, 0, 3, 0, 3, 0, 3, 0, 3, // trailer
    ];

    fn reset_caches() {
        ModelStore::instance().lock().unwrap().clear();
        crate::render::store::forget_dead_render_sprites();
        model_cache().clear();
        Model::unpack(0, Some(MODEL));
    }

    fn pix3d() -> Pix3DDraw {
        Pix3D::init_colour_table(0.8);
        Pix3DDraw::default()
    }

    /// A `Cache` with every slot up to `len` holding an obj whose id equals
    /// its index and whose model is the synthetic triangle.
    fn cache_of(len: usize) -> Cache {
        let mut cache = Cache::default();
        cache.objs.resize(len, ObjType::default());
        for (i, obj) in cache.objs.iter_mut().enumerate() {
            *obj = ObjType {
                id: i as i32,
                model: 0,
                countobj: Some(vec![0; 10]),
                ..ObjType::default()
            };
        }
        cache
    }

    #[test]
    fn get_sprite_resolves_owi_ohi_and_count_variants() {
        let _guard = lock_caches();
        reset_caches();
        let mut cache = cache_of(100);
        let mut pix = pix3d();

        // non-stackable without countobj: `countobj == null` forces count -1
        cache.objs[10] = ObjType {
            id: 10,
            model: 0,
            countobj: None,
            ..ObjType::default()
        };
        let s = ObjType::get_sprite(&cache, &mut pix, 10, 0, 5).unwrap();
        assert_eq!(s.owi, 32, "non-stackable -> owi 32");
        assert_eq!(
            s.ohi, -1,
            "countobj null forces ohi -1 regardless of the request"
        );

        // stackable with countobj: owi 33, ohi = the requested count
        cache.objs[11].stackable = true;
        let s = ObjType::get_sprite(&cache, &mut pix, 11, 0, 1).unwrap();
        assert_eq!(s.owi, 33, "stackable -> owi 33");
        assert_eq!(s.ohi, 1, "ohi carries the requested count");

        // countco walk: base (non-stackable, countco[0]=5) with count 5
        // resolves the stackable variant 12; owi comes from the *resolved*
        // obj while ohi stays the requested count
        cache.objs[12].stackable = true;
        let mut countobj = vec![0u16; 10];
        let mut countco = vec![0u16; 10];
        countobj[0] = 12;
        countco[0] = 5;
        cache.objs[13] = ObjType {
            id: 13,
            model: 0,
            stackable: false,
            countobj: Some(countobj),
            countco: Some(countco),
            ..ObjType::default()
        };
        let s = ObjType::get_sprite(&cache, &mut pix, 13, 0, 5).unwrap();
        assert_eq!(
            s.owi, 33,
            "count >= threshold resolves the variant; owi from the resolved obj"
        );
        assert_eq!(s.ohi, 5, "ohi stays the requested count");
    }

    #[test]
    fn sprite_cache_hits_same_key_and_unlinks_stale_counts() {
        let _guard = lock_caches();
        reset_caches();
        let cache = cache_of(100);
        let mut pix = pix3d();

        // same id/count: the second call must be a sprite-cache hit, so it
        // must not touch the model at all — with the model dropped from the
        // store (and the model cache cleared), a re-render would fail.
        assert!(ObjType::get_sprite(&cache, &mut pix, 20, 0, 5).is_some());
        model_cache().clear();
        Model::unload(0);
        let hit = ObjType::get_sprite(&cache, &mut pix, 20, 0, 5);
        assert!(
            hit.is_some(),
            "same id/count must hit the sprite cache, not re-render"
        );
        assert_eq!(hit.unwrap().ohi, 5);
        assert!(
            ObjType::get_sprite(&cache, &mut pix, 21, 0, 5).is_none(),
            "a different key is a miss and must need the model"
        );

        // different count: the stale ohi=5 node must be unlinked before the
        // re-put, so the bucket chain holds only the ohi=10 entry (Java
        // `Linkable.unlink()` at ObjType.java 210-212). Without the unlink
        // the appended node is shadowed by the stale head of the chain and
        // this read returns 5.
        Model::unpack(0, Some(MODEL));
        assert!(ObjType::get_sprite(&cache, &mut pix, 22, 0, 5).is_some());
        assert!(ObjType::get_sprite(&cache, &mut pix, 22, 0, 10).is_some());
        let cached_ohi = ModelStore::instance()
            .lock()
            .unwrap()
            .sprite(22)
            .map(|s| s.ohi)
            .unwrap();
        assert_eq!(cached_ohi, 10, "the ohi=5 node must not shadow the re-put");
    }

    #[test]
    fn sprite_cache_evicts_at_capacity_100() {
        let _guard = lock_caches();
        reset_caches();
        let cache = cache_of(150);
        let mut pix = pix3d();

        // capacity 100: the 101st put evicts the least-recently-used entry
        for i in 0..101 {
            assert!(
                ObjType::get_sprite(&cache, &mut pix, i, 0, 1).is_some(),
                "render for obj {i}"
            );
        }
        let mut store = ModelStore::instance().lock().unwrap();
        assert!(
            store.sprite(0).is_none(),
            "the first-put (LRU) entry must be evicted"
        );
        assert!(store.sprite(100).is_some(), "the most recent entry stays");
    }

    #[test]
    fn sprite_drop_shadow_only_when_outline_zero() {
        let _guard = lock_caches();
        reset_caches();
        let cache = cache_of(100);
        let mut pix = pix3d();

        // outline 0: the model must rasterise, and the `3153952` drop-shadow
        // fill applies (Java ObjType.java 290-306)
        let s0 = ObjType::get_sprite(&cache, &mut pix, 30, 0, 1).unwrap();
        assert!(
            s0.data.iter().any(|&p| p != 0),
            "the model must rasterise into the sprite"
        );
        assert!(
            s0.data.contains(&3153952),
            "outline 0 draws the 3153952 drop shadow"
        );

        // outline -1 (the cert-template zoom 1.5x): still renders, but the
        // `else if outline_rgb == 0` shadow fill is skipped
        let s1 = ObjType::get_sprite(&cache, &mut pix, 30, -1, 1).unwrap();
        assert!(
            s1.data.iter().any(|&p| p != 0),
            "outline -1 still renders at 1.5x zoom"
        );
        assert!(
            !s1.data.contains(&3153952),
            "outline -1 must skip the 3153952 fill"
        );
    }

    #[test]
    fn budget_error_in_cert_sprite_restores_raster_state_and_drops_scratch_charge() {
        let _guard = lock_caches();
        reset_caches();
        let mut cache = cache_of(100);
        cache.objs[10].certtemplate = 0;
        cache.objs[10].certlink = 11;

        let sprite_bytes = pix32_bytes_for_pixels(32 * 32).expect("fixture sprite bytes");
        let other_budget = 1 << 20;
        let budget = RenderBudget::new(RenderBudgetLimits {
            head_misc: sprite_bytes,
            ..RenderBudgetLimits::uniform(other_budget)
        });
        let scope = budget.scope();
        let mut pix = pix3d();
        pix.origin_x = 19;
        pix.origin_y = 27;
        pix.scanline = vec![3, 9, 21];
        pix.low_detail = true;

        let error = match ObjType::try_get_sprite_for_render(&cache, &mut pix, 10, 0, 1) {
            Err(error) => error,
            Ok(_) => panic!("the certificate sprite exceeds the one-sprite HeadMisc fixture"),
        };
        assert_eq!(error.resource(), RenderResource::HeadMisc);
        assert_eq!(pix.origin_x, 19);
        assert_eq!(pix.origin_y, 27);
        assert_eq!(pix.scanline, vec![3, 9, 21]);
        assert!(pix.low_detail);
        assert_eq!(
            budget
                .for_resource(RenderResource::HeadMisc)
                .expect("HeadMisc is a byte-budget resource")
                .live(),
            0,
            "the failed nested sprite releases the outer scratch reservation"
        );

        drop(scope);
        ModelStore::instance().lock().unwrap().clear();
        model_cache().clear();
        crate::render::store::reset_render_model_index();
        crate::render::store::forget_dead_render_sprites();
    }
}
