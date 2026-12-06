//! The WalkTo window: the Game-pane window shell (`draw_picker`), the map body
//! (toolbar, canvas, footer) and its status/search/banner pieces.

use dear_imgui_rs::{Condition, Ui, WindowFlags};
use frontend_core::walk_map::WalkMap;
use frontend_core::{
    MapBakePrompt, DANGER_THIS_WALK_LABEL, GLOBAL_DANGER_WARNING, MAP_BAKE_TITLE, MAP_BAKE_WARNING,
};
use nav_planner::tile::Tile;
use nav_planner::world::NavWorld;

use super::canvas::{draw_canvas, CanvasArea, CanvasArgs};
use super::chrome::{
    button_w, checkbox_w, ellipsize_to_width, format_walkto_status, map_footer_reserve,
    right_align_x, walkto_actions_enabled, walkto_footer_labels, walkto_selection_caption,
    walkto_window_flags,
};
use super::pack::pack;
use super::search::draw_search_hits;
use super::send_window::draw_walk_send_window;
use super::toolbar::draw_walkto_toolbar;
use super::view::{self, available_levels, sync_view_from_model};
use crate::game_view::FrameGpu;
use crate::session::Session;
use crate::theme::ERROR;
use crate::walk_map::WalkMapRenderer;

const ROUTE_THROUGH_ZONES_TOOLTIP: &str = "Allows routes past monsters that may kill your bot.";

/// WalkTo map in the Game pane as its own window so the title-bar ✕ closes it.
pub fn draw_picker(
    ui: &Ui,
    gpu: Option<&mut dyn FrameGpu>,
    session: &mut Session,
    map: &mut WalkMapRenderer,
) {
    let pos = ui.cursor_screen_pos();
    let avail = ui.content_region_avail();
    let mut open = true;
    crate::app::focus_if_requested(ui, session, crate::session::PanelWindow::WalkTo);
    ui.window(crate::session::PanelWindow::WalkTo.title())
        .opened(&mut open)
        .flags(walkto_window_flags() | WindowFlags::NO_MOVE | WindowFlags::NO_RESIZE)
        .position(pos, Condition::Always)
        .size(avail, Condition::Always)
        .build(|| match pack() {
            Some(world) => picker_map_body(ui, gpu, session, map, &world),
            None => {
                map.note_open();
                ui.text_wrapped(walkto_unavailable_text(session.core.has_play()));
            }
        });
    if !open {
        session.walkto_open = false;
        view::mark_closed();
        session.map_model.close();
    }
}

/// Before the vault unlocks the map is not loaded yet; an attached session with no world
/// means the nav pack is missing.
pub(crate) fn walkto_unavailable_text(play_attached: bool) -> &'static str {
    if play_attached {
        "no nav pack — run nav-pack"
    } else {
        "The WalkTo map loads when the vault is unlocked."
    }
}

/// Terrain-bake prompt while asking, or the Bake control after Not now. Wording and the
/// decision live in `frontend_core::MapBakeGate`.
fn draw_map_bake_banner(ui: &Ui, session: &mut Session) {
    match session.map_desk.bake_gate().prompt() {
        MapBakePrompt::None => {}
        MapBakePrompt::Asking => {
            ui.text_colored(session.ui.chrome.warn_rgba(), MAP_BAKE_TITLE);
            ui.text_wrapped(MAP_BAKE_WARNING);
            if ui.button("Bake now") {
                session.accept_map_bake(false);
            }
            ui.same_line();
            if ui.button("Always bake") {
                session.accept_map_bake(true);
            }
            ui.same_line();
            if ui.button("Not now") {
                session.decline_map_bake();
            }
            // "Always bake" also saves the choice: that is durable-only and
            // says here when it is pending or failed.
            crate::app::setting_feedback_line(ui, session, frontend_core::Setting::MapBake);
            ui.separator();
        }
        MapBakePrompt::Declined => {
            ui.text_disabled("terrain not baked \u{b7} catalogue only");
            ui.same_line();
            if ui.button("Bake terrain") {
                session.accept_map_bake(false);
            }
        }
    }
}

fn bind_map_model(session: &mut Session, world: &NavWorld) {
    let context = session.picker_context(world);
    session.map_model.bind(context);
}

