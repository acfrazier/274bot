//! Application-owned WalkTo map renderer. One instance, not per bot.
//!
//! Terrain uses A's `select_lod` (≤24 textures of 258×258). Until a ReadyImages
//! handle is bound, the production map shows a grid and "map imagery unavailable — cache
//! not bound". Catalogue POIs and observed services draw as soon as they exist. Optional map-owned grid/collision/NSEW/reach/flood
//! layers composite into one viewport overlay. Route and destination are vector
//! markers. Close unregisters GPU textures and drops CPU pixels; late decode
//! results cannot resurrect a closed generation.

mod fixtures;
mod labels;
mod overlay;

use std::collections::HashSet;
use std::sync::Arc;

use api::snapshot::WorldTile;
use dear_imgui_rs::{TextureId, Ui};
use nav_planner::contract::PackId;
use nav_planner::map::identity::ImageIdentity;
use nav_planner::map::poi::PoiKind;
use nav_planner::map::spatial::{
    select_lod, snap_walkable, GameTile, TileKey, View, VisibleTiles, INTERIOR_UV, TEXTURE_CAP,
    TILE_PIXELS, TILE_RGBA_BYTES,
};
use nav_planner::tile::Tile;
use nav_planner::transport::WildernessZone;
use nav_planner::world::NavWorld;

use frontend_core::walk_map::{
    display_walk_name_into, WalkCatalogue, WalkObservedService, WalkReadyImages, WalkSearch,
};
use frontend_core::WalkMapDecodeController;

#[cfg(test)]
use nav_planner::map::MapError;

use crate::game_view::FrameGpu;
use crate::nav_settings::{parse_html_color, NavSettings};
use crate::theme::{ACCENT, TEXT, TEXT_DIM};

#[cfg(test)]
pub use fixtures::{decode_tile, encode_tile, Store as FixtureStore};
pub(crate) use labels::{
    content_priority, dist2_to_centre, kind_rank, place_map_labels, LabelRect, MapLabelCandidate,
    LABEL_OFFSET,
};
pub use overlay::{
    overlay_fit, rasterize as rasterize_overlay, OverlayColors, OverlayFit, OverlayLayers,
    OverlayPaint, MIN_CELL_PPT, NSEW_PPT, OVERLAY_BYTE_CAP, OVERLAY_MAX_H, OVERLAY_MAX_W,
};

pub const MAX_VTX_DEFAULT: i32 = 8_000;
pub const MAX_IDX_DEFAULT: i32 = 12_000;
pub const MAX_VTX_LAYERS: i32 = 16_000;
pub const MAX_IDX_LAYERS: i32 = 24_000;
pub const MAX_UPLOADS_PER_FRAME: usize = 2;
pub const MAX_SYMBOLS: usize = 256;
pub const MAX_LABELS: usize = 32;
#[cfg(test)]
const DECODE_LIMIT_BYTES: usize = 512 * 1024;
const MAX_ROUTE_SEGMENTS: usize = 512;
pub const CACHE_UNBOUND: &str = "map imagery unavailable — cache not bound";
pub const REACH_UNAVAILABLE: &str = "reach unavailable";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapPhase {
    Pending,
    Ready,
    Error,
}

#[derive(Debug, Clone)]
pub struct LiveCounters {
    pub generation: u64,
    pub phase: MapPhase,
    pub terrain_slots: usize,
    pub terrain_gpu_bytes: usize,
    pub terrain_cpu_bytes: usize,
    pub overlay_cpu_bytes: usize,
    pub overlay_gpu_bytes: usize,
    pub decode_staging_bytes: usize,
    pub in_flight: usize,
    pub pending_upload: usize,
    pub vtx: i32,
    pub idx: i32,
    #[cfg(test)]
    pub work: MapWork,
}

/// Map chunk work since the renderer was created (test builds only); each
/// field counts one rebuild. A frame whose view, layers, colours, catalogue
/// and terrain are unchanged adds nothing: hover, the player marker and the
/// route path are vector marks drawn over the cached chunks.
#[cfg(test)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MapWork {
    /// Terrain tile files read (each one is decoded next).
    pub tile_reads: u64,
    /// Terrain tiles given a slot (a GPU texture when a GPU is bound).
    pub tile_uploads: u64,
    /// Overlay rasterizations (each one uploads when a GPU is bound).
    pub overlay_rasters: u64,
    /// Map label layouts (text measuring and overlap placement).
    pub label_layouts: u64,
}

#[cfg(test)]
impl MapWork {
    pub fn since(self, before: Self) -> Self {
        Self {
            tile_reads: self.tile_reads - before.tile_reads,
            tile_uploads: self.tile_uploads - before.tile_uploads,
            overlay_rasters: self.overlay_rasters - before.overlay_rasters,
            label_layouts: self.label_layouts - before.label_layouts,
        }
    }

    pub fn plus(self, other: Self) -> Self {
        Self {
            tile_reads: self.tile_reads + other.tile_reads,
            tile_uploads: self.tile_uploads + other.tile_uploads,
            overlay_rasters: self.overlay_rasters + other.overlay_rasters,
            label_layouts: self.label_layouts + other.label_layouts,
        }
    }
}

struct GpuTex {
    texture: wgpu::Texture,
    #[expect(
        dead_code,
        reason = "kept alive for GPU lifetime; view handle never read"
    )]
    view: wgpu::TextureView,
    tex_id: TextureId,
}

struct TerrainSlot {
    key: TileKey,
    identity: ImageIdentity,
    last_visible: Option<u64>,
    no_art: bool,
    gpu: Option<GpuTex>,
}

struct OverlayGpu {
    texture: wgpu::Texture,
    #[expect(
        dead_code,
        reason = "kept alive for GPU lifetime; view handle never read"
    )]
    view: wgpu::TextureView,
    tex_id: TextureId,
    w: u32,
    h: u32,
}

/// One map renderer owned by the panel app, shared across every bot slot.
pub struct WalkMapRenderer {
    generation: u64,
    open: bool,
    fixtures: fixtures::Store,
    ready: Option<Arc<WalkReadyImages>>,
    catalogue: Option<Arc<WalkCatalogue>>,
    observed: Vec<WalkObservedService>,
    slots: Vec<TerrainSlot>,
    overlay_gpu: Option<OverlayGpu>,
    overlay_cpu: Option<Vec<u8>>,
    overlay_size: (u32, u32),
    overlay_key: Option<OverlayKey>,
    last_vis: Option<VisibleTiles>,
    pending_upload: Option<(u64, ImageIdentity, TileKey, Vec<u8>)>,
    decode: WalkMapDecodeController,
    tex_pool: Vec<GpuTex>,
    pending_unregister: Vec<TextureId>,
    /// Listed tiles of the bound cache that could not be read, each warned once.
    unreadable_warned: HashSet<TileKey>,
    visible_clock: u64,
    #[cfg(test)]
    test_sync_decode: bool,
    #[cfg(test)]
    tile_warn_count: usize,
    #[cfg(test)]
    work: MapWork,
    pub show_basemap: bool,
    pub show_grid: bool,
    pub show_reach: bool,
    pub show_collision: bool,
    pub show_nsew: bool,
    pub show_flood: bool,
    /// Content-defined special-area tint (currently wilderness zones).
    pub show_special_areas: bool,
    nav_pack_id: Option<PackId>,
    world_geom: Option<(i32, i32, u32, u32)>,
    pub search: String,
    pub(crate) catalogue_search: WalkSearch,
    status: String,
    phase: MapPhase,
    last_vtx: i32,
    last_idx: i32,
    label_names: String,
    /// Reused search-row caption buffer (picker list), so rows do not
    /// allocate per frame.
    pub(crate) search_caption: String,
    label_candidates: Vec<MapLabelCandidate>,
    placed_label_ids: Vec<usize>,
    /// What the placed labels were laid out for; `None` lays them out again.
    label_key: Option<LabelKey>,
}

