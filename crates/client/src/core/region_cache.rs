//! Process-wide shared scene base for one built region, plus the per-bot
//! loc overlay that records what changed since that build.
//!
//! A headless bot needs only the simulation result of `mapBuild`: heights,
//! map flags, the four collision planes and which loc occupies each tile
//! layer. Those are a pure function of the map squares, the loc table and
//! the low-memory build level, so every bot in the same region shares one
//! immutable [`SharedRegionBase`]. Bots never mutate it: collision planes
//! are copy-on-write `Arc`s and loc changes land in the bot's own
//! [`LocOverlay`], which holds only the tiles whose loc state differs from
//! the base.
//!
//! The base is extracted from a full [`World`] build, so its tile state is
//! exactly what the world held after `finish_build`. The overlay replays
//! the same `World` operations (`del_*`, `set_*`, `add_scenery`) on a
//! per-tile copy, including the five-sprite limit and the sprite level that
//! `del_sprite` reads, so queries answer as the world would.

use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use crate::config::Cache;
use crate::core::build::{LocPlacer, Placement};
use crate::core::world::LevelHeightmaps;
use crate::core::World;
use crate::dash3d::{BuildArea, CollisionMap};
use crate::io::ClientRevision;

const SIZE: usize = BuildArea::SIZE as usize;
const LEVELS: usize = BuildArea::LEVELS as usize;
/// Strong recently-used regions kept after their last bot leaves, so a bot
/// that walks back into a region reuses it.
const RECENT_REGIONS: usize = 12;
/// `World::set_sprite` refuses a tile that already holds this many sprites.
const MAX_TILE_SPRITES: usize = 5;

/// Map flags `mapl[level][x][z]` as `Client` stores them.
pub type MapFlags = Vec<Vec<Vec<u8>>>;

/// One wall, wall-decoration or ground-decoration occupant: its typecode and
/// the low byte of `typecode2` (`(angle << 6) | shape`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocWord {
    pub typecode: i32,
    pub info: u8,
}

/// One scene sprite reference on a tile, as `World` sprites carry it. A
/// multi-tile sprite is referenced from every tile it spans; `level` is the
/// sprite's own level, which `World::del_sprite` walks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SceneSprite {
    pub typecode: i32,
    pub info: u8,
    pub level: i8,
    pub min_x: u8,
    pub min_z: u8,
    pub max_x: u8,
    pub max_z: u8,
}

impl SceneSprite {
    /// `get_scene`'s match: a loc sprite whose footprint starts on the tile.
    fn anchored_at(&self, x: i32, z: i32) -> bool {
        (self.typecode >> 29) & 0x3 == 2 && i32::from(self.min_x) == x && i32::from(self.min_z) == z
    }

    fn word(&self) -> LocWord {
        LocWord {
            typecode: self.typecode,
            info: self.info,
        }
    }
}

/// The complete loc state of one primary tile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TileLocs {
    pub wall: Option<LocWord>,
    pub decor: Option<LocWord>,
    pub ground_decor: Option<LocWord>,
    /// Sprite references in the tile's slot order.
    pub sprites: Vec<SceneSprite>,
}

/// Storage slots, ordered as the snapshot sweep reads a tile.
mod slot {
    pub const WALL: u8 = 0;
    pub const SPRITE: u8 = 1;
    pub const GROUND_DECOR: u8 = 2;
    pub const WALL_DECOR: u8 = 3;
}

/// One static loc slot of a tile. For wall, wall-decoration and
/// ground-decoration slots `value` is the typecode; for sprite slots it is
/// the index into [`SharedRegionBase`]'s sprite table.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackedStaticLoc {
    pub x: u8,
    pub z: u8,
    /// Bits 0..2: post-`push_down` level. Bits 2..4: storage slot.
    pub level_layer: u8,
    pub info: u8,
    pub value: i32,
}

impl PackedStaticLoc {
    fn level(&self) -> usize {
        usize::from(self.level_layer & 0x3)
    }

    fn slot(&self) -> u8 {
        (self.level_layer >> 2) & 0x3
    }

    fn sort_key(&self) -> u32 {
        ((self.level() as u32) << 18)
            | (u32::from(self.x) << 10)
            | (u32::from(self.z) << 2)
            | u32::from(self.slot())
    }
}

