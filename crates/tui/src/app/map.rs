use crate::app::{PathAction, SessionAction, TerminalAction};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use frontend_core::command::MapCommand;

use frontend_core::walk_map::display_walk_name_into;
use frontend_core::OperatorCommand;
use nav_planner::map::poi::PoiKind;
use nav_planner::tile::Tile;

use crate::commands::Unavailable;
use crate::map::{Map, MapAction, ZOOMS};

use super::types::{
    parse_coordinate, AppAction, MapCatalogueStatus, Refusal, TuiApp, WalkSendMode, WalkSendState,
};

impl TuiApp {
    /// The map pane's keys: pan (arrows/hjkl), zoom (+/-), Enter selects /
    /// confirms a walk, Esc clears the selection.
    fn map_on_key(&mut self, key: KeyEvent) -> AppAction {
        let Some(world) = self.world.clone() else {
            return AppAction::Terminal(TerminalAction::None);
        };
        let mut map = Map::new(&world, &mut self.map, |_| {})
            .pois(&self.map_pois)
            .selected_poi(self.map_poi_sel);
        if let Some(here) = self.here {
            map = map.here(here);
        }
        if let Some(route) = &self.route {
            map = map.route(route);
        }
        let outcome = map.on_key(key);
        if key.code == KeyCode::Esc {
            self.map_model.clear_selection();
        }
        match outcome {
            MapAction::Walk(tile) => AppAction::Map(crate::app::MapAction::ArmWalk(tile)),
            MapAction::Moved | MapAction::Ignored => AppAction::Terminal(TerminalAction::None),
        }
    }

    /// An open search with an empty query lists the shared WalkTo town list
    /// (the catalogue's place labels); any text searches the catalogue.
    pub(crate) fn update_map_search(&mut self) {
        if let Some(catalogue) = self.map_catalogue.clone() {
            if self.map_search.is_empty() {
                self.map_search_index.clear();
                self.map_search_results.clear();
                if self.map_search_open {
                    self.map_search_results
                        .extend(catalogue.towns().map(|town| town.index()));
                }
            } else if self
                .map_search_index
                .update(&catalogue, &self.map_search)
                .is_ok()
            {
                self.map_search_results = self.map_search_index.results().to_vec();
            }
        } else {
            let needle = self.map_search.to_ascii_lowercase();
            search_pois(self, &needle);
        }
        self.map_search_sel = self
            .map_search_sel
            .min(self.map_search_results.len().saturating_sub(1));
    }