/// Everything the label layout reads besides the bound POI sources, whose
/// changes clear the key instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LabelKey {
    /// `west`, `south`, `east`, `north`, `pixels_per_tile` bits.
    view: [u64; 5],
    plane: u8,
    /// Canvas origin and size bits.
    canvas: [u32; 4],
    font: usize,
    font_size: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OverlayKey {
    /// Exact `west`, `south`, `east`, `north` bits: the raster maps tiles
    /// through the fractional bounds, so a sub-tile pan moves its pixels.
    bounds: [u64; 4],
    plane: u8,
    w: u32,
    h: u32,
    layers: OverlayLayers,
    nav: Option<PackId>,
    origin_x: i32,
    origin_z: i32,
    width: u32,
    height: u32,
    flood_n: usize,
    flood_a: usize,
    flood_b: usize,
    colors: OverlayColors,
    /// Bound reach bitset identity (address, words).
    reach: Option<(usize, usize)>,
}

impl Default for WalkMapRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl WalkMapRenderer {
    pub fn new() -> Self {
        Self {
            generation: 1,
            open: false,
            fixtures: fixtures::Store::empty(),
            ready: None,
            catalogue: None,
            observed: Vec::new(),
            slots: Vec::new(),
            overlay_gpu: None,
            overlay_cpu: None,
            overlay_size: (0, 0),
            overlay_key: None,
            last_vis: None,
            pending_upload: None,
            decode: WalkMapDecodeController::new(),
            tex_pool: Vec::new(),
            pending_unregister: Vec::new(),
            unreadable_warned: HashSet::new(),
            visible_clock: 0,
            #[cfg(test)]
            test_sync_decode: true,
            #[cfg(test)]
            tile_warn_count: 0,
            #[cfg(test)]
            work: MapWork::default(),
            show_basemap: true,
            show_grid: false,
            show_reach: false,
            show_collision: false,
            show_nsew: false,
            show_flood: false,
            show_special_areas: false,
            nav_pack_id: None,
            world_geom: None,
            search: String::new(),
            catalogue_search: WalkSearch::default(),
            status: String::from(CACHE_UNBOUND),
            phase: MapPhase::Pending,
            last_vtx: 0,
            last_idx: 0,
            label_names: String::new(),
            search_caption: String::new(),
            label_candidates: Vec::new(),
            placed_label_ids: Vec::new(),
            label_key: None,
        }
    }

    pub fn fixtures(&self) -> &fixtures::Store {
        &self.fixtures
    }

    pub fn max_lod(&self) -> u8 {
        self.ready
            .as_ref()
            .map(|ready| ready.max_lod())
            .unwrap_or(self.fixtures.max_lod)
    }

    pub fn identity(&self) -> ImageIdentity {
        self.ready
            .as_ref()
            .map(|ready| ready.image_identity())
            .unwrap_or(self.fixtures.identity)
    }

    pub fn has_terrain(&self) -> bool {
        self.ready.is_some() || !self.fixtures.is_empty()
    }

    pub fn bind_ready_images(&mut self, images: Arc<WalkReadyImages>) {
        let identity = images.image_identity();
        let changed = self
            .ready
            .as_ref()
            .is_none_or(|ready| ready.image_identity() != identity);
        self.ready = Some(images);
        if changed {
            for slot in self.slots.drain(..) {
                if let Some(texture) = slot.gpu {
                    self.pending_unregister.push(texture.tex_id);
                }
            }
            self.unreadable_warned.clear();
            self.pending_upload = None;
            self.decode.invalidate();
        }
    }