/// Everything that determines a region build's simulation result.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RegionKey {
    /// `Arc::as_ptr` of the loc table; the base also keeps a `Weak` to it so
    /// a reused address never matches a dead table.
    pub cache_identity: usize,
    pub revision: ClientRevision,
    pub centre_zone_x: i32,
    pub centre_zone_z: i32,
    /// `lowmem` after the underground-pass override.
    pub effective_lowmem: bool,
    /// `minusedlevel` in low memory, otherwise 0.
    pub build_level: u8,
    /// Digest of the map-square ids and their land/loc bytes.
    pub data_digest: u64,
}

impl RegionKey {
    /// Digest of the requested squares and their parked bytes.
    pub fn digest(
        index: &[i32],
        ground_file: &[i32],
        location_file: &[i32],
        ground: &[Option<Vec<u8>>],
        location: &[Option<Vec<u8>>],
    ) -> u64 {
        let mut hasher = std::hash::DefaultHasher::new();
        index.hash(&mut hasher);
        ground_file.hash(&mut hasher);
        location_file.hash(&mut hasher);
        ground.hash(&mut hasher);
        location.hash(&mut hasher);
        hasher.finish()
    }
}

/// The immutable simulation result of one region build.
pub struct SharedRegionBase {
    key: Option<RegionKey>,
    /// `(effective_lowmem, build_level)` of the build this came from; `None`
    /// for the pre-build and logout states, which have no squares.
    params: Option<(bool, i32)>,
    cache: Weak<Cache>,
    /// Heights `[4][105][105]` after the load and fade passes.
    pub groundh: Arc<LevelHeightmaps>,
    /// Map flags `[4][104][104]`.
    pub mapl: Arc<MapFlags>,
    /// Collision planes after the loc and `MapFlag::BLOCK` passes.
    pub base_collision: [Arc<CollisionMap>; 4],
    static_locs: Box<[PackedStaticLoc]>,
    /// `row_offsets[level * 104 + x]..row_offsets[level * 104 + x + 1]`
    /// slices the entries of column `(level, x)`.
    row_offsets: Box<[u32; LEVELS * SIZE + 1]>,
    sprites: Box<[SceneSprite]>,
}

impl SharedRegionBase {
    /// Extract the simulation result from a just-built world.
    pub(crate) fn extract(
        key: Option<RegionKey>,
        params: (bool, i32),
        cache: &Arc<Cache>,
        world: &World,
        collision: [Arc<CollisionMap>; 4],
        groundh: LevelHeightmaps,
        mapl: MapFlags,
    ) -> Self {
        let mut locs = Vec::new();
        let mut sprites: Vec<SceneSprite> = Vec::new();
        let mut sprite_ids: HashMap<usize, u32> = HashMap::new();
        for level in 0..LEVELS {
            for x in 0..SIZE {
                for z in 0..SIZE {
                    let Some(tile) = world.square(level as i32, x as i32, z as i32) else {
                        continue;
                    };
                    let push = |locs: &mut Vec<PackedStaticLoc>, slot: u8, info: u8, value| {
                        locs.push(PackedStaticLoc {
                            x: x as u8,
                            z: z as u8,
                            level_layer: level as u8 | (slot << 2),
                            info,
                            value,
                        });
                    };
                    if let Some(wall) = tile.wall.as_deref() {
                        push(&mut locs, slot::WALL, wall.typecode2 as u8, wall.typecode);
                    }
                    for i in 0..tile.sprite_count as usize {
                        let Some(index) = tile.sprite(i) else {
                            continue;
                        };
                        let Some(sprite) = world.sprites.get(index).and_then(Option::as_ref) else {
                            continue;
                        };
                        let id = *sprite_ids.entry(index).or_insert_with(|| {
                            sprites.push(SceneSprite {
                                typecode: sprite.typecode,
                                info: sprite.typecode2 as u8,
                                level: sprite.level as i8,
                                min_x: sprite.min_tile_x as u8,
                                min_z: sprite.min_tile_z as u8,
                                max_x: sprite.max_tile_x as u8,
                                max_z: sprite.max_tile_z as u8,
                            });
                            (sprites.len() - 1) as u32
                        });
                        push(&mut locs, slot::SPRITE, 0, id as i32);
                    }
                    if let Some(gd) = tile.ground_decor.as_deref() {
                        push(
                            &mut locs,
                            slot::GROUND_DECOR,
                            gd.typecode2 as u8,
                            gd.typecode,
                        );
                    }
                    if let Some(decor) = tile.decor.as_deref() {
                        push(
                            &mut locs,
                            slot::WALL_DECOR,
                            decor.typecode2 as u8,
                            decor.typecode,
                        );
                    }
                }
            }
        }
        // The sweep above already emits (level, x, z, slot) order; keep the
        // assertion cheap and the order stable for multi-sprite tiles.
        debug_assert!(locs.is_sorted_by_key(PackedStaticLoc::sort_key));
        let mut row_offsets = Box::new([0u32; LEVELS * SIZE + 1]);
        let mut cursor = 0usize;
        for (row, offset) in row_offsets.iter_mut().take(LEVELS * SIZE).enumerate() {
            *offset = cursor as u32;
            while cursor < locs.len()
                && locs[cursor].level() * SIZE + usize::from(locs[cursor].x) == row
            {
                cursor += 1;
            }
        }
        row_offsets[LEVELS * SIZE] = locs.len() as u32;
        SharedRegionBase {
            key,
            params: Some(params),
            cache: Arc::downgrade(cache),
            groundh: Arc::new(groundh),
            mapl: Arc::new(mapl),
            base_collision: collision,
            static_locs: locs.into_boxed_slice(),
            row_offsets,
            sprites: sprites.into_boxed_slice(),
        }
    }

