//! The WalkTo toolbar: level and zoom combos, the towns control, the search
//! field, and the wrapping map-layer checkboxes.

use std::borrow::Cow;

use dear_imgui_rs::{Key, Ui};
use frontend_core::walk_map::WALK_TOWNS_TITLE;
use nav_planner::world::NavWorld;

use super::chrome::{button_w, checkbox_w, remaining_on_row, toolbar_continue};
use super::search::apply_search_jump;
use super::towns::draw_towns_control;
use super::view::{self, ZOOMS};
use crate::session::Session;
use crate::theme::scale_px;
use crate::walk_map::WalkMapRenderer;

/// Combo width on the Level/Zoom toolbar so they do not eat the row
/// (default item width is the remaining content region).
const TOOLBAR_COMBO_W: f32 = 140.0;
/// Search field shrinks to this before wrapping onto the next header row.
const TOOLBAR_SEARCH_MIN_W: f32 = 120.0;

/// Plane, zoom, towns, search, then wrapping layer checkboxes.
pub(crate) fn draw_walkto_toolbar(
    ui: &Ui,
    session: &mut Session,
    map: &mut WalkMapRenderer,
    world: &NavWorld,
    levels: &[i32],
    lvl_idx: &mut usize,
) -> bool {
    let combo_w = scale_px(ui, TOOLBAR_COMBO_W);
    let search_min_w = scale_px(ui, TOOLBAR_SEARCH_MIN_W);
    draw_level_combo(ui, session, levels, lvl_idx, combo_w);
    toolbar_continue(ui, combo_w);
    draw_zoom_combo(ui, combo_w);
    toolbar_continue(ui, button_w(ui, WALK_TOWNS_TITLE));
    let towns_open = draw_towns_control(ui, session, map);
    draw_search_field(ui, session, map, world, search_min_w);
    draw_layer_toggles(ui, map);
    towns_open
}

/// The level dropdown; a change updates the view level and the shared map model.
fn draw_level_combo(
    ui: &Ui,
    session: &mut Session,
    levels: &[i32],
    lvl_idx: &mut usize,
    combo_w: f32,
) {
    ui.set_next_item_width(combo_w);
    if ui.combo("##walkto-level", lvl_idx, levels, |l: &i32| {
        Cow::Owned(format!("level {l}"))
    }) {
        view::store_level(levels[*lvl_idx]);
        if let Ok(plane) = u8::try_from(levels[*lvl_idx]) {
            session.map_model.set_plane(plane);
        }
    }
}

/// The zoom dropdown; the change is stored as a `ZOOMS` index.
fn draw_zoom_combo(ui: &Ui, combo_w: f32) {
    let mut zoom = view::zoom_index();
    ui.set_next_item_width(combo_w);
    if ui.combo("##walkto-zoom", &mut zoom, &ZOOMS, |z: &f32| {
        Cow::Owned(if *z < 1.0 {
            format!("{z}px/tile")
        } else {
            format!("{z:.0}px/tile")
        })
    }) {
        view::store_zoom(zoom as i32);
    }
}

/// The search field; Enter jumps to the typed coordinate or the first hit.
fn draw_search_field(
    ui: &Ui,
    session: &mut Session,
    map: &mut WalkMapRenderer,
    world: &NavWorld,
    search_min_w: f32,
) {
    let search_remain = remaining_on_row(ui);
    if search_remain >= search_min_w {
        ui.same_line();
        ui.set_next_item_width(search_remain);
    } else {
        ui.set_next_item_width(ui.content_region_avail()[0].max(search_min_w));
    }
    ui.input_text("##walkto-search", &mut map.search)
        .hint("search / x,z,plane")
        .build();
    if ui.is_item_focused() && ui.is_key_pressed(Key::Enter) {
        apply_search_jump(session, map, world);
    }
}

/// The wrapping map-layer checkbox row.
fn draw_layer_toggles(ui: &Ui, map: &mut WalkMapRenderer) {
    let toggles: [(&str, &mut bool); 7] = [
        ("basemap", &mut map.show_basemap),
        ("grid", &mut map.show_grid),
        ("reach", &mut map.show_reach),
        ("collision", &mut map.show_collision),
        ("nsew", &mut map.show_nsew),
        ("flood", &mut map.show_flood),
        ("wilderness", &mut map.show_special_areas),
    ];
    for (i, (label, flag)) in toggles.into_iter().enumerate() {
        if i > 0 {
            toolbar_continue(ui, checkbox_w(ui, label));
        }
        ui.checkbox(label, flag);
    }
}
