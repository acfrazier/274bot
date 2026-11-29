//! WalkTo picker: native map window over the baked nav world.
//!
//! Terrain and optional grid/collision/reach layers are drawn by the app-owned
//! [`crate::walk_map::WalkMapRenderer`]. Click, search, **Walk**, and **Teleport**
//! go through the frontend core's `WalkMap` on `Session`; confirmation
//! consumes the pending selection once. Walk needs a snapped target; debug
//! Teleport uses the requested tile when Local+loopback is authorized.
//! Missing origin or focus still refuse.
//! The world is the session's [`Play`] world, injected once via [`set_pack`] — the
//! picker never decodes the pack itself.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use api::snapshot::WorldTile;
use dear_imgui_rs::{Condition, Key, MouseButton, Ui, WindowFlags};
use frontend_core::walk_map::{
    walk_towns_unavailable, RouteProjectionView, WalkMap, WalkRoutePath, WalkRouteSource,
    WalkSelection, WALK_TOWNS_TITLE,
};
use frontend_core::{
    MapBakePrompt, DANGER_THIS_WALK_LABEL, GLOBAL_DANGER_WARNING, MAP_BAKE_TITLE, MAP_BAKE_WARNING,
};
use nav_planner::contract::LegView;
#[cfg(test)]
use nav_planner::contract::RouteView;
use nav_planner::map::spatial::GameTile;
use nav_planner::paint::{bake_reach, flood_components};
use nav_planner::router::Leg;
#[cfg(test)]
use nav_planner::router::Route;
use nav_planner::tile::Tile;
use nav_planner::world::NavWorld;

use crate::game_view::FrameGpu;
use crate::session::Session;
use crate::theme::{scale_px, ERROR};
use crate::walk_map::{
    overlay_colors, snap_tile, view_from_canvas, OverlayLayers, WalkMapRenderer, MAX_LABELS,
    NSEW_PPT,
};

/// Default picker centre: the Lumbridge courtyard when the player's tile is
/// unknown.
const DEFAULT_CENTRE: (i32, i32) = (3220, 3220);
/// Zoom steps in pixels per tile. Coarse pyramid steps (0.25/0.5/1) sit in
/// front of the existing fine 2/4/8/16 choices. Default remains 2 px/tile.
const ZOOMS: [f32; 7] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0];
const DEFAULT_ZOOM: i32 = 3;

/// The baked world shared with the session's [`Play`], injected by
/// [`set_pack`]; `None` when no play world is attached (the picker then
/// shows the run-nav-pack hint).
static PACK: Mutex<Option<Arc<NavWorld>>> = Mutex::new(None);
/// Persistent picker view state (survives frames, not the process).
static CENTRE_X: AtomicI32 = AtomicI32::new(DEFAULT_CENTRE.0);
static CENTRE_Z: AtomicI32 = AtomicI32::new(DEFAULT_CENTRE.1);
/// Sub-tile pan remainder in millitiles, carried between drag/wheel frames
/// so a slow drag never loses its fractional tiles.
static PAN_REM_X: AtomicI32 = AtomicI32::new(0);
static PAN_REM_Z: AtomicI32 = AtomicI32::new(0);
static LEVEL: AtomicI32 = AtomicI32::new(0);
static ZOOM: AtomicI32 = AtomicI32::new(DEFAULT_ZOOM);
/// True while the picker window was drawn last frame; drives the view reset
/// when it opens fresh.
static PREV_OPEN: AtomicBool = AtomicBool::new(false);
const ROUTE_THROUGH_ZONES_TOOLTIP: &str = "Allows routes past monsters that may kill your bot.";

/// Attach the session's nav world (one `Arc` shared with [`Play`]'s slots);
/// `None` detaches when the play is dropped. The picker never decodes the
/// pack itself — this is the only source of the world it maps. Any mapped
/// flags sidecar is dropped: the next collision paint re-decodes for the
/// new world's grid instead of indexing stale geometry. The reach bake is
/// dropped too — it answers the new world's transport network.
pub fn set_pack(world: Option<Arc<NavWorld>>) {
    let _nav = lock_nav_statics();
    let detaching = world.is_none();
    *lock_data(&PACK) = world;
    drop_flags_sidecar();
    *lock_data(&REACH) = None;
    // Map-owned flood leases clear here and on WalkTo close via release_map_leases.
    release_map_leases();
    if detaching {
        // Session/pack teardown must not leak the process-static bundled reach Arc.
        *lock_data(&REACH_BINDING) = ReachBinding::Unbound;
    }
}

/// The attached nav world; `None` when no play world is set. The returned
/// `Arc` keeps the world alive for the caller, so the picker and the
/// session paint the same bake without a second decode.
pub(crate) fn pack() -> Option<Arc<NavWorld>> {
    lock_data(&PACK).clone()
}

/// The raw baked collision flags decoded from the `.navflags` sidecar,
/// plus the grid header they were decoded for. Loaded once while a
/// collision paint toggle (`collision_fill`/`nsew_labels`) is on **and** a
/// surface actually draws them; dropped when the last drawer stops or both
/// toggles go off. The paint only applies them to a `WorldCollision` with
/// the same geometry. A side table so the shared [`NavWorld`] `Arc` stays
/// immutable for the router and the walk grid is never cloned.
struct FlagSidecar {
    origin: WorldTile,
    width: usize,
    height: usize,
    flags: Arc<Vec<u32>>,
}

/// The session's decoded flags sidecar; `Unloaded` until paint-on.
enum FlagsSlot {
    Unloaded,
    Missing,
    Refused(
        #[cfg_attr(
            not(test),
            expect(
                dead_code,
                reason = "payload read only by cfg(test) flags_sidecar_state; constructed in both"
            )
        )]
        &'static str,
    ),
    Loaded(FlagSidecar),
}

/// The session's decoded flags sidecar; `Unloaded` while no collision paint
/// is on (see [`FlagSidecar`]).
static FLAGS: Mutex<FlagsSlot> = Mutex::new(FlagsSlot::Unloaded);
/// Immutable process-profile path installed before any panel session starts.
static BOUND_NAV_FLAGS: Mutex<Option<PathBuf>> = Mutex::new(None);
/// Successful or attempted disk loads of the flags sidecar (from `Unloaded`).
/// Drawing-gated activation tests assert boot prefs do not bump this.
static FLAGS_LOADS: AtomicU32 = AtomicU32::new(0);

// Test lock order, outermost first. Taking an earlier lock while this thread
// holds a later one panics in tests instead of deadlocking another test:
//   1. `crate::IMGUI_CTX_TEST_GUARD` (`test_support::imgui_context_guard`)
//   2. `FLAGS_TEST_LOCK` (`lock_nav_statics`; reentrant)
//   3. the picker nav data mutexes (`PACK`, `FLAGS`, `BOUND_NAV_FLAGS`,
//      `REACH`, `REACH_BINDING`, `FLOOD_CACHE`, `FLOOD_REPORT`, `ROUTE_TILES`),
//      always taken through `lock_data`.
// A holder of a data mutex that goes on to call a nav-locking API must take
// `lock_nav_statics` first (see `lock_route_path`). Production keeps only the
// data mutexes; the nav lock and the order checks compile away.

/// Serialize every test (and every cfg(test) mutator) that touches
/// process-static picker nav debug state: flags binding/slot, reach binding,
/// flood cache, pack. Reentrant so tests may hold the lock across ensure/drop
/// while the APIs themselves also take it (Session drop → set_pack included).
#[cfg(test)]
pub(crate) static FLAGS_TEST_LOCK: parking_lot::ReentrantMutex<()> =
    parking_lot::ReentrantMutex::new(());

#[cfg(test)]
thread_local! {
    /// Picker nav data guards this thread currently holds.
    static HELD_DATA_GUARDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// True when this thread holds the nav-statics lock or a picker nav data
/// mutex, so an outer-order lock (the ImGui context guard) would invert.
#[cfg(test)]
pub(crate) fn holds_nav_locks() -> bool {
    FLAGS_TEST_LOCK.is_owned_by_current_thread() || HELD_DATA_GUARDS.with(|n| n.get()) > 0
}

/// RAII holder for the process-global nav-statics lock (tests only).
/// The guard field is only held so Drop releases the mutex; it is never read.
pub(crate) struct NavStaticsGuard(
    #[cfg(test)]
    #[expect(
        dead_code,
        reason = "guard held only so Drop releases the mutex; never read"
    )]
    parking_lot::ReentrantMutexGuard<'static, ()>,
);

/// Take the process-global nav-statics lock. No-op outside tests. Panics
/// when this thread holds a picker data mutex without already owning the
/// nav lock: that inversion deadlocks against a nav holder waiting on the
/// same data mutex.
#[cfg(test)]
pub(crate) fn lock_nav_statics() -> NavStaticsGuard {
    assert!(
        FLAGS_TEST_LOCK.is_owned_by_current_thread() || HELD_DATA_GUARDS.with(|n| n.get()) == 0,
        "lock order: lock_nav_statics taken while holding a picker nav data mutex"
    );
    NavStaticsGuard(FLAGS_TEST_LOCK.lock())
}

#[cfg(not(test))]
#[inline]
fn lock_nav_statics() -> NavStaticsGuard {
    NavStaticsGuard()
}

/// A held picker nav data mutex; tests count it per thread for the lock
/// order check in [`lock_nav_statics`].
#[cfg(test)]
pub(crate) struct DataGuard<'a, T>(std::sync::MutexGuard<'a, T>);

#[cfg(not(test))]
type DataGuard<'a, T> = std::sync::MutexGuard<'a, T>;

#[cfg(test)]
impl<T> std::ops::Deref for DataGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

#[cfg(test)]
impl<T> std::ops::DerefMut for DataGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

#[cfg(test)]
impl<T> Drop for DataGuard<'_, T> {
    fn drop(&mut self) {
        HELD_DATA_GUARDS.with(|n| n.set(n.get() - 1));
    }
}