    /// The pre-build state every new client starts from: zero heights and
    /// flags, open collision, no locs.
    pub fn empty() -> Arc<SharedRegionBase> {
        static EMPTY: LazyLock<Arc<SharedRegionBase>> = LazyLock::new(|| {
            Arc::new(SharedRegionBase {
                key: None,
                params: None,
                cache: Weak::new(),
                groundh: Arc::new(vec![vec![vec![0; SIZE + 1]; SIZE + 1]; LEVELS]),
                mapl: Arc::new(vec![vec![vec![0; SIZE]; SIZE]; LEVELS]),
                base_collision: std::array::from_fn(|_| Arc::new(CollisionMap::new())),
                static_locs: Box::new([]),
                row_offsets: Box::new([0; LEVELS * SIZE + 1]),
                sprites: Box::new([]),
            })
        });
        EMPTY.clone()
    }

    /// No locs and open collision over the given heights and flags (the
    /// state logout leaves).
    pub fn with_terrain(groundh: Arc<LevelHeightmaps>, mapl: Arc<MapFlags>) -> SharedRegionBase {
        let empty = Self::empty();
        SharedRegionBase {
            key: None,
            params: None,
            cache: Weak::new(),
            groundh,
            mapl,
            base_collision: empty.base_collision.clone(),
            static_locs: Box::new([]),
            row_offsets: Box::new([0; LEVELS * SIZE + 1]),
            sprites: Box::new([]),
        }
    }

    /// `(effective_lowmem, build_level)` of the build, when built.
    pub fn build_params(&self) -> Option<(bool, i32)> {
        self.params
    }

    pub fn key(&self) -> Option<&RegionKey> {
        self.key.as_ref()
    }

    /// Number of static loc slots (walls, decor, ground decor, sprite refs).
    pub fn static_loc_count(&self) -> usize {
        self.static_locs.len()
    }

    /// Heap bytes this base owns, excluding allocator overhead.
    pub fn heap_bytes(&self) -> usize {
        let heights = (self.groundh.len() + self.groundh.iter().map(Vec::len).sum::<usize>())
            * std::mem::size_of::<Vec<i32>>()
            + LEVELS * (SIZE + 1) * (SIZE + 1) * std::mem::size_of::<i32>();
        let flags = (self.mapl.len() + self.mapl.iter().map(Vec::len).sum::<usize>())
            * std::mem::size_of::<Vec<u8>>()
            + LEVELS * SIZE * SIZE;
        heights
            + flags
            + LEVELS * SIZE * std::mem::size_of::<[i32; SIZE]>()
            + std::mem::size_of_val(&*self.static_locs)
            + std::mem::size_of_val(&*self.row_offsets)
            + std::mem::size_of_val(&*self.sprites)
    }

