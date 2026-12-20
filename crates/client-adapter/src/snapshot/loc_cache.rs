use std::collections::hash_map::DefaultHasher;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, LazyLock, RwLock, Weak};

use api::snapshot::state::LocRowsKey;
use api::snapshot::LocView;
use client::client::Client;
use client::core::region_cache::RegionKey;
use client::io::ClientRevision;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct GlobalLocKey {
    revision: ClientRevision,
    cache_identity: usize,
    locs_len: usize,
    varbits_len: usize,
    varps_len: usize,
    morphs_len: usize,
    region: Option<RegionKey>,
    region_ptr: usize,
    build_params: Option<(bool, i32)>,
    base: (i32, i32),
    level: i32,
    world: bool,
    overlay_hash: u64,
    loc_changes_hash: u64,
    morph_fingerprint: u64,
}

const CAPACITY: usize = 64;
type CacheEntry = (GlobalLocKey, Weak<[LocView]>);

static LOC_CACHE: LazyLock<RwLock<VecDeque<CacheEntry>>> =
    LazyLock::new(|| RwLock::new(VecDeque::new()));

pub(super) fn global_key(client: &Client, key: LocRowsKey) -> Option<GlobalLocKey> {
    if client.world().is_some() {
        return None;
    }
    let cache = &client.cache;
    let region = client.region().key().cloned();
    let region_ptr = if region.is_some() {
        0
    } else {
        Arc::as_ptr(client.region()) as usize
    };
    Some(GlobalLocKey {
        revision: client.revision(),
        cache_identity: Arc::as_ptr(cache) as usize,
        locs_len: cache.locs.len(),
        varbits_len: cache.varbits.len(),
        varps_len: cache.varps.len(),
        morphs_len: cache.loc_morphs.len(),
        region,
        region_ptr,
        build_params: client.region().build_params(),
        base: key.base,
        level: key.level,
        world: key.world,
        overlay_hash: overlay_hash(client, key.level),
        loc_changes_hash: loc_changes_hash(client),
        morph_fingerprint: morph_fingerprint(client),
    })
}

pub(super) fn lookup(key: &GlobalLocKey) -> Option<Arc<[LocView]>> {
    let guard = LOC_CACHE.read().unwrap_or_else(|p| p.into_inner());
    guard
        .iter()
        .find(|(stored, _)| stored == key)
        .and_then(|(_, rows)| rows.upgrade())
}

pub(super) fn insert(key: GlobalLocKey, rows: &Arc<[LocView]>) {
    let mut guard = LOC_CACHE.write().unwrap_or_else(|p| p.into_inner());
    guard.retain(|(_, weak)| weak.strong_count() > 0);
    if let Some((_, existing)) = guard.iter_mut().find(|(stored, _)| stored == &key) {
        if existing.strong_count() == 0 {
            *existing = Arc::downgrade(rows);
        }
        return;
    }
    guard.push_back((key, Arc::downgrade(rows)));
    while guard.len() > CAPACITY {
        guard.pop_front();
    }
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