    pub fn bind_catalogue(&mut self, catalogue: Option<Arc<WalkCatalogue>>) {
        let same = match (&self.catalogue, &catalogue) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.label_key = None;
        }
        self.catalogue = catalogue;
    }

    pub fn set_observed(&mut self, observed: Vec<WalkObservedService>) {
        self.observed = observed;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    #[cfg(test)]
    pub fn bind_fixtures(&mut self, store: fixtures::Store) {
        self.fixtures = store;
        self.label_key = None;
    }

    /// Profile rebind / nav-world replacement. Frame owner calls this outside
    /// the Game pane window closure.
    pub fn sync_world(
        &mut self,
        nav: Option<PackId>,
        geom: Option<(i32, i32, u32, u32)>,
        gpu: Option<&mut dyn FrameGpu>,
    ) {
        if self.nav_pack_id == nav && self.world_geom == geom {
            return;
        }
        self.nav_pack_id = nav;
        self.world_geom = geom;
        if self.open {
            self.invalidate_buffers(gpu);
        }
    }

    pub fn note_open(&mut self) {
        if !self.open {
            self.open = true;
            self.generation = self.generation.wrapping_add(1);
            self.search.clear();
            self.phase = MapPhase::Pending;
            self.status = String::from(CACHE_UNBOUND);
        }
    }

    /// Unregister textures and drop CPU pixels. Safe to call every closed frame.
    pub fn release(&mut self, gpu: Option<&mut dyn FrameGpu>) {
        self.open = false;
        self.ready = None;
        self.catalogue = None;
        self.observed.clear();
        self.invalidate_buffers(gpu);
        self.phase = MapPhase::Pending;
        self.status.clear();
    }

    fn invalidate_buffers(&mut self, mut gpu: Option<&mut dyn FrameGpu>) {
        self.generation = self.generation.wrapping_add(1);
        self.pending_upload = None;
        self.decode.invalidate();
        flush_pending_unregister(&mut self.pending_unregister, &mut gpu);
        drop_pool(&mut self.tex_pool, &mut gpu, &mut self.pending_unregister);
        drop_slots(&mut self.slots, &mut gpu, &mut self.pending_unregister);
        drop_overlay(
            &mut self.overlay_gpu,
            &mut gpu,
            &mut self.pending_unregister,
        );
        self.overlay_cpu = None;
        self.overlay_size = (0, 0);
        self.overlay_key = None;
        self.last_vis = None;
        self.label_names.clear();
        self.label_names.shrink_to_fit();
        self.search_caption.clear();
        self.search_caption.shrink_to_fit();
        self.label_candidates.clear();
        self.label_candidates.shrink_to_fit();
        self.placed_label_ids.clear();
        self.placed_label_ids.shrink_to_fit();
        self.label_key = None;
    }

    pub fn counters(&self) -> LiveCounters {
        let overlay_gpu_bytes = self
            .overlay_gpu
            .as_ref()
            .map(|o| (o.w as usize) * (o.h as usize) * 4)
            .unwrap_or(0);
        LiveCounters {
            generation: self.generation,
            phase: self.phase,
            terrain_slots: self.slots.len(),
            terrain_gpu_bytes: self.slots.iter().filter(|slot| slot.gpu.is_some()).count()
                * TILE_RGBA_BYTES,
            terrain_cpu_bytes: self.pending_upload.as_ref().map(|p| p.3.len()).unwrap_or(0),
            overlay_cpu_bytes: self.overlay_cpu.as_ref().map(Vec::len).unwrap_or(0),
            overlay_gpu_bytes,
            decode_staging_bytes: self.decode.staging_bytes()
                + self.pending_upload.as_ref().map(|p| p.3.len()).unwrap_or(0),
            in_flight: usize::from(self.decode.has_active()),
            pending_upload: usize::from(self.pending_upload.is_some()),
            vtx: self.last_vtx,
            idx: self.last_idx,
            #[cfg(test)]
            work: self.work,
        }
    }

    pub fn record_geometry(&mut self, vtx: i32, idx: i32) {
        self.last_vtx = vtx;
        self.last_idx = idx;
    }

    pub fn status_line(&self) -> &str {
        &self.status
    }

    pub fn phase(&self) -> MapPhase {
        self.phase
    }

    pub fn search_hits(&self) -> Vec<&nav_planner::map::poi::PoiRecord> {
        let q = self.search.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        self.fixtures
            .pois
            .iter()
            .filter(|p| p.name.as_str().to_ascii_lowercase().contains(&q))
            .take(MAX_LABELS)
            .collect()
    }

    pub fn parse_search_coord(&self) -> Option<GameTile> {
        parse_coord(self.search.trim())
    }

    /// Bind visible terrain, overlay, and draw images.
    #[allow(clippy::too_many_arguments)] // gpu, view, layers, and markers share one present
    pub fn present(
        &mut self,
        ui: &Ui,
        gpu: Option<&mut dyn FrameGpu>,
        origin: [f32; 2],
        size: [f32; 2],
        view: View,
        world: &NavWorld,
        layers: OverlayLayers,
        colors: OverlayColors,
        path: &[(WorldTile, bool)],
        floods: &[Arc<HashSet<WorldTile>>],
        reach: Option<&[u64]>,
        sel: Option<Tile>,
        here: Option<Tile>,
        dest: Option<Tile>,
        overlay_zoom_in: &mut bool,
    ) {
        if !self.open {
            return;
        }
        let mut gpu = gpu;
        // Route is vector-drawn; overlay must not depend on bot movement.
        self.sync_open(
            &mut gpu,
            view,
            world,
            layers,
            colors,
            &[],
            floods,
            reach,
            overlay_zoom_in,
        );
        self.layout_poi_labels(ui, origin, size, view);
        let draw = ui.get_window_draw_list();
        draw.add_rect(
            origin,
            [origin[0] + size[0], origin[1] + size[1]],
            [0.05, 0.05, 0.06, 1.0],
        )
        .filled(true)
        .build();
        if self.show_basemap && self.has_terrain() {
            for slot in &self.slots {
                if slot.no_art {
                    continue;
                }
                let Some(gpu_tex) = slot.gpu.as_ref() else {
                    continue;
                };
                let Ok([west, south, east, north]) = slot.key.bounds() else {
                    continue;
                };
                let p0 = canvas_point(view, origin, size, west as f64, north as f64);
                let p1 = canvas_point(view, origin, size, east as f64, south as f64);
                draw.add_image(
                    gpu_tex.tex_id,
                    p0,
                    p1,
                    INTERIOR_UV[0],
                    INTERIOR_UV[1],
                    [1.0, 1.0, 1.0, 1.0],
                );
            }
        }
        if !self.has_terrain() || !self.show_basemap {
            draw_mapsquare_grid(&draw, origin, size, view);
        }
        if layers.special_areas {
            draw_special_areas(&draw, origin, size, view, world, colors);
        }
        if let Some(over) = &self.overlay_gpu {
            draw.add_image(
                over.tex_id,
                origin,
                [origin[0] + size[0], origin[1] + size[1]],
                [0.0, 0.0],
                [1.0, 1.0],
                [1.0, 1.0, 1.0, 1.0],
            );
        }
        self.draw_pois(&draw, origin, size, view, sel, here);
        draw_route(&draw, origin, size, view, path, colors);
        if let Some(dest) = dest {
            draw_dest_marker(&draw, origin, size, view, dest, colors);
        }
        self.update_status(view, layers, reach);
    }

    fn update_status(&mut self, view: View, layers: OverlayLayers, reach: Option<&[u64]>) {
        if self.phase == MapPhase::Error {
            let vis = select_visible(view);
            if vis != self.last_vis {
                self.phase = MapPhase::Pending;
            } else {
                return;
            }
        }
        let vis = select_visible(view);
        let identity = self.identity();
        let vis_n = vis.map(|tiles| tiles.len()).unwrap_or(0);
        let visible_slots = vis
            .map(|tiles| {
                self.slots
                    .iter()
                    .filter(|slot| slot.identity == identity && vis_contains(tiles, slot.key))
                    .count()
            })
            .unwrap_or(0);
        let visible_resolved = vis.is_none_or(|tiles| {
            tiles.keys().all(|key| {
                self.slots
                    .iter()
                    .any(|slot| slot.identity == identity && slot.key == key)
            })
        });
        let mut parts = Vec::new();
        if !self.has_terrain() {
            self.phase = MapPhase::Ready;
            parts.push(CACHE_UNBOUND.to_string());
        } else if !self.show_basemap {
            self.phase = MapPhase::Ready;
            parts.push(String::from("basemap off"));
        } else if visible_resolved && !self.decode.is_busy() && self.pending_upload.is_none() {
            self.phase = MapPhase::Ready;
            parts.push(format!("ready · {visible_slots} tiles"));
        } else {
            self.phase = MapPhase::Pending;
            parts.push(format!(
                "grid first — loading tiles {visible_slots}/{vis_n}"
            ));
        }
        if layers.reach && reach.is_none() {
            parts.push(REACH_UNAVAILABLE.to_string());
        }
        self.status = parts.join(" · ");
    }

    #[allow(clippy::too_many_arguments)] // open sync shares view plus overlay inputs
    fn sync_open(
        &mut self,
        gpu: &mut Option<&mut dyn FrameGpu>,
        view: View,
        world: &NavWorld,
        layers: OverlayLayers,
        colors: OverlayColors,
        path: &[(WorldTile, bool)],
        floods: &[Arc<HashSet<WorldTile>>],
        reach: Option<&[u64]>,
        overlay_zoom_in: &mut bool,
    ) {
        self.sync_terrain(view, gpu);
        self.pump_decode();
        self.upload_pending(gpu);
        *overlay_zoom_in = false;
        if layers.raster_any() {
            match overlay::overlay_fit(view) {
                OverlayFit::Ready { w, h } => {
                    self.sync_overlay(view, w, h, world, layers, colors, path, floods, reach, gpu);
                }
                OverlayFit::ZoomIn => {
                    *overlay_zoom_in = true;
                    drop_overlay(&mut self.overlay_gpu, gpu, &mut self.pending_unregister);
                    self.overlay_cpu = None;
                    self.overlay_size = (0, 0);
                    self.overlay_key = None;
                }
            }
        } else {
            drop_overlay(&mut self.overlay_gpu, gpu, &mut self.pending_unregister);
            self.overlay_cpu = None;
            self.overlay_size = (0, 0);
            self.overlay_key = None;
        }
    }

    /// Lay out the map labels once per view, canvas and font; later frames
    /// draw the placed labels as they are.
    fn layout_poi_labels(&mut self, ui: &Ui, origin: [f32; 2], size: [f32; 2], view: View) {
        let key = LabelKey {
            view: [
                view.west.to_bits(),
                view.south.to_bits(),
                view.east.to_bits(),
                view.north.to_bits(),
                view.pixels_per_tile.to_bits(),
            ],
            plane: view.plane,
            canvas: [
                origin[0].to_bits(),
                origin[1].to_bits(),
                size[0].to_bits(),
                size[1].to_bits(),
            ],
            font: std::ptr::from_ref(ui.current_font()) as usize,
            font_size: ui.current_font_size().to_bits(),
        };
        if self.label_key == Some(key) {
            return;
        }
        self.label_key = Some(key);
        #[cfg(test)]
        {
            self.work.label_layouts += 1;
        }
        self.label_names.clear();
        self.label_candidates.clear();
        self.placed_label_ids.clear();
        let logical_ppt = if view.east > view.west {
            f64::from(size[0]) / (view.east - view.west)
        } else {
            0.0
        };
        if logical_ppt < 4.0 {
            return;
        }
        if let Some(catalogue) = self.catalogue.as_ref() {
            for entry in catalogue.entries() {
                let tile = entry.anchor();
                if tile.level != i32::from(view.plane) {
                    continue;
                }
                push_map_label(
                    &mut self.label_names,
                    &mut self.label_candidates,
                    view,
                    origin,
                    size,
                    f64::from(tile.x) + 0.5,
                    f64::from(tile.z) + 0.5,
                    entry.kind(),
                    entry.name(),
                );
            }
        }
        for poi in &self.fixtures.pois {
            if poi.effective_plane != view.plane {
                continue;
            }
            push_map_label(
                &mut self.label_names,
                &mut self.label_candidates,
                view,
                origin,
                size,
                poi.display.x,
                poi.display.z,
                poi.kind,
                poi.name.as_str(),
            );
        }
        if self.label_candidates.is_empty() {
            return;
        }
        let font = ui.current_font();
        let font_sz = ui.current_font_size().max(1.0);
        for candidate in &mut self.label_candidates {
            let start = candidate.name_off as usize;
            let end = start + candidate.name_len as usize;
            let name = &self.label_names[start..end];
            let sz = font.calc_text_size(font_sz, f32::MAX, 0.0, name);
            candidate.rect = LabelRect {
                x: candidate.px + LABEL_OFFSET[0],
                y: candidate.py + LABEL_OFFSET[1],
                w: sz[0],
                h: sz[1].max(font_sz),
            };
        }
        place_map_labels(
            &mut self.label_candidates,
            MAX_LABELS,
            &mut self.placed_label_ids,
        );
    }

    fn draw_pois(
        &self,
        draw: &dear_imgui_rs::DrawListMut<'_>,
        origin: [f32; 2],
        size: [f32; 2],
        view: View,
        sel: Option<Tile>,
        here: Option<Tile>,
    ) {
        let mut symbols = 0usize;
        let mut mark = |x: f64, z: f64, kind: PoiKind| -> bool {
            if x < view.west || x > view.east || z < view.south || z > view.north {
                return true;
            }
            if symbols >= MAX_SYMBOLS {
                return false;
            }
            symbols += 1;
            let p = canvas_point(view, origin, size, x, z);
            let color = match kind {
                PoiKind::Bank => [0.2, 0.7, 1.0, 1.0],
                _ => ACCENT,
            };
            draw.add_rect([p[0] - 3.0, p[1] - 3.0], [p[0] + 3.0, p[1] + 3.0], color)
                .filled(true)
                .build();
            true
        };
        if let Some(catalogue) = &self.catalogue {
            for entry in catalogue.entries() {
                let tile = entry.anchor();
                if tile.level != i32::from(view.plane) {
                    continue;
                }
                if !mark(
                    f64::from(tile.x) + 0.5,
                    f64::from(tile.z) + 0.5,
                    entry.kind(),
                ) {
                    break;
                }
            }
        }
        for service in &self.observed {
            let tile = service.tile();
            if tile.level != i32::from(view.plane) {
                continue;
            }
            if !mark(
                f64::from(tile.x) + 0.5,
                f64::from(tile.z) + 0.5,
                service.kind(),
            ) {
                break;
            }
        }
        for poi in &self.fixtures.pois {
            if poi.effective_plane != view.plane {
                continue;
            }
            if !mark(poi.display.x, poi.display.z, poi.kind) {
                break;
            }
        }
        for &i in &self.placed_label_ids {
            let candidate = self.label_candidates[i];
            let start = candidate.name_off as usize;
            let end = start + candidate.name_len as usize;
            draw.add_text(
                [
                    candidate.px + LABEL_OFFSET[0],
                    candidate.py + LABEL_OFFSET[1],
                ],
                TEXT,
                &self.label_names[start..end],
            );
        }
        if let Some(here) = here {
            if here.level == i32::from(view.plane) {
                let p = canvas_point(
                    view,
                    origin,
                    size,
                    f64::from(here.x) + 0.5,
                    f64::from(here.z) + 0.5,
                );
                draw.add_rect([p[0] - 4.0, p[1] - 4.0], [p[0] + 4.0, p[1] + 4.0], TEXT)
                    .filled(true)
                    .build();
            }
        }
        if let Some(sel) = sel {
            if sel.level == i32::from(view.plane) {
                let p = canvas_point(
                    view,
                    origin,
                    size,
                    f64::from(sel.x) + 0.5,
                    f64::from(sel.z) + 0.5,
                );
                draw.add_rect([p[0] - 5.0, p[1] - 5.0], [p[0] + 5.0, p[1] + 5.0], TEXT_DIM)
                    .filled(false)
                    .build();
            }
        }
    }

    fn sync_terrain(&mut self, view: View, gpu: &mut Option<&mut dyn FrameGpu>) {
        flush_pending_unregister(&mut self.pending_unregister, gpu);
        let vis = select_visible(view);
        if vis != self.last_vis && self.phase == MapPhase::Error {
            self.phase = MapPhase::Pending;
        }
        let identity = self.identity();
        retain_context(
            &mut self.slots,
            identity,
            vis.map(|tiles| (tiles.plane, tiles.lod)),
            &mut self.tex_pool,
            &mut self.pending_unregister,
            gpu,
        );
        let Some(vis) = vis else {
            self.last_vis = None;
            self.pending_upload = None;
            self.decode.discard_pending();
            self.decode.cancel_active();
            return;
        };
        self.last_vis = Some(vis);
        self.visible_clock = self.visible_clock.wrapping_add(1);
        for slot in &mut self.slots {
            if slot.identity == identity && vis_contains(vis, slot.key) {
                slot.last_visible = Some(self.visible_clock);
            }
        }
        if !self.show_basemap || !self.has_terrain() {
            self.pending_upload = None;
            self.decode.discard_pending();
            self.decode.cancel_active();
            return;
        }
        if let Some((generation, image, key, _)) = &self.pending_upload {
            let current = *generation == self.generation
                && *image == identity
                && prefetch_contains(vis, *key);
            let visible_miss = has_missing_visible(&self.slots, vis);
            if !current || (!vis_contains(vis, *key) && visible_miss) {
                self.pending_upload = None;
            }
        }
        self.request_missing(vis, gpu);
    }

    fn request_missing(&mut self, vis: VisibleTiles, gpu: &mut Option<&mut dyn FrameGpu>) {
        let generation = self.generation;
        let identity = self.identity();
        let active = self.decode.active_request();
        let pending = self.decode.pending_request();

        if pending.is_some_and(|(gen, image, key)| {
            gen != generation
                || image != identity
                || !prefetch_contains(vis, key)
                || (!vis_contains(vis, key) && self.slots.len() >= TEXTURE_CAP)
        }) {
            self.decode.discard_pending();
        }
        if let Some((gen, image, key)) = active {
            if self.decode.is_requested(gen, image, key)
                && (gen != generation
                    || image != identity
                    || !prefetch_contains(vis, key)
                    || (!vis_contains(vis, key) && self.slots.len() >= TEXTURE_CAP))
            {
                self.decode.cancel_active();
            }
        }

        if let Some((gen, image, key, _)) = &self.pending_upload {
            if *gen == generation
                && *image == identity
                && (vis_contains(vis, *key) || !has_missing_visible(&self.slots, vis))
            {
                return;
            }
        }
        // A visible decode that is already pending or running owns the
        // visible demand: wait for it, and do not read any PNG again.
        if let Some((gen, image, key)) = self.decode.pending_request() {
            if gen == generation && image == identity && vis_contains(vis, key) {
                if let Err(error) = self.decode.retry_pending() {
                    self.phase = MapPhase::Error;
                    self.status = format!("tile decode failed: {error}");
                }
                return;
            }
        }
        if self
            .decode
            .active_request()
            .is_some_and(|(gen, image, key)| {
                self.decode.is_requested(gen, image, key)
                    && gen == generation
                    && image == identity
                    && vis_contains(vis, key)
            })
        {
            return;
        }

        for key in vis.keys() {
            if self
                .slots
                .iter()
                .any(|slot| slot.identity == identity && slot.key == key)
            {
                continue;
            }
            let png = match self.read_tile_png(key) {
                Ok(Some(png)) => png,
                Ok(None) => {
                    self.remember_no_art(identity, key, true, vis, gpu);
                    continue;
                }
                Err(error) => {
                    self.remember_unreadable(identity, key, true, vis, gpu, &error);
                    continue;
                }
            };
            #[cfg(test)]
            if self.test_sync_decode {
                match decode_checked(&png) {
                    Ok(rgba) => self.pending_upload = Some((generation, identity, key, rgba)),
                    Err(error) => {
                        self.phase = MapPhase::Error;
                        self.status = format!("tile decode failed: {error}");
                    }
                }
                return;
            }
            if let Err(error) = self.decode.request(generation, identity, key, png) {
                self.phase = MapPhase::Error;
                self.status = format!("tile decode failed: {error}");
            }
            return;
        }

        if self.slots.len() >= TEXTURE_CAP {
            return;
        }
        if self
            .decode
            .pending_request()
            .is_some_and(|(gen, image, key)| {
                gen == generation && image == identity && prefetch_contains(vis, key)
            })
        {
            if let Err(error) = self.decode.retry_pending() {
                self.phase = MapPhase::Error;
                self.status = format!("tile decode failed: {error}");
            }
            return;
        }
        if self
            .decode
            .active_request()
            .is_some_and(|(gen, image, key)| {
                self.decode.is_requested(gen, image, key)
                    && gen == generation
                    && image == identity
                    && prefetch_contains(vis, key)
            })
        {
            return;
        }

        for x in vis.min_x.saturating_sub(1)..=vis.max_x.saturating_add(1) {
            for z in vis.min_z.saturating_sub(1)..=vis.max_z.saturating_add(1) {
                let key = TileKey {
                    plane: vis.plane,
                    lod: vis.lod,
                    x,
                    z,
                };
                if vis_contains(vis, key)
                    || self
                        .slots
                        .iter()
                        .any(|slot| slot.identity == identity && slot.key == key)
                {
                    continue;
                }
                if self.slots.len() >= TEXTURE_CAP {
                    return;
                }
                let png = match self.read_tile_png(key) {
                    Ok(Some(png)) => png,
                    Ok(None) => {
                        self.remember_no_art(identity, key, false, vis, gpu);
                        continue;
                    }
                    Err(error) => {
                        self.remember_unreadable(identity, key, false, vis, gpu, &error);
                        continue;
                    }
                };
                #[cfg(test)]
                if self.test_sync_decode {
                    match decode_checked(&png) {
                        Ok(rgba) => self.pending_upload = Some((generation, identity, key, rgba)),
                        Err(error) => {
                            self.phase = MapPhase::Error;
                            self.status = format!("tile decode failed: {error}");
                        }
                    }
                    return;
                }
                if let Err(error) = self.decode.request(generation, identity, key, png) {
                    self.phase = MapPhase::Error;
                    self.status = format!("tile decode failed: {error}");
                }
                return;
            }
        }
    }
    fn read_tile_png(
        &mut self,
        key: TileKey,
    ) -> Result<Option<Arc<[u8]>>, frontend_core::walk_map::WalkMapCacheError> {
        #[cfg(test)]
        {
            self.work.tile_reads += 1;
        }
        if let Some(ready) = self.ready.as_deref() {
            ready.read_tile_arc(key)
        } else {
            Ok(self.fixtures.get_arc(key))
        }
    }

    fn remember_no_art(
        &mut self,
        identity: ImageIdentity,
        key: TileKey,
        visible: bool,
        vis: VisibleTiles,
        gpu: &mut Option<&mut dyn FrameGpu>,
    ) {
        if self.slots.len() >= TEXTURE_CAP
            && (!visible
                || !make_room_for_visible(
                    &mut self.slots,
                    vis,
                    &mut self.tex_pool,
                    &mut self.pending_unregister,
                    gpu,
                ))
        {
            return;
        }
        self.slots.push(TerrainSlot {
            key,
            identity,
            last_visible: visible.then_some(self.visible_clock),
            no_art: true,
            gpu: None,
        });
    }

    /// A listed tile whose file cannot be read gets the same per-identity
    /// record as a tile without art, so it is not read again every frame.
    /// Each key is warned once per bound cache.
    fn remember_unreadable(
        &mut self,
        identity: ImageIdentity,
        key: TileKey,
        visible: bool,
        vis: VisibleTiles,
        gpu: &mut Option<&mut dyn FrameGpu>,
        error: &frontend_core::walk_map::WalkMapCacheError,
    ) {
        if self.unreadable_warned.insert(key) {
            api::host_log!(
                stderr;
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Warn,
                "walk map: tile plane {} lod {} ({}, {}) cannot be read: {error}",
                key.plane,
                key.lod,
                key.x,
                key.z
            );
            #[cfg(test)]
            {
                self.tile_warn_count += 1;
            }
        }
        self.remember_no_art(identity, key, visible, vis, gpu);
    }

    fn pump_decode(&mut self) {
        let request = self
            .decode
            .pending_request()
            .or_else(|| self.decode.active_request());
        match self.decode.poll() {
            None => {}
            Some(Ok(result)) => {
                let generation = result.generation();
                let identity = result.image_identity();
                let key = result.key();
                if generation != self.generation || !self.open || identity != self.identity() {
                    return;
                }
                self.pending_upload = Some((generation, identity, key, result.into_rgba()));
            }
            Some(Err(error)) => {
                let Some((generation, identity, _key)) = request else {
                    return;
                };
                if generation != self.generation || !self.open || identity != self.identity() {
                    return;
                }
                self.phase = MapPhase::Error;
                self.status = format!("tile decode failed: {error}");
            }
        }
    }

    fn upload_pending(&mut self, gpu: &mut Option<&mut dyn FrameGpu>) {
        let mut uploaded = 0;
        while uploaded < MAX_UPLOADS_PER_FRAME {
            let Some((gen, identity, key, rgba)) = self.pending_upload.take() else {
                break;
            };
            if gen != self.generation || !self.open || identity != self.identity() {
                continue;
            }
            if self
                .slots
                .iter()
                .any(|slot| slot.key == key && slot.identity == identity)
            {
                continue;
            }
            let visible = self.last_vis.is_some_and(|vis| vis_contains(vis, key));
            if !self.last_vis.is_some_and(|vis| prefetch_contains(vis, key)) {
                continue;
            }
            if !visible
                && self
                    .last_vis
                    .is_some_and(|vis| has_missing_visible(&self.slots, vis))
            {
                continue;
            }
            if visible {
                if let Some(vis) = self.last_vis {
                    if !make_room_for_visible(
                        &mut self.slots,
                        vis,
                        &mut self.tex_pool,
                        &mut self.pending_unregister,
                        gpu,
                    ) {
                        continue;
                    }
                }
            } else if self.slots.len() >= TEXTURE_CAP {
                continue;
            }
            let last_visible = visible.then_some(self.visible_clock);
            match gpu.as_mut() {
                Some(g) => {
                    if let Some(gpu_tex) = upload_tile(*g, &mut self.tex_pool, &rgba) {
                        self.slots.push(TerrainSlot {
                            key,
                            identity,
                            last_visible,
                            no_art: false,
                            gpu: Some(gpu_tex),
                        });
                        uploaded += 1;
                        #[cfg(test)]
                        {
                            self.work.tile_uploads += 1;
                        }
                    }
                }
                None => {
                    self.slots.push(TerrainSlot {
                        key,
                        identity,
                        last_visible,
                        no_art: false,
                        gpu: None,
                    });
                    uploaded += 1;
                    #[cfg(test)]
                    {
                        self.work.tile_uploads += 1;
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)] // overlay rebuild packs world, layers, path, flood
    fn sync_overlay(
        &mut self,
        view: View,
        w: u32,
        h: u32,
        world: &NavWorld,
        layers: OverlayLayers,
        colors: OverlayColors,
        path: &[(WorldTile, bool)],
        floods: &[Arc<HashSet<WorldTile>>],
        reach: Option<&[u64]>,
        gpu: &mut Option<&mut dyn FrameGpu>,
    ) {
        let key = OverlayKey {
            bounds: [
                view.west.to_bits(),
                view.south.to_bits(),
                view.east.to_bits(),
                view.north.to_bits(),
            ],
            plane: view.plane,
            w,
            h,
            layers,
            nav: self.nav_pack_id,
            origin_x: world.collision.origin.x,
            origin_z: world.collision.origin.z,
            width: world.collision.width as u32,
            height: world.collision.height as u32,
            flood_n: floods.len(),
            flood_a: flood_ident(floods.first().map(|s| s.as_ref())),
            flood_b: flood_ident(floods.get(1).map(|s| s.as_ref())),
            colors,
            reach: reach.map(|bits| (bits.as_ptr() as usize, bits.len())),
        };
        if self.overlay_key == Some(key)
            && (self.overlay_gpu.is_some() || self.overlay_cpu.is_some())
        {
            return;
        }
        if w == 0 || h == 0 || w > overlay::OVERLAY_MAX_W || h > overlay::OVERLAY_MAX_H {
            drop_overlay(&mut self.overlay_gpu, gpu, &mut self.pending_unregister);
            self.overlay_cpu = None;
            self.overlay_size = (0, 0);
            self.overlay_key = None;
            return;
        }
        let bytes = (w as usize)
            .saturating_mul(h as usize)
            .saturating_mul(4)
            .min(overlay::OVERLAY_BYTE_CAP);
        let mut cpu = self.overlay_cpu.take().unwrap_or_default();
        cpu.resize(bytes, 0);
        #[cfg(test)]
        {
            self.work.overlay_rasters += 1;
        }
        overlay::rasterize(
            &mut cpu,
            w,
            h,
            view,
            OverlayPaint {
                world,
                layers,
                colors,
                path,
                floods,
                reach,
            },
        );
        if let Some(g) = gpu.as_mut() {
            upload_overlay(*g, &mut self.overlay_gpu, &cpu, w, h);
            cpu.clear();
            cpu.shrink_to_fit();
            self.overlay_cpu = None;
        } else {
            self.overlay_cpu = Some(cpu);
        }
        self.overlay_size = (w, h);
        self.overlay_key = Some(key);
    }

    #[cfg(test)]
    pub fn overlay_cpu(&self) -> Option<&[u8]> {
        self.overlay_cpu.as_deref()
    }

    #[cfg(test)]
    pub fn overlay_size(&self) -> (u32, u32) {
        self.overlay_size
    }

    #[cfg(test)]
    pub fn slot_keys(&self) -> Vec<TileKey> {
        self.slots.iter().map(|s| s.key).collect()
    }

    #[cfg(test)]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)] // test helper mirrors sync_open inputs
    pub fn test_sync(
        &mut self,
        gpu: Option<&mut dyn FrameGpu>,
        view: View,
        world: &NavWorld,
        layers: OverlayLayers,
        colors: OverlayColors,
        path: &[(WorldTile, bool)],
        floods: &[Arc<HashSet<WorldTile>>],
        reach: Option<&[u64]>,
    ) -> bool {
        if !self.open {
            return false;
        }
        let mut zoom_in = false;
        let mut gpu = gpu;
        self.sync_open(
            &mut gpu,
            view,
            world,
            layers,
            colors,
            path,
            floods,
            reach,
            &mut zoom_in,
        );
        zoom_in
    }
}

fn vis_contains(vis: VisibleTiles, key: TileKey) -> bool {
    key.plane == vis.plane
        && key.lod == vis.lod
        && key.x >= vis.min_x
        && key.x <= vis.max_x
        && key.z >= vis.min_z
        && key.z <= vis.max_z
}

fn prefetch_contains(vis: VisibleTiles, key: TileKey) -> bool {
    key.plane == vis.plane
        && key.lod == vis.lod
        && key.x >= vis.min_x.saturating_sub(1)
        && key.x <= vis.max_x.saturating_add(1)
        && key.z >= vis.min_z.saturating_sub(1)
        && key.z <= vis.max_z.saturating_add(1)
}

fn has_missing_visible(slots: &[TerrainSlot], vis: VisibleTiles) -> bool {
    vis.keys()
        .any(|key| !slots.iter().any(|slot| slot.key == key))
}

fn flush_pending_unregister(pending: &mut Vec<TextureId>, gpu: &mut Option<&mut dyn FrameGpu>) {
    if let Some(gpu) = gpu.as_mut() {
        for texture in pending.drain(..) {
            gpu.unregister_texture(texture);
        }
    }
}

fn recycle_texture(
    texture: GpuTex,
    pool: &mut Vec<GpuTex>,
    pending: &mut Vec<TextureId>,
    gpu: &mut Option<&mut dyn FrameGpu>,
) {
    if pool.len() < TEXTURE_CAP {
        pool.push(texture);
    } else {
        unregister_or_queue(texture.tex_id, gpu, pending);
    }
}

fn retain_context(
    slots: &mut Vec<TerrainSlot>,
    identity: ImageIdentity,
    context: Option<(u8, u8)>,
    pool: &mut Vec<GpuTex>,
    pending: &mut Vec<TextureId>,
    gpu: &mut Option<&mut dyn FrameGpu>,
) {
    slots.retain_mut(|slot| {
        if slot.identity == identity
            && context.is_some_and(|(plane, lod)| slot.key.plane == plane && slot.key.lod == lod)
        {
            return true;
        }
        if let Some(texture) = slot.gpu.take() {
            recycle_texture(texture, pool, pending, gpu);
        }
        false
    });
}

fn make_room_for_visible(
    slots: &mut Vec<TerrainSlot>,
    vis: VisibleTiles,
    pool: &mut Vec<GpuTex>,
    pending: &mut Vec<TextureId>,
    gpu: &mut Option<&mut dyn FrameGpu>,
) -> bool {
    if slots.len() < TEXTURE_CAP {
        return true;
    }
    let oldest = slots
        .iter()
        .enumerate()
        .filter(|(_, slot)| !vis_contains(vis, slot.key))
        .min_by_key(|(_, slot)| slot.last_visible.unwrap_or(0))
        .map(|(index, _)| index);
    let Some(oldest) = oldest else {
        return false;
    };
    let mut evicted = slots.swap_remove(oldest);
    if let Some(texture) = evicted.gpu.take() {
        recycle_texture(texture, pool, pending, gpu);
    }
    true
}

fn select_visible(view: View) -> Option<VisibleTiles> {
    select_lod(view, TEXTURE_CAP).ok()
}

/// Cheap flood identity: size plus one sample tile. Not a whole-set hash.
fn flood_ident(set: Option<&HashSet<WorldTile>>) -> usize {
    let Some(set) = set else {
        return 0;
    };
    let sample = set
        .iter()
        .next()
        .map(|t| ((t.x as usize) << 16) ^ ((t.z as usize) << 4) ^ (t.level as usize))
        .unwrap_or(0);
    set.len().wrapping_shl(24) ^ sample
}

#[cfg(test)]
fn decode_checked(png: &[u8]) -> Result<Vec<u8>, MapError> {
    if png.len() > DECODE_LIMIT_BYTES {
        return Err(MapError::Limit("png bytes"));
    }
    fixtures::decode_tile(png)
}

fn upload_tile(gpu: &mut dyn FrameGpu, pool: &mut Vec<GpuTex>, rgba: &[u8]) -> Option<GpuTex> {
    if rgba.len() != TILE_RGBA_BYTES {
        return None;
    }
    let cached = if let Some(existing) = pool.pop() {
        existing
    } else {
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("274 walk map tile"),
            size: wgpu::Extent3d {
                width: TILE_PIXELS,
                height: TILE_PIXELS,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let tex_id = gpu.register_texture(&texture, &view);
        GpuTex {
            texture,
            view,
            tex_id,
        }
    };
    gpu.queue().write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &cached.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * TILE_PIXELS),
            rows_per_image: Some(TILE_PIXELS),
        },
        wgpu::Extent3d {
            width: TILE_PIXELS,
            height: TILE_PIXELS,
            depth_or_array_layers: 1,
        },
    );
    Some(cached)
}

fn upload_overlay(
    gpu: &mut dyn FrameGpu,
    slot: &mut Option<OverlayGpu>,
    rgba: &[u8],
    w: u32,
    h: u32,
) {
    let reuse = slot.as_ref().is_some_and(|s| s.w == w && s.h == h);
    if !reuse {
        if let Some(old) = slot.take() {
            gpu.unregister_texture(old.tex_id);
        }
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("274 walk map overlay"),
            size: wgpu::Extent3d {
                width: w.max(1),
                height: h.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let tex_id = gpu.register_texture(&texture, &view);
        *slot = Some(OverlayGpu {
            texture,
            view,
            tex_id,
            w: w.max(1),
            h: h.max(1),
        });
    }
    let cached = slot.as_ref().expect("overlay texture");
    gpu.queue().write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &cached.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * cached.w),
            rows_per_image: Some(cached.h),
        },
        wgpu::Extent3d {
            width: cached.w,
            height: cached.h,
            depth_or_array_layers: 1,
        },
    );
}

