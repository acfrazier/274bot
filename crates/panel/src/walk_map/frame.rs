//! One present frame: overlay sync, label layout, and the draw-list passes.

use std::collections::HashSet;

use api::snapshot::WorldTile;
use dear_imgui_rs::{DrawListMut, Ui};
use frontend_core::walk_map::{WalkCatalogue, WalkObservedService};
use nav_planner::map::poi::{PoiKind, PoiRecord};
use nav_planner::map::spatial::{View, INTERIOR_UV};
use nav_planner::tile::Tile;

use super::gpu::{drop_overlay, upload_overlay};
use super::labels::{place_map_labels, LabelRect, LABEL_OFFSET};
use super::overlay::{self, OverlayFit, OverlayLayers, OverlayPaint};
use super::paint::{
    draw_dest_marker, draw_mapsquare_grid, draw_route, draw_special_areas, push_map_label,
    LabelSink,
};
use super::viewport::{canvas_point, MapCanvas, PoiMarkers};
use super::visibility::{all_visible_resolved, count_visible_slots, select_visible};
use super::{
    LabelKey, MapPhase, OverlayKey, WalkMapRenderer, CACHE_UNBOUND, MAX_LABELS, MAX_SYMBOLS,
    REACH_UNAVAILABLE,
};
use crate::game_view::FrameGpu;
use crate::theme::{ACCENT, TEXT, TEXT_DIM};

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

fn draw_operates(
    draw: &DrawListMut<'_>,
    origin: [f32; 2],
    size: [f32; 2],
    view: View,
    operates: &[(usize, WorldTile)],
) {
    let mut count = 0;
    for &(_, loc) in operates {
        let (x, z) = (f64::from(loc.x) + 0.5, f64::from(loc.z) + 0.5);
        if loc.level != i32::from(view.plane)
            || !(view.west..=view.east).contains(&x)
            || !(view.south..=view.north).contains(&z)
        {
            continue;
        }
        let [x, y] = canvas_point(view, origin, size, x, z);
        draw.add_rect([x - 3.0, y - 3.0], [x + 3.0, y + 3.0], ACCENT)
            .build();
        count += 1;
        if count == MAX_SYMBOLS {
            break;
        }
    }
}

/// Mark one POI symbol when it is on the visible plane and inside the view;
/// `false` once the symbol budget is exhausted.
fn mark_symbol(
    draw: &DrawListMut<'_>,
    canvas: MapCanvas,
    symbols: &mut usize,
    x: f64,
    z: f64,
    kind: PoiKind,
) -> bool {
    let MapCanvas { origin, size, view } = canvas;
    if x < view.west || x > view.east || z < view.south || z > view.north {
        return true;
    }
    if *symbols >= MAX_SYMBOLS {
        return false;
    }
    *symbols += 1;
    let p = canvas_point(view, origin, size, x, z);
    let color = match kind {
        PoiKind::Bank => [0.2, 0.7, 1.0, 1.0],
        _ => ACCENT,
    };
    draw.add_rect([p[0] - 3.0, p[1] - 3.0], [p[0] + 3.0, p[1] + 3.0], color)
        .filled(true)
        .build();
    true
}

/// The three bound POI sources the marker pass reads (grouped within the
/// argument budget).
struct PoiSources<'a> {
    catalogue: Option<&'a WalkCatalogue>,
    observed: &'a [WalkObservedService],
    fixtures: &'a [PoiRecord],
}

/// Mark every catalogue, observed-service and fixture POI on `plane`,
/// stopping when the symbol budget runs out.
fn mark_pois(
    draw: &DrawListMut<'_>,
    canvas: MapCanvas,
    symbols: &mut usize,
    sources: PoiSources<'_>,
    plane: u8,
) {
    if let Some(catalogue) = sources.catalogue {
        for entry in catalogue.entries() {
            let tile = entry.anchor();
            if tile.level != i32::from(plane) {
                continue;
            }
            if !mark_symbol(
                draw,
                canvas,
                symbols,
                f64::from(tile.x) + 0.5,
                f64::from(tile.z) + 0.5,
                entry.kind(),
            ) {
                break;
            }
        }
    }
    for service in sources.observed {
        let tile = service.tile();
        if tile.level != i32::from(plane) {
            continue;
        }
        if !mark_symbol(
            draw,
            canvas,
            symbols,
            f64::from(tile.x) + 0.5,
            f64::from(tile.z) + 0.5,
            service.kind(),
        ) {
            break;
        }
    }
    for poi in sources.fixtures {
        if poi.effective_plane != plane {
            continue;
        }
        if !mark_symbol(
            draw,
            canvas,
            symbols,
            poi.display.x,
            poi.display.z,
            poi.kind,
        ) {
            break;
        }
    }
}

