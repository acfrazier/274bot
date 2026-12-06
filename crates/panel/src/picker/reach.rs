//! Paint-reach data: the bound lazy reach source, the legacy cached
//! `bake_reach` fallback, and the bitset accessors the map paints with.

use std::sync::{Arc, Mutex};

use api::snapshot::WorldTile;
use nav_planner::paint::bake_reach;
use nav_planner::world::NavWorld;

use super::locks::{lock_data, lock_nav_statics};

struct ReachCache {
    key: (i32, i32, usize, usize),
    bits: Arc<[u64]>,
}

pub(crate) enum ReachBinding {
    Unbound,
    Bound {
        source: Option<Arc<frontend_core::walk_map::WalkReachSource>>,
        origin: WorldTile,
        width: usize,
        height: usize,
    },
}

static REACH: Mutex<Option<ReachCache>> = Mutex::new(None);
static REACH_BINDING: Mutex<ReachBinding> = Mutex::new(ReachBinding::Unbound);

/// Bind the lazy paint-reach source. Only an unbound legacy 3D paint may
/// replace missing reach data with a runtime flood.
pub(crate) fn set_reach_binding(
    source: Option<Arc<frontend_core::walk_map::WalkReachSource>>,
    origin: WorldTile,
    width: usize,
    height: usize,
    profile_bound: bool,
) {
    let _nav = lock_nav_statics();
    *lock_data(&REACH_BINDING) = match (profile_bound, source) {
        (_, Some(source)) => ReachBinding::Bound {
            source: Some(source),
            origin,
            width,
            height,
        },
        (true, None) => ReachBinding::Bound {
            source: None,
            origin,
            width,
            height,
        },
        _ => ReachBinding::Unbound,
    };
    *lock_data(&REACH) = None;
}

/// Drop the cached legacy reach bake (pack detach).
pub(crate) fn clear_reach_cache() {
    *lock_data(&REACH) = None;
}

/// Clear the process-static bundled reach binding (pack detach).
pub(crate) fn unbind_reach() {
    *lock_data(&REACH_BINDING) = ReachBinding::Unbound;
}

fn bound_reach(world: &NavWorld) -> Option<Arc<[u64]>> {
    let c = &world.collision;
    let source = {
        let binding = lock_data(&REACH_BINDING);
        match &*binding {
            ReachBinding::Bound {
                source,
                origin,
                width,
                height,
            } if *origin == c.origin && *width == c.width && *height == c.height => source.clone(),
            _ => None,
        }
    };
    source.and_then(|source| source.get())
}

fn reach_binding_is_bound() -> bool {
    matches!(*lock_data(&REACH_BINDING), ReachBinding::Bound { .. })
}

/// Bound paint-reach bits matching `world`, or `None` (the map then shows
/// "reach unavailable"). Never floods the world.
pub(crate) fn map_reach_bitset(world: &NavWorld) -> Option<Arc<[u64]>> {
    let _nav = lock_nav_statics();
    bound_reach(world)
}

/// 3D paint uses bound reach data or, without a binding, one cached legacy
/// `bake_reach`. The map must not start this flood.
pub(crate) fn reach_bitset(world: &NavWorld) -> Option<Arc<[u64]>> {
    let _nav = lock_nav_statics();
    if let Some(bits) = bound_reach(world) {
        return Some(bits);
    }
    if reach_binding_is_bound() {
        return None;
    }
    let c = &world.collision;
    let key = (c.origin.x, c.origin.z, c.width, c.height);
    let mut guard = lock_data(&REACH);
    let bits = match guard.as_ref() {
        Some(cache) if cache.key == key => cache.bits.clone(),
        _ => {
            let bits: Arc<[u64]> = bake_reach(c, &world.graph).into();
            *guard = Some(ReachCache {
                key,
                bits: bits.clone(),
            });
            bits
        }
    };
    Some(bits)
}