fn unregister_or_queue(
    texture: TextureId,
    gpu: &mut Option<&mut dyn FrameGpu>,
    pending: &mut Vec<TextureId>,
) {
    if let Some(gpu) = gpu.as_mut() {
        gpu.unregister_texture(texture);
    } else {
        pending.push(texture);
    }
}

fn drop_slots(
    slots: &mut Vec<TerrainSlot>,
    gpu: &mut Option<&mut dyn FrameGpu>,
    pending: &mut Vec<TextureId>,
) {
    for slot in slots.drain(..) {
        if let Some(texture) = slot.gpu {
            unregister_or_queue(texture.tex_id, gpu, pending);
        }
    }
}

fn drop_overlay(
    overlay: &mut Option<OverlayGpu>,
    gpu: &mut Option<&mut dyn FrameGpu>,
    pending: &mut Vec<TextureId>,
) {
    if let Some(old) = overlay.take() {
        unregister_or_queue(old.tex_id, gpu, pending);
    }
}

fn drop_pool(
    pool: &mut Vec<GpuTex>,
    gpu: &mut Option<&mut dyn FrameGpu>,
    pending: &mut Vec<TextureId>,
) {
    for texture in pool.drain(..) {
        unregister_or_queue(texture.tex_id, gpu, pending);
    }
}