impl WalkMapRenderer {
    /// Bind visible terrain, overlay, and draw images.
    pub fn present(
        &mut self,
        ui: &Ui,
        gpu: Option<&mut dyn FrameGpu>,
        canvas: MapCanvas,
        paint: OverlayPaint<'_>,
        markers: PoiMarkers,
        overlay_zoom_in: &mut bool,
    ) {
        if !self.open {
            return;
        }
        let MapCanvas { origin, size, view } = canvas;
        let OverlayPaint {
            world,
            layers,
            colors,
            path,
            reach,
            ..
        } = paint;
        let PoiMarkers {
            sel,
            here,
            dest,
            operates,
        } = markers;
        let mut gpu = gpu;
        // Route is vector-drawn; overlay must not depend on bot movement.
        self.sync_open(
            &mut gpu,
            view,
            OverlayPaint { path: &[], ..paint },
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
            self.draw_terrain_images(&draw, origin, size, view);
        }
        if !self.has_terrain() || !self.show_basemap {
            draw_mapsquare_grid(&draw, origin, size, view);
        }
        if layers.special_areas {
            draw_special_areas(&draw, origin, size, view, world, colors);
        }
        self.draw_overlay_image(&draw, origin, size);
        self.draw_pois(&draw, origin, size, view, sel, here);
        draw_route(&draw, origin, size, view, path, colors);
        draw_operates(&draw, origin, size, view, operates);
        if let Some(dest) = dest {
            draw_dest_marker(&draw, origin, size, view, dest, colors);
        }
        self.update_status(view, layers, reach);
    }