/// Lock one picker nav data mutex (lock order level 3).
#[cfg(test)]
pub(crate) fn lock_data<T>(mutex: &Mutex<T>) -> DataGuard<'_, T> {
    let guard = mutex.lock().unwrap();
    HELD_DATA_GUARDS.with(|n| n.set(n.get() + 1));
    DataGuard(guard)
}

#[cfg(not(test))]
#[inline]
fn lock_data<T>(mutex: &Mutex<T>) -> DataGuard<'_, T> {
    mutex.lock().unwrap()
}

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

/// The flags sidecar path: `$NAV_FLAGS`, else the pack path with its
/// extension swapped to `.navflags` (the `nav-pack` write target).
pub(crate) fn navflags_path() -> PathBuf {
    if let Some(path) = lock_data(&BOUND_NAV_FLAGS).clone() {
        return path;
    }
    match std::env::var("NAV_FLAGS") {
        Ok(p) => PathBuf::from(p),
        Err(_) => frontend_core::walk_map::default_walk_nav_flags_path(),
    }
}

/// Decode the sidecar file at `path` into a [`FlagSidecar`]; `None` when
/// the file is missing or fails the sidecar decode (the paint then falls
/// back to the walk word).
#[cfg(test)]
fn decode_sidecar_file(path: &std::path::Path) -> Option<FlagSidecar> {
    let loaded = nav_planner::pack::read_flags_sidecar(path).ok()?;
    Some(FlagSidecar {
        origin: loaded.origin,
        width: loaded.width,
        height: loaded.height,
        flags: loaded.flags,
    })
}

