use std::collections::hash_map::DefaultHasher;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, LazyLock, RwLock, Weak};

use api::snapshot::state::LocRowsKey;
use api::snapshot::LocView;
use client::client::Client;
use client::config::Cache;
use client::core::region_cache::RegionKey;
use client::io::ClientRevision;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct GlobalLocKey {
    revision: ClientRevision,
    locs_len: usize,
    varbits_len: usize,
    varps_len: usize,
    morphs_len: usize,
    region: RegionKey,
    build_params: Option<(bool, i32)>,
    base: (i32, i32),
    level: i32,
    world: bool,
    overlay_hash: u64,
    loc_changes_hash: u64,
    morph_fingerprint: u64,
}

const CAPACITY: usize = 64;

struct CacheEntry {
    key: GlobalLocKey,
    cache: Weak<Cache>,
    rows: Weak<Vec<LocView>>,
}

impl CacheEntry {
    fn is_live(&self) -> bool {
        self.cache.strong_count() > 0 && self.rows.strong_count() > 0
    }

    fn matches(&self, key: &GlobalLocKey, cache: &Arc<Cache>) -> bool {
        &self.key == key
            && self
                .cache
                .upgrade()
                .is_some_and(|stored| Arc::ptr_eq(&stored, cache))
    }
}

static LOC_CACHE: LazyLock<RwLock<VecDeque<CacheEntry>>> =
    LazyLock::new(|| RwLock::new(VecDeque::new()));

pub(super) fn global_key(client: &Client, key: LocRowsKey) -> Option<GlobalLocKey> {
    if client.world().is_some() {
        return None;
    }
    let region = client.region().key().cloned()?;
    let cache = &client.cache;
    Some(GlobalLocKey {
        revision: client.revision(),
        locs_len: cache.locs.len(),
        varbits_len: cache.varbits.len(),
        varps_len: cache.varps.len(),
        morphs_len: cache.loc_morphs.len(),
        region,
        build_params: client.region().build_params(),
        base: key.base,
        level: key.level,
        world: key.world,
        overlay_hash: overlay_hash(client, key.level),
        loc_changes_hash: loc_changes_hash(client),
        morph_fingerprint: morph_fingerprint(client),
    })
}

pub(super) fn lookup(key: &GlobalLocKey, cache: &Arc<Cache>) -> Option<Arc<Vec<LocView>>> {
    let guard = LOC_CACHE.read().unwrap_or_else(|p| p.into_inner());
    guard
        .iter()
        .find(|entry| entry.matches(key, cache))
        .and_then(|entry| entry.rows.upgrade())
}

pub(super) fn insert(
    key: GlobalLocKey,
    cache: &Arc<Cache>,
    rows: Arc<Vec<LocView>>,
) -> Arc<Vec<LocView>> {
    let mut guard = LOC_CACHE.write().unwrap_or_else(|p| p.into_inner());
    guard.retain(CacheEntry::is_live);
    if let Some(entry) = guard.iter_mut().find(|entry| entry.matches(&key, cache)) {
        if let Some(winner) = entry.rows.upgrade() {
            return winner;
        }
        entry.rows = Arc::downgrade(&rows);
        return rows;
    }
    guard.push_back(CacheEntry {
        key,
        cache: Arc::downgrade(cache),
        rows: Arc::downgrade(&rows),
    });
    while guard.len() > CAPACITY {
        guard.pop_front();
    }
    rows
}

fn overlay_hash(client: &Client, level: i32) -> u64 {
    let mut tiles: Vec<((i32, i32, i32), &client::core::region_cache::TileLocs)> = client
        .loc_overlay()
        .iter()
        .filter(|((lvl, _, _), _)| *lvl == level)
        .collect();
    tiles.sort_by_key(|(coord, _)| *coord);
    let mut hasher = DefaultHasher::new();
    tiles.len().hash(&mut hasher);
    for (coord, tile) in tiles {
        coord.hash(&mut hasher);
        hash_word(tile.wall, &mut hasher);
        hash_word(tile.decor, &mut hasher);
        hash_word(tile.ground_decor, &mut hasher);
        tile.sprites.hash(&mut hasher);
    }
    hasher.finish()
}

fn hash_word(word: Option<client::core::region_cache::LocWord>, hasher: &mut DefaultHasher) {
    match word {
        Some(word) => (true, word.typecode, i32::from(word.info)).hash(hasher),
        None => (false, 0, 0).hash(hasher),
    }
}

fn loc_changes_hash(client: &Client) -> u64 {
    let mut hasher = DefaultHasher::new();
    client.loc_changes.for_each(|change| {
        change.level.hash(&mut hasher);
        change.layer.hash(&mut hasher);
        change.x.hash(&mut hasher);
        change.z.hash(&mut hasher);
        change.old_type.hash(&mut hasher);
        change.old_angle.hash(&mut hasher);
        change.old_shape.hash(&mut hasher);
        change.new_type.hash(&mut hasher);
        change.new_angle.hash(&mut hasher);
        change.new_shape.hash(&mut hasher);
        change.start_time.hash(&mut hasher);
        change.end_time.hash(&mut hasher);
    });
    hasher.finish()
}

fn morph_fingerprint(client: &Client) -> u64 {
    if client.revision() != ClientRevision::R377 {
        return 0;
    }
    let mut hasher = DefaultHasher::new();
    for (id, morph) in &client.cache.loc_morphs {
        id.hash(&mut hasher);
        morph.varbit.hash(&mut hasher);
        morph.varp.hash(&mut hasher);
        morph.targets.hash(&mut hasher);
        hash_morph_selector(client, morph, &mut hasher);
    }
    hasher.finish()
}

fn hash_morph_selector(
    client: &Client,
    morph: &client::config::LocMorph,
    hasher: &mut DefaultHasher,
) {
    if morph.varbit == -1 {
        let value = usize::try_from(morph.varp)
            .ok()
            .and_then(|index| client.var.get(index))
            .copied();
        value.hash(hasher);
        return;
    }
    let Some(bit) = usize::try_from(morph.varbit)
        .ok()
        .and_then(|index| client.cache.varbits.get(index))
    else {
        (-1i32).hash(hasher);
        return;
    };
    (bit.basevar, bit.startbit, bit.endbit).hash(hasher);
    hash_varbit_value(client, bit, hasher);
}

fn hash_varbit_value(
    client: &Client,
    bit: &client::config::VarBitType,
    hasher: &mut DefaultHasher,
) {
    if bit.startbit < 0 || bit.endbit < bit.startbit || bit.endbit > 31 {
        (-2i32).hash(hasher);
        return;
    }
    let Some(value) = usize::try_from(bit.basevar)
        .ok()
        .and_then(|index| client.var.get(index))
        .copied()
    else {
        (-3i32).hash(hasher);
        return;
    };
    let width = u32::try_from(bit.endbit - bit.startbit + 1).unwrap_or(32);
    let mask = if width >= 32 {
        u32::MAX
    } else {
        (1u32 << width) - 1
    };
    ((value >> bit.startbit) as u32 & mask).hash(hasher);
}