    fn tile_slice(&self, level: i32, x: i32, z: i32) -> &[PackedStaticLoc] {
        if !in_area(level, x, z) {
            return &[];
        }
        let row = level as usize * SIZE + x as usize;
        let start = self.row_offsets[row] as usize;
        let end = self.row_offsets[row + 1] as usize;
        let column = &self.static_locs[start..end];
        let z = z as u8;
        let first = column.partition_point(|loc| loc.z < z);
        let last = first + column[first..].partition_point(|loc| loc.z == z);
        &column[first..last]
    }

    fn word(&self, level: i32, x: i32, z: i32, wanted: u8) -> Option<LocWord> {
        self.tile_slice(level, x, z)
            .iter()
            .find(|loc| loc.slot() == wanted)
            .map(|loc| LocWord {
                typecode: loc.value,
                info: loc.info,
            })
    }

    fn tile_sprites(&self, level: i32, x: i32, z: i32) -> impl Iterator<Item = &SceneSprite> {
        self.tile_slice(level, x, z)
            .iter()
            .filter(|loc| loc.slot() == slot::SPRITE)
            .map(|loc| &self.sprites[loc.value as usize])
    }

    /// The full loc state of a tile.
    pub fn tile_locs(&self, level: i32, x: i32, z: i32) -> TileLocs {
        let mut tile = TileLocs::default();
        for loc in self.tile_slice(level, x, z) {
            let word = Some(LocWord {
                typecode: loc.value,
                info: loc.info,
            });
            match loc.slot() {
                slot::WALL => tile.wall = word,
                slot::SPRITE => tile.sprites.push(self.sprites[loc.value as usize]),
                slot::GROUND_DECOR => tile.ground_decor = word,
                _ => tile.decor = word,
            }
        }
        tile
    }

    fn matches(&self, key: &RegionKey, cache: &Arc<Cache>) -> bool {
        self.key.as_ref() == Some(key)
            && self.cache.strong_count() > 0
            && std::ptr::eq(self.cache.as_ptr(), Arc::as_ptr(cache))
    }
}

fn in_area(level: i32, x: i32, z: i32) -> bool {
    (0..LEVELS as i32).contains(&level)
        && (0..SIZE as i32).contains(&x)
        && (0..SIZE as i32).contains(&z)
}

/// The process-wide region table: every region some bot occupies, plus a
/// short strong list of recently used ones.
#[derive(Default)]
struct RegionCache {
    active: HashMap<RegionKey, Weak<SharedRegionBase>>,
    recent: VecDeque<Arc<SharedRegionBase>>,
}

static REGIONS: LazyLock<Mutex<RegionCache>> = LazyLock::new(Mutex::default);

fn regions() -> std::sync::MutexGuard<'static, RegionCache> {
    REGIONS.lock().unwrap_or_else(|p| p.into_inner())
}

impl RegionCache {
    fn touch(&mut self, base: &Arc<SharedRegionBase>) {
        if let Some(at) = self.recent.iter().position(|r| Arc::ptr_eq(r, base)) {
            if at == 0 {
                return;
            }
            let entry = self.recent.remove(at).expect("position is in range");
            self.recent.push_front(entry);
        } else {
            self.recent.push_front(base.clone());
            self.recent.truncate(RECENT_REGIONS);
        }
    }
}

/// A live shared base for `key`, if any bot or the recent list holds one.
pub(crate) fn lookup_region(key: &RegionKey, cache: &Arc<Cache>) -> Option<Arc<SharedRegionBase>> {
    let mut table = regions();
    let found = table
        .active
        .get(key)
        .and_then(Weak::upgrade)
        .filter(|base| base.matches(key, cache))?;
    table.touch(&found);
    Some(found)
}

/// Publish a freshly built base under its key.
pub(crate) fn publish_region(base: &Arc<SharedRegionBase>) {
    let Some(key) = base.key.clone() else {
        return;
    };
    let mut table = regions();
    table.active.retain(|_, weak| weak.strong_count() > 0);
    table.active.insert(key, Arc::downgrade(base));
    table.touch(base);
}