fn rgba8(c: [u8; 4]) -> [f32; 4] {
    [
        f32::from(c[0]) / 255.0,
        f32::from(c[1]) / 255.0,
        f32::from(c[2]) / 255.0,
        f32::from(c[3]) / 255.0,
    ]
}

fn draw_special_areas(
    draw: &dear_imgui_rs::DrawListMut<'_>,
    origin: [f32; 2],
    size: [f32; 2],
    view: View,
    world: &NavWorld,
    colors: OverlayColors,
) {
    let plane = i32::from(view.plane);
    for zone in &world.graph.wilderness.zones {
        if !(zone.level1..=zone.level2).contains(&plane) {
            continue;
        }
        let Some((min, max)) = special_area_rect(view, origin, size, *zone) else {
            continue;
        };
        draw.add_rect(min, max, rgba8(colors.special_areas))
            .filled(true)
            .build();
    }
}

/// Screen-space bounds for one inclusive content zone. The right and top
/// edges use the exclusive world bounds `(x2 + 1, z2 + 1)` so the tint ends
/// on the same tile edges as routing.
pub(crate) fn special_area_rect(
    view: View,
    origin: [f32; 2],
    size: [f32; 2],
    zone: WildernessZone,
) -> Option<([f32; 2], [f32; 2])> {
    let x0 = f64::from(zone.x1).max(view.west);
    let x1 = (f64::from(zone.x2) + 1.0).min(view.east);
    let z0 = f64::from(zone.z1).max(view.south);
    let z1 = (f64::from(zone.z2) + 1.0).min(view.north);
    if x0 >= x1 || z0 >= z1 {
        return None;
    }
    Some((
        canvas_point(view, origin, size, x0, z1),
        canvas_point(view, origin, size, x1, z0),
    ))
}

