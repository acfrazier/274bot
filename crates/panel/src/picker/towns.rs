//! The WalkTo town list popup: rows select through the shared map model, which
//! arms Walk only on a walkable label.

use dear_imgui_rs::Ui;
use frontend_core::walk_map::{walk_towns_unavailable, WalkCatalogue, WALK_TOWNS_TITLE};

use super::search::search_hit_caption_into;
use super::view;
use crate::session::Session;
use crate::theme::scale_px;
use crate::walk_map::WalkMapRenderer;

/// Rows the town list shows before it scrolls.
const TOWN_ROWS_VISIBLE: usize = 14;
const TOWN_LIST_W: f32 = 280.0;
const TOWNS_POPUP: &str = "##walkto-towns";

/// The WalkTo town list (TUI `/` order, empty query). Rows select through the shared map model,
/// which arms Walk only on a walkable label. Returns whether the list is open this frame.
pub(crate) fn draw_towns_control(
    ui: &Ui,
    session: &mut Session,
    map: &mut WalkMapRenderer,
) -> bool {
    let block = walk_towns_unavailable(session.map_catalogue.as_deref());
    {
        let _off = block.is_some().then(|| ui.begin_disabled());
        if ui.button(WALK_TOWNS_TITLE) {
            ui.open_popup(TOWNS_POPUP);
        }
        ui.set_item_tooltip(block.unwrap_or("pick a town from the map's place labels"));
    }
    let mut open = false;
    ui.popup(TOWNS_POPUP, || {
        open = true;
        towns_popup_body(ui, session, map);
    });
    open
}

/// The popup body: close when the catalogue is gone, else the scrolling row list.
fn towns_popup_body(ui: &Ui, session: &mut Session, map: &mut WalkMapRenderer) {
    let Some(catalogue) = session.map_catalogue.clone() else {
        ui.close_current_popup();
        return;
    };
    let rows = catalogue.towns().len().clamp(1, TOWN_ROWS_VISIBLE);
    let height = rows as f32 * ui.text_line_height_with_spacing();
    ui.child_window("##walkto-town-rows")
        .size([scale_px(ui, TOWN_LIST_W), height])
        .build(ui, || town_rows(ui, session, map, &catalogue));
}

/// One scrolling row list: a selectable caption per town; selecting closes the
/// popup and recentres the shared map model when the row is walkable.
fn town_rows(ui: &Ui, session: &mut Session, map: &mut WalkMapRenderer, catalogue: &WalkCatalogue) {
    let mut caption = std::mem::take(&mut map.search_caption);
    for town in catalogue.towns() {
        let anchor = town.anchor();
        search_hit_caption_into(&mut caption, town.name(), anchor.x, anchor.z, anchor.level);
        if ui.selectable(&caption) {
            // Rows sit in a scrolling child, so the selectable
            // does not close the popup itself.
            ui.close_current_popup();
            if session.select_picker_poi(town.index()) {
                view::sync_view_from_model(&session.map_model);
            }
        }
    }
    map.search_caption = caption;
}