/// Shared regions currently alive (tests and diagnostics).
pub fn live_region_count() -> usize {
    regions()
        .active
        .values()
        .filter(|weak| weak.strong_count() > 0)
        .count()
}

/// Per-bot tile states that differ from the shared base. Empty (and
/// allocation-free) until the first loc change.
#[derive(Default)]
pub struct LocOverlay {
    tiles: HashMap<(u8, u8, u8), TileLocs>,
}

impl LocOverlay {
    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    pub fn clear(&mut self) {
        self.tiles = HashMap::new();
    }

    pub fn tile(&self, level: i32, x: i32, z: i32) -> Option<&TileLocs> {
        if !in_area(level, x, z) {
            return None;
        }
        self.tiles.get(&(level as u8, x as u8, z as u8))
    }

    /// Changed tiles, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = ((i32, i32, i32), &TileLocs)> {
        self.tiles
            .iter()
            .map(|(&(l, x, z), tile)| ((i32::from(l), i32::from(x), i32::from(z)), tile))
    }
}

/// One tile's effective loc state: the overlay copy when the tile changed,
/// else the shared base.
#[derive(Clone, Copy)]
pub struct TileView<'a> {
    base: &'a SharedRegionBase,
    overlay: Option<&'a TileLocs>,
    level: i32,
    x: i32,
    z: i32,
}

impl<'a> TileView<'a> {
    pub fn new(
        base: &'a SharedRegionBase,
        overlay: &'a LocOverlay,
        level: i32,
        x: i32,
        z: i32,
    ) -> Self {
        TileView {
            base,
            overlay: overlay.tile(level, x, z),
            level,
            x,
            z,
        }
    }

    pub fn wall(&self) -> Option<LocWord> {
        match self.overlay {
            Some(tile) => tile.wall,
            None => self.base.word(self.level, self.x, self.z, slot::WALL),
        }
    }

    pub fn decor(&self) -> Option<LocWord> {
        match self.overlay {
            Some(tile) => tile.decor,
            None => self.base.word(self.level, self.x, self.z, slot::WALL_DECOR),
        }
    }

    pub fn ground_decor(&self) -> Option<LocWord> {
        match self.overlay {
            Some(tile) => tile.ground_decor,
            None => self
                .base
                .word(self.level, self.x, self.z, slot::GROUND_DECOR),
        }
    }

    /// `World::get_scene`: the first loc sprite anchored on this tile.
    pub fn scene_sprite(&self) -> Option<SceneSprite> {
        let (x, z) = (self.x, self.z);
        match self.overlay {
            Some(tile) => tile.sprites.iter().find(|s| s.anchored_at(x, z)).copied(),
            None => self
                .base
                .tile_sprites(self.level, x, z)
                .find(|s| s.anchored_at(x, z))
                .copied(),
        }
    }

    pub fn scene(&self) -> Option<LocWord> {
        self.scene_sprite().map(|s| s.word())
    }

    /// `World::type_code2`: the info byte of the layer carrying `typecode`,
    /// or -1.
    pub fn type_code2(&self, typecode: i32) -> i32 {
        for word in [self.wall(), self.decor(), self.ground_decor()]
            .into_iter()
            .flatten()
        {
            if word.typecode == typecode {
                return i32::from(word.info);
            }
        }
        let info = match self.overlay {
            Some(tile) => tile
                .sprites
                .iter()
                .find(|s| s.typecode == typecode)
                .map(|s| s.info),
            None => self
                .base
                .tile_sprites(self.level, self.x, self.z)
                .find(|s| s.typecode == typecode)
                .map(|s| s.info),
        };
        info.map_or(-1, i32::from)
    }

    fn sprite_count(&self) -> usize {
        match self.overlay {
            Some(tile) => tile.sprites.len(),
            None => self.base.tile_sprites(self.level, self.x, self.z).count(),
        }
    }
}

