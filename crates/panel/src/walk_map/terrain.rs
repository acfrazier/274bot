//! Terrain slot sync: visibility retention, PNG reads, and decode requests.

use std::sync::Arc;

use nav_planner::map::identity::ImageIdentity;
use nav_planner::map::spatial::{TileKey, View, VisibleTiles, TEXTURE_CAP};
#[cfg(test)]
use nav_planner::map::MapError;

#[cfg(test)]
use super::fixtures;
use super::gpu::{
    flush_pending_unregister, make_room_for_visible, retain_context, upload_tile, TerrainSlot,
};
use super::visibility::{has_missing_visible, prefetch_contains, select_visible, vis_contains};
use super::{MapPhase, WalkMapRenderer, MAX_UPLOADS_PER_FRAME};
use crate::game_view::FrameGpu;

impl WalkMapRenderer {
    pub(super) fn sync_terrain(&mut self, view: View, gpu: &mut Option<&mut dyn FrameGpu>) {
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
        self.prune_stale_requests(generation, identity, vis);
        if self.pending_upload_current(generation, identity, vis) {
            return;
        }
        // A visible decode that is already pending or running owns the
        // visible demand: wait for it, and do not read any PNG again.
        if self.own_visible_decode(generation, identity, vis) {
            return;
        }
        if self.request_first_missing(vis, gpu, generation, identity) {
            return;
        }
        if self.slots.len() >= TEXTURE_CAP {
            return;
        }
        if self.own_prefetch_decode(generation, identity, vis) {
            return;
        }
        self.request_ring_missing(vis, gpu, generation, identity);
    }

    /// Drop pending/active decode requests that no longer match the current
    /// generation, image, or visible demand.
    fn prune_stale_requests(
        &mut self,
        generation: u64,
        identity: ImageIdentity,
        vis: VisibleTiles,
    ) {
        let active = self.decode.active_request();
        let pending = self.decode.pending_request();
        let cap = self.slots.len() >= TEXTURE_CAP;
        if pending.is_some_and(|(gen, image, key)| {
            stale_request((gen, image, key), generation, identity, vis, cap)
        }) {
            self.decode.discard_pending();
        }
        if let Some((gen, image, key)) = active {
            if self.decode.is_requested(gen, image, key)
                && stale_request((gen, image, key), generation, identity, vis, cap)
            {
                self.decode.cancel_active();
            }
        }
    }

    /// Whether the staged upload still matches this generation, image, and
    /// visible demand (or no visible tile is missing).
    fn pending_upload_current(
        &self,
        generation: u64,
        identity: ImageIdentity,
        vis: VisibleTiles,
    ) -> bool {
        self.pending_upload
            .as_ref()
            .is_some_and(|(gen, image, key, _)| {
                *gen == generation
                    && *image == identity
                    && (vis_contains(vis, *key) || !has_missing_visible(&self.slots, vis))
            })
    }

    /// Retry or wait on a decode that already owns a visible tile. Returns
    /// `true` when the visible demand is owned and no new read may start.
    fn own_visible_decode(
        &mut self,
        generation: u64,
        identity: ImageIdentity,
        vis: VisibleTiles,
    ) -> bool {
        if let Some((gen, image, key)) = self.decode.pending_request() {
            if gen == generation && image == identity && vis_contains(vis, key) {
                self.retry_pending_decode();
                return true;
            }
        }
        self.decode
            .active_request()
            .is_some_and(|(gen, image, key)| {
                self.decode.is_requested(gen, image, key)
                    && gen == generation
                    && image == identity
                    && vis_contains(vis, key)
            })
    }

    /// Retry or wait on a decode that already owns a prefetched tile.
    fn own_prefetch_decode(
        &mut self,
        generation: u64,
        identity: ImageIdentity,
        vis: VisibleTiles,
    ) -> bool {
        if self
            .decode
            .pending_request()
            .is_some_and(|(gen, image, key)| {
                gen == generation && image == identity && prefetch_contains(vis, key)
            })
        {
            self.retry_pending_decode();
            return true;
        }
        self.decode
            .active_request()
            .is_some_and(|(gen, image, key)| {
                self.decode.is_requested(gen, image, key)
                    && gen == generation
                    && image == identity
                    && prefetch_contains(vis, key)
            })
    }

    fn retry_pending_decode(&mut self) {
        if let Err(error) = self.decode.retry_pending() {
            self.phase = MapPhase::Error;
            self.status = format!("tile decode failed: {error}");
        }
    }

