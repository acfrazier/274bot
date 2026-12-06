//! Viewport-local grid/collision/reach overlay. One RGBA image, never per-tile quads.

use api::snapshot::WorldTile;
use nav_planner::map::spatial::{GameTile, View};
use nav_planner::paint::{collision_at, reached};
use nav_planner::world::NavWorld;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::nav_settings::{parse_html_color, NavSettings};

/// Overlay texture ceiling from design §5.2.
pub const OVERLAY_MAX_W: u32 = 768;
pub const OVERLAY_MAX_H: u32 = 512;
/// Design §5.3: 768×512 RGBA = 1.5 MiB CPU and 1.5 MiB GPU while a layer is on.
pub const OVERLAY_BYTE_CAP: usize = (OVERLAY_MAX_W as usize) * (OVERLAY_MAX_H as usize) * 4;
/// Dots and cell fill need at least this many overlay pixels per world tile.
pub const MIN_CELL_PPT: f64 = 4.0;
/// NSEW text is drawn only at this screen density.
pub const NSEW_PPT: f64 = 16.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OverlayLayers {
    pub grid: bool,
    pub collision_fill: bool,
    pub reach: bool,
    pub nsew: bool,
    pub path: bool,
    pub flood: bool,
    /// Content-defined area tint (currently the packed wilderness zones).
    pub special_areas: bool,
}

impl OverlayLayers {
    pub fn any(self) -> bool {
        self.raster_any() || self.special_areas
    }

