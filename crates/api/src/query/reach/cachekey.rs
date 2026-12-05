use super::*;

/// Identity for caching packed reach. Scene-static tables rebuild only when
/// [`Self::static_eq`] is false; flood ranks rebuild when the full key changes.
///
/// Loc static generation and the loc model stamp stay as separate fields so a
/// door toggle cannot XOR-alias a scenery bump (and vice versa).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReachCacheKey {
    pub scene_generation: u64,
    pub loc_static_generation: u64,
    pub loc_model_stamp: u64,
    pub available: bool,
    pub base_x: i32,
    pub base_z: i32,
    pub level: i32,
    pub width: i32,
    pub height: i32,
    pub here: Option<(i32, i32, i32)>,
    pub canlight_stamp: u64,
}

impl ReachCacheKey {
    pub fn from_parts(
        scene_generation: u64,
        loc_static_generation: u64,
        loc_model_stamp: u64,
        scene: &SceneView,
        here: Option<WorldTile>,
        canlight: Option<CanlightPlane<'_>>,
    ) -> Self {
        Self {
            scene_generation,
            loc_static_generation,
            loc_model_stamp,
            available: scene.available,
            base_x: scene.base_x,
            base_z: scene.base_z,
            level: scene.level,
            width: scene.width,
            height: scene.height,
            here: here.map(|t| (t.x, t.z, t.level)),
            canlight_stamp: canlight_stamp(canlight),
        }
    }

    pub fn static_eq(self, other: Self) -> bool {
        self.scene_generation == other.scene_generation
            && self.loc_static_generation == other.loc_static_generation
            && self.loc_model_stamp == other.loc_model_stamp
            && self.available == other.available
            && self.base_x == other.base_x
            && self.base_z == other.base_z
            && self.level == other.level
            && self.width == other.width
            && self.height == other.height
            && self.canlight_stamp == other.canlight_stamp
    }

    /// Non-zero stamp for isolate fingerprinting. `0` is reserved for
    /// posts that still fingerprint the packed vectors.
    pub fn stamp(self) -> u64 {
        let mut h = self.scene_generation.wrapping_add(1);
        h ^= self.loc_static_generation.rotate_left(7);
        h ^= self.loc_model_stamp.rotate_left(17);
        h ^= self.canlight_stamp.rotate_left(13);
        h = h.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^= (self.available as u64) << 1;
        h ^= (self.base_x as u64).wrapping_mul(0x0100_0001);
        h ^= (self.base_z as u64).rotate_left(11);
        h ^= (self.level as u64) << 32;
        h ^= (self.width as u64) << 16;
        h ^= self.height as u64;
        if let Some((x, z, level)) = self.here {
            h ^= (x as u64).wrapping_mul(0x517c_c1b7);
            h ^= (z as u64).rotate_left(21);
            h ^= (level as u64) << 40;
        } else {
            h ^= 0xA5A5_A5A5_A5A5_A5A5;
        }
        h | 1
    }
}

fn canlight_stamp(plane: Option<CanlightPlane<'_>>) -> u64 {
    let Some(p) = plane else {
        return 0;
    };
    let mut h = p.bits.len() as u64;
    h ^= (p.origin_x as u64).wrapping_mul(0x9E37);
    h ^= (p.origin_z as u64).rotate_left(11);
    h ^= (p.width as u64) << 16;
    h ^= p.height as u64;
    if let Some(&w) = p.bits.first() {
        h ^= w;
    }
    if let Some(&w) = p.bits.last() {
        h ^= w.rotate_left(17);
    }
    if p.bits.len() > 2 {
        h ^= p.bits[p.bits.len() / 2];
    }
    h | 1
}

/// Per-slot cache of packed reach. Scene-static walkable/step/canlight
/// rebuild when the collision/scene generation changes; flood ranks rebuild
/// when the player tile changes on that same scene.
///
/// The packed view is `Arc` so a cache hit is a refcount bump, not a deep
/// clone. The flood is stored beside it so bank approaches reuse the BFS.
#[derive(Debug)]
pub struct ReachPackCache {
    key: Option<ReachCacheKey>,
    view: Arc<ReachQueryView>,
    flood: Option<Arc<ReachFlood>>,
    static_rebuilds: u64,
    flood_packs: u64,
}

impl Default for ReachPackCache {
    fn default() -> Self {
        Self {
            key: None,
            view: Arc::new(ReachQueryView::unavailable()),
            flood: None,
            static_rebuilds: 0,
            flood_packs: 0,
        }
    }
}

impl ReachPackCache {
    pub fn static_rebuilds(&self) -> u64 {
        self.static_rebuilds
    }

    pub fn flood_packs(&self) -> u64 {
        self.flood_packs
    }

    pub fn contains(&self, key: &ReachCacheKey) -> bool {
        self.key.as_ref() == Some(key)
    }

    pub fn view(&self) -> &ReachQueryView {
        self.view.as_ref()
    }

    pub fn view_arc(&self) -> Arc<ReachQueryView> {
        Arc::clone(&self.view)
    }

    pub fn flood_arc(&self) -> Option<Arc<ReachFlood>> {
        self.flood.clone()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn pack(
        &mut self,
        key: ReachCacheKey,
        scene: &SceneView,
        flood: Option<Arc<ReachFlood>>,
        canlight: Option<CanlightPlane<'_>>,
    ) -> Arc<ReachQueryView> {
        if self.key.as_ref() == Some(&key) {
            return Arc::clone(&self.view);
        }
        let reuse_static = self.key.is_some_and(|k| k.static_eq(key)) && self.view.available;
        if reuse_static {
            let current =
                std::mem::replace(&mut self.view, Arc::new(ReachQueryView::unavailable()));
            let mut prev = match Arc::try_unwrap(current) {
                Ok(view) => view,
                Err(shared) => (*shared).clone(),
            };
            self.view = Arc::new(overlay_flood(&mut prev, flood.as_deref()));
            self.flood = flood;
            self.key = Some(key);
            self.flood_packs += 1;
            return Arc::clone(&self.view);
        }
        self.view = Arc::new(pack_reach_query_plane(scene, flood.as_deref(), canlight));
        self.flood = flood;
        self.key = Some(key);
        self.static_rebuilds += 1;
        self.flood_packs += 1;
        Arc::clone(&self.view)
    }
}

fn overlay_flood(prev: &mut ReachQueryView, flood: Option<&ReachFlood>) -> ReachQueryView {
    let Some(flood) = flood else {
        return ReachQueryView::unavailable();
    };
    let (reachable, reachable_adj) = flood.pack_u32();
    let (exact_rank, adjacent_rank) = flood.ranks();
    ReachQueryView {
        available: true,
        base_x: flood.base_x,
        base_z: flood.base_z,
        level: flood.level,
        width: flood.width,
        height: flood.height,
        walkable: std::mem::take(&mut prev.walkable),
        reachable,
        reachable_adj,
        exact_rank: exact_rank.to_vec(),
        adjacent_rank: adjacent_rank.to_vec(),
        step: std::mem::take(&mut prev.step),
        canlight: std::mem::take(&mut prev.canlight),
    }
}