fn persist_special_area_toggle(session: &mut Session, map: &mut WalkMapRenderer) {
    // A write that ended (failed or landed) leaves the saved value showing; the map follows
    // it and the stale choice is not submitted again.
    if session.take_special_areas_dropped() {
        map.show_special_areas = session.ui.nav.show_special_areas;
        return;
    }
    if session.ui.nav.show_special_areas == map.show_special_areas {
        return;
    }
    session.ui.nav.show_special_areas = map.show_special_areas;
    if session.persist_ui {
        session.remember_nav_preference("show_special_areas", map.show_special_areas);
        session.submit(
            frontend_core::OperatorCommand::SetNavPreference(
                frontend_core::NavPreference::ShowSpecialAreas,
                map.show_special_areas,
            ),
            frontend_core::Targets::Application,
        );
    }
}

/// Recenter the shared map model on the focused tile and sync the view statics.
fn recentre_map(session: &mut Session) {
    let observed = session
        .focused_tile()
        .map(|(x, z, level)| Tile { x, z, level });
    session.map_model.recenter(observed);
    sync_view_from_model(&session.map_model);
}

/// Toolbar, canvas, and footer. Used inside the Game pane and the test window.
fn picker_map_body(
    ui: &Ui,
    gpu: Option<&mut dyn FrameGpu>,
    session: &mut Session,
    map: &mut WalkMapRenderer,
    world: &NavWorld,
) {
    session.refresh_walk_permissions();
    map.note_open();
    session.sync_walk_map(pack());
    draw_map_bake_banner(ui, session);
    if let Some(images) = session.map_images.clone() {
        map.bind_ready_images(images);
    }
    map.bind_catalogue(session.map_catalogue.clone());
    map.set_observed(session.observed_map_services.clone());
    bind_map_model(session, world);
    // Reset the view when the picker opens fresh and restore the persisted
    // map-layer choice.
    if view::fresh_open() {
        session.route_through_zones = false;
        session.walk_send.open = false;
        map.show_special_areas = session.ui.nav.show_special_areas;
        recentre_map(session);
    }
    let levels = available_levels(world);
    let mut lvl_idx = levels.iter().position(|l| *l == view::level()).unwrap_or(0);
    let towns_open = draw_walkto_toolbar(ui, session, map, world, &levels, &mut lvl_idx);
    persist_special_area_toggle(session, map);
    draw_bind_status(ui, session);
    draw_search_preview(ui, session, map, world);
    let footer_h = map_footer_reserve(ui);
    let avail = ui.content_region_avail();
    let canvas_h = (avail[1] - footer_h).max(120.0);
    let mut overlay_zoom_in = false;
    let _ = draw_canvas(
        ui,
        gpu,
        CanvasArgs {
            session: &mut *session,
            map: &mut *map,
            world,
            area: CanvasArea {
                height: canvas_h,
                covered: towns_open,
            },
        },
        &mut overlay_zoom_in,
    );
    let status = status_line(session, map, overlay_zoom_in);
    draw_footer(ui, session, world, &status);
}

/// The map-bind status row, when the bind has something to say.
fn draw_bind_status(ui: &Ui, session: &Session) {
    let binding_status = session.map_bind_status();
    if let Some(status) = binding_status.as_deref() {
        if status == "map catalogue unavailable" || status.starts_with("map bake failed:") {
            ui.text_colored(ERROR, status);
        } else {
            ui.text_disabled(status);
        }
    }
}

/// The typed-coordinate preview or the search hit list under the toolbar.
fn draw_search_preview(
    ui: &Ui,
    session: &mut Session,
    map: &mut WalkMapRenderer,
    world: &NavWorld,
) {
    if !map.search.trim().is_empty() && WalkMap::parse_coordinates(map.search.trim()).is_err() {
        if let Some(coord) = map.parse_search_coord() {
            ui.text_disabled(format!("coord {} {} {}", coord.x, coord.z, coord.plane));
        } else {
            draw_search_hits(ui, session, map, world);
        }
    }
}

/// The footer status text: the zoom hint, the map status line, then coverage messages.
fn status_line(session: &Session, map: &WalkMapRenderer, overlay_zoom_in: bool) -> String {
    let mut status = if overlay_zoom_in {
        String::from("zoom in for tile layers")
    } else {
        map.status_line().to_string()
    };
    if let Some(catalogue) = &session.map_catalogue {
        for message in catalogue.coverage_messages() {
            status = format!("{status} · {message}");
        }
    };
    status
}