/// Visit every occupied layer of `level` in snapshot sweep order: x, then
/// z, then wall, scene sprite, ground decoration, wall decoration. `f`
/// receives `(x, z, layer, word)` with `layer` a `LocLayer` constant.
pub fn for_each_loc_on_level(
    base: &SharedRegionBase,
    overlay: &LocOverlay,
    level: i32,
    mut f: impl FnMut(i32, i32, i32, LocWord),
) {
    use crate::dash3d::LocLayer;
    if !(0..LEVELS as i32).contains(&level) {
        return;
    }
    let start = base.row_offsets[level as usize * SIZE] as usize;
    let end = base.row_offsets[(level as usize + 1) * SIZE] as usize;
    let column = &base.static_locs[start..end];
    let mut emit_tile = |x: i32, z: i32, tile: &TileLocs| {
        if let Some(word) = tile.wall {
            f(x, z, LocLayer::WALL, word);
        }
        if let Some(sprite) = tile.sprites.iter().find(|s| s.anchored_at(x, z)) {
            f(x, z, LocLayer::GROUND, sprite.word());
        }
        if let Some(word) = tile.ground_decor {
            f(x, z, LocLayer::GROUND_DECOR, word);
        }
        if let Some(word) = tile.decor {
            f(x, z, LocLayer::WALL_DECOR, word);
        }
    };
    if overlay.is_empty() {
        let mut i = 0;
        while i < column.len() {
            let (x, z) = (column[i].x, column[i].z);
            let (xi, zi) = (i32::from(x), i32::from(z));
            let mut scene_done = false;
            while i < column.len() && column[i].x == x && column[i].z == z {
                let loc = column[i];
                match loc.slot() {
                    slot::SPRITE => {
                        let sprite = &base.sprites[loc.value as usize];
                        if !scene_done && sprite.anchored_at(xi, zi) {
                            scene_done = true;
                            f(xi, zi, LocLayer::GROUND, sprite.word());
                        }
                    }
                    other => f(
                        xi,
                        zi,
                        match other {
                            slot::WALL => LocLayer::WALL,
                            slot::GROUND_DECOR => LocLayer::GROUND_DECOR,
                            _ => LocLayer::WALL_DECOR,
                        },
                        LocWord {
                            typecode: loc.value,
                            info: loc.info,
                        },
                    ),
                }
                i += 1;
            }
        }
        return;
    }
    // Rare path: merge the few changed tiles of this level into the sweep.
    let mut changed: Vec<(u8, u8)> = overlay
        .tiles
        .keys()
        .filter(|(l, _, _)| i32::from(*l) == level)
        .map(|&(_, x, z)| (x, z))
        .collect();
    changed.sort_unstable();
    let mut next_changed = changed.iter().peekable();
    let mut i = 0;
    loop {
        let base_tile = column.get(i).map(|loc| (loc.x, loc.z));
        let tile = match (base_tile, next_changed.peek()) {
            (None, None) => break,
            (Some(b), Some(&&c)) if c <= b => c,
            (Some(b), _) => b,
            (None, Some(&&c)) => c,
        };
        let (xi, zi) = (i32::from(tile.0), i32::from(tile.1));
        while i < column.len() && (column[i].x, column[i].z) == tile {
            i += 1;
        }
        if next_changed.peek() == Some(&&tile) {
            next_changed.next();
            let locs = overlay
                .tiles
                .get(&(level as u8, tile.0, tile.1))
                .expect("changed key is present");
            emit_tile(xi, zi, locs);
        } else {
            emit_tile(xi, zi, &base.tile_locs(level, xi, zi));
        }
    }
}

/// Applies `World`'s loc mutations to a bot's overlay.
pub struct OverlaySink<'a> {
    pub base: &'a SharedRegionBase,
    pub overlay: &'a mut LocOverlay,
}