    pub(crate) fn search_hit_label(&self, index: usize) -> Option<String> {
        fn kind_glyph(kind: PoiKind) -> &'static str {
            match kind {
                PoiKind::Bank => "B",
                PoiKind::Transport => "T",
                PoiKind::Teleport => "X",
                _ => "·",
            }
        }
        if let Some(catalogue) = &self.map_catalogue {
            let entry = catalogue.entry(index)?;
            let anchor = entry.anchor();
            return Some(format!(
                "{} {} ({},{},{})",
                kind_glyph(entry.kind()),
                entry.display_name(),
                anchor.x,
                anchor.z,
                anchor.level
            ));
        }
        let poi = self.map_pois.get(index)?;
        let mut name = String::with_capacity(poi.name.as_str().len());
        display_walk_name_into(poi.name.as_str(), &mut name);
        Some(format!(
            "{} {} ({},{},{})",
            kind_glyph(poi.kind),
            name,
            poi.display.x as i32,
            poi.display.z as i32,
            poi.effective_plane
        ))
    }

    fn jump_to_poi(&mut self, index: usize) {
        let (bx, bz) = self
            .here
            .map(|h| (h.x, h.z))
            .unwrap_or(crate::map::DEFAULT_CENTRE);
        if let Some(catalogue) = self.map_catalogue.clone() {
            if self.map_model.select_poi(&catalogue, index).is_ok() {
                if let Some(entry) = catalogue.entry(index) {
                    let anchor = entry.anchor();
                    self.map.pan = (anchor.x - bx, anchor.z - bz);
                    if (0..4).contains(&anchor.level) {
                        self.map.plane = anchor.level as u8;
                    }
                    self.map.selection = Some(anchor);
                    self.map_poi_sel = Some(index);
                    self.error = None;
                }
            }
            return;
        }
        let Some(poi) = self.map_pois.get(index) else {
            return;
        };
        self.map.pan = (
            poi.display.x.floor() as i32 - bx,
            poi.display.z.floor() as i32 - bz,
        );
        self.map.plane = poi.effective_plane;
        self.map.selection = None;
        self.map_model.clear_selection();
        self.map_poi_sel = Some(index);
    }

    pub(crate) fn map_search_on_key(&mut self, key: KeyEvent) -> AppAction {
        match key.code {
            KeyCode::Esc => close_map_search(self),
            KeyCode::Backspace => {
                self.map_search.pop();
                self.update_map_search();
            }
            KeyCode::Up | KeyCode::Down => search_nav_key(self, key),
            KeyCode::Char('p') | KeyCode::Char('n')
                if key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                search_nav_key(self, key);
            }
            KeyCode::Enter => confirm_map_search(self),
            KeyCode::Char(c) if !c.is_control() && self.map_search.len() < 256 => {
                self.map_search.push(c);
                self.update_map_search();
            }
            _ => {}
        }
        AppAction::Terminal(TerminalAction::None)
    }

    pub(crate) fn select_requested(&mut self, requested: Tile) {
        self.map.selection = Some(requested);
        if (0..4).contains(&requested.level) {
            self.map.plane = requested.level as u8;
        }
        if let Some(world) = self.world.clone() {
            self.map_model.select_tile(&world, requested);
        }
        self.error = None;
    }

    /// Enter confirms only an existing pending selection. With none, it selects
    /// the view-centre tile through the shared model and does not dispatch.
    pub(crate) fn map_enter(&mut self) -> AppAction {
        if let Some(pending) = self.map_model.pending() {
            if self.walk_send.mode == WalkSendMode::Group {
                let reason = Unavailable::NoCheckedBots;
                if reason.missing(self) {
                    return AppAction::Session(SessionAction::Refused(Refusal {
                        command: Some(OperatorCommand::Map(MapCommand::GroupWalk)),
                        bot: None,
                        reason: reason.text().into(),
                        need: reason.need(),
                    }));
                }
                return AppAction::Paths(PathAction::MapWalkGroup);
            }
            return AppAction::Map(crate::app::MapAction::ArmWalk(pending.requested()));
        }
        self.select_view_centre();
        AppAction::Terminal(TerminalAction::None)
    }

    fn select_view_centre(&mut self) {
        let Some(world) = self.world.clone() else {
            return;
        };
        let (bx, bz) = self
            .here
            .map(|h| (h.x, h.z))
            .unwrap_or(crate::map::DEFAULT_CENTRE);
        let requested = Tile {
            x: bx + self.map.pan.0,
            z: bz + self.map.pan.1,
            level: i32::from(self.map.plane),
        };
        if !(0..4).contains(&requested.level) {
            return;
        }
        self.map.selection = Some(requested);
        self.map_model.select_tile(&world, requested);
        self.error = None;
    }

    /// Host confirm consumes the pending selection; drop the leftover crosshair
    /// so a later Enter cannot radius-snap the old anchor in the same press.
    pub(crate) fn clear_consumed_map_selection(&mut self) {
        self.map.selection = None;
        self.map_poi_sel = None;
    }

    pub(crate) fn set_map_plane(&mut self, plane: u8) {
        let plane = plane.min(3);
        self.map.plane = plane;
        self.map.selection = None;
        self.map_poi_sel = None;
        let _ = self.map_model.set_plane(plane);
        self.map_model.clear_selection();
    }

    pub(crate) fn recenter_map(&mut self) {
        self.map.pan = (0, 0);
        self.map.selection = None;
        self.map_poi_sel = None;
        let observed = self
            .here
            .filter(|h| (0..4).contains(&h.level))
            .map(|h| Tile {
                x: h.x,
                z: h.z,
                level: h.level,
            });
        self.map_model.recenter(observed);
        self.map.plane = self.map_model.plane();
    }

    /// Flip the map's special-areas overlay. Saving the choice (shared with
    /// the panel) is the `SetNavPreference` the returned action submits.
    pub(crate) fn toggle_map_wilderness(&mut self) -> AppAction {
        self.map.layers.wilderness = !self.map.layers.wilderness;
        AppAction::Map(crate::app::MapAction::MapWilderness(
            self.map.layers.wilderness,
        ))
    }

    pub(crate) fn map_open(&mut self) -> AppAction {
        self.map_active = true;
        self.map_route_through_zones = false;
        if self.map_catalogue_status == MapCatalogueStatus::Inactive {
            self.map_catalogue_status = MapCatalogueStatus::Unavailable;
            self.map_coverage =
                "coverage: catalogue unavailable: cache demand manager is not bound; terrain imagery unavailable"
                    .into();
        }
        AppAction::Map(crate::app::MapAction::MapOpen)
    }

    pub(crate) fn map_close(&mut self) -> AppAction {
        self.map_active = false;
        self.map_route_through_zones = false;
        self.map_search_open = false;
        self.map_search.clear();
        self.map_search_results.clear();
        self.map.selection = None;
        self.map_model.close();
        self.map_poi_sel = None;
        self.map_pois.clear();
        self.map_catalogue = None;
        self.map_search_index.clear();
        self.map_observed.clear();
        self.walk_send = WalkSendState::default();
        self.map_catalogue_status = MapCatalogueStatus::Inactive;
        self.map_coverage = "coverage: unavailable until Map is opened".into();
        AppAction::Map(crate::app::MapAction::MapClose)
    }

    /// Whether an animated radar (the Map pane's or the Large minimap) was
    /// painted by the last draw. A hidden scope has an empty rect, so it
    /// costs nothing: no polling and no actor copy. A missing collision
    /// world has no scope either.
    pub fn radar_visible(&self) -> bool {
        self.world.is_some() && (self.map_radar_visible() || self.minimap_visible())
    }

    /// The radar of the Map pane (or the View pane hosting it) is on screen.
    pub fn map_radar_visible(&self) -> bool {
        self.world.is_some() && !self.radar.scope.is_empty()
    }

    /// The Large minimap is on screen.
    pub fn minimap_visible(&self) -> bool {
        self.world.is_some() && !self.minimap_radar.scope.is_empty()
    }

    /// The Map tab's own keys (after the router tried the `MAP_KEYS`
    /// commands and Esc-to-leave): plane, diagnostic layers, the group
    /// toggle for the selected bot, one-shot zone crossing, Enter select/confirm, pan and zoom.
    pub(crate) fn map_pane_key(&mut self, key: KeyEvent) -> AppAction {
        if matches!(key.code, KeyCode::Char('v') | KeyCode::Char('V')) {
            self.map_mode = self.map_mode.next();
            return AppAction::Terminal(TerminalAction::None);
        }
        if matches!(key.code, KeyCode::Char(' ') | KeyCode::Enter) {
            return if key.code == KeyCode::Enter {
                self.map_enter()
            } else {
                self.toggle_walk_send_focused()
            };
        }
        if map_overlay_key(self, key.code) {
            return AppAction::Terminal(TerminalAction::None);
        }
        self.map_on_key(key)
    }

    /// Open the map search line (name or `x,z,plane`). It opens on the
    /// WalkTo town list until the first character is typed.
    pub(crate) fn open_map_search(&mut self) {
        self.map_search_open = true;
        self.map_search.clear();
        self.map_search_sel = 0;
        self.update_map_search();
    }

    /// A click on the map cells selects that tile through the shared map
    /// model; walking it stays a second, explicit action.
    pub(crate) fn map_click(&mut self, col: u16, row: u16) {
        let area = self.regions.map;
        let step = ZOOMS[self.map.zoom.min(ZOOMS.len() - 1)] as i32;
        let (bx, bz) = self
            .here
            .map(|h| (h.x, h.z))
            .unwrap_or(crate::map::DEFAULT_CENTRE);
        let centre = (bx + self.map.pan.0, bz + self.map.pan.1);
        let Some((x, z)) = crate::map::cell_tile(centre, step, area, col, row) else {
            return;
        };
        self.select_requested(Tile {
            x,
            z,
            level: i32::from(self.map.plane),
        });
    }

    /// Pan the map by whole zoom steps north (`rows > 0`) or south.
    pub(crate) fn map_pan_rows(&mut self, rows: i32) {
        let step = ZOOMS[self.map.zoom.min(ZOOMS.len() - 1)] as i32;
        self.map.pan.1 += rows * step;
    }
}

