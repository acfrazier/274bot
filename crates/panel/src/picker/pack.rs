//! The attached nav world: one `Arc<NavWorld>` shared with the session's `Play`,
//! attached via `set_pack` and read by the picker, map ops and frame hook.

use std::sync::{Arc, Mutex};

use nav_planner::world::NavWorld;

use super::locks::{lock_data, lock_nav_statics};
use super::nav_flags::drop_flags_sidecar;
use super::reach::{clear_reach_cache, unbind_reach};
use super::route::release_map_leases;
use super::view::mark_closed;

/// Baked world shared with the session's `Play`; `None` shows the run-nav-pack hint.
static PACK: Mutex<Option<Arc<NavWorld>>> = Mutex::new(None);

/// Attach or detach the session's nav world (one `Arc` shared with `Play`).
/// Drops the flags sidecar and reach bake, which belong to the previous world.
pub fn set_pack(world: Option<Arc<NavWorld>>) {
    let _nav = lock_nav_statics();
    let detaching = world.is_none();
    *lock_data(&PACK) = world;
    drop_flags_sidecar();
    clear_reach_cache();
    // Map-owned flood leases clear here and on WalkTo close via release_map_leases.
    release_map_leases();
    if detaching {
        // Session/pack teardown must not leak the process-static bundled reach Arc.
        unbind_reach();
    }
}

/// The attached nav world, shared so the picker and session paint the same bake.
pub(crate) fn pack() -> Option<Arc<NavWorld>> {
    lock_data(&PACK).clone()
}

/// Call when the Game pane is not showing WalkTo so the next open resets
/// the view (the WalkTo chrome button toggles without running the body).
pub fn note_closed() {
    mark_closed();
    release_map_leases();
}