    /// Whether the packed per-cell raster has work to do. Content-defined
    /// areas are drawn as world rectangles so they remain visible below the
    /// raster's minimum zoom.
    pub fn raster_any(self) -> bool {
        self.grid || self.collision_fill || self.reach || self.nsew || self.path || self.flood
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayFit {
    Ready { w: u32, h: u32 },
    ZoomIn,
}

/// Size the overlay from the view's world span. The 4 px/tile rule uses this
/// overlay's effective resolution, not only the window's logical scale.
pub fn overlay_fit(view: View) -> OverlayFit {
    let world_w = view.east - view.west;
    let world_h = view.north - view.south;
    if !(world_w.is_finite() && world_h.is_finite()) || world_w <= 0.0 || world_h <= 0.0 {
        return OverlayFit::ZoomIn;
    }
    let need_w = (world_w * MIN_CELL_PPT).ceil();
    let need_h = (world_h * MIN_CELL_PPT).ceil();
    let w = need_w.min(f64::from(OVERLAY_MAX_W));
    let h = need_h.min(f64::from(OVERLAY_MAX_H));
    if w / world_w + f64::EPSILON < MIN_CELL_PPT || h / world_h + f64::EPSILON < MIN_CELL_PPT {
        return OverlayFit::ZoomIn;
    }
    OverlayFit::Ready {
        w: w.max(1.0) as u32,
        h: h.max(1.0) as u32,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayColors {
    pub grid: [u8; 4],
    pub collision: [u8; 4],
    pub path: [u8; 4],
    pub transport: [u8; 4],
    pub flood_a: [u8; 4],
    pub flood_b: [u8; 4],
    pub unreached: [u8; 4],
    pub nsew: [u8; 4],
    /// A translucent tint for tiles in content-defined special areas.
    pub special_areas: [u8; 4],
}
impl Default for OverlayColors {
    fn default() -> Self {
        Self {
            grid: [255, 176, 0, 180],
            collision: [0, 128, 255, 200],
            path: [255, 0, 0, 220],
            transport: [0, 255, 0, 220],
            flood_a: [0, 0, 255, 160],
            flood_b: [200, 40, 240, 160],
            unreached: [200, 40, 240, 160],
            nsew: [220, 220, 220, 220],
            special_areas: [0, 180, 160, 52],
        }
    }
}

pub fn overlay_colors(nav: &NavSettings) -> OverlayColors {
    let rgba = |raw: &str, fallback: [u8; 3], a: u8| {
        let [r, g, b] = parse_html_color(raw, fallback);
        [r, g, b, a]
    };
    OverlayColors {
        grid: [255, 176, 0, 180],
        collision: rgba(&nav.color_collision, [0, 128, 255], 200),
        path: rgba(&nav.color_path, [255, 0, 0], 220),
        transport: rgba(&nav.color_transport, [0, 255, 0], 220),
        flood_a: [0, 0, 255, 160],
        flood_b: [200, 40, 240, 160],
        unreached: [200, 40, 240, 160],
        nsew: [220, 220, 220, 220],
        special_areas: [0, 180, 160, 52],
    }
}

#[derive(Clone, Copy)]
pub struct OverlayPaint<'a> {
    pub world: &'a NavWorld,
    pub layers: OverlayLayers,
    pub colors: OverlayColors,
    pub path: &'a [(WorldTile, bool)],
    pub floods: &'a [Arc<HashSet<WorldTile>>],
    pub reach: Option<&'a [u64]>,
}

/// The raster target and view the cell passes share (grouped within the
/// argument budget).
struct Raster<'a> {
    rgba: &'a mut [u8],
    w: u32,
    h: u32,
    view: View,
    paint: &'a OverlayPaint<'a>,
}

/// Rasterize visible cells into `rgba` (`w*h*4`). Transparent until a layer paints.
pub fn rasterize(rgba: &mut [u8], w: u32, h: u32, view: View, paint: OverlayPaint<'_>) {
    let n = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if rgba.len() < n || w == 0 || h == 0 {
        return;
    }
    rgba[..n].fill(0);
    if !paint.layers.raster_any() {
        return;
    }
    let path_at: HashMap<WorldTile, bool> = if paint.layers.path {
        paint.path.iter().copied().collect()
    } else {
        HashMap::new()
    };
    let x0 = view.west.floor() as i32;
    let x1 = view.east.ceil() as i32;
    let z0 = view.south.floor() as i32;
    let z1 = view.north.ceil() as i32;
    for z in z0..z1 {
        for x in x0..x1 {
            let tile = GameTile {
                x,
                z,
                plane: view.plane,
            };
            let wt = WorldTile {
                x,
                z,
                level: i32::from(view.plane),
            };
            let color = cell_color(wt, paint.world, &paint, &path_at);
            if color[3] != 0 {
                fill_tile(
                    Raster {
                        rgba,
                        w,
                        h,
                        view,
                        paint: &paint,
                    },
                    tile,
                    color,
                );
            }
            if paint.layers.nsew {
                stroke_faces(
                    Raster {
                        rgba,
                        w,
                        h,
                        view,
                        paint: &paint,
                    },
                    wt,
                    paint.colors.nsew,
                );
            }
        }
    }
}

fn cell_color(
    wt: WorldTile,
    world: &NavWorld,
    paint: &OverlayPaint<'_>,
    path_at: &HashMap<WorldTile, bool>,
) -> [u8; 4] {
    if paint.layers.path {
        if let Some(&transport) = path_at.get(&wt) {
            return if transport {
                paint.colors.transport
            } else {
                paint.colors.path
            };
        }
    }
    if let Some(color) = flood_color(wt, paint) {
        return color;
    }
    if let Some(color) = unreached_color(wt, world, paint) {
        return color;
    }
    if paint.layers.collision_fill && collision_at(&world.collision, wt).blocked {
        return paint.colors.collision;
    }
    if paint.layers.grid && world.collision.walkable(wt) {
        return paint.colors.grid;
    }
    [0, 0, 0, 0]
}

/// Flood-set tint for `wt`, or `None` when the flood layer is off or misses.
fn flood_color(wt: WorldTile, paint: &OverlayPaint<'_>) -> Option<[u8; 4]> {
    if !paint.layers.flood {
        return None;
    }
    let id = paint.floods.iter().position(|set| set.contains(&wt))? as u32;
    Some(if id == 0 {
        paint.colors.flood_a
    } else {
        paint.colors.flood_b
    })
}

/// Unreached tint for standable tiles outside the reach bitset, or `None`.
fn unreached_color(wt: WorldTile, world: &NavWorld, paint: &OverlayPaint<'_>) -> Option<[u8; 4]> {
    if !paint.layers.reach {
        return None;
    }
    let bits = paint.reach?;
    if !reached(bits, &world.collision, wt) && world.collision.standable(wt) {
        Some(paint.colors.unreached)
    } else {
        None
    }
}

fn fill_tile(raster: Raster<'_>, tile: GameTile, color: [u8; 4]) {
    let Raster {
        rgba,
        w,
        h,
        view,
        paint,
    } = raster;
    let Some((x0, y0, x1, y1)) = tile_pixels(
        PixelMap { view, w, h },
        tile.x,
        tile.z,
        tile.x + 1,
        tile.z + 1,
    ) else {
        return;
    };
    if paint.layers.grid && color == paint.colors.grid {
        let cx = (x0 + x1) / 2;
        let cy = (y0 + y1) / 2;
        let r = ((x1 - x0).min(y1 - y0) / 4).max(1);
        fill_rect(rgba, w, h, [cx - r, cy - r, cx + r, cy + r], color);
        return;
    }
    fill_rect(rgba, w, h, [x0, y0, x1, y1], color);
}

fn stroke_faces(raster: Raster<'_>, wt: WorldTile, color: [u8; 4]) {
    let Raster {
        rgba,
        w,
        h,
        view,
        paint,
    } = raster;
    let faces = collision_at(&paint.world.collision, wt);
    let Some((x0, y0, x1, y1)) =
        tile_pixels(PixelMap { view, w, h }, wt.x, wt.z, wt.x + 1, wt.z + 1)
    else {
        return;
    };
    if faces.n {
        fill_rect(rgba, w, h, [x0, y0, x1, y0 + 1], color);
    }
    if faces.s {
        fill_rect(rgba, w, h, [x0, y1 - 1, x1, y1], color);
    }
    if faces.w {
        fill_rect(rgba, w, h, [x0, y0, x0 + 1, y1], color);
    }
    if faces.e {
        fill_rect(rgba, w, h, [x1 - 1, y0, x1, y1], color);
    }
}

/// World-to-overlay-pixel mapping parameters (grouped within the argument budget).
struct PixelMap {
    view: View,
    w: u32,
    h: u32,
}

fn tile_pixels(map: PixelMap, x0: i32, z0: i32, x1: i32, z1: i32) -> Option<(i32, i32, i32, i32)> {
    let PixelMap { view, w, h } = map;
    let world_w = view.east - view.west;
    let world_h = view.north - view.south;
    if world_w <= 0.0 || world_h <= 0.0 {
        return None;
    }
    let sx = f64::from(w) / world_w;
    let sy = f64::from(h) / world_h;
    let px0 = ((f64::from(x0) - view.west) * sx).floor() as i32;
    let px1 = ((f64::from(x1) - view.west) * sx).ceil() as i32;
    let py0 = ((view.north - f64::from(z1)) * sy).floor() as i32;
    let py1 = ((view.north - f64::from(z0)) * sy).ceil() as i32;
    Some((px0.min(px1), py0.min(py1), px0.max(px1), py0.max(py1)))
}

fn fill_rect(rgba: &mut [u8], w: u32, h: u32, rect: [i32; 4], color: [u8; 4]) {
    let [x0, y0, x1, y1] = rect;
    let x0 = x0.max(0) as u32;
    let y0 = y0.max(0) as u32;
    let x1 = (x1.max(0) as u32).min(w);
    let y1 = (y1.max(0) as u32).min(h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for y in y0..y1 {
        let row = (y as usize) * (w as usize) * 4;
        for x in x0..x1 {
            let i = row + (x as usize) * 4;
            rgba[i..i + 4].copy_from_slice(&color);
        }
    }
}