/// Without a catalogue, the query filters the plain POI names.
fn search_pois(app: &mut TuiApp, needle: &str) {
    app.map_search_results.clear();
    if needle.is_empty() {
        return;
    }
    app.map_search_results.extend(
        app.map_pois
            .iter()
            .enumerate()
            .filter(|(_, poi)| poi.name.as_str().to_ascii_lowercase().contains(needle))
            .map(|(index, _)| index),
    );
}

fn close_map_search(app: &mut TuiApp) {
    app.map_search_open = false;
    app.map_search.clear();
    app.map_search_results.clear();
    app.map_search_sel = 0;
}

fn search_sel_up(app: &mut TuiApp) {
    app.map_search_sel = app.map_search_sel.saturating_sub(1);
}

fn search_sel_down(app: &mut TuiApp) {
    if app.map_search_sel + 1 < app.map_search_results.len() {
        app.map_search_sel += 1;
    }
}

fn confirm_map_search(app: &mut TuiApp) {
    if let Some(&index) = app.map_search_results.get(app.map_search_sel) {
        app.jump_to_poi(index);
    } else if let Some(tile) = parse_coordinate(&app.map_search) {
        app.select_requested(tile);
    }
    app.map_search_open = false;
    if app.map_search.is_empty() {
        app.map_search_results.clear();
    }
}

