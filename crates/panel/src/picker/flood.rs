//! Flood-component cache and the `nav-flood` stderr report: flood sets are
//! computed once per seed pair + world and reused across frames.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use api::snapshot::WorldTile;
use nav_planner::paint::flood_components;
use nav_planner::world::NavWorld;

use super::locks::{lock_data, lock_nav_statics};
use super::pack::pack;

/// Flood components per seed pair. A frame must never re-flood (~20 ms per component on the real
/// pack), so only a changed seed pair or world recomputes. Geometry alone is not identity: a
/// different pack with the same origin/size must not reuse stale components.
struct FloodCache {
    /// Weak identity of the `NavWorld`; a dropped world fails the upgrade and forces a recompute.
    world: std::sync::Weak<NavWorld>,
    /// The collision grid the sets were computed from (origin + dims).
    key: (i32, i32, usize, usize),
    seeds: Vec<WorldTile>,
    components: Vec<Arc<HashSet<WorldTile>>>,
}

static FLOOD_CACHE: Mutex<Option<FloodCache>> = Mutex::new(None);

fn release_flood_cache() {
    *lock_data(&FLOOD_CACHE) = None;
}

pub(crate) fn release_flood_leases() {
    let _nav = lock_nav_statics();
    release_flood_cache();
    *lock_data(&FLOOD_REPORT) = None;
}

/// Flood sets for `seeds`, cached per seed pair and world. A hit only bumps `Arc` refcounts.
/// Empty demand clears the cache so flood ownership releases without waiting for WalkTo close.
fn flood_sets_for(world: &Arc<NavWorld>, seeds: &[WorldTile]) -> Vec<Arc<HashSet<WorldTile>>> {
    let _nav = lock_nav_statics();
    if seeds.is_empty() {
        release_flood_leases();
        return Vec::new();
    }
    let c = &world.collision;
    let key = (c.origin.x, c.origin.z, c.width, c.height);
    let mut cache = lock_data(&FLOOD_CACHE);
    let cached = cache
        .as_ref()
        .filter(|f| cache_matches(f, key, seeds, world))
        .map(|f| f.components.clone());
    if let Some(components) = cached {
        components
    } else {
        let components: Vec<Arc<HashSet<WorldTile>>> = flood_components(c, seeds)
            .into_iter()
            .map(Arc::new)
            .collect();
        *cache = Some(FloodCache {
            world: Arc::downgrade(world),
            key,
            seeds: seeds.to_vec(),
            components: components.clone(),
        });
        components
    }
}

/// True when the cached entry is the same world, the same grid and the same seeds.
fn cache_matches(
    f: &FloodCache,
    key: (i32, i32, usize, usize),
    seeds: &[WorldTile],
    world: &Arc<NavWorld>,
) -> bool {
    f.world
        .upgrade()
        .is_some_and(|cached| Arc::ptr_eq(&cached, world))
        && f.key == key
        && f.seeds.as_slice() == seeds
}

/// Resolve flood sets for a borrowed world: prefer the bound pack `Arc` so
/// identity is Weak-stable; otherwise compute uncached (no pack Arc to pin).
pub(crate) fn flood_sets_for_ref(
    world: &NavWorld,
    seeds: &[WorldTile],
) -> Vec<Arc<HashSet<WorldTile>>> {
    if let Some(arc) = pack().filter(|a| std::ptr::eq(a.as_ref(), world)) {
        return flood_sets_for(&arc, seeds);
    }
    if seeds.is_empty() {
        release_flood_leases();
        return Vec::new();
    }
    flood_components(&world.collision, seeds)
        .into_iter()
        .map(Arc::new)
        .collect()
}

/// Last `nav-flood` line reported on stderr. A new arm re-reports even for the same tiles.
type FloodKey = (u64, WorldTile, WorldTile, usize, usize);
static FLOOD_REPORT: Mutex<Option<FloodKey>> = Mutex::new(None);

fn flood_report_line(
    last: Option<(u64, WorldTile, WorldTile, usize, usize)>,
    arm_gen: u64,
    player: WorldTile,
    dest: WorldTile,
    n: usize,
    m: usize,
) -> Option<String> {
    if last == Some((arm_gen, player, dest, n, m)) {
        return None;
    }
    Some(format!("nav-flood: player {n} dest {m}"))
}

/// `(n, m)` for the player and dest components; connected seeds share one size.
fn flood_report_sizes(comps: &[Arc<HashSet<WorldTile>>], dest: WorldTile) -> (usize, usize) {
    let n = comps[0].len();
    let m = if comps.len() > 1 && !comps[0].contains(&dest) {
        comps[1].len()
    } else {
        n
    };
    (n, m)
}

/// `nav-flood: player {n} dest {m}` on stderr, once per arm or when the sizes change.
/// Uses the cached flood sets, so an arm never runs a second world BFS.
pub(crate) fn report_flood_sizes(
    world: &NavWorld,
    player: WorldTile,
    dest: WorldTile,
    arm_gen: u64,
) {
    let comps = flood_sets_for_ref(world, &[player, dest]);
    let (n, m) = flood_report_sizes(&comps, dest);
    let mut last = lock_data(&FLOOD_REPORT);
    if let Some(line) = flood_report_line(*last, arm_gen, player, dest, n, m) {
        eprintln!("{line}");
        *last = Some((arm_gen, player, dest, n, m));
    }
}