fn draw_mapsquare_grid(
    draw: &dear_imgui_rs::DrawListMut<'_>,
    origin: [f32; 2],
    size: [f32; 2],
    view: View,
) {
    let span = 64i32;
    let x0 = (view.west.floor() as i32 / span) * span;
    let z0 = (view.south.floor() as i32 / span) * span;
    let x1 = view.east.ceil() as i32;
    let z1 = view.north.ceil() as i32;
    let color = TEXT_DIM;
    let mut n = 0;
    let mut x = x0;
    while x <= x1 && n < 48 {
        let p0 = canvas_point(view, origin, size, f64::from(x), view.south);
        let p1 = canvas_point(view, origin, size, f64::from(x), view.north);
        draw.add_line(p0, p1, color).build();
        x += span;
        n += 1;
    }
    let mut z = z0;
    while z <= z1 && n < 96 {
        let p0 = canvas_point(view, origin, size, view.west, f64::from(z));
        let p1 = canvas_point(view, origin, size, view.east, f64::from(z));
        draw.add_line(p0, p1, color).build();
        z += span;
        n += 1;
    }
}

fn draw_route(
    draw: &dear_imgui_rs::DrawListMut<'_>,
    origin: [f32; 2],
    size: [f32; 2],
    view: View,
    path: &[(WorldTile, bool)],
    colors: OverlayColors,
) {
    if path.len() < 2 {
        if let Some((tile, _)) = path.first() {
            if tile.level == i32::from(view.plane) {
                let p = canvas_point(
                    view,
                    origin,
                    size,
                    f64::from(tile.x) + 0.5,
                    f64::from(tile.z) + 0.5,
                );
                draw.add_rect(
                    [p[0] - 2.0, p[1] - 2.0],
                    [p[0] + 2.0, p[1] + 2.0],
                    rgba8(colors.path),
                )
                .filled(true)
                .build();
            }
        }
        return;
    }
    let stride = path.len().div_ceil(MAX_ROUTE_SEGMENTS).max(1);
    let walk = rgba8(colors.path);
    let hop = rgba8(colors.transport);
    let mut prev: Option<(WorldTile, bool)> = None;
    for (i, &(tile, transport)) in path.iter().enumerate() {
        if i % stride != 0 && i + 1 != path.len() {
            continue;
        }
        if tile.level != i32::from(view.plane) {
            prev = Some((tile, transport));
            continue;
        }
        if let Some((last, last_tr)) = prev {
            if last.level == tile.level {
                let p0 = canvas_point(
                    view,
                    origin,
                    size,
                    f64::from(last.x) + 0.5,
                    f64::from(last.z) + 0.5,
                );
                let p1 = canvas_point(
                    view,
                    origin,
                    size,
                    f64::from(tile.x) + 0.5,
                    f64::from(tile.z) + 0.5,
                );
                let color = if last_tr || transport { hop } else { walk };
                draw.add_line(p0, p1, color).thickness(2.0).build();
            }
        }
        prev = Some((tile, transport));
    }
}