/// The Map pane's diagnostic and plane keys; `true` when the key was one
/// of them (the caller then skips [`TuiApp::map_on_key`]).
fn map_overlay_key(app: &mut TuiApp, code: KeyCode) -> bool {
    match code {
        KeyCode::PageUp => app.set_map_plane(app.map.plane.saturating_add(1)),
        KeyCode::PageDown => app.set_map_plane(app.map.plane.saturating_sub(1)),
        KeyCode::Char(level @ '0'..='3') => app.set_map_plane(level as u8 - b'0'),
        KeyCode::Char('d') | KeyCode::Char('c') | KeyCode::Char('r') => {
            map_layer_key(app, code);
        }
        KeyCode::Char('z') => toggle_zone_crossing(app),
        _ => return false,
    }
    true
}

/// The arrows and Ctrl+P/N move the search selection.
fn search_nav_key(app: &mut TuiApp, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if key.code == KeyCode::Down || (ctrl && key.code == KeyCode::Char('n')) {
        search_sel_down(app);
    } else {
        search_sel_up(app);
    }
}

fn map_layer_key(app: &mut TuiApp, code: KeyCode) {
    if code == KeyCode::Char('d') {
        app.map.layers.dots = !app.map.layers.dots;
    } else if code == KeyCode::Char('c') {
        app.map.layers.collision = !app.map.layers.collision;
    } else if code == KeyCode::Char('r') {
        app.map.layers.reach = !app.map.layers.reach;
    }
}

fn toggle_zone_crossing(app: &mut TuiApp) {
    app.refresh_walk_permissions();
    if app.walk_permissions.danger_this_walk(true) {
        app.map_route_through_zones = !app.map_route_through_zones;
    }
}
