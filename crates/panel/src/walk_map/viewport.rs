//! World-to-screen mapping, coordinate parsing, and the canvas input structs.

use api::snapshot::WorldTile;
use nav_planner::map::spatial::{snap_walkable, GameTile, View};
use nav_planner::tile::Tile;
use nav_planner::world::NavWorld;

/// The screen rectangle the map draws into and the world view it shows.
#[derive(Clone, Copy)]
pub struct MapCanvas {
    pub origin: [f32; 2],
    pub size: [f32; 2],
    pub view: View,
}

/// Selection, position, destination, and stationary actions drawn over the map.
#[derive(Clone, Copy)]
pub struct PoiMarkers<'a> {
    pub sel: Option<Tile>,
    pub here: Option<Tile>,
    pub dest: Option<Tile>,
    pub operates: &'a [(usize, WorldTile)],
}

/// The canvas inputs `view_from_canvas` needs, grouped within the argument budget.
#[derive(Clone, Copy)]
pub struct CanvasViewArgs {
    pub centre: (i32, i32),
    pub rem: (f32, f32),
    pub scale: f32,
    pub size: [f32; 2],
    pub plane: u8,
    pub max_lod: u8,
    pub fb_scale: f32,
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

pub fn view_from_canvas(args: CanvasViewArgs) -> View {
    let CanvasViewArgs {
        centre,
        rem,
        scale,
        size,
        plane,
        max_lod,
        fb_scale,
    } = args;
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
