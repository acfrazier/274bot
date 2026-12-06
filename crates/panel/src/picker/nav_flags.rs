//! Collision-flags sidecar: the `.navflags` decode cache, the profile/env/default
//! path resolution, and the profile nav binding that also drives reach.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use api::snapshot::WorldTile;

use super::locks::{lock_data, lock_nav_statics};
use super::reach::set_reach_binding;

/// Raw collision flags from the `.navflags` sidecar, with the grid they were decoded for.
/// Loaded while a collision paint is on, dropped when it stops; applied only to the same geometry.
struct FlagSidecar {
    origin: WorldTile,
    width: usize,
    height: usize,
    flags: Arc<Vec<u32>>,
}

enum FlagsSlot {
    Unloaded,
    Missing,
    Refused,
    Loaded(FlagSidecar),
}

/// Decoded flags sidecar; `Unloaded` while no collision paint is on.
static FLAGS: Mutex<FlagsSlot> = Mutex::new(FlagsSlot::Unloaded);
/// Immutable process-profile path installed before any panel session starts.
static BOUND_NAV_FLAGS: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Update the process-profile flags path.
/// `None` restores `$NAV_FLAGS`/default lookup.
fn update_navflags_binding(path: Option<PathBuf>) {
    let _nav = lock_nav_statics();
    *lock_data(&BOUND_NAV_FLAGS) = path;
    drop_flags_sidecar();
}

/// Bind the process-profile flags path.
pub(crate) fn set_navflags_binding(path: PathBuf) {
    update_navflags_binding(Some(path));
}

/// Bind the current profile's map flags and lazy reach source.
/// No profile restores default flags lookup and clears stale profile state.
pub(crate) fn bind_profile_nav(profile: Option<&frontend_core::launch::BoundProfile>) {
    if let Some(profile) = profile {
        set_navflags_binding(profile.nav_flags_path().to_path_buf());
    } else {
        update_navflags_binding(None);
    }

    let world = profile.and_then(frontend_core::launch::BoundProfile::world);
    let (origin, width, height) = world.as_deref().map_or(
        (
            WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            0,
            0,
        ),
        |world| {
            (
                world.collision.origin,
                world.collision.width,
                world.collision.height,
            )
        },
    );
    set_reach_binding(
        profile.and_then(frontend_core::launch::BoundProfile::walk_reach_source),
        origin,
        width,
        height,
        profile.is_some(),
    );
}

/// Flags sidecar path: the profile binding, else `$NAV_FLAGS`, else the default walk path.
pub(crate) fn navflags_path() -> PathBuf {
    let bound = lock_data(&BOUND_NAV_FLAGS).clone();
    if let Some(path) = bound {
        return path;
    }
    match std::env::var("NAV_FLAGS") {
        Ok(p) => PathBuf::from(p),
        Err(_) => frontend_core::walk_map::default_walk_nav_flags_path(),
    }
}

/// Decode the sidecar once; missing or malformed data stays unavailable until it is dropped.
pub(crate) fn ensure_flags_sidecar() {
    let _nav = lock_nav_statics();
    if !matches!(*lock_data(&FLAGS), FlagsSlot::Unloaded) {
        return;
    }
    let path = navflags_path();
    let slot = match nav_planner::pack::read_flags_sidecar(&path) {
        Err(nav_planner::pack::PackError::Io(err))
            if err.kind() == std::io::ErrorKind::NotFound =>
        {
            FlagsSlot::Missing
        }
        Err(_) => FlagsSlot::Refused,
        Ok(loaded) => FlagsSlot::Loaded(FlagSidecar {
            origin: loaded.origin,
            width: loaded.width,
            height: loaded.height,
            flags: loaded.flags,
        }),
    };
    let mut guard = lock_data(&FLAGS);
    if matches!(*guard, FlagsSlot::Unloaded) {
        *guard = slot;
    }
}

/// Drop the decoded sidecar; the next collision paint-on re-decodes.
pub(crate) fn drop_flags_sidecar() {
    let _nav = lock_nav_statics();
    *lock_data(&FLAGS) = FlagsSlot::Unloaded;
}

/// The decoded sidecar flags when they match the world's grid header (a
/// stale or foreign sidecar is never applied), `None` otherwise.
pub(crate) fn flags_sidecar_for(
    origin: WorldTile,
    width: usize,
    height: usize,
) -> Option<Arc<Vec<u32>>> {
    let guard = lock_data(&FLAGS);
    match &*guard {
        FlagsSlot::Loaded(s) => sidecar_for_grid(s, origin, width, height),
        _ => None,
    }
}

fn sidecar_for_grid(
    s: &FlagSidecar,
    origin: WorldTile,
    width: usize,
    height: usize,
) -> Option<Arc<Vec<u32>>> {
    (s.origin == origin && s.width == width && s.height == height).then(|| Arc::clone(&s.flags))
}