    fn draw_terrain_images(
        &self,
        draw: &DrawListMut<'_>,
        origin: [f32; 2],
        size: [f32; 2],
        view: View,
    ) {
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
                gpu_tex.tex_id.texture_id(),
                p0,
                p1,
                INTERIOR_UV[0],
                INTERIOR_UV[1],
                [1.0, 1.0, 1.0, 1.0],
            );
        }
    }

    fn draw_overlay_image(&self, draw: &DrawListMut<'_>, origin: [f32; 2], size: [f32; 2]) {
        if let Some(over) = &self.overlay_gpu {
            draw.add_image(
                over.tex_id.texture_id(),
                origin,
                [origin[0] + size[0], origin[1] + size[1]],
                [0.0, 0.0],
                [1.0, 1.0],
                [1.0, 1.0, 1.0, 1.0],
            );
        }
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
            .map(|tiles| count_visible_slots(&self.slots, identity, tiles))
            .unwrap_or(0);
        let visible_resolved =
            vis.is_none_or(|tiles| all_visible_resolved(&self.slots, identity, tiles));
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

    fn sync_open(
        &mut self,
        gpu: &mut Option<&mut dyn FrameGpu>,
        view: View,
        paint: OverlayPaint<'_>,
        overlay_zoom_in: &mut bool,
    ) {
        let layers = paint.layers;
        self.sync_terrain(view, gpu);
        self.pump_decode();
        self.upload_pending(gpu);
        *overlay_zoom_in = false;
        if layers.raster_any() {
            match overlay::overlay_fit(view) {
                OverlayFit::Ready { w, h } => {
                    self.sync_overlay(view, w, h, paint, gpu);
                }
                OverlayFit::ZoomIn => {
                    *overlay_zoom_in = true;
                    self.drop_raster(gpu);
                }
            }
        } else {
            self.drop_raster(gpu);
        }
    }

    fn drop_raster(&mut self, gpu: &mut Option<&mut dyn FrameGpu>) {
        drop_overlay(&mut self.overlay_gpu, gpu, &mut self.pending_unregister);
        self.overlay_cpu = None;
        self.overlay_size = (0, 0);
        self.overlay_key = None;
    }

    /// Lay out the map labels once per view, canvas and font; later frames
    /// draw the placed labels as they are.
    fn layout_poi_labels(&mut self, ui: &Ui, origin: [f32; 2], size: [f32; 2], view: View) {
        let key = self.poi_label_key(ui, origin, size, view);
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
        let canvas = MapCanvas { origin, size, view };
        self.push_poi_labels(canvas, view.plane);
        if self.label_candidates.is_empty() {
            return;
        }
        self.refresh_label_rects(ui);
        place_map_labels(
            &mut self.label_candidates,
            MAX_LABELS,
            &mut self.placed_label_ids,
        );
    }

    /// The identity of the current label layout pass (view, plane, canvas,
    /// font), used to skip relayout when nothing observable changed.
    fn poi_label_key(&self, ui: &Ui, origin: [f32; 2], size: [f32; 2], view: View) -> LabelKey {
        LabelKey {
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
            font: ui.current_font(),
            font_size: ui.current_font_size().to_bits(),
        }
    }

    /// Push catalogue and fixture POIs on `plane` into the label sink.
    fn push_poi_labels(&mut self, canvas: MapCanvas, plane: u8) {
        if let Some(catalogue) = self.catalogue.as_ref() {
            for entry in catalogue.entries() {
                let tile = entry.anchor();
                if tile.level != i32::from(plane) {
                    continue;
                }
                push_map_label(
                    &mut LabelSink {
                        names: &mut self.label_names,
                        candidates: &mut self.label_candidates,
                        canvas,
                    },
                    f64::from(tile.x) + 0.5,
                    f64::from(tile.z) + 0.5,
                    entry.kind(),
                    entry.name(),
                );
            }
        }
        for poi in &self.fixtures.pois {
            if poi.effective_plane != plane {
                continue;
            }
            push_map_label(
                &mut LabelSink {
                    names: &mut self.label_names,
                    candidates: &mut self.label_candidates,
                    canvas,
                },
                poi.display.x,
                poi.display.z,
                poi.kind,
                poi.name.as_str(),
            );
        }
    }

    /// Measure each candidate label and store its screen rect.
    fn refresh_label_rects(&mut self, ui: &Ui) {
        let font_sz = ui.current_font_size().max(1.0);
        for candidate in &mut self.label_candidates {
            let start = candidate.name_off as usize;
            let end = start + candidate.name_len as usize;
            let name = &self.label_names[start..end];
            let sz = ui.calc_text_size(name);
            candidate.rect = LabelRect {
                x: candidate.px + LABEL_OFFSET[0],
                y: candidate.py + LABEL_OFFSET[1],
                w: sz[0],
                h: sz[1].max(font_sz),
            };
        }
    }

    fn draw_pois(
        &self,
        draw: &DrawListMut<'_>,
        origin: [f32; 2],
        size: [f32; 2],
        view: View,
        sel: Option<Tile>,
        here: Option<Tile>,
    ) {
        let canvas = MapCanvas { origin, size, view };
        let mut symbols = 0usize;
        mark_pois(
            draw,
            canvas,
            &mut symbols,
            PoiSources {
                catalogue: self.catalogue.as_deref(),
                observed: &self.observed,
                fixtures: &self.fixtures.pois,
            },
            view.plane,
        );
        self.draw_placed_labels(draw);
        self.draw_here_sel(draw, origin, size, view, here, sel);
    }

    fn draw_placed_labels(&self, draw: &DrawListMut<'_>) {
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
    }

    fn draw_here_sel(
        &self,
        draw: &DrawListMut<'_>,
        origin: [f32; 2],
        size: [f32; 2],
        view: View,
        here: Option<Tile>,
        sel: Option<Tile>,
    ) {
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

    fn sync_overlay(
        &mut self,
        view: View,
        w: u32,
        h: u32,
        paint: OverlayPaint<'_>,
        gpu: &mut Option<&mut dyn FrameGpu>,
    ) {
        let key = self.compute_overlay_key(paint, view, w, h);
        if self.overlay_key == Some(key)
            && (self.overlay_gpu.is_some() || self.overlay_cpu.is_some())
        {
            return;
        }
        if w == 0 || h == 0 || w > overlay::OVERLAY_MAX_W || h > overlay::OVERLAY_MAX_H {
            self.drop_raster(gpu);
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
        overlay::rasterize(&mut cpu, w, h, view, paint);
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

    /// The identity of the current overlay raster (bounds, plane, size,
    /// layers, nav pack, world origin/extent, flood and reach fingerprints).
    fn compute_overlay_key(
        &self,
        paint: OverlayPaint<'_>,
        view: View,
        w: u32,
        h: u32,
    ) -> OverlayKey {
        let OverlayPaint {
            world,
            layers,
            colors,
            floods,
            reach,
            ..
        } = paint;
        OverlayKey {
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
        }
    }
}