/// The footer row: status text plus the recentre/Walk/Send/Teleport controls.
fn draw_footer(ui: &Ui, session: &mut Session, world: &NavWorld, status: &str) {
    let teleport = session.map_teleport_authorized();
    let spacing = ui.clone_style().item_spacing()[0];
    session
        .walk_send
        .sync_walk_label(session.fleet_model.marks());
    let walk_label = session.walk_send.walk_label();
    let cluster = footer_cluster_w(ui, walk_label, teleport, spacing);
    let global_danger = session.walk_permissions.globals().allow_danger_zones();
    let route_control_w = if global_danger {
        button_w(ui, GLOBAL_DANGER_WARNING)
    } else {
        checkbox_w(ui, DANGER_THIS_WALK_LABEL)
    };
    let controls = route_control_w + spacing + cluster;
    let status_text = format_walkto_status(
        walkto_selection_caption(session.map_model.pending(), teleport),
        status,
    );
    let status_max = (ui.content_region_avail()[0] - controls - spacing).max(0.0);
    ui.text_disabled(ellipsize_to_width(ui, &status_text, status_max));
    let x = right_align_x(ui.cursor_pos()[0], ui.content_region_avail()[0], controls);
    ui.same_line_with_pos(x);
    draw_danger_control(ui, session, global_danger);
    draw_action_buttons(ui, session, world, teleport);
}

/// Width of the right-aligned footer button cluster (Walk's label is dynamic).
fn footer_cluster_w(ui: &Ui, walk_label: &str, teleport: bool, spacing: f32) -> f32 {
    let labels = walkto_footer_labels(teleport);
    labels
        .iter()
        .map(|label| button_w(ui, if *label == "Walk" { walk_label } else { label }))
        .sum::<f32>()
        + spacing * (labels.len().saturating_sub(1) as f32)
}

/// The danger-zone control: a warning text when danger is global, else the
/// per-walk checkbox.
fn draw_danger_control(ui: &Ui, session: &mut Session, global_danger: bool) {
    if global_danger {
        ui.text_colored(ERROR, GLOBAL_DANGER_WARNING);
    } else {
        ui.checkbox(DANGER_THIS_WALK_LABEL, &mut session.route_through_zones);
        ui.set_item_tooltip(ROUTE_THROUGH_ZONES_TOOLTIP);
    }
}

/// The recentre/Walk/Send/Teleport button row.
fn draw_action_buttons(ui: &Ui, session: &mut Session, world: &NavWorld, teleport: bool) {
    ui.same_line();
    if ui.button("recentre") {
        recentre_map(session);
    }
    ui.same_line();
    let (can_walk, can_teleport) = walkto_actions_enabled(session.map_model.pending(), teleport);
    let group = session.walk_send.mode == crate::session::WalkSendMode::Group;
    let walk_ready = if group {
        can_walk && session.walk_send.checked_count(session.fleet_model.marks()) > 0
    } else {
        can_walk
    };
    let walk_label = session.walk_send.walk_label();
    {
        let _off = ui.begin_disabled_with_cond(!walk_ready);
        if ui.button(walk_label) && walk_ready {
            let ok = if group {
                session.confirm_picker_group_walk(world)
            } else {
                session.confirm_picker_walk(world)
            };
            if ok {
                session.walkto_open = false;
                view::mark_closed();
                session.map_model.close();
            }
        }
    }
    ui.same_line();
    if ui.button("Send") {
        session.refresh_walk_send();
        session.walk_send.open = true;
    }
    draw_walk_send_window(ui, session);
    if teleport {
        draw_teleport_button(ui, session, world, can_teleport);
    }
}

/// The Teleport button: disabled unless the action is authorized.
fn draw_teleport_button(ui: &Ui, session: &mut Session, world: &NavWorld, can_teleport: bool) {
    ui.same_line();
    let _off = ui.begin_disabled_with_cond(!can_teleport);
    if ui.button("Teleport") && can_teleport && session.confirm_picker_teleport(world) {
        session.walkto_open = false;
        view::mark_closed();
        session.map_model.close();
    }
}
