//! Renderer lifecycle: construction, cache/catalogue binding, and state counters.

use std::collections::HashSet;
use std::sync::Arc;

use nav_planner::contract::PackId;
use nav_planner::map::identity::ImageIdentity;
use nav_planner::map::poi::PoiRecord;
#[cfg(test)]
use nav_planner::map::spatial::TileKey;
use nav_planner::map::spatial::{GameTile, TILE_RGBA_BYTES};

use frontend_core::walk_map::{WalkCatalogue, WalkObservedService, WalkReadyImages, WalkSearch};
use frontend_core::WalkMapDecodeController;

use super::gpu::{drop_overlay, drop_pool, drop_slots, flush_pending_unregister};
use super::viewport::parse_coord;
#[cfg(test)]
use super::MapWork;
use super::{fixtures, LiveCounters, MapPhase, WalkMapRenderer, CACHE_UNBOUND, MAX_LABELS};
use crate::game_view::FrameGpu;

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

    pub fn search_hits(&self) -> Vec<&PoiRecord> {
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
}
