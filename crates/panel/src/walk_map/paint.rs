//! ImGui vector drawing for the map: grid, special areas, route, markers, labels.

use api::snapshot::WorldTile;
use dear_imgui_rs::DrawListMut;
use nav_planner::map::poi::{kind_rank, PoiKind};
use nav_planner::map::spatial::View;
use nav_planner::tile::Tile;
use nav_planner::transport::WildernessZone;
use nav_planner::world::NavWorld;

use frontend_core::walk_map::display_walk_name_into;

use super::labels::{content_priority, dist2_to_centre, LabelRect, MapLabelCandidate};
use super::overlay::OverlayColors;
use super::viewport::{canvas_point, MapCanvas};
use crate::theme::TEXT_DIM;

const MAX_ROUTE_SEGMENTS: usize = 512;

/// The mutable label buffers one push writes into, plus the canvas it maps
/// onto (grouped within the argument budget).
pub(super) struct LabelSink<'a> {
    pub names: &'a mut String,
    pub candidates: &'a mut Vec<MapLabelCandidate>,
    pub canvas: MapCanvas,
}

fn rgba8(c: [u8; 4]) -> [f32; 4] {
    [
        f32::from(c[0]) / 255.0,
        f32::from(c[1]) / 255.0,
        f32::from(c[2]) / 255.0,
        f32::from(c[3]) / 255.0,
    ]
}

pub(super) fn draw_special_areas(
    draw: &DrawListMut<'_>,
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

pub(super) fn draw_mapsquare_grid(
    draw: &DrawListMut<'_>,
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

pub(super) fn draw_route(
    draw: &DrawListMut<'_>,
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

pub(super) fn draw_dest_marker(
    draw: &DrawListMut<'_>,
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

pub(super) fn push_map_label(sink: &mut LabelSink<'_>, x: f64, z: f64, kind: PoiKind, name: &str) {
    let MapCanvas { origin, size, view } = sink.canvas;
    if x < view.west || x > view.east || z < view.south || z > view.north {
        return;
    }
    let off = sink.names.len();
    display_walk_name_into(name, sink.names);
    let len = sink.names.len() - off;
    if len == 0 {
        return;
    }
    let p = canvas_point(view, origin, size, x, z);
    sink.candidates.push(MapLabelCandidate {
        id: sink.candidates.len(),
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
