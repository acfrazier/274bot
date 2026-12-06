//! The canvas child: terrain images, one overlay, drag-to-pan, wheel-to-zoom,
//! click-to-select (does not arm).

use api::snapshot::WorldTile;
use dear_imgui_rs::{MouseButton, Ui};
use nav_planner::tile::Tile;
use nav_planner::world::NavWorld;

use super::chrome::walkto_canvas_flags;
use super::flood::{flood_sets_for_ref, report_flood_sizes};
use super::route::{bind_focused_route_cache, lock_route_path};
use super::view::{self, click_requested_tile, pan_by, zoom_toward, ZOOMS};
use crate::game_view::FrameGpu;
use crate::session::Session;
use crate::walk_map::{
    overlay_colors, view_from_canvas, CanvasViewArgs, MapCanvas, OverlayColors, OverlayLayers,
    OverlayPaint, PoiMarkers, WalkMapRenderer, NSEW_PPT,
};

/// The canvas child's height, and whether the town list lies over it (then
/// the canvas takes no clicks, drags or wheel).
pub(crate) struct CanvasArea {
    pub height: f32,
    pub covered: bool,
}

/// The canvas draw inputs grouped into one argument (the entry point keeps
/// `ui`, `gpu` and the zoom flag separate, within the argument budget).
pub(crate) struct CanvasArgs<'a> {
    pub session: &'a mut Session,
    pub map: &'a mut WalkMapRenderer,
    pub world: &'a NavWorld,
    pub area: CanvasArea,
}

/// The draw inputs the canvas child and its overlay need, grouped so the
/// window-level functions stay within the argument budget.
struct CanvasDraw<'a> {
    session: &'a mut Session,
    map: &'a mut WalkMapRenderer,
    world: &'a NavWorld,
}

/// What the child window records for the post-build pass: the canvas rect,
/// the pick point (a click that is not a drag) and whether the cursor hovers.
struct CanvasHit {
    rect: Option<([f32; 2], [f32; 2])>,
    pick: Option<[f32; 2]>,
    hovered: bool,
}

/// The view geometry and overlay inputs the child computes for `paint_overlay`.
struct CanvasPaint {
    origin: [f32; 2],
    size: [f32; 2],
    view: nav_planner::map::spatial::View,
    layers: OverlayLayers,
    colors: OverlayColors,
    here_tile: Option<Tile>,
    dest_tile: Option<Tile>,
    here: Option<WorldTile>,
    dest: Option<WorldTile>,
}

/// The child canvas: terrain images, one overlay, drag-to-pan, wheel-to-zoom,
/// click-to-select (does not arm).
pub(crate) fn draw_canvas(
    ui: &Ui,
    gpu: Option<&mut dyn FrameGpu>,
    args: CanvasArgs,
    overlay_zoom_in: &mut bool,
) -> Option<([f32; 2], [f32; 2])> {
    let CanvasArgs {
        session,
        map,
        world,
        area,
    } = args;
    let mut draw = CanvasDraw {
        session,
        map,
        world,
    };
    let mut hit = CanvasHit {
        rect: None,
        pick: None,
        hovered: false,
    };
    ui.child_window("##walkto-canvas")
        .size([0.0, area.height])
        .flags(walkto_canvas_flags())
        .build(ui, || {
            canvas_child(ui, gpu, &mut draw, &area, overlay_zoom_in, &mut hit);
        });
    let (min, max) = hit.rect?;
    let scale = view::zoom_scale();
    let size = [max[0] - min[0], max[1] - min[1]];
    if let Some(mouse) = hit.pick {
        handle_click(draw.session, draw.world, min, scale, size, mouse);
        return Some((min, max));
    }
    if !hit.hovered {
        return Some((min, max));
    }
    if ui.is_mouse_dragging_with_threshold(MouseButton::Left, 5.0) {
        apply_drag(ui, scale);
        return Some((min, max));
    }
    // Vertical wheel zooms toward the cursor. Horizontal wheel still pans.
    handle_wheel(ui, min, scale, size);
    Some((min, max))
}

/// The child window body: hit region, pick capture, view computation, and the
/// overlay present.
fn canvas_child(
    ui: &Ui,
    gpu: Option<&mut dyn FrameGpu>,
    draw: &mut CanvasDraw,
    area: &CanvasArea,
    overlay_zoom_in: &mut bool,
    hit: &mut CanvasHit,
) {
    let origin = ui.cursor_screen_pos();
    let size = ui.content_region_avail();
    ui.invisible_button("##walkto-hit", size);
    let (min, max) = (origin, [origin[0] + size[0], origin[1] + size[1]]);
    // A town list open over the canvas takes its clicks and wheel.
    hit.hovered = !area.covered && ui.is_mouse_hovering_rect(min, max);
    if hit.hovered
        && ui.is_mouse_clicked(MouseButton::Left)
        && !ui.is_mouse_dragging_with_threshold(MouseButton::Left, 5.0)
    {
        hit.pick = Some(ui.io().mouse_pos());
    }
    hit.rect = Some((min, max));
    let fb_scale = ui.io().display_framebuffer_scale()[0].max(0.01);
    let view = view_from_canvas(CanvasViewArgs {
        centre: view::centre(),
        rem: view::rem(),
        scale: view::zoom_scale(),
        size,
        plane: view::level().clamp(0, 3) as u8,
        max_lod: draw.map.max_lod(),
        fb_scale,
    });
    let layers_nav = draw.session.effective_nav();
    let layers = map_layers(draw.map, view);
    let colors = overlay_colors(&layers_nav);
    let here_tile = focused_tile(draw.session);
    let here = here_tile.map(tile_to_world);
    // Only an armed walk draws the dest cross; a pending selection
    // keeps its own outline (`pending_highlight`).
    let dest_tile = draw.session.map_desk.walk_dest();
    let dest = dest_tile.map(tile_to_world);
    paint_overlay(
        ui,
        gpu,
        draw,
        CanvasPaint {
            origin,
            size,
            view,
            layers,
            colors,
            here_tile,
            dest_tile,
            here,
            dest,
        },
        overlay_zoom_in,
    );
}