    /// Request the first missing visible tile. Returns `true` when a request
    /// was started (or the loop ended on an error) so the ring pass is skipped.
    fn request_first_missing(
        &mut self,
        vis: VisibleTiles,
        gpu: &mut Option<&mut dyn FrameGpu>,
        generation: u64,
        identity: ImageIdentity,
    ) -> bool {
        for key in vis.keys() {
            if slot_covers(&self.slots, identity, key) {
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
            self.start_decode(generation, identity, key, png);
            return true;
        }
        false
    }

    /// Walk the one-tile ring around the visible set and request the first
    /// missing prefetch tile.
    fn request_ring_missing(
        &mut self,
        vis: VisibleTiles,
        gpu: &mut Option<&mut dyn FrameGpu>,
        generation: u64,
        identity: ImageIdentity,
    ) {
        for x in vis.min_x.saturating_sub(1)..=vis.max_x.saturating_add(1) {
            for z in vis.min_z.saturating_sub(1)..=vis.max_z.saturating_add(1) {
                let key = TileKey {
                    plane: vis.plane,
                    lod: vis.lod,
                    x,
                    z,
                };
                if vis_contains(vis, key) || slot_covers(&self.slots, identity, key) {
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
                self.start_decode(generation, identity, key, png);
                return;
            }
        }
    }

    /// Stage or request the decode for one read PNG, honouring the test
    /// synchronous-decode switch.
    fn start_decode(
        &mut self,
        generation: u64,
        identity: ImageIdentity,
        key: TileKey,
        png: Arc<[u8]>,
    ) {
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

    pub(super) fn pump_decode(&mut self) {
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

    pub(super) fn upload_pending(&mut self, gpu: &mut Option<&mut dyn FrameGpu>) {
        let mut uploaded = 0;
        while uploaded < MAX_UPLOADS_PER_FRAME {
            let Some((gen, identity, key, rgba)) = self.pending_upload.take() else {
                break;
            };
            if !self.uploadable(gen, identity, key) {
                continue;
            }
            let visible = self.last_vis.is_some_and(|vis| vis_contains(vis, key));
            if visible {
                if !self.room_for_visible(gpu) {
                    continue;
                }
            } else if self.slots.len() >= TEXTURE_CAP {
                continue;
            }
            let last_visible = visible.then_some(self.visible_clock);
            let gpu_tex = match gpu.as_mut() {
                Some(g) => upload_tile(*g, &mut self.tex_pool, &rgba),
                None => None,
            };
            if gpu.is_some() && gpu_tex.is_none() {
                continue;
            }
            self.slots.push(TerrainSlot {
                key,
                identity,
                last_visible,
                no_art: false,
                gpu: gpu_tex,
            });
            uploaded += 1;
            #[cfg(test)]
            {
                self.work.tile_uploads += 1;
            }
        }
    }

    /// Whether the staged upload still matches this generation, image, and
    /// visible demand.
    fn uploadable(&self, gen: u64, identity: ImageIdentity, key: TileKey) -> bool {
        if gen != self.generation || !self.open || identity != self.identity() {
            return false;
        }
        if slot_covers(&self.slots, identity, key) {
            return false;
        }
        if !self.last_vis.is_some_and(|vis| prefetch_contains(vis, key)) {
            return false;
        }
        let visible = self.last_vis.is_some_and(|vis| vis_contains(vis, key));
        if !visible
            && self
                .last_vis
                .is_some_and(|vis| has_missing_visible(&self.slots, vis))
        {
            return false;
        }
        true
    }

    fn room_for_visible(&mut self, gpu: &mut Option<&mut dyn FrameGpu>) -> bool {
        let Some(vis) = self.last_vis else {
            return true;
        };
        make_room_for_visible(
            &mut self.slots,
            vis,
            &mut self.tex_pool,
            &mut self.pending_unregister,
            gpu,
        )
    }
}

fn slot_covers(slots: &[super::gpu::TerrainSlot], identity: ImageIdentity, key: TileKey) -> bool {
    slots
        .iter()
        .any(|slot| slot.identity == identity && slot.key == key)
}

fn stale_request(
    request: (u64, ImageIdentity, TileKey),
    generation: u64,
    identity: ImageIdentity,
    vis: VisibleTiles,
    cap: bool,
) -> bool {
    let (gen, image, key) = request;
    gen != generation
        || image != identity
        || !prefetch_contains(vis, key)
        || (!vis_contains(vis, key) && cap)
}

#[cfg(test)]
const DECODE_LIMIT_BYTES: usize = 512 * 1024;

#[cfg(test)]
fn decode_checked(png: &[u8]) -> Result<Vec<u8>, MapError> {
    if png.len() > DECODE_LIMIT_BYTES {
        return Err(MapError::Limit("png bytes"));
    }
    fixtures::decode_tile(png)
}
