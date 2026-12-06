//! Picker view state and map geometry: centre/zoom/level statics, canvas↔world
//! mapping, panning and zooming, and the baked-level/walkable-tile queries.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use frontend_core::walk_map::WalkMap;
use nav_planner::map::spatial::GameTile;
use nav_planner::tile::Tile;
use nav_planner::world::NavWorld;

use crate::walk_map::snap_tile;

/// Default picker centre (Lumbridge courtyard) when the player's tile is unknown.
const DEFAULT_CENTRE: (i32, i32) = (3220, 3220);
/// Zoom levels in pixels per tile; `DEFAULT_ZOOM` indexes 2 px/tile.
pub(crate) const ZOOMS: [f32; 7] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0];
const DEFAULT_ZOOM: i32 = 3;

/// Persistent picker view state (survives frames, not the process).
static CENTRE_X: AtomicI32 = AtomicI32::new(DEFAULT_CENTRE.0);
static CENTRE_Z: AtomicI32 = AtomicI32::new(DEFAULT_CENTRE.1);
/// Sub-tile pan remainder in millitiles, carried across drag/wheel frames.
static PAN_REM_X: AtomicI32 = AtomicI32::new(0);
static PAN_REM_Z: AtomicI32 = AtomicI32::new(0);
static LEVEL: AtomicI32 = AtomicI32::new(0);
static ZOOM: AtomicI32 = AtomicI32::new(DEFAULT_ZOOM);
/// Picker was drawn last frame; a freshly opened picker resets the view.
static PREV_OPEN: AtomicBool = AtomicBool::new(false);

/// Reset the view to `(x, z)` and drop any carried pan remainder.
pub(crate) fn recenter_on(x: i32, z: i32) {
    CENTRE_X.store(x, Ordering::Relaxed);
    CENTRE_Z.store(z, Ordering::Relaxed);
    PAN_REM_X.store(0, Ordering::Relaxed);
    PAN_REM_Z.store(0, Ordering::Relaxed);
}

/// Copy the shared map model's centre and plane into the picker view statics.
pub(crate) fn sync_view_from_model(model: &WalkMap) {
    let center = model.center();
    recenter_on(center[0].floor() as i32, center[1].floor() as i32);
    LEVEL.store(i32::from(model.plane()), Ordering::Relaxed);
}

/// `true` the first time the picker is drawn after a close (the view resets then).
pub(crate) fn fresh_open() -> bool {
    !PREV_OPEN.swap(true, Ordering::Relaxed)
}

/// Mark the picker closed so the next open resets the view.
pub(crate) fn mark_closed() {
    PREV_OPEN.store(false, Ordering::Relaxed);
}

/// Current view centre tile.
pub(crate) fn centre() -> (i32, i32) {
    (
        CENTRE_X.load(Ordering::Relaxed),
        CENTRE_Z.load(Ordering::Relaxed),
    )
}

/// Current sub-tile pan remainder as a tile fraction in (-1, 1).
pub(crate) fn rem() -> (f32, f32) {
    (
        PAN_REM_X.load(Ordering::Relaxed) as f32 / 1000.0,
        PAN_REM_Z.load(Ordering::Relaxed) as f32 / 1000.0,
    )
}

/// Store the view centre and carry the sub-tile pan remainder in millitiles.
pub(crate) fn store_view(centre: (i32, i32), rem: (f32, f32)) {
    CENTRE_X.store(centre.0, Ordering::Relaxed);
    CENTRE_Z.store(centre.1, Ordering::Relaxed);
    PAN_REM_X.store((rem.0 * 1000.0) as i32, Ordering::Relaxed);
    PAN_REM_Z.store((rem.1 * 1000.0) as i32, Ordering::Relaxed);
}

/// Current map level (0..=3).
pub(crate) fn level() -> i32 {
    LEVEL.load(Ordering::Relaxed)
}

/// Store the map level.
pub(crate) fn store_level(level: i32) {
    LEVEL.store(level, Ordering::Relaxed);
}

/// Current zoom index into `ZOOMS`, clamped to the table.
pub(crate) fn zoom_index() -> usize {
    ZOOM.load(Ordering::Relaxed)
        .clamp(0, ZOOMS.len() as i32 - 1) as usize
}

/// Pixels per tile for the current zoom index.
pub(crate) fn zoom_scale() -> f32 {
    ZOOMS[zoom_index()]
}

/// Store the zoom index.
pub(crate) fn store_zoom(index: i32) {
    ZOOM.store(index, Ordering::Relaxed);
}

/// Baked planes with content: level 0 always, levels 1..=3 when they carry a collision flag.
/// Feeds the WalkTo level dropdown.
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
        // Any face byte or packed blocked bit counts; a word range alone misleads at small sizes.
        let content = (base..base + plane)
            .any(|i| c.walk[i] != 0 || (c.blocked[i >> 6] >> (i & 63)) & 1 != 0);
        if content {
            levels.push(level as i32);
        }
    }
    levels
}

/// Nearest walkable tile to `(x, z)` on `level` (radius-16 snap); the tile itself when walkable.
/// `None` when the level is not baked (see [`available_levels`]) or nothing is walkable in range.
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
    click_to_tile_rem(
        world,
        &ClickMap {
            centre,
            rem: (0.0, 0.0),
            scale,
            click,
            size,
        },
        level,
    )
}

/// Canvas-to-world mapping inputs: the view centre, its carried pan remainder,
/// the pixels-per-tile scale, the click point and the canvas size.
struct ClickMap {
    centre: (i32, i32),
    rem: (f32, f32),
    scale: f32,
    click: [f32; 2],
    size: [f32; 2],
}

fn click_to_tile_rem(world: &NavWorld, map: &ClickMap, level: i32) -> Option<Tile> {
    let (tx, tz) = world_from_canvas_rem(map);
    snap(world, tx, tz, level)
}

pub(crate) fn click_requested_tile(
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
    let (tx, tz) = world_from_canvas_rem(&ClickMap {
        centre,
        rem,
        scale,
        click,
        size,
    });
    Some(Tile {
        x: tx.floor() as i32,
        z: tz.floor() as i32,
        level,
    })
}

fn world_from_canvas_rem(map: &ClickMap) -> (f32, f32) {
    (
        map.centre.0 as f32 + map.rem.0 + (map.click[0] - map.size[0] / 2.0) / map.scale,
        map.centre.1 as f32 + map.rem.1 - (map.click[1] - map.size[1] / 2.0) / map.scale,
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
    let (wx, wz) = world_from_canvas_rem(&ClickMap {
        centre,
        rem,
        scale: old_scale,
        click,
        size,
    });
    let ncx = wx - (click[0] - size[0] / 2.0) / new_scale;
    let ncz = wz + (click[1] - size[1] / 2.0) / new_scale;
    split_centre(ncx, ncz)
}

/// Apply a pixel pan; `rem` is the carried sub-tile fraction in (-1, 1).
/// Content follows the cursor: a positive `dx_px` decreases `centre.0`.
pub(crate) fn pan_by(
    centre: (i32, i32),
    rem: (f32, f32),
    dx_px: f32,
    dz_px: f32,
    scale: f32,
) -> ((i32, i32), (f32, f32)) {
    let (cx, rx) = pan_axis(centre.0, rem.0, dx_px, scale);
    let (cz, rz) = pan_axis(centre.1, rem.1, dz_px, scale);
    ((cx, cz), (rx, rz))
}

fn pan_axis(c: i32, r: f32, px: f32, scale: f32) -> (i32, f32) {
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
}