/// Overlay layers from the renderer's show flags (the path layer is off here).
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

/// The pending selection's reported destination, if any.
fn pending_highlight(session: &Session) -> Option<Tile> {
    session
        .map_model
        .pending()
        .map(frontend_core::walk_map::WalkSelection::reported_destination)
}

fn focused_tile(session: &Session) -> Option<Tile> {
    session
        .focused_tile()
        .map(|(x, z, level)| Tile { x, z, level })
}

fn tile_to_world(t: Tile) -> WorldTile {
    WorldTile {
        x: t.x,
        z: t.z,
        level: t.level,
    }
}

/// Bind the route cache, take the route/flood/reach data and present the map.
fn paint_overlay(
    ui: &Ui,
    gpu: Option<&mut dyn FrameGpu>,
    draw: &mut CanvasDraw,
    paint: CanvasPaint,
    overlay_zoom_in: &mut bool,
) {
    bind_focused_route_cache(draw.session, paint.here);
    let path = lock_route_path();
    let seeds: Vec<WorldTile> = if paint.layers.flood {
        [paint.here, paint.dest].into_iter().flatten().collect()
    } else {
        Vec::new()
    };
    // Empty demand (layer off or no seeds) releases the flood cache; close uses
    // `release_map_leases`.
    let floods = flood_sets_for_ref(draw.world, &seeds);
    if paint.layers.flood {
        if let (Some(h), Some(d)) = (paint.here, paint.dest) {
            report_flood_sizes(draw.world, h, d, draw.session.route_gen());
        }
    }
    let reach_bits = if paint.layers.reach {
        super::reach::map_reach_bitset(draw.world)
    } else {
        None
    };
    draw.map.present(
        ui,
        gpu,
        MapCanvas {
            origin: paint.origin,
            size: paint.size,
            view: paint.view,
        },
        OverlayPaint {
            world: draw.world,
            layers: paint.layers,
            colors: paint.colors,
            path: path.as_slice(),
            floods: &floods,
            reach: reach_bits.as_deref(),
        },
        PoiMarkers {
            sel: pending_highlight(draw.session),
            here: paint.here_tile,
            dest: paint.dest_tile,
            operates: path.operate_markers(),
        },
        overlay_zoom_in,
    );
}

/// A click selects the walked-to tile (it does not arm the walk).
fn handle_click(
    session: &mut Session,
    world: &NavWorld,
    min: [f32; 2],
    scale: f32,
    size: [f32; 2],
    mouse: [f32; 2],
) {
    if let Some(requested) = click_requested_tile(
        view::centre(),
        view::rem(),
        scale,
        [mouse[0] - min[0], mouse[1] - min[1]],
        size,
        view::level(),
    ) {
        session.select_picker_tile(world, requested);
    }
}

/// Drag-to-pan: content follows the cursor; the sub-tile remainder carries.
fn apply_drag(ui: &Ui, scale: f32) {
    let delta = ui.io().mouse_delta();
    let (centre, rem) = pan_by(view::centre(), view::rem(), delta[0], -delta[1], scale);
    view::store_view(centre, rem);
}

/// Vertical wheel zooms toward the cursor; horizontal wheel pans.
fn handle_wheel(ui: &Ui, min: [f32; 2], scale: f32, size: [f32; 2]) {
    let wheel = ui.io().mouse_wheel();
    let wheel_h = ui.io().mouse_wheel_h();
    let mouse = ui.io().mouse_pos();
    let click = [mouse[0] - min[0], mouse[1] - min[1]];
    if wheel != 0.0 {
        let mut idx = view::zoom_index() as i32;
        if wheel > 0.0 {
            idx = (idx + 1).min(ZOOMS.len() as i32 - 1);
        } else {
            idx = (idx - 1).max(0);
        }
        let new_scale = ZOOMS[idx as usize];
        if (new_scale - scale).abs() > f32::EPSILON {
            let (centre, rem) =
                zoom_toward(view::centre(), view::rem(), scale, new_scale, size, click);
            view::store_zoom(idx);
            view::store_view(centre, rem);
        }
    } else if wheel_h != 0.0 {
        let (centre, rem) = pan_by(view::centre(), view::rem(), wheel_h * 16.0, 0.0, scale);
        view::store_view(centre, rem);
    }
}
