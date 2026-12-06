//! Search results: the reused search-row caption buffer, the catalogue/POI hit
//! lists, and the Enter-key jump that selects the typed coordinate or first hit.

use dear_imgui_rs::Ui;
use nav_planner::tile::Tile;
use nav_planner::world::NavWorld;

use super::view::{self, recenter_on, store_level};
use crate::session::Session;
use crate::walk_map::{WalkMapRenderer, MAX_LABELS};

/// Writes a search-row caption (name, then tile) into the reused `out` buffer.
pub(crate) fn search_hit_caption_into(out: &mut String, name: &str, x: i32, z: i32, level: i32) {
    use std::fmt::Write as _;
    out.clear();
    frontend_core::walk_map::display_walk_name_into(name, out);
    let _ = write!(out, "  {x} {z} {level}");
}

pub(crate) fn draw_search_hits(
    ui: &Ui,
    session: &mut Session,
    map: &mut WalkMapRenderer,
    world: &NavWorld,
) {
    if let Some(catalogue) = session.map_catalogue.clone() {
        let query = map.search.clone();
        if let Err(error) = map.catalogue_search.update(&catalogue, query.trim()) {
            session.error = Some(error.to_string());
            return;
        }
        let mut caption = std::mem::take(&mut map.search_caption);
        for &index in map.catalogue_search.results().iter().take(MAX_LABELS) {
            let Some(entry) = catalogue.entry(index) else {
                continue;
            };
            let anchor = entry.anchor();
            search_hit_caption_into(&mut caption, entry.name(), anchor.x, anchor.z, anchor.level);
            if ui.selectable(&caption) && session.select_picker_poi(index) {
                view::sync_view_from_model(&session.map_model);
            }
        }
        map.search_caption = caption;
        return;
    }
    let mut caption = std::mem::take(&mut map.search_caption);
    for poi in map.search_hits() {
        let requested = poi_anchor(poi);
        search_hit_caption_into(
            &mut caption,
            poi.name.as_str(),
            requested.x,
            requested.z,
            requested.level,
        );
        if ui.selectable(&caption) {
            recenter_on(requested.x, requested.z);
            store_level(requested.level);
            session.select_picker_tile(world, requested);
        }
    }
    map.search_caption = caption;
}

fn poi_anchor(poi: &nav_planner::map::poi::PoiRecord) -> Tile {
    Tile {
        x: poi.display.x.floor() as i32,
        z: poi.display.z.floor() as i32,
        level: i32::from(poi.effective_plane),
    }
}

pub(crate) fn apply_search_jump(
    session: &mut Session,
    map: &mut WalkMapRenderer,
    world: &NavWorld,
) {
    match session.select_picker_coordinates(world, map.search.trim()) {
        Ok(_) => {
            view::sync_view_from_model(&session.map_model);
            return;
        }
        Err(error)
            if error.kind() == frontend_core::walk_map::WalkActionErrorKind::InvalidCoordinates => {
        }
        Err(error) => {
            session.error = Some(error.to_string());
            return;
        }
    }
    if let Some(coord) = map.parse_search_coord() {
        let requested = Tile {
            x: coord.x,
            z: coord.z,
            level: i32::from(coord.plane),
        };
        session.select_picker_tile(world, requested);
        recenter_on(coord.x, coord.z);
        store_level(i32::from(coord.plane));
        return;
    }
    if let Some(catalogue) = session.map_catalogue.clone() {
        let query = map.search.clone();
        match map.catalogue_search.update(&catalogue, query.trim()) {
            Ok(_) => {
                if let Some(&index) = map.catalogue_search.results().first() {
                    if session.select_picker_poi(index) {
                        view::sync_view_from_model(&session.map_model);
                    }
                    return;
                }
            }
            Err(error) => {
                session.error = Some(error.to_string());
                return;
            }
        }
    }
    if let Some(poi) = map.search_hits().into_iter().next() {
        let requested = poi_anchor(poi);
        recenter_on(requested.x, requested.z);
        store_level(requested.level);
        session.select_picker_tile(world, requested);
    }
}