impl OverlaySink<'_> {
    fn view(&self, level: i32, x: i32, z: i32) -> TileView<'_> {
        TileView::new(self.base, self.overlay, level, x, z)
    }

    fn edit(&mut self, level: i32, x: i32, z: i32, f: impl FnOnce(&mut TileLocs)) {
        if !in_area(level, x, z) {
            return;
        }
        let key = (level as u8, x as u8, z as u8);
        let base = self.base;
        let tile = self
            .overlay
            .tiles
            .entry(key)
            .or_insert_with(|| base.tile_locs(level, x, z));
        f(tile);
        if *tile == base.tile_locs(level, x, z) {
            self.overlay.tiles.remove(&key);
        }
    }

    pub fn wall_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.view(level, x, z).wall().map_or(0, |w| w.typecode)
    }

    pub fn decor_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.view(level, x, z).decor().map_or(0, |w| w.typecode)
    }

    pub fn scene_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.view(level, x, z).scene().map_or(0, |w| w.typecode)
    }

    pub fn gd_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.view(level, x, z)
            .ground_decor()
            .map_or(0, |w| w.typecode)
    }

    pub fn type_code2(&self, level: i32, x: i32, z: i32, typecode: i32) -> i32 {
        self.view(level, x, z).type_code2(typecode)
    }

    pub fn del_wall(&mut self, level: i32, x: i32, z: i32) {
        self.edit(level, x, z, |tile| tile.wall = None);
    }

    pub fn del_decor(&mut self, level: i32, x: i32, z: i32) {
        self.edit(level, x, z, |tile| tile.decor = None);
    }

    pub fn del_ground_decor(&mut self, level: i32, x: i32, z: i32) {
        self.edit(level, x, z, |tile| tile.ground_decor = None);
    }

    /// `World::del_loc` + `del_sprite`: remove the first sprite anchored on
    /// the tile from every tile of its footprint on the sprite's own level.
    pub fn del_loc(&mut self, level: i32, x: i32, z: i32) {
        let Some(sprite) = self.view(level, x, z).scene_sprite() else {
            return;
        };
        for tx in i32::from(sprite.min_x)..=i32::from(sprite.max_x) {
            for tz in i32::from(sprite.min_z)..=i32::from(sprite.max_z) {
                let present = match self.overlay.tile(i32::from(sprite.level), tx, tz) {
                    Some(tile) => tile.sprites.contains(&sprite),
                    None => self
                        .base
                        .tile_sprites(i32::from(sprite.level), tx, tz)
                        .any(|s| *s == sprite),
                };
                if present {
                    self.edit(i32::from(sprite.level), tx, tz, |tile| {
                        if let Some(at) = tile.sprites.iter().position(|s| *s == sprite) {
                            tile.sprites.remove(at);
                        }
                    });
                }
            }
        }
    }
}

impl LocPlacer for OverlaySink<'_> {
    fn placed_wall_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.wall_type(level, x, z)
    }

    fn place_wall(&mut self, level: i32, x: i32, z: i32, _: i32, _: i32, p: &Placement) {
        let word = p.word();
        self.edit(level, x, z, |tile| tile.wall = Some(word));
    }

    fn place_decor(
        &mut self,
        level: i32,
        x: i32,
        z: i32,
        _: (i32, i32),
        _: i32,
        _: i32,
        p: &Placement,
    ) {
        let word = p.word();
        self.edit(level, x, z, |tile| tile.decor = Some(word));
    }

    fn place_ground_decor(&mut self, level: i32, x: i32, z: i32, p: &Placement) {
        let word = p.word();
        self.edit(level, x, z, |tile| tile.ground_decor = Some(word));
    }

    fn place_scenery(
        &mut self,
        level: i32,
        x: i32,
        z: i32,
        width: i32,
        length: i32,
        _: i32,
        p: &Placement,
    ) -> bool {
        for tx in x..x + width {
            for tz in z..z + length {
                if tx < 0 || tz < 0 || tx >= SIZE as i32 || tz >= SIZE as i32 {
                    return false;
                }
                if self.view(level, tx, tz).sprite_count() >= MAX_TILE_SPRITES {
                    return false;
                }
            }
        }
        let sprite = SceneSprite {
            typecode: p.typecode,
            info: p.typecode2 as u8,
            level: level as i8,
            min_x: x as u8,
            min_z: z as u8,
            max_x: (x + width - 1) as u8,
            max_z: (z + length - 1) as u8,
        };
        for tx in x..x + width {
            for tz in z..z + length {
                self.edit(level, tx, tz, |tile| tile.sprites.push(sprite));
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_static_loc_is_eight_bytes() {
        assert_eq!(std::mem::size_of::<PackedStaticLoc>(), 8);
        assert_eq!(std::mem::size_of::<SceneSprite>(), 12);
    }
}
