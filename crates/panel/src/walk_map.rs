//! Application-owned WalkTo map renderer. One instance, not per bot.
//!
//! Terrain uses A's `select_lod` (≤24 textures of 258×258). Until a ReadyImages
//! handle is bound, the production map shows a grid and "map imagery unavailable — cache
//! not bound". Catalogue POIs and observed services draw as soon as they exist. Optional map-owned grid/collision/NSEW/reach/flood
//! layers composite into one viewport overlay. Route and destination are vector
//! markers. Close unregisters GPU textures and drops CPU pixels; late decode
//! results cannot resurrect a closed generation.

mod fixtures;
mod footprint;
mod frame;
mod gpu;
mod labels;
mod overlay;
mod paint;
mod renderer;
mod terrain;
mod viewport;
mod visibility;

use std::collections::HashSet;
use std::sync::Arc;

use dear_imgui_rs::FontId;
use dear_imgui_wgpu::ExternalTextureId;
use nav_planner::contract::PackId;
use nav_planner::map::identity::ImageIdentity;
use nav_planner::map::spatial::{TileKey, VisibleTiles};

use frontend_core::walk_map::{WalkCatalogue, WalkObservedService, WalkReadyImages, WalkSearch};
use frontend_core::WalkMapDecodeController;

use gpu::{GpuTex, OverlayGpu, TerrainSlot};

#[cfg(test)]
pub use fixtures::{decode_tile, encode_tile, Store as FixtureStore};
pub use footprint::phys_footprint_bytes;
pub(crate) use labels::MapLabelCandidate;
pub use overlay::{
    overlay_colors, overlay_fit, rasterize as rasterize_overlay, OverlayColors, OverlayFit,
    OverlayLayers, OverlayPaint, MIN_CELL_PPT, NSEW_PPT, OVERLAY_BYTE_CAP, OVERLAY_MAX_H,
    OVERLAY_MAX_W,
};
pub use viewport::{
    canvas_point, snap_tile, view_from_canvas, CanvasViewArgs, MapCanvas, PoiMarkers,
};

pub const MAX_VTX_DEFAULT: i32 = 8_000;
pub const MAX_IDX_DEFAULT: i32 = 12_000;
pub const MAX_VTX_LAYERS: i32 = 16_000;
pub const MAX_IDX_LAYERS: i32 = 24_000;
pub const MAX_UPLOADS_PER_FRAME: usize = 2;
pub const MAX_SYMBOLS: usize = 256;
pub const MAX_LABELS: usize = 32;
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
    pending_unregister: Vec<ExternalTextureId>,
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
    font: FontId,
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