fn draw_dest_marker(
    draw: &dear_imgui_rs::DrawListMut<'_>,
    origin: [f32; 2],
    size: [f32; 2],
    view: View,
    dest: Tile,
    colors: OverlayColors,
) {
    if dest.level != i32::from(view.plane) {
        return;
    }
    let p = canvas_point(
        view,
        origin,
        size,
        f64::from(dest.x) + 0.5,
        f64::from(dest.z) + 0.5,
    );
    let c = rgba8(colors.path);
    draw.add_line([p[0] - 6.0, p[1]], [p[0] + 6.0, p[1]], c)
        .thickness(2.0)
        .build();
    draw.add_line([p[0], p[1] - 6.0], [p[0], p[1] + 6.0], c)
        .thickness(2.0)
        .build();
}

#[allow(clippy::too_many_arguments)] // world point, kind, and name share one collect
fn push_map_label(
    names: &mut String,
    candidates: &mut Vec<MapLabelCandidate>,
    view: View,
    origin: [f32; 2],
    size: [f32; 2],
    x: f64,
    z: f64,
    kind: PoiKind,
    name: &str,
) {
    if x < view.west || x > view.east || z < view.south || z > view.north {
        return;
    }
    let off = names.len();
    display_walk_name_into(name, names);
    let len = names.len() - off;
    if len == 0 {
        return;
    }
    let p = canvas_point(view, origin, size, x, z);
    candidates.push(MapLabelCandidate {
        id: candidates.len(),
        name_off: off as u32,
        name_len: len as u32,
        px: p[0],
        py: p[1],
        content_priority: content_priority(kind),
        kind_rank: kind_rank(kind),
        dist2: dist2_to_centre(
            x - (view.west + view.east) * 0.5,
            z - (view.south + view.north) * 0.5,
        ),
        rect: LabelRect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        },
    });
}