/// Decode the sidecar once while collision paint is on and a surface draws it.
/// Missing or malformed data stays unavailable until the sidecar is dropped.
/// Disk loading retains one shared word buffer, not the raw file bytes.
pub(crate) fn ensure_flags_sidecar() {
    let _nav = lock_nav_statics();
    if !matches!(*lock_data(&FLAGS), FlagsSlot::Unloaded) {
        return;
    }
    let path = navflags_path();
    FLAGS_LOADS.fetch_add(1, Ordering::Relaxed);
    let slot = match nav_planner::pack::read_flags_sidecar(&path) {
        Err(nav_planner::pack::PackError::Io(err))
            if err.kind() == std::io::ErrorKind::NotFound =>
        {
            FlagsSlot::Missing
        }
        Err(_) => FlagsSlot::Refused("flags sidecar is unreadable"),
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

/// Drop the decoded sidecar (both collision toggles off); the next
/// paint-on re-decodes.
pub(crate) fn drop_flags_sidecar() {
    let _nav = lock_nav_statics();
    *lock_data(&FLAGS) = FlagsSlot::Unloaded;
}

#[cfg(test)]
pub(crate) fn flags_load_count() -> u32 {
    let _nav = lock_nav_statics();
    FLAGS_LOADS.load(Ordering::Relaxed)
}

#[cfg(test)]
pub(crate) fn reset_flags_load_count() {
    let _nav = lock_nav_statics();
    FLAGS_LOADS.store(0, Ordering::Relaxed);
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FlagsSidecarState {
    Unloaded,
    Missing,
    Refused(&'static str),
    Applied,
}

#[cfg(test)]
pub(crate) fn flags_sidecar_state() -> FlagsSidecarState {
    let _nav = lock_nav_statics();
    match &*lock_data(&FLAGS) {
        FlagsSlot::Unloaded => FlagsSidecarState::Unloaded,
        FlagsSlot::Missing => FlagsSidecarState::Missing,
        FlagsSlot::Refused(reason) => FlagsSidecarState::Refused(reason),
        FlagsSlot::Loaded(_) => FlagsSidecarState::Applied,
    }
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

/// The sidecar's flags only when its decoded grid header matches the
/// world it would be painted onto.
fn sidecar_for_grid(
    s: &FlagSidecar,
    origin: WorldTile,
    width: usize,
    height: usize,
) -> Option<Arc<Vec<u32>>> {
    (s.origin == origin && s.width == width && s.height == height).then(|| Arc::clone(&s.flags))
}

struct ReachCache {
    key: (i32, i32, usize, usize),
    bits: Arc<[u64]>,
}

enum ReachBinding {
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

/// Bind a lazy paint-reach source. An unavailable profile sidecar is not
/// replaced by a runtime flood. Only an unbound legacy 3D paint can bake once.
/// The map never bakes.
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

/// Bound `.navreach` bits matching `world`, or `None` (the map then shows
/// "reach unavailable"). Never floods the world.
pub(crate) fn map_reach_bitset(world: &NavWorld) -> Option<Arc<[u64]>> {
    let _nav = lock_nav_statics();
    bound_reach(world)
}

/// 3D paint-reach: verified sidecar, else one cached legacy `bake_reach`.
/// A sidecar for a different world or a failed sidecar is never replaced by a
/// runtime flood. The map must not call this.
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

/// Levels with a baked plane: level 0 is the ground plane and always
/// exists; every level 1..=3 whose plane carries any collision flag (MAP
/// blocks, loc footprints, walls) is listed too. Empty planes are not —
/// this is the WalkTo level dropdown's option list.
pub fn available_levels(world: &NavWorld) -> Vec<i32> {
    let c = &world.collision;
    let plane = c.width * c.height;
    let mut levels = vec![0];
    for level in 1..4 {
        let base = level * plane;
        // The len guard keeps synthetic single-plane test worlds on [0].
        if c.walk.len() < base + plane {
            continue;
        }
        // A plane has content when any face byte or any packed blocked
        // bit is set (planes can share a bit-plane word at small sizes,
        // so the word range alone cannot answer this).
        let content = (base..base + plane)
            .any(|i| c.walk[i] != 0 || (c.blocked[i >> 6] >> (i & 63)) & 1 != 0);
        if content {
            levels.push(level as i32);
        }
    }
    levels
}

/// The nearest walkable tile on the world's `level` plane to the float
/// point `(x, z)`, or the click's own tile when it is already walkable.
/// Uses A's radius-16 Chebyshev/Manhattan snap. `None` when the level is
/// not one of the baked planes (see [`available_levels`]) or has no
/// walkable tile inside the snap radius.
pub fn snap(world: &NavWorld, x: f32, z: f32, level: i32) -> Option<Tile> {
    if !(0..4).contains(&level) || !available_levels(world).contains(&level) {
        return None;
    }
    snap_tile(
        world,
        GameTile {
            x: x.floor() as i32,
            z: z.floor() as i32,
            plane: level as u8,
        },
    )
}

/// Map a click in the canvas at `click` (canvas-local px) to the nearest
/// walkable tile. `centre` is the tile at the canvas centre, `scale` the
/// pixels per tile, `size` the canvas size.
pub fn click_to_tile(
    world: &NavWorld,
    centre: (i32, i32),
    scale: f32,
    click: [f32; 2],
    size: [f32; 2],
    level: i32,
) -> Option<Tile> {
    click_to_tile_rem(world, centre, (0.0, 0.0), scale, click, size, level)
}

fn click_to_tile_rem(
    world: &NavWorld,
    centre: (i32, i32),
    rem: (f32, f32),
    scale: f32,
    click: [f32; 2],
    size: [f32; 2],
    level: i32,
) -> Option<Tile> {
    let (tx, tz) = world_from_canvas_rem(centre, rem, scale, size, click);
    snap(world, tx, tz, level)
}

fn click_requested_tile(
    centre: (i32, i32),
    rem: (f32, f32),
    scale: f32,
    click: [f32; 2],
    size: [f32; 2],
    level: i32,
) -> Option<Tile> {
    if !(0..4).contains(&level) {
        return None;
    }
    let (tx, tz) = world_from_canvas_rem(centre, rem, scale, size, click);
    Some(Tile {
        x: tx.floor() as i32,
        z: tz.floor() as i32,
        level,
    })
}

fn world_from_canvas_rem(
    centre: (i32, i32),
    rem: (f32, f32),
    scale: f32,
    size: [f32; 2],
    click: [f32; 2],
) -> (f32, f32) {
    (
        centre.0 as f32 + rem.0 + (click[0] - size[0] / 2.0) / scale,
        centre.1 as f32 + rem.1 - (click[1] - size[1] / 2.0) / scale,
    )
}

fn split_centre(x: f32, z: f32) -> ((i32, i32), (f32, f32)) {
    let ix = x.floor() as i32;
    let iz = z.floor() as i32;
    ((ix, iz), (x - ix as f32, z - iz as f32))
}

/// Keep the world point under `click` fixed while changing pixels/tile.
pub(crate) fn zoom_toward(
    centre: (i32, i32),
    rem: (f32, f32),
    old_scale: f32,
    new_scale: f32,
    size: [f32; 2],
    click: [f32; 2],
) -> ((i32, i32), (f32, f32)) {
    if old_scale <= 0.0 || new_scale <= 0.0 {
        return (centre, rem);
    }
    let (wx, wz) = world_from_canvas_rem(centre, rem, old_scale, size, click);
    let ncx = wx - (click[0] - size[0] / 2.0) / new_scale;
    let ncz = wz + (click[1] - size[1] / 2.0) / new_scale;
    split_centre(ncx, ncz)
}

fn map_layers(map: &WalkMapRenderer, view: nav_planner::map::spatial::View) -> OverlayLayers {
    OverlayLayers {
        grid: map.show_grid,
        collision_fill: map.show_collision,
        reach: map.show_reach,
        nsew: map.show_nsew && view.pixels_per_tile >= NSEW_PPT,
        path: false,
        flood: map.show_flood,
        special_areas: map.show_special_areas,
    }
}
fn persist_special_area_toggle(session: &mut Session, map: &mut WalkMapRenderer) {
    // A choice whose write ended (failed, or landed) leaves the saved value
    // showing: the map's own toggle follows it, and nothing is submitted
    // again for the stale choice.
    if session.take_special_areas_dropped() {
        map.show_special_areas = session.ui.nav.show_special_areas;
        return;
    }
    if session.ui.nav.show_special_areas == map.show_special_areas {
        return;
    }
    session.ui.nav.show_special_areas = map.show_special_areas;
    if session.persist_ui {
        session.remember_nav_preference("show_special_areas", map.show_special_areas);
        session.submit(
            frontend_core::OperatorCommand::SetNavPreference(
                frontend_core::NavPreference::ShowSpecialAreas,
                map.show_special_areas,
            ),
            frontend_core::Targets::Application,
        );
    }
}

fn recenter_on(x: i32, z: i32) {
    CENTRE_X.store(x, Ordering::Relaxed);
    CENTRE_Z.store(z, Ordering::Relaxed);
    PAN_REM_X.store(0, Ordering::Relaxed);
    PAN_REM_Z.store(0, Ordering::Relaxed);
}

fn sync_view_from_model(model: &WalkMap) {
    let center = model.center();
    recenter_on(center[0].floor() as i32, center[1].floor() as i32);
    LEVEL.store(i32::from(model.plane()), Ordering::Relaxed);
}

fn bind_map_model(session: &mut Session, world: &NavWorld) {
    let context = session.picker_context(world);
    session.map_model.bind(context);
}

pub(crate) fn pending_highlight(session: &Session) -> Option<Tile> {
    session
        .map_model
        .pending()
        .map(WalkSelection::reported_destination)
}

fn poi_anchor(poi: &nav_planner::map::poi::PoiRecord) -> Tile {
    Tile {
        x: poi.display.x.floor() as i32,
        z: poi.display.z.floor() as i32,
        level: i32::from(poi.effective_plane),
    }
}

/// Apply a pixel pan. `rem` is the leftover tile fraction in (-1, 1) from
/// previous pans, which keeps sub-tile movement instead of rounding it away.
/// Negative px moves the view the way the mouse dragged (content follows the
/// cursor): a positive `dx_px` decreases `centre.0`, matching the existing
/// `CENTRE_X -= delta/scale` sign.
pub(crate) fn pan_by(
    centre: (i32, i32),
    rem: (f32, f32),
    dx_px: f32,
    dz_px: f32,
    scale: f32,
) -> ((i32, i32), (f32, f32)) {
    let pan = |c: i32, r: f32, px: f32| {
        let move_tiles = -px / scale;
        // Split the move into whole tiles (truncated toward zero) and the
        // fractional leftover, added to the carried remainder.
        let whole = move_tiles.trunc() as i32;
        let mut c = c + whole;
        let mut r = r + move_tiles - whole as f32;
        // A remainder that reached a full tile carries into the centre so it
        // stays in (-1, 1).
        if r >= 1.0 {
            c += 1;
            r -= 1.0;
        } else if r <= -1.0 {
            c -= 1;
            r += 1.0;
        }
        (c, r)
    };
    let (cx, rx) = pan(centre.0, rem.0, dx_px);
    let (cz, rz) = pan(centre.1, rem.1, dz_px);
    ((cx, cz), (rx, rz))
}

/// WalkTo window flags: no docking, and the imgui window must not steal
/// wheel (that zooms the map). `NO_SCROLLBAR` hides the bar; without
/// `NO_SCROLL_WITH_MOUSE` the window still scrolls once content overflows.
/// `.opened` supplies the title-bar ✕.
fn walkto_window_flags() -> WindowFlags {
    WindowFlags::NO_DOCKING
        | WindowFlags::NO_SCROLLBAR
        | WindowFlags::NO_SCROLL_WITH_MOUSE
        | WindowFlags::NO_COLLAPSE
}

/// Canvas child: same wheel capture. A default child grows a scrollbar
/// when its content rect exceeds the view (the pack-map draw list does
/// not, but an InvisibleButton fills the child so hover is the grid).
fn walkto_canvas_flags() -> WindowFlags {
    WindowFlags::NO_SCROLLBAR | WindowFlags::NO_SCROLL_WITH_MOUSE
}

/// Window-relative X so a `width`-wide cluster sits on the content-region
/// right edge. `cursor_x + avail_x` is that edge in imgui window coords.
fn right_align_x(cursor_x: f32, avail_x: f32, width: f32) -> f32 {
    cursor_x + avail_x - width
}

/// Footer labels: Send sits next to Walk; Teleport only when authorized.
pub(crate) fn walkto_footer_labels(teleport: bool) -> &'static [&'static str] {
    if teleport {
        &["recentre", "Walk", "Send", "Teleport"]
    } else {
        &["recentre", "Walk", "Send"]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WalktoCaption {
    None,
    Walk { requested: Tile, target: Tile },
    TeleportOnly { requested: Tile },
    Blocked { requested: Tile },
}

pub(crate) fn walkto_selection_caption(
    pending: Option<WalkSelection>,
    teleport: bool,
) -> WalktoCaption {
    match pending {
        None => WalktoCaption::None,
        Some(selection) => match selection.walk_target() {
            Some(target) => WalktoCaption::Walk {
                requested: selection.requested(),
                target,
            },
            None if teleport => WalktoCaption::TeleportOnly {
                requested: selection.requested(),
            },
            None => WalktoCaption::Blocked {
                requested: selection.requested(),
            },
        },
    }
}

pub(crate) fn ellipsize_to_width(ui: &Ui, text: &str, max_w: f32) -> String {
    let mut out = String::new();
    ellipsize_into(ui, text, max_w, &mut out);
    out
}

/// Append `text` to `out`, cut to `max_w` with a trailing "…" when it is
/// too wide (nothing at all when even the "…" does not fit). The buffer
/// is the caller's, so a warm frame reuses it.
pub(crate) fn ellipsize_into(ui: &Ui, text: &str, max_w: f32, out: &mut String) {
    if max_w <= 0.0 {
        return;
    }
    let font = ui.current_font();
    let size = ui.current_font_size();
    if font.calc_text_size(size, f32::MAX, 0.0, text)[0] <= max_w {
        out.push_str(text);
        return;
    }
    const ELLIPSIS: &str = "…";
    let ellipsis_w = font.calc_text_size(size, f32::MAX, 0.0, ELLIPSIS)[0];
    if ellipsis_w >= max_w {
        return;
    }
    let mut lo = 0usize;
    let mut hi = text.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let Some(prefix) = text.get(..mid).filter(|p| p.is_char_boundary(p.len())) else {
            hi = mid.saturating_sub(1);
            continue;
        };
        let width = font.calc_text_size(size, f32::MAX, 0.0, prefix)[0];
        if width + ellipsis_w <= max_w {
            lo = mid;
        } else {
            hi = mid.saturating_sub(1);
        }
    }
    let mut end = lo.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    out.push_str(&text[..end]);
    out.push_str(ELLIPSIS);
}

pub(crate) fn format_walkto_status(caption: WalktoCaption, status: &str) -> String {
    match caption {
        WalktoCaption::None => format!("click a tile, then Walk · {status}"),
        WalktoCaption::Walk { requested, target } => format!(
            "selected {} {} {} (walk target {} {}) · {status}",
            requested.x, requested.z, requested.level, target.x, target.z
        ),
        WalktoCaption::TeleportOnly { requested } => format!(
            "blocked {} {} {} (teleport only) · {status}",
            requested.x, requested.z, requested.level
        ),
        WalktoCaption::Blocked { requested } => format!(
            "blocked {} {} {} · {status}",
            requested.x, requested.z, requested.level
        ),
    }
}

/// Walk needs a snapped target. Teleport needs any selection when authorized.
pub(crate) fn walkto_actions_enabled(
    pending: Option<WalkSelection>,
    teleport: bool,
) -> (bool, bool) {
    (
        pending.is_some_and(|selection| selection.walk_target().is_some()),
        teleport && pending.is_some(),
    )
}

/// Combo width on the Level/Zoom toolbar so they do not eat the row
/// (default item width is the remaining content region).
const TOOLBAR_COMBO_W: f32 = 140.0;
/// Search field shrinks to this before wrapping onto the next header row.
const TOOLBAR_SEARCH_MIN_W: f32 = 120.0;

/// Space left on the current widget row after the last item (screen space).
fn remaining_on_row(ui: &Ui) -> f32 {
    let spacing = ui.clone_style().item_spacing()[0];
    let right = ui.cursor_screen_pos()[0] + ui.content_region_avail()[0];
    (right - ui.item_rect_max()[0] - spacing).max(0.0)
}

/// Keep the next toolbar widget on this row when `next_w` still fits.
fn toolbar_continue(ui: &Ui, next_w: f32) {
    if remaining_on_row(ui) >= next_w {
        ui.same_line();
    }
}

/// ImGui checkbox width: square + inner gap + label.
fn checkbox_w(ui: &Ui, label: &str) -> f32 {
    let inner = ui.clone_style().item_inner_spacing()[0];
    let text = ui
        .current_font()
        .calc_text_size(ui.current_font_size(), f32::MAX, 0.0, label)[0];
    ui.frame_height() + inner + text
}

/// Footer is one status/action row plus the gap under the canvas child.
fn map_footer_reserve(ui: &Ui) -> f32 {
    ui.frame_height() + ui.clone_style().item_spacing()[1]
}

struct ToolbarGeom {
    header_max_x: f32,
    search_max_x: f32,
    /// The town list is open over the canvas this frame.
    towns_open: bool,
}

fn note_toolbar_item(geom: &mut ToolbarGeom, ui: &Ui) {
    geom.header_max_x = geom.header_max_x.max(ui.item_rect_max()[0]);
}

/// Plane, zoom, towns, search, then wrapping layer checkboxes.
fn draw_walkto_toolbar(
    ui: &Ui,
    session: &mut Session,
    map: &mut WalkMapRenderer,
    world: &NavWorld,
    levels: &[i32],
    lvl_idx: &mut usize,
) -> ToolbarGeom {
    let mut geom = ToolbarGeom {
        header_max_x: 0.0,
        search_max_x: 0.0,
        towns_open: false,
    };
    let combo_w = scale_px(ui, TOOLBAR_COMBO_W);
    let search_min_w = scale_px(ui, TOOLBAR_SEARCH_MIN_W);
    ui.set_next_item_width(combo_w);
    if ui.combo("##walkto-level", lvl_idx, levels, |l: &i32| {
        Cow::Owned(format!("level {l}"))
    }) {
        LEVEL.store(levels[*lvl_idx], Ordering::Relaxed);
        if let Ok(plane) = u8::try_from(levels[*lvl_idx]) {
            session.map_model.set_plane(plane);
        }
    }
    note_toolbar_item(&mut geom, ui);
    toolbar_continue(ui, combo_w);
    let mut zoom = ZOOM
        .load(Ordering::Relaxed)
        .clamp(0, ZOOMS.len() as i32 - 1) as usize;
    ui.set_next_item_width(combo_w);
    if ui.combo("##walkto-zoom", &mut zoom, &ZOOMS, |z: &f32| {
        Cow::Owned(if *z < 1.0 {
            format!("{z}px/tile")
        } else {
            format!("{z:.0}px/tile")
        })
    }) {
        ZOOM.store(zoom as i32, Ordering::Relaxed);
    }
    note_toolbar_item(&mut geom, ui);
    toolbar_continue(ui, button_w(ui, WALK_TOWNS_TITLE));
    geom.towns_open = draw_towns_control(ui, session, map);
    note_toolbar_item(&mut geom, ui);
    let search_remain = remaining_on_row(ui);
    if search_remain >= search_min_w {
        ui.same_line();
        ui.set_next_item_width(search_remain);
    } else {
        ui.set_next_item_width(ui.content_region_avail()[0].max(search_min_w));
    }
    ui.input_text("##walkto-search", &mut map.search)
        .hint("search / x,z,plane")
        .build();
    geom.search_max_x = ui.item_rect_max()[0];
    note_toolbar_item(&mut geom, ui);
    if ui.is_item_focused() && ui.is_key_pressed(Key::Enter) {
        apply_search_jump(session, map, world);
    }
    let toggles: [(&str, &mut bool); 7] = [
        ("basemap", &mut map.show_basemap),
        ("grid", &mut map.show_grid),
        ("reach", &mut map.show_reach),
        ("collision", &mut map.show_collision),
        ("nsew", &mut map.show_nsew),
        ("flood", &mut map.show_flood),
        ("wilderness", &mut map.show_special_areas),
    ];
    for (i, (label, flag)) in toggles.into_iter().enumerate() {
        if i > 0 {
            toolbar_continue(ui, checkbox_w(ui, label));
        }
        ui.checkbox(label, flag);
        note_toolbar_item(&mut geom, ui);
    }
    geom
}

/// Rows the town list shows before it scrolls.
const TOWN_ROWS_VISIBLE: usize = 14;
/// Logical width of the town list.
const TOWN_LIST_W: f32 = 280.0;
const TOWNS_POPUP: &str = "##walkto-towns";

/// The WalkTo town list: the map catalogue's place labels, the same list
/// and order as the TUI's `/` with an empty query. A row selects the town
/// through the shared map model, which arms Walk only on a walkable label.
/// Returns whether the list is open this frame.
fn draw_towns_control(ui: &Ui, session: &mut Session, map: &mut WalkMapRenderer) -> bool {
    let block = walk_towns_unavailable(session.map_catalogue.as_deref());
    {
        let _off = block.is_some().then(|| ui.begin_disabled());
        if ui.button(WALK_TOWNS_TITLE) {
            ui.open_popup(TOWNS_POPUP);
        }
        ui.set_item_tooltip(block.unwrap_or("pick a town from the map's place labels"));
    }
    record_towns_button(ui, block);
    let mut open = false;
    ui.popup(TOWNS_POPUP, || {
        open = true;
        let Some(catalogue) = session.map_catalogue.clone() else {
            ui.close_current_popup();
            return;
        };
        let rows = catalogue.towns().len().clamp(1, TOWN_ROWS_VISIBLE);
        let height = rows as f32 * ui.text_line_height_with_spacing();
        ui.child_window("##walkto-town-rows")
            .size([scale_px(ui, TOWN_LIST_W), height])
            .build(ui, || {
                let mut caption = std::mem::take(&mut map.search_caption);
                for town in catalogue.towns() {
                    let anchor = town.anchor();
                    search_hit_caption_into(
                        &mut caption,
                        town.name(),
                        anchor.x,
                        anchor.z,
                        anchor.level,
                    );
                    if ui.selectable(&caption) {
                        // Rows sit in a scrolling child, so the selectable
                        // does not close the popup itself.
                        ui.close_current_popup();
                        if session.select_picker_poi(town.index()) {
                            sync_view_from_model(&session.map_model);
                        }
                    }
                    record_town_row(ui, &caption);
                }
                map.search_caption = caption;
            });
    });
    open
}

/// What a test sees of the town control after one frame.
#[cfg(test)]
#[derive(Debug, Default, Clone)]
pub(crate) struct TownsFrame {
    /// Button rectangle `[min_x, min_y, max_x, max_y]`.
    pub button: [f32; 4],
    /// Why the button is disabled, if it is.
    pub block: Option<&'static str>,
    /// The list's rows (caption, rectangle) when it is open.
    pub rows: Vec<(String, [f32; 4])>,
}

#[cfg(test)]
std::thread_local! {
    static TOWNS_FRAME: std::cell::RefCell<TownsFrame> =
        std::cell::RefCell::new(TownsFrame::default());
}

fn record_towns_button(ui: &Ui, block: Option<&'static str>) {
    #[cfg(test)]
    {
        let (min, max) = (ui.item_rect_min(), ui.item_rect_max());
        TOWNS_FRAME.with_borrow_mut(|frame| {
            *frame = TownsFrame {
                button: [min[0], min[1], max[0], max[1]],
                block,
                rows: Vec::new(),
            }
        });
    }
    #[cfg(not(test))]
    let _ = (ui, block);
}

fn record_town_row(ui: &Ui, caption: &str) {
    #[cfg(test)]
    {
        let (min, max) = (ui.item_rect_min(), ui.item_rect_max());
        TOWNS_FRAME.with_borrow_mut(|frame| {
            frame
                .rows
                .push((caption.to_owned(), [min[0], min[1], max[0], max[1]]))
        });
    }
    #[cfg(not(test))]
    let _ = (ui, caption);
}

/// The town control as the last picker frame drew it.
#[cfg(test)]
pub(crate) fn last_towns_frame() -> TownsFrame {
    TOWNS_FRAME.with_borrow(TownsFrame::clone)
}

#[cfg(test)]
#[derive(Clone, Copy, Debug)]
struct PickerLayout {
    content_max: [f32; 2],
    header_max_x: f32,
    search_max_x: f32,
    canvas_inner_min: [f32; 2],
    canvas_inner_max: [f32; 2],
    canvas_item_max: [f32; 2],
    route_zones_rect: [[f32; 2]; 2],
    footer_max: [f32; 2],
    footer_reserve: f32,
}

#[cfg(test)]
static LAST_PICKER_LAYOUT: Mutex<Option<PickerLayout>> = Mutex::new(None);

fn record_picker_layout(
    ui: &Ui,
    toolbar: &ToolbarGeom,
    canvas_inner: Option<([f32; 2], [f32; 2])>,
    canvas_item_max: [f32; 2],
    route_zones_rect: [[f32; 2]; 2],
    footer_reserve: f32,
) {
    #[cfg(test)]
    {
        let pad = ui.clone_style().window_padding();
        let pos = ui.window_pos();
        let size = ui.window_size();
        let (inner_min, inner_max) = canvas_inner.unwrap_or(([0.0, 0.0], [0.0, 0.0]));
        *LAST_PICKER_LAYOUT.lock().unwrap() = Some(PickerLayout {
            content_max: [pos[0] + size[0] - pad[0], pos[1] + size[1] - pad[1]],
            header_max_x: toolbar.header_max_x,
            search_max_x: toolbar.search_max_x,
            canvas_inner_min: inner_min,
            canvas_inner_max: inner_max,
            canvas_item_max,
            route_zones_rect,
            footer_max: ui.item_rect_max(),
            footer_reserve,
        });
    }
    #[cfg(not(test))]
    {
        let _ = (
            ui,
            toolbar,
            canvas_inner,
            canvas_item_max,
            route_zones_rect,
            footer_reserve,
        );
    }
}

#[cfg(test)]
fn last_picker_layout() -> PickerLayout {
    LAST_PICKER_LAYOUT
        .lock()
        .unwrap()
        .expect("picker_map_body records layout")
}

/// The width a text-only button of `label` occupies under the current style,
/// for right-aligning a button against the content region edge.
fn button_w(ui: &Ui, label: &str) -> f32 {
    let font = ui.current_font();
    let text = font.calc_text_size(ui.current_font_size(), f32::MAX, 0.0, label)[0];
    text + 2.0 * ui.clone_style().frame_padding()[0]
}

/// Cached flood components for a seed pair. The whole-world BFS spans
/// hundreds of thousands of tiles on the real pack (~20 ms per component),
/// so a picker frame must never re-flood; only a changed seed pair or world
/// recomputes. Geometry alone is not identity — a different pack with the
/// same origin/size must not reuse stale components.
struct FloodCache {
    /// Weak identity of the `NavWorld` the sets were flooded on. Distinct
    /// Arc allocations never share a cache entry even when origin/dims match;
    /// a dropped world fails the upgrade check and forces a recompute.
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

fn release_flood_leases() {
    let _nav = lock_nav_statics();
    release_flood_cache();
    *lock_data(&FLOOD_REPORT) = None;
}

/// Drop this consumer's flood cache. Reach stays the bound `.navreach` sidecar
/// until pack detach clears `REACH_BINDING`.
pub fn release_map_leases() {
    let _nav = lock_nav_statics();
    release_flood_leases();
    *lock_data(&ROUTE_TILES) = None;
}

/// The step-ok reachable sets for `seeds`, computed once per seed pair and
/// world identity and cached; a cache hit only bumps `Arc` refcounts. Empty
/// demand clears the cache so turning component-flood off releases ownership
/// without waiting for WalkTo close.
fn flood_sets_for(world: &Arc<NavWorld>, seeds: &[WorldTile]) -> Vec<Arc<HashSet<WorldTile>>> {
    let _nav = lock_nav_statics();
    if seeds.is_empty() {
        release_flood_leases();
        return Vec::new();
    }
    let c = &world.collision;
    let key = (c.origin.x, c.origin.z, c.width, c.height);
    let mut cache = lock_data(&FLOOD_CACHE);
    let fresh = cache.as_ref().is_some_and(|f| {
        f.world
            .upgrade()
            .is_some_and(|cached| Arc::ptr_eq(&cached, world))
            && f.key == key
            && f.seeds.as_slice() == seeds
    });
    if !fresh {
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
    } else {
        cache.as_ref().unwrap().components.clone()
    }
}

/// Resolve flood sets for a borrowed world: prefer the bound pack `Arc` so
/// identity is Weak-stable; otherwise compute uncached (no pack Arc to pin).
fn flood_sets_for_ref(world: &NavWorld, seeds: &[WorldTile]) -> Vec<Arc<HashSet<WorldTile>>> {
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

#[cfg(test)]
pub(crate) fn flood_cache_occupied() -> bool {
    lock_data(&FLOOD_CACHE).is_some()
}

#[cfg(test)]
pub(crate) fn reach_binding_occupied() -> bool {
    !matches!(*lock_data(&REACH_BINDING), ReachBinding::Unbound)
}

/// Last `nav-flood` line reported on stderr, keyed by the arm generation
/// (each new arm re-reports even for the same tiles), the seed pair, and
/// the component sizes (which change when the player steps into the
/// dest's component).
type FloodKey = (u64, WorldTile, WorldTile, usize, usize);
static FLOOD_REPORT: Mutex<Option<FloodKey>> = Mutex::new(None);

/// The `nav-flood` line to print this frame, `None` when nothing changed
/// since the last report. The arm generation is part of the key, so a
/// second arm with the same tiles still reports.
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

/// The `(n, m)` report sizes from the cached component sets: the player
/// component size and the dest component size. Connected seeds (the dest
/// inside the player's flood) share one size.
fn flood_report_sizes(comps: &[Arc<HashSet<WorldTile>>], dest: WorldTile) -> (usize, usize) {
    let n = comps[0].len();
    let m = if comps.len() > 1 && !comps[0].contains(&dest) {
        comps[1].len()
    } else {
        n
    };
    (n, m)
}

/// `nav-flood: player {n} dest {m}` on stderr, once per arm or when the
/// component sizes change. The sizes come from the cached flood sets, so
/// an arm never runs a second world BFS.
fn report_flood_sizes(world: &NavWorld, player: WorldTile, dest: WorldTile, arm_gen: u64) {
    let comps = flood_sets_for_ref(world, &[player, dest]);
    let (n, m) = flood_report_sizes(&comps, dest);
    let mut last = lock_data(&FLOOD_REPORT);
    if let Some(line) = flood_report_line(*last, arm_gen, player, dest, n, m) {
        eprintln!("{line}");
        *last = Some((arm_gen, player, dest, n, m));
    }
}

type RouteTiles = Vec<(WorldTile, bool)>;

struct LegSpan {
    transport: bool,
    start: usize,
    end: usize,
}

struct RouteTileCache {
    source: WalkRouteSource,
    generation: u64,
    tiles: RouteTiles,
    legs: Vec<LegSpan>,
    start: usize,
}

static ROUTE_TILES: Mutex<Option<RouteTileCache>> = Mutex::new(None);
#[cfg(test)]
static ROUTE_FLATTEN_COUNT: AtomicUsize = AtomicUsize::new(0);

fn push_flat(tiles: &mut RouteTiles, tile: WorldTile, transport: bool) {
    if let Some(last) = tiles.last_mut() {
        if last.0 == tile {
            last.1 |= transport;
            return;
        }
    }
    tiles.push((tile, transport));
}

fn flatten_route(route: WalkRoutePath<'_>) -> (RouteTiles, Vec<LegSpan>) {
    #[cfg(test)]
    ROUTE_FLATTEN_COUNT.fetch_add(1, Ordering::Relaxed);
    let mut tiles = Vec::new();
    let mut legs = Vec::new();
    match route {
        WalkRoutePath::Legacy(route) => {
            for leg in &route.legs {
                match leg {
                    Leg::Walk { tiles: walk } => push_walk_leg(&mut tiles, &mut legs, walk),
                    Leg::Transport { edge } => {
                        push_transport_leg(&mut tiles, &mut legs, edge.at, edge.to)
                    }
                }
            }
        }
        WalkRoutePath::Compact(view) => {
            for leg in view.legs() {
                match leg {
                    LegView::Walk(walk) => push_walk_leg(&mut tiles, &mut legs, walk),
                    LegView::Transport(transport) => push_transport_leg(
                        &mut tiles,
                        &mut legs,
                        transport.anchor(),
                        transport.landing(),
                    ),
                }
            }
        }
    }
    (tiles, legs)
}

fn push_walk_leg(tiles: &mut RouteTiles, legs: &mut Vec<LegSpan>, walk: &[WorldTile]) {
    if walk.is_empty() {
        return;
    }
    let start_len = tiles.len();
    for tile in walk {
        push_flat(tiles, *tile, false);
    }
    let start = if tiles.len() > start_len {
        start_len
    } else {
        start_len.saturating_sub(1)
    };
    if !tiles.is_empty() {
        legs.push(LegSpan {
            transport: false,
            start,
            end: tiles.len() - 1,
        });
    }
}

fn push_transport_leg(
    tiles: &mut RouteTiles,
    legs: &mut Vec<LegSpan>,
    at: WorldTile,
    to: WorldTile,
) {
    push_flat(tiles, at, true);
    let at_idx = tiles.len() - 1;
    push_flat(tiles, to, true);
    legs.push(LegSpan {
        transport: true,
        start: at_idx,
        end: tiles.len() - 1,
    });
}

fn remaining_start(
    tiles: &[(WorldTile, bool)],
    legs: &[LegSpan],
    here: Option<WorldTile>,
    floor: usize,
) -> usize {
    let Some(here) = here else {
        return floor;
    };
    if tiles.is_empty() {
        return 0;
    }
    let mut index = 0;
    while index < legs.len() {
        let span = &legs[index];
        if tiles.get(span.end).is_some_and(|tile| tile.0 == here) {
            index += 1;
            continue;
        }
        break;
    }
    let computed = match legs.get(index) {
        Some(span) if !span.transport => tiles[span.start..=span.end]
            .iter()
            .position(|tile| tile.0 == here)
            .map(|pos| span.start + pos)
            .unwrap_or(span.start),
        Some(span) => span.start,
        None => tiles.len(),
    };
    computed.max(floor)
}

fn update_route_cache(
    computed: Option<(WalkRouteSource, u64, WalkRoutePath<'_>)>,
    here: Option<WorldTile>,
) {
    // Nav statics first (lock order); tests share one route cache.
    let _nav = lock_nav_statics();
    let mut cache = lock_data(&ROUTE_TILES);
    let Some((source, generation, route)) = computed else {
        *cache = None;
        return;
    };
    if cache
        .as_ref()
        .is_some_and(|row| row.source == source && row.generation == generation)
    {
        let start = remaining_start(
            &cache.as_ref().unwrap().tiles,
            &cache.as_ref().unwrap().legs,
            here,
            cache.as_ref().unwrap().start,
        );
        cache.as_mut().unwrap().start = start;
        return;
    }
    let (tiles, legs) = flatten_route(route);
    let start = remaining_start(&tiles, &legs, here, 0);
    *cache = Some(RouteTileCache {
        source,
        generation,
        tiles,
        legs,
        start,
    });
}
#[cfg(test)]
fn cached_remaining_path_view(
    view: RouteView<'_>,
    source: WalkRouteSource,
    generation: u64,
    here: Option<WorldTile>,
) -> Vec<(WorldTile, bool)> {
    update_route_cache(
        Some((source, generation, WalkRoutePath::Compact(view))),
        here,
    );
    lock_route_path().as_slice().to_vec()
}

/// Remaining path tiles for the focused slot. Delegate live > script > manual
/// precedence and the script/manual lock order to `Play::with_map_route`.
/// The core lends its route only for projection, avoiding a cloned path.
/// Cached by `(source, route generation)`; `here` advances a monotonic start
/// index using [`remaining_path_tiles`] leg semantics without flattening again.
fn bind_focused_route_cache(session: &Session, here: Option<WorldTile>) {
    let Some(name) = session.focused_name() else {
        update_route_cache(None, here);
        return;
    };
    let read = |projection: Option<RouteProjectionView<'_>>| {
        update_route_cache(
            projection.map(|projection| {
                let stamp = projection.stamp();
                (stamp.source(), stamp.generation(), projection.route())
            }),
            here,
        );
    };
    let has_live_route = session
        .core
        .live_runner()
        .with_route_for(&name, |_, route, _| {
            if let Some(route) = route {
                let live = Some(RouteProjectionView::legacy(
                    route,
                    WalkRouteSource::Live,
                    session.route_gen(),
                    None,
                ));
                session.core.with_walk_route(&name, live, read);
                true
            } else {
                false
            }
        });
    if has_live_route {
        return;
    }
    #[cfg(test)]
    tests::before_map_route();
    session.core.with_walk_route(&name, None, read);
}

/// The remaining route tiles, borrowed across the canvas draw. The draw floods
/// and reads reach while holding it, and those take the nav-statics lock, so
/// the guard takes that lock first (test lock order: nav, then `ROUTE_TILES`).
/// Fields drop in order: the path unlocks before the nav lock.
struct RoutePathGuard {
    path: DataGuard<'static, Option<RouteTileCache>>,
    _nav: NavStaticsGuard,
}

impl RoutePathGuard {
    fn as_slice(&self) -> &[(WorldTile, bool)] {
        match &*self.path {
            Some(cache) => {
                let start = cache.start.min(cache.tiles.len());
                &cache.tiles[start..]
            }
            None => &[],
        }
    }
}

fn lock_route_path() -> RoutePathGuard {
    let nav = lock_nav_statics();
    RoutePathGuard {
        path: lock_data(&ROUTE_TILES),
        _nav: nav,
    }
}

#[cfg(test)]
pub(crate) fn reset_route_cache() {
    let _nav = lock_nav_statics();
    *lock_data(&ROUTE_TILES) = None;
    ROUTE_FLATTEN_COUNT.store(0, Ordering::Relaxed);
}

#[cfg(test)]
pub(crate) fn route_flatten_count() -> usize {
    ROUTE_FLATTEN_COUNT.load(Ordering::Relaxed)
}

#[cfg(test)]
pub(crate) fn cached_remaining_path(
    route: &Route,
    source: WalkRouteSource,
    generation: u64,
    here: Option<WorldTile>,
) -> Vec<(WorldTile, bool)> {
    update_route_cache(
        Some((source, generation, WalkRoutePath::Legacy(route))),
        here,
    );
    lock_route_path().as_slice().to_vec()
}

/// Call when the Game pane is not showing WalkTo so the next open resets
/// the view (the WalkTo chrome button toggles without running the body).
pub fn note_closed() {
    PREV_OPEN.store(false, Ordering::Relaxed);
    release_map_leases();
}

/// WalkTo map in the Game pane as its own window so the title-bar ✕ closes it.
pub fn draw_picker(
    ui: &Ui,
    gpu: Option<&mut dyn FrameGpu>,
    session: &mut Session,
    map: &mut WalkMapRenderer,
) {
    let pos = ui.cursor_screen_pos();
    let avail = ui.content_region_avail();
    let mut open = true;
    crate::app::focus_if_requested(ui, session, crate::session::PanelWindow::WalkTo);
    ui.window(crate::session::PanelWindow::WalkTo.title())
        .opened(&mut open)
        .flags(walkto_window_flags() | WindowFlags::NO_MOVE | WindowFlags::NO_RESIZE)
        .position(pos, Condition::Always)
        .size(avail, Condition::Always)
        .build(|| match pack() {
            Some(world) => picker_map_body(ui, gpu, session, map, &world),
            None => {
                map.note_open();
                ui.text_wrapped(walkto_unavailable_text(session.core.has_play()));
            }
        });
    if !open {
        session.walkto_open = false;
        PREV_OPEN.store(false, Ordering::Relaxed);
        session.map_model.close();
    }
}

/// Why WalkTo has no map. The world is attached when the vault is unlocked
/// (`start_vault` attaches the play session), so before that the map is
/// simply not loaded yet; only an attached session without a world means
/// the pack is missing.
pub(crate) fn walkto_unavailable_text(play_attached: bool) -> &'static str {
    if play_attached {
        "no nav pack — run nav-pack"
    } else {
        "The WalkTo map loads when the vault is unlocked."
    }
}

/// The map window. `open` is the window's live open flag; confirm Walk closes
/// it. Headless tests wrap the body in a window.
#[cfg(test)]
pub(crate) fn picker_map_window(
    ui: &Ui,
    session: &mut Session,
    world: &NavWorld,
    open: &mut bool,
    gpu: Option<&mut dyn FrameGpu>,
    map: &mut WalkMapRenderer,
) {
    let _ = ui
        .window("WalkTo")
        .opened(open)
        .flags(walkto_window_flags())
        .position([0.0, 0.0], Condition::Always)
        .size([720.0, 560.0], Condition::Always)
        .size_constraints([480.0, 360.0], [f32::MAX, f32::MAX])
        .build(|| {
            picker_map_body(ui, gpu, session, map, world);
        });
}

/// WalkTo nested in a Game pane, matching production [`draw_picker`].
#[cfg(test)]
fn picker_nested_in_game(
    ui: &Ui,
    session: &mut Session,
    world: &NavWorld,
    map: &mut WalkMapRenderer,
    game_size: [f32; 2],
) {
    let _ = ui
        .window("Game")
        .flags(
            WindowFlags::NO_COLLAPSE
                | WindowFlags::NO_SCROLLBAR
                | WindowFlags::NO_SCROLL_WITH_MOUSE
                | WindowFlags::NO_RESIZE,
        )
        .position([0.0, 0.0], Condition::Always)
        .size(game_size, Condition::Always)
        .build(|| {
            let pos = ui.cursor_screen_pos();
            let avail = ui.content_region_avail();
            let mut open = true;
            ui.window("WalkTo")
                .opened(&mut open)
                .flags(walkto_window_flags() | WindowFlags::NO_MOVE | WindowFlags::NO_RESIZE)
                .position(pos, Condition::Always)
                .size(avail, Condition::Always)
                .build(|| {
                    picker_map_body(ui, None, session, map, world);
                });
        });
}

/// The local terrain-bake warning while asking, or the Bake control after
/// Not now (the map stays catalogue-only meanwhile). Wording and decision
/// are frontend-core's [`frontend_core::MapBakeGate`], which the TUI's map
/// demand also goes through.
fn draw_map_bake_banner(ui: &Ui, session: &mut Session) {
    match session.map_desk.bake_gate().prompt() {
        MapBakePrompt::None => {}
        MapBakePrompt::Asking => {
            ui.text_colored(session.ui.chrome.warn_rgba(), MAP_BAKE_TITLE);
            ui.text_wrapped(MAP_BAKE_WARNING);
            if ui.button("Bake now") {
                session.accept_map_bake(false);
            }
            ui.same_line();
            if ui.button("Always bake") {
                session.accept_map_bake(true);
            }
            ui.same_line();
            if ui.button("Not now") {
                session.decline_map_bake();
            }
            // "Always bake" also saves the choice: that is durable-only and
            // says here when it is pending or failed.
            crate::app::setting_feedback_line(ui, session, frontend_core::Setting::MapBake);
            ui.separator();
        }
        MapBakePrompt::Declined => {
            ui.text_disabled("terrain not baked \u{b7} catalogue only");
            ui.same_line();
            if ui.button("Bake terrain") {
                session.accept_map_bake(false);
            }
        }
    }
}

/// Toolbar, canvas, and footer. Used inside the Game pane and the test window.
fn picker_map_body(
    ui: &Ui,
    gpu: Option<&mut dyn FrameGpu>,
    session: &mut Session,
    map: &mut WalkMapRenderer,
    world: &NavWorld,
) {
    session.refresh_walk_permissions();
    map.note_open();
    session.sync_walk_map(pack());
    draw_map_bake_banner(ui, session);
    if let Some(images) = session.map_images.clone() {
        map.bind_ready_images(images);
    }
    map.bind_catalogue(session.map_catalogue.clone());
    map.set_observed(session.observed_map_services.clone());
    bind_map_model(session, world);
    // Reset the view when the picker opens fresh and restore the persisted
    // map-layer choice.
    if !PREV_OPEN.swap(true, Ordering::Relaxed) {
        session.route_through_zones = false;
        session.walk_send.open = false;
        map.show_special_areas = session.ui.nav.show_special_areas;
        let observed = session
            .focused_tile()
            .map(|(x, z, level)| Tile { x, z, level });
        session.map_model.recenter(observed);
        sync_view_from_model(&session.map_model);
    }
    let levels = available_levels(world);
    let mut lvl_idx = levels
        .iter()
        .position(|l| *l == LEVEL.load(Ordering::Relaxed))
        .unwrap_or(0);
    let toolbar = draw_walkto_toolbar(ui, session, map, world, &levels, &mut lvl_idx);
    persist_special_area_toggle(session, map);
    let binding_status = session.map_bind_status();
    if let Some(status) = binding_status.as_deref() {
        if status == "map catalogue unavailable" || status.starts_with("map bake failed:") {
            ui.text_colored(ERROR, status);
        } else {
            ui.text_disabled(status);
        }
    }
    if !map.search.trim().is_empty() && WalkMap::parse_coordinates(map.search.trim()).is_err() {
        if let Some(coord) = map.parse_search_coord() {
            ui.text_disabled(format!("coord {} {} {}", coord.x, coord.z, coord.plane));
        } else {
            draw_search_hits(ui, session, map, world);
        }
    }
    let footer_h = map_footer_reserve(ui);
    let avail = ui.content_region_avail();
    let canvas_h = (avail[1] - footer_h).max(120.0);
    let mut overlay_zoom_in = false;
    let canvas_inner = draw_canvas(
        ui,
        gpu,
        session,
        map,
        world,
        CanvasArea {
            height: canvas_h,
            covered: toolbar.towns_open,
        },
        &mut overlay_zoom_in,
    );
    let canvas_item_max = ui.item_rect_max();
    let mut status = if overlay_zoom_in {
        String::from("zoom in for tile layers")
    } else {
        map.status_line().to_string()
    };
    if let Some(catalogue) = &session.map_catalogue {
        for message in catalogue.coverage_messages() {
            status = format!("{status} · {message}");
        }
    };
    let teleport = session.map_teleport_authorized();
    let spacing = ui.clone_style().item_spacing()[0];
    session
        .walk_send
        .sync_walk_label(session.fleet_model.marks());
    let walk_label = session.walk_send.walk_label();
    let labels = walkto_footer_labels(teleport);
    let cluster = labels
        .iter()
        .map(|label| button_w(ui, if *label == "Walk" { walk_label } else { label }))
        .sum::<f32>()
        + spacing * (labels.len().saturating_sub(1) as f32);
    let global_danger = session.walk_permissions.globals().allow_danger_zones();
    let route_control_w = if global_danger {
        button_w(ui, GLOBAL_DANGER_WARNING)
    } else {
        checkbox_w(ui, DANGER_THIS_WALK_LABEL)
    };
    let controls = route_control_w + spacing + cluster;
    let status_text = format_walkto_status(
        walkto_selection_caption(session.map_model.pending(), teleport),
        &status,
    );
    let status_max = (ui.content_region_avail()[0] - controls - spacing).max(0.0);
    ui.text_disabled(ellipsize_to_width(ui, &status_text, status_max));
    let x = right_align_x(ui.cursor_pos()[0], ui.content_region_avail()[0], controls);
    ui.same_line_with_pos(x);
    let route_zones_rect = if global_danger {
        ui.text_colored(ERROR, GLOBAL_DANGER_WARNING);
        [[0.0, 0.0], [0.0, 0.0]]
    } else {
        ui.checkbox(DANGER_THIS_WALK_LABEL, &mut session.route_through_zones);
        let rect = [ui.item_rect_min(), ui.item_rect_max()];
        ui.set_item_tooltip(ROUTE_THROUGH_ZONES_TOOLTIP);
        rect
    };
    ui.same_line();
    if ui.button("recentre") {
        let observed = session
            .focused_tile()
            .map(|(x, z, level)| Tile { x, z, level });
        session.map_model.recenter(observed);
        sync_view_from_model(&session.map_model);
    }
    ui.same_line();
    let (can_walk, can_teleport) = walkto_actions_enabled(session.map_model.pending(), teleport);
    let group = session.walk_send.mode == crate::session::WalkSendMode::Group;
    let walk_ready = if group {
        can_walk && session.walk_send.checked_count(session.fleet_model.marks()) > 0
    } else {
        can_walk
    };
    {
        let _off = ui.begin_disabled_with_cond(!walk_ready);
        if ui.button(walk_label) && walk_ready {
            let ok = if group {
                session.confirm_picker_group_walk(world)
            } else {
                session.confirm_picker_walk(world)
            };
            if ok {
                session.walkto_open = false;
                PREV_OPEN.store(false, Ordering::Relaxed);
                session.map_model.close();
            }
        }
    }
    ui.same_line();
    if ui.button("Send") {
        session.refresh_walk_send();
        session.walk_send.open = true;
    }
    draw_walk_send_window(ui, session);
    if teleport {
        ui.same_line();
        let _off = ui.begin_disabled_with_cond(!can_teleport);
        if ui.button("Teleport") && can_teleport && session.confirm_picker_teleport(world) {
            session.walkto_open = false;
            PREV_OPEN.store(false, Ordering::Relaxed);
            session.map_model.close();
        }
    }
    record_picker_layout(
        ui,
        &toolbar,
        canvas_inner,
        canvas_item_max,
        route_zones_rect,
        footer_h,
    );
}

/// Fixed width of the Send window at scale 1.
const WALK_SEND_W: f32 = 320.0;
/// Share of the screen's height the Send window may take before its list
/// scrolls; the rest keeps its title bar and bottom edge on screen.
const WALK_SEND_MAX_H: f32 = 0.8;

/// The Send window: pick the focused bot or a group, and check the bots to
/// walk. It opens on screen (top centre of the work area, never past its
/// bottom) and grows to show the whole list, scrolling only once the list is
/// taller than the screen. The checks are the shared marked-bots set.
fn draw_walk_send_window(ui: &Ui, session: &mut Session) {
    if !session.walk_send.open {
        return;
    }
    use crate::session::WalkSendMode;
    use crate::theme::{scale_size, TEXT_DIM};

    let viewport = ui.main_viewport();
    let (work_pos, work_size) = (viewport.work_pos(), viewport.work_size());
    let width = scale_px(ui, WALK_SEND_W).min(work_size[0]);
    let [min_size, _] = scale_size(ui, [WALK_SEND_W, 0.0]);
    let mut open = true;
    ui.window("Send walk to bots###walkto-send")
        .opened(&mut open)
        .flags(
            WindowFlags::NO_COLLAPSE
                | WindowFlags::NO_DOCKING
                | WindowFlags::NO_SAVED_SETTINGS
                | WindowFlags::ALWAYS_AUTO_RESIZE,
        )
        .position(
            [
                work_pos[0] + (work_size[0] - width) * 0.5,
                work_pos[1] + work_size[1] * 0.1,
            ],
            Condition::Appearing,
        )
        .size_constraints(
            [min_size.min(width), 0.0],
            [width, work_size[1] * WALK_SEND_MAX_H],
        )
        .build(|| {
            if ui.radio_button(
                "Focused bot",
                session.walk_send.mode == WalkSendMode::Focused,
            ) {
                session.set_walk_send_mode(WalkSendMode::Focused);
            }
            if ui.radio_button("Group", session.walk_send.mode == WalkSendMode::Group) {
                session.set_walk_send_mode(WalkSendMode::Group);
            }
            if session.walk_send.mode == WalkSendMode::Group {
                if ui.button("All eligible") {
                    session.walk_send_all_eligible();
                }
                ui.same_line();
                if ui.button("None") {
                    session.walk_send_none();
                }
                let n = session.walk_send.rows().len();
                for i in 0..n {
                    let _id = ui.push_id(i);
                    if session.walk_send.rows()[i].status.is_eligible() {
                        let mut checked =
                            session.walk_send.rows()[i].checked(session.fleet_model.marks());
                        let changed =
                            ui.checkbox(session.walk_send.rows()[i].name.as_str(), &mut checked);
                        if changed {
                            session.set_walk_send_checked(i, checked);
                        }
                    } else {
                        let _off = ui.begin_disabled_with_cond(true);
                        let mut dummy = false;
                        ui.checkbox(session.walk_send.rows()[i].name.as_str(), &mut dummy);
                        ui.same_line();
                        if let Some(reason) = session.walk_send.rows()[i].status.exclusion() {
                            ui.text_colored(TEXT_DIM, reason.as_str());
                        }
                    }
                    #[cfg(test)]
                    record_send_bot_row(ui);
                }
            }
            #[cfg(test)]
            record_send_window(ui);
        });
    session.walk_send.open = open;
}

/// What a test sees of the Send window after one frame.
#[cfg(test)]
#[derive(Debug, Default, Clone)]
pub(crate) struct SendWindowFrame {
    /// The window's top-left and size on screen.
    pub pos: [f32; 2],
    pub size: [f32; 2],
    /// How far the window's list scrolls; 0 when every name shows.
    pub scroll_max_y: f32,
    /// Item rectangles `[min_x, min_y, max_x, max_y]` of the bot rows, in order.
    pub bot_rows: Vec<[f32; 4]>,
}

#[cfg(test)]
std::thread_local! {
    static SEND_WINDOW_FRAME: std::cell::RefCell<SendWindowFrame> =
        std::cell::RefCell::new(SendWindowFrame::default());
}

#[cfg(test)]
fn record_send_bot_row(ui: &Ui) {
    let (min, max) = (ui.item_rect_min(), ui.item_rect_max());
    SEND_WINDOW_FRAME
        .with_borrow_mut(|frame| frame.bot_rows.push([min[0], min[1], max[0], max[1]]));
}

#[cfg(test)]
fn record_send_window(ui: &Ui) {
    SEND_WINDOW_FRAME.with_borrow_mut(|frame| {
        frame.pos = ui.window_pos();
        frame.size = ui.window_size();
        frame.scroll_max_y = ui.scroll_max_y();
    });
}

/// Draw only the Send window for a test and return what it laid out.
#[cfg(test)]
pub(crate) fn draw_test_walk_send(ui: &Ui, session: &mut Session) -> SendWindowFrame {
    SEND_WINDOW_FRAME.with_borrow_mut(|frame| *frame = SendWindowFrame::default());
    draw_walk_send_window(ui, session);
    SEND_WINDOW_FRAME.with_borrow_mut(std::mem::take)
}

/// Write a search-row caption (display name, then tile) into `out`, which the
/// caller reuses across frames, so a row costs no allocation after warm-up.
pub(crate) fn search_hit_caption_into(out: &mut String, name: &str, x: i32, z: i32, level: i32) {
    use std::fmt::Write as _;
    out.clear();
    frontend_core::walk_map::display_walk_name_into(name, out);
    let _ = write!(out, "  {x} {z} {level}");
}

fn draw_search_hits(ui: &Ui, session: &mut Session, map: &mut WalkMapRenderer, world: &NavWorld) {
    if let Some(catalogue) = session.map_catalogue.clone() {
        let query = map.search.clone();
        if let Err(error) = map.catalogue_search.update(&catalogue, query.trim()) {
            session.error = Some(error.to_string());
            return;
        }
        let mut caption = std::mem::take(&mut map.search_caption);
        for &index in map.catalogue_search.results().iter().take(MAX_LABELS) {
            let Some(entry) = catalogue.entry(index) else {
                continue;
            };
            let anchor = entry.anchor();
            search_hit_caption_into(&mut caption, entry.name(), anchor.x, anchor.z, anchor.level);
            if ui.selectable(&caption) && session.select_picker_poi(index) {
                sync_view_from_model(&session.map_model);
            }
        }
        map.search_caption = caption;
        return;
    }
    let mut caption = std::mem::take(&mut map.search_caption);
    for poi in map.search_hits() {
        let requested = poi_anchor(poi);
        search_hit_caption_into(
            &mut caption,
            poi.name.as_str(),
            requested.x,
            requested.z,
            requested.level,
        );
        if ui.selectable(&caption) {
            recenter_on(requested.x, requested.z);
            LEVEL.store(requested.level, Ordering::Relaxed);
            session.select_picker_tile(world, requested);
        }
    }
    map.search_caption = caption;
}

fn apply_search_jump(session: &mut Session, map: &mut WalkMapRenderer, world: &NavWorld) {
    match session.select_picker_coordinates(world, map.search.trim()) {
        Ok(_) => {
            sync_view_from_model(&session.map_model);
            return;
        }
        Err(error)
            if error.kind() == frontend_core::walk_map::WalkActionErrorKind::InvalidCoordinates => {
        }
        Err(error) => {
            session.error = Some(error.to_string());
            return;
        }
    }
    if let Some(coord) = map.parse_search_coord() {
        let requested = Tile {
            x: coord.x,
            z: coord.z,
            level: i32::from(coord.plane),
        };
        session.select_picker_tile(world, requested);
        recenter_on(coord.x, coord.z);
        LEVEL.store(i32::from(coord.plane), Ordering::Relaxed);
        return;
    }
    if let Some(catalogue) = session.map_catalogue.clone() {
        let query = map.search.clone();
        match map.catalogue_search.update(&catalogue, query.trim()) {
            Ok(_) => {
                if let Some(&index) = map.catalogue_search.results().first() {
                    if session.select_picker_poi(index) {
                        sync_view_from_model(&session.map_model);
                    }
                    return;
                }
            }
            Err(error) => {
                session.error = Some(error.to_string());
                return;
            }
        }
    }
    if let Some(poi) = map.search_hits().into_iter().next() {
        let requested = poi_anchor(poi);
        recenter_on(requested.x, requested.z);
        LEVEL.store(requested.level, Ordering::Relaxed);
        session.select_picker_tile(world, requested);
    }
}

/// The canvas child's height, and whether the town list lies over it (then
/// the canvas takes no clicks, drags or wheel).
struct CanvasArea {
    height: f32,
    covered: bool,
}

/// The child canvas: terrain images, one overlay, drag-to-pan, wheel-to-zoom,
/// click-to-select (does not arm).
fn draw_canvas(
    ui: &Ui,
    gpu: Option<&mut dyn FrameGpu>,
    session: &mut Session,
    map: &mut WalkMapRenderer,
    world: &NavWorld,
    area: CanvasArea,
    overlay_zoom_in: &mut bool,
) -> Option<([f32; 2], [f32; 2])> {
    let mut rect: Option<([f32; 2], [f32; 2])> = None;
    let mut pick: Option<[f32; 2]> = None;
    let mut hovered = false;
    ui.child_window("##walkto-canvas")
        .size([0.0, area.height])
        .flags(walkto_canvas_flags())
        .build(ui, || {
            let origin = ui.cursor_screen_pos();
            let size = ui.content_region_avail();
            ui.invisible_button("##walkto-hit", size);
            let (min, max) = (origin, [origin[0] + size[0], origin[1] + size[1]]);
            // A town list open over the canvas takes its clicks and wheel.
            hovered = !area.covered && ui.is_mouse_hovering_rect(min, max);
            if hovered
                && ui.is_mouse_clicked(MouseButton::Left)
                && !ui.is_mouse_dragging_with_threshold(MouseButton::Left, 5.0)
            {
                pick = Some(ui.io().mouse_pos());
            }
            rect = Some((min, max));
            let scale = ZOOMS[ZOOM
                .load(Ordering::Relaxed)
                .clamp(0, ZOOMS.len() as i32 - 1) as usize];
            let centre_i = (
                CENTRE_X.load(Ordering::Relaxed),
                CENTRE_Z.load(Ordering::Relaxed),
            );
            let rem = (
                PAN_REM_X.load(Ordering::Relaxed) as f32 / 1000.0,
                PAN_REM_Z.load(Ordering::Relaxed) as f32 / 1000.0,
            );
            let level = LEVEL.load(Ordering::Relaxed);
            let fb_scale = ui.io().display_framebuffer_scale()[0].max(0.01);
            let view = view_from_canvas(
                centre_i,
                rem,
                scale,
                size,
                level.clamp(0, 3) as u8,
                map.max_lod(),
                fb_scale,
            );
            let layers_nav = session.effective_nav();
            let layers = map_layers(map, view);
            let colors = overlay_colors(&layers_nav);
            let here_tile = session
                .focused_tile()
                .map(|(x, z, level)| Tile { x, z, level });
            let here = here_tile.map(|t| WorldTile {
                x: t.x,
                z: t.z,
                level: t.level,
            });
            // Only an armed walk draws the dest cross; a pending selection
            // keeps its own outline (`pending_highlight`).
            let dest_tile = session.map_desk.walk_dest();
            let dest = dest_tile.map(|t| WorldTile {
                x: t.x,
                z: t.z,
                level: t.level,
            });
            bind_focused_route_cache(session, here);
            let path = lock_route_path();
            let seeds: Vec<WorldTile> = if layers.flood {
                [here, dest].into_iter().flatten().collect()
            } else {
                Vec::new()
            };
            // Empty demand (layer off or no seeds) releases the process-static
            // flood cache via flood_sets_for; close still uses release_map_leases.
            let floods = flood_sets_for_ref(world, &seeds);
            if layers.flood {
                if let (Some(h), Some(d)) = (here, dest) {
                    report_flood_sizes(world, h, d, session.route_gen());
                }
            }
            let reach_bits = if layers.reach {
                map_reach_bitset(world)
            } else {
                None
            };
            map.present(
                ui,
                gpu,
                origin,
                size,
                view,
                world,
                layers,
                colors,
                path.as_slice(),
                &floods,
                reach_bits.as_deref(),
                pending_highlight(session),
                here_tile,
                dest_tile,
                overlay_zoom_in,
            );
        });
    let (min, max) = rect?;
    let scale = ZOOMS[ZOOM
        .load(Ordering::Relaxed)
        .clamp(0, ZOOMS.len() as i32 - 1) as usize];
    let size = [max[0] - min[0], max[1] - min[1]];
    if let Some(mouse) = pick {
        let centre = (
            CENTRE_X.load(Ordering::Relaxed),
            CENTRE_Z.load(Ordering::Relaxed),
        );
        let rem = (
            PAN_REM_X.load(Ordering::Relaxed) as f32 / 1000.0,
            PAN_REM_Z.load(Ordering::Relaxed) as f32 / 1000.0,
        );
        if let Some(requested) = click_requested_tile(
            centre,
            rem,
            scale,
            [mouse[0] - min[0], mouse[1] - min[1]],
            size,
            LEVEL.load(Ordering::Relaxed),
        ) {
            session.select_picker_tile(world, requested);
        }
        return Some((min, max));
    }
    if !hovered {
        return Some((min, max));
    }
    if ui.is_mouse_dragging_with_threshold(MouseButton::Left, 5.0) {
        let delta = ui.io().mouse_delta();
        let (centre, rem) = pan_by(
            (
                CENTRE_X.load(Ordering::Relaxed),
                CENTRE_Z.load(Ordering::Relaxed),
            ),
            (
                PAN_REM_X.load(Ordering::Relaxed) as f32 / 1000.0,
                PAN_REM_Z.load(Ordering::Relaxed) as f32 / 1000.0,
            ),
            delta[0],
            -delta[1],
            scale,
        );
        CENTRE_X.store(centre.0, Ordering::Relaxed);
        CENTRE_Z.store(centre.1, Ordering::Relaxed);
        PAN_REM_X.store((rem.0 * 1000.0) as i32, Ordering::Relaxed);
        PAN_REM_Z.store((rem.1 * 1000.0) as i32, Ordering::Relaxed);
        return Some((min, max));
    }
    // Vertical wheel zooms toward the cursor. Horizontal wheel still pans.
    let wheel = ui.io().mouse_wheel();
    let wheel_h = ui.io().mouse_wheel_h();
    let mouse = ui.io().mouse_pos();
    let click = [mouse[0] - min[0], mouse[1] - min[1]];
    if wheel != 0.0 {
        let mut idx = ZOOM
            .load(Ordering::Relaxed)
            .clamp(0, ZOOMS.len() as i32 - 1);
        if wheel > 0.0 {
            idx = (idx + 1).min(ZOOMS.len() as i32 - 1);
        } else {
            idx = (idx - 1).max(0);
        }
        let new_scale = ZOOMS[idx as usize];
        if (new_scale - scale).abs() > f32::EPSILON {
            let (centre, rem) = zoom_toward(
                (
                    CENTRE_X.load(Ordering::Relaxed),
                    CENTRE_Z.load(Ordering::Relaxed),
                ),
                (
                    PAN_REM_X.load(Ordering::Relaxed) as f32 / 1000.0,
                    PAN_REM_Z.load(Ordering::Relaxed) as f32 / 1000.0,
                ),
                scale,
                new_scale,
                size,
                click,
            );
            ZOOM.store(idx, Ordering::Relaxed);
            CENTRE_X.store(centre.0, Ordering::Relaxed);
            CENTRE_Z.store(centre.1, Ordering::Relaxed);
            PAN_REM_X.store((rem.0 * 1000.0) as i32, Ordering::Relaxed);
            PAN_REM_Z.store((rem.1 * 1000.0) as i32, Ordering::Relaxed);
        }
    } else if wheel_h != 0.0 {
        let (centre, rem) = pan_by(
            (
                CENTRE_X.load(Ordering::Relaxed),
                CENTRE_Z.load(Ordering::Relaxed),
            ),
            (
                PAN_REM_X.load(Ordering::Relaxed) as f32 / 1000.0,
                PAN_REM_Z.load(Ordering::Relaxed) as f32 / 1000.0,
            ),
            wheel_h * 16.0,
            0.0,
            scale,
        );
        CENTRE_X.store(centre.0, Ordering::Relaxed);
        CENTRE_Z.store(centre.1, Ordering::Relaxed);
        PAN_REM_X.store((rem.0 * 1000.0) as i32, Ordering::Relaxed);
        PAN_REM_Z.store((rem.1 * 1000.0) as i32, Ordering::Relaxed);
    }
    Some((min, max))
}

#[cfg(test)]
#[path = "picker_tests.rs"]
mod tests;