/// Map a world point onto the canvas using the view's world span, not physical
/// `pixels_per_tile` (ImGui draw lists are in logical points).
pub fn canvas_point(view: View, origin: [f32; 2], size: [f32; 2], x: f64, z: f64) -> [f32; 2] {
    let world_w = view.east - view.west;
    let world_h = view.north - view.south;
    if world_w <= 0.0 || world_h <= 0.0 {
        return origin;
    }
    let sx = (x - view.west) / world_w * f64::from(size[0]);
    let sy = (view.north - z) / world_h * f64::from(size[1]);
    [origin[0] + sx as f32, origin[1] + sy as f32]
}

pub fn view_from_canvas(
    centre: (i32, i32),
    rem: (f32, f32),
    scale: f32,
    size: [f32; 2],
    plane: u8,
    max_lod: u8,
    fb_scale: f32,
) -> View {
    let cx = f64::from(centre.0) + f64::from(rem.0);
    let cz = f64::from(centre.1) + f64::from(rem.1);
    let half_w = f64::from(size[0]) / (2.0 * f64::from(scale));
    let half_h = f64::from(size[1]) / (2.0 * f64::from(scale));
    View {
        west: cx - half_w,
        east: cx + half_w,
        south: cz - half_h,
        north: cz + half_h,
        pixels_per_tile: f64::from(scale) * f64::from(fb_scale.max(0.01)),
        plane,
        max_lod,
    }
}

pub fn snap_tile(world: &NavWorld, request: GameTile) -> Option<Tile> {
    let snapped = snap_walkable(request, |t| {
        world.collision.walkable(WorldTile {
            x: t.x,
            z: t.z,
            level: i32::from(t.plane),
        })
    })?;
    Some(Tile {
        x: snapped.x,
        z: snapped.z,
        level: i32::from(snapped.plane),
    })
}

pub fn parse_coord(raw: &str) -> Option<GameTile> {
    let mut parts = raw.split(',');
    let x: i32 = parts.next()?.trim().parse().ok()?;
    let z: i32 = parts.next()?.trim().parse().ok()?;
    let plane = match parts.next() {
        Some(p) => p.trim().parse().ok()?,
        None => 0u8,
    };
    if parts.next().is_some() || plane >= 4 {
        return None;
    }
    Some(GameTile { x, z, plane })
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

/// macOS `proc_pid_rusage` v4 physical footprint. Other platforms use RSS.
pub fn phys_footprint_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        unsafe {
            let mut info: libc::rusage_info_v4 = std::mem::zeroed();
            let rc = libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V4,
                &mut info as *mut libc::rusage_info_v4 as *mut libc::rusage_info_t,
            );
            if rc != 0 {
                return None;
            }
            let n = info.ri_phys_footprint;
            if n == 0 {
                None
            } else {
                Some(n)
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        match frontend_core::resources::probe_process() {
            frontend_core::resources::ProcessProbe::Sampled { resident, .. } => resident,
            _ => None,
        }
    }
}

#[cfg(test)]
#[path = "walk_map_tests.rs"]
mod tests;
