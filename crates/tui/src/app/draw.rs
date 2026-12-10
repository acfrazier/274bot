use std::sync::Arc;

use api::snapshot::WorldTile;
use nav_planner::world::NavWorld;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph, Widget, Wrap};
use ratatui::Frame;

use frontend_core::scripts::{LoadoutForm, Loadouts};
use frontend_core::walk_map::{walk_towns_unavailable, WALK_TOWNS_TITLE};

use crate::loadouts::LoadoutsPane;
use crate::map::Map;
use crate::script_params::ParamsPane;
#[cfg(feature = "js")]
use crate::script_shape::rs2b0t_root_has_index;
use crate::servers::ServersPane;
use crate::status::{StatusPane, WalkCell};
use crate::text::TextLines;
use crate::vector::radar::{view_centre, RadarView};

#[cfg(feature = "js")]
use super::types::CatalogEntry;
use super::types::{MapMode, TuiApp, WalkSendMode};

impl TuiApp {
    /// Render the loadouts popup overlay (call after [`Self::draw`]).
    pub fn draw_loadouts_overlay(&mut self, frame: &mut Frame<'_>, form: &LoadoutForm) {
        if !self.loadouts_state.open {
            return;
        }
        self.loadouts_state.initialize_if_needed(form);
        frame.render_widget(
            LoadoutsPane {
                form,
                state: &self.loadouts_state,
            },
            frame.area(),
        );
    }

    /// Render the servers popup overlay (call after [`Self::draw`]).
    pub fn draw_servers_overlay(&mut self, frame: &mut Frame<'_>, overlay: ServersOverlay<'_>) {
        if !self.servers_state.open {
            return;
        }
        frame.render_widget(
            ServersPane {
                roster: overlay.roster,
                available_presets: overlay.available_presets,
                pending: overlay.pending,
                status: overlay.status,
                error: overlay.error,
                state: &self.servers_state,
            },
            frame.area(),
        );
    }

    /// Render the params popup overlay (call after [`Self::draw`]).
    pub fn draw_params_overlay(
        &mut self,
        frame: &mut Frame<'_>,
        loadouts: &Loadouts,
        game_data: Option<&api::game_data::SelectedGameData>,
    ) {
        self.refresh_walk_permissions();
        if !self.params_state.open || self.params_card().is_none() {
            return;
        }
        self.params_state.walk_permissions = self.walk_permissions;
        let mut read_only = |_: &str, _: serde_json::Value, _: Option<serde_json::Value>| Ok(());
        let pane = ParamsPane {
            schema: self.params_schema.as_ref(),
            bag: &mut self.params_bag,
            commit: &mut read_only,
            loadouts,
            game_data,
            state: &mut self.params_state,
        };
        frame.render_widget(pane, frame.area());
    }

    /// Search and pending-selection feedback for full-body radar, which
    /// hides the normal Map status/legend block but must not hide input.
    fn radar_info_lines(&self) -> Vec<Line<'static>> {
        let mut info = Vec::new();
        if let Some(selected) = self.map.selection {
            info.push(Line::from(format!(
                "selected: {},{},{}",
                selected.x, selected.z, selected.level
            )));
        }
        if self.map_search_open {
            info.push(Line::from(search_status_line(self)));
        } else if !self.map_search_results.is_empty() {
            if let Some(line) = poi_preview(self) {
                info.push(line);
            }
        }
        info
    }

    pub(crate) fn draw_map(&mut self, frame: &mut Frame<'_>, area: Rect) {
        if !self.map_active {
            draw_map_inactive(frame, area);
            return;
        }
        self.refresh_walk_permissions();
        self.sync_walk_label();
        let full = self.map_mode == MapMode::RadarFull;
        let block = Block::default()
            .borders(Borders::ALL)
            .title(map_title(self));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let (map_area, button_area, info_area, radar_info) = map_layout(self, full, inner);
        self.regions.map = if self.map_mode.is_radar() {
            Rect::default()
        } else {
            map_area
        };
        if !full {
            self.draw_map_buttons(frame.buffer_mut(), button_area);
        }
        draw_map_body(self, frame, map_area);
        if full {
            if !radar_info.is_empty() {
                render_info(frame, info_area, radar_info);
            }
            return;
        }
        render_info(frame, info_area, map_info_lines(self));
    }

    /// The map's body alone (cells or radar) in the View pane; its controls
    /// are in the Inspector tab ([`Self::draw_map_controls`]).
    pub(crate) fn draw_map_view(&mut self, frame: &mut Frame<'_>, area: Rect) {
        self.refresh_walk_permissions();
        self.sync_walk_label();
        let block = Block::default()
            .borders(Borders::ALL)
            .title(map_title(self));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        self.regions.map = if self.map_mode.is_radar() {
            Rect::default()
        } else {
            inner
        };
        draw_map_body(self, frame, inner);
    }

    pub(crate) fn draw_status(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let walk = WalkCell(self.walk_dest.map(|t| (t.x, t.z, t.level)));
        let mem = frontend_core::MemoryNotice::status_text(self.settings.lowmem(), self.memory);
        let note = self.memory.filter(|n| n.differs()).map(|n| n.notice_text());
        let reason = StatusPane::new(self.focused_detail(), walk, &mem).reason_hit(area);
        self.regions.reasons.extend(reason);
        let mut target = std::mem::take(&mut self.frame_text.target);
        target.clear();
        self.write_target_lines(&mut target);
        let mut text = std::mem::take(&mut self.frame_text.status);
        let mut bots = std::mem::take(&mut self.frame_text.bots);
        StatusPane::new(self.focused_detail(), walk, &mem)
            .target(&target)
            .mem_notice(note)
            .resources(&self.resources, bots.of(&self.resources))
            .notice(self.background_notice.as_deref())
            .render(area, frame.buffer_mut(), &mut text);
        self.frame_text.status = text;
        self.frame_text.target = target;
        self.frame_text.bots = bots;
    }

    /// inv / stats / locs pane: the focused snapshot's inventory (a grid of
    /// vector thumbnails when the item models are available and the layout is
    /// not simple, else the item-name line), used skill rows, and nearest
    /// named locs (name + Chebyshev).
    pub(crate) fn draw_inv_locs(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let inner = crate::text::bordered(frame.buffer_mut(), area, "inv/stats/locs");
        let mut text = std::mem::take(&mut self.frame_text.inv);
        text.lines.clear();
        let mut text_area = inner;
        match self.paint_inventory_grid(frame.buffer_mut(), inner) {
            Some(rows) => {
                text_area = Rect::new(inner.x, inner.y + rows, inner.width, inner.height - rows);
            }
            None => inv_line(self, &mut text.lines),
        }
        stats_line(self, &mut text.lines);
        locs_line(self, &mut text.lines);
        text.render(text_area, frame.buffer_mut());
        self.frame_text.inv = text;
    }

    /// Whether the inventory is drawn as vector thumbnails when it can be:
    /// the full layout, with something in the inventory.
    pub(crate) fn vector_inventory_wanted(&self) -> bool {
        !self.look.simple_mode && !self.inv_objs.is_empty()
    }

    /// Rows the Bot tab's inventory pane wants in `width` cells: the grid
    /// plus the stats and locs lines and the border, or `0` for the text
    /// layout.
    pub(crate) fn inventory_pane_rows(&self, width: u16) -> u16 {
        if !self.vector_inventory_wanted() {
            return 0;
        }
        let grid =
            crate::vector::inventory::rows_needed(width.saturating_sub(2), self.inv_objs.len());
        if grid == 0 {
            0
        } else {
            grid + 2 + 2
        }
    }

    /// Draw the inventory grid into `inner`; the rows used, or `None` when
    /// the text line is to be shown instead.
    fn paint_inventory_grid(
        &mut self,
        buf: &mut ratatui::buffer::Buffer,
        inner: Rect,
    ) -> Option<u16> {
        if !self.vector_inventory_wanted()
            || crate::vector::inventory::slots_across(inner.width).is_none()
        {
            return None;
        }
        let source = self.wire_source()?;
        let slots = self
            .inv_objs
            .iter()
            .zip(&self.inv_items)
            .map(|(&(obj, count), (name, _))| crate::vector::inventory::Slot { obj, count, name });
        let style = crate::vector::inventory::GridStyle {
            ramp: crate::vector::ramp::Ramp::for_theme(
                self.look.theme,
                crate::theme::Depth::detect(),
            ),
            glyphs: self.scene.glyphs,
        };
        let mut feed = crate::vector::scene::models::ModelFeed {
            cache: &mut self.wires,
            source: &*source,
        };
        self.inventory_grid
            .paint(buf, inner, slots, style, &mut feed)
    }

    pub(crate) fn draw_script(&mut self, frame: &mut Frame<'_>, area: Rect) {
        #[cfg(feature = "js")]
        if self.script_failures_open {
            draw_script_failures(self, frame, area);
            return;
        }
        #[cfg(any(feature = "js", feature = "luau"))]
        if self.script_load_open {
            draw_script_load(self, frame, area);
            return;
        }
        #[cfg(feature = "js")]
        if self.rs2b0t_catalog_open {
            draw_script_catalog(self, frame, area);
            return;
        }
        let reason = self.script_pane().reason_hit(area);
        self.regions.reasons.extend(reason);
        if self.script_browse_open {
            self.browse_scroll = self.script_pane().browse_scroll_for(area);
        }
        let pane = self.script_pane();
        frame.render_widget(pane, area);
    }
}

/// The closed-map placeholder: the pane exists, the catalogue does not
/// demand terrain until F6 opens it.
pub(crate) fn draw_map_inactive(frame: &mut Frame<'_>, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title("Map (F6 opens it; no catalogue demand until then)");
    frame.render_widget(block, area);
}

pub(crate) fn render_info(frame: &mut Frame<'_>, area: Rect, lines: Vec<Line<'static>>) {
    Paragraph::new(lines)
        .wrap(Wrap { trim: true })
        .render(area, frame.buffer_mut());
}

/// The roster data the servers overlay renders, grouped so
/// [`TuiApp::draw_servers_overlay`] stays within its argument budget.
pub struct ServersOverlay<'a> {
    pub roster: Option<&'a frontend_core::server_roster::ServerRoster>,
    pub available_presets: &'a [frontend_core::server_roster::LaunchProfile],
    pub pending: bool,
    pub status: Option<&'a str>,
    pub error: Option<&'a str>,
}

fn map_title(app: &TuiApp) -> String {
    let mode_label = match app.map_mode {
        MapMode::Cells => "cells",
        MapMode::Radar => "radar",
        MapMode::RadarFull => "radar full",
    };
    format!(
        "Map · plane {} · {:?} · {} · {} · arrows/hjkl pan · +/- zoom",
        app.map.plane,
        app.map_catalogue_status,
        app.walk_send.walk_label(),
        mode_label
    )
}

/// The pane split for the current mode: map body, button row, info rows,
/// and the full-body radar's own info lines.
fn map_layout(app: &TuiApp, full: bool, inner: Rect) -> (Rect, Rect, Rect, Vec<Line<'static>>) {
    let radar_info = if full {
        app.radar_info_lines()
    } else {
        Vec::new()
    };
    let full_info_h = if full {
        (radar_info.len() as u16)
            .min(6)
            .min(inner.height.saturating_sub(1))
    } else {
        0
    };
    if full {
        if full_info_h > 0 {
            let [map_area, info_area] =
                Layout::vertical([Constraint::Min(1), Constraint::Length(full_info_h)])
                    .areas(inner);
            return (map_area, Rect::default(), info_area, radar_info);
        }
        return (inner, Rect::default(), Rect::default(), radar_info);
    }
    let [map_area, button_area, info_area] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(inner.height.min(1)),
        Constraint::Length(inner.height.saturating_sub(2).min(9)),
    ])
    .areas(inner);
    (map_area, button_area, info_area, radar_info)
}

fn draw_map_body(app: &mut TuiApp, frame: &mut Frame<'_>, map_area: Rect) {
    if app.map_mode.is_radar() {
        draw_radar(app, frame, map_area);
        return;
    }
    let Some(world) = app.world.clone() else {
        Paragraph::new("collision unavailable (nav pack not loaded)")
            .render(map_area, frame.buffer_mut());
        return;
    };
    draw_cells(app, frame, map_area, world);
}

fn draw_radar(app: &mut TuiApp, frame: &mut Frame<'_>, map_area: Rect) {
    app.radar.scope = Rect::default();
    let block = Block::default().borders(Borders::ALL).title("radar");
    let scope = block.inner(map_area);
    frame.render_widget(block, map_area);
    let Some(world) = app.world.clone() else {
        Paragraph::new("collision unavailable (nav pack not loaded)")
            .render(scope, frame.buffer_mut());
        return;
    };
    let level = i32::from(app.map.plane);
    let mut centre = view_centre(app.here, app.map.pan);
    centre.level = level;
    let selection = app.map.selection.map(|tile| WorldTile {
        x: tile.x,
        z: tile.z,
        level: tile.level,
    });
    app.radar.scope = scope;
    app.radar.paint(
        frame.buffer_mut(),
        scope,
        &world,
        RadarView {
            here: app.here,
            route: app.route.as_deref(),
            centre,
            selection,
            zoom: app.map.zoom,
        },
    );
}

fn draw_cells(app: &mut TuiApp, frame: &mut Frame<'_>, map_area: Rect, world: Arc<NavWorld>) {
    let catalogue = app.map_catalogue.clone();
    let observed = app.observed_marks();
    let mut map = Map::new(&world, &mut app.map, |_| {})
        .reach(app.map_reach.as_deref())
        .selected_poi(app.map_poi_sel)
        .observed(&observed);
    map = if let Some(catalogue) = catalogue.as_ref() {
        map.catalogue(catalogue)
    } else {
        map.pois(&app.map_pois)
    };
    if let Some(here) = app.here {
        map = map.here(here);
    }
    if let Some(route) = &app.route {
        map = map.route(route);
    }
    frame.render_widget(map, map_area);
}

fn send_label(app: &TuiApp) -> String {
    match app.walk_send.mode {
        WalkSendMode::Focused => "Send: Focused".to_string(),
        WalkSendMode::Group => {
            let rows = app
                .walk_send
                .rows
                .iter()
                .map(|row| {
                    let mark = if row.checked(app.fleet_model.marks()) {
                        "*"
                    } else {
                        " "
                    };
                    if row.status.is_eligible() {
                        format!("{mark}{}", row.name())
                    } else if let Some(reason) = row.status.exclusion() {
                        format!("{mark}{} ({})", row.name(), reason.as_str())
                    } else {
                        format!("{mark}{}", row.name())
                    }
                })
                .collect::<Vec<_>>()
                .join("  ");
            format!("Send: Group  {}  {rows}", app.walk_send.walk_label())
        }
    }
}

fn map_danger_lines(app: &TuiApp, send: &str) -> Vec<Line<'static>> {
    let crossing = app.walk_permissions.danger_this_walk(true);
    let zones = if crossing {
        Line::from(format!(
            "{send} · {}: {}",
            frontend_core::DANGER_THIS_WALK_LABEL,
            if app.map_route_through_zones {
                "crossing (z)"
            } else {
                "avoided"
            }
        ))
    } else {
        Line::styled(
            format!("{send} · {}", frontend_core::GLOBAL_DANGER_WARNING),
            Style::default().fg(Color::Red),
        )
    };
    let hint = if crossing {
        Line::from(format!(
            "z: {} allows routes past monsters that may kill your bot.",
            frontend_core::DANGER_THIS_WALK_LABEL
        ))
    } else {
        Line::styled(
            frontend_core::GLOBAL_DANGER_WARNING,
            Style::default().fg(Color::Red),
        )
    };
    vec![zones, hint]
}

fn legend_line(app: &TuiApp, poi_count: usize) -> Line<'static> {
    Line::from(format!(
        "legend: @ * + shade B T X N #  POIs:{} obs:{} {} · w wilderness:{}",
        poi_count,
        app.map_observed.len(),
        if app.route.is_some() { "route" } else { "none" },
        if app.map.layers.wilderness {
            "on"
        } else {
            "off"
        }
    ))
}

fn observed_line(app: &TuiApp) -> Line<'static> {
    let rows = app
        .map_observed
        .iter()
        .take(2)
        .map(|obs| {
            format!(
                "N {:?} ({},{},{})",
                obs.kind(),
                obs.tile().x,
                obs.tile().z,
                obs.tile().level
            )
        })
        .collect::<Vec<_>>()
        .join("  ");
    Line::from(format!("observed: {rows}"))
}

pub(crate) fn map_info_lines(app: &TuiApp) -> Vec<Line<'static>> {
    let poi_count = app
        .map_catalogue
        .as_ref()
        .map(|catalogue| catalogue.entries().len())
        .unwrap_or(app.map_pois.len());
    let send = send_label(app);
    let mut info = map_danger_lines(app, &send);
    info.push(Line::from(if let Some(err) = &app.error {
        format!("status: {}", frontend_core::notice_line(err))
    } else {
        format!(
            "status: {:?}  {}",
            app.map_catalogue_status, app.map_coverage
        )
    }));
    info.push(legend_line(app, poi_count));
    if app.map_search_open {
        info.push(Line::from(search_status_line(app)));
    } else if !app.map_search_results.is_empty() {
        if let Some(line) = poi_preview(app) {
            info.push(line);
        }
    } else if !app.map_observed.is_empty() {
        info.push(observed_line(app));
    }
    info
}

/// The open map search line: the query, the highlighted hit, or the
/// WalkTo town list with its availability reason.
fn search_status_line(app: &TuiApp) -> String {
    let mut line = format!("/{}", app.map_search);
    if app.map_search.is_empty() {
        line.push_str("  ");
        line.push_str(WALK_TOWNS_TITLE);
    }
    if let Some(row) = app
        .map_search_results
        .get(app.map_search_sel)
        .and_then(|&index| app.search_hit_label(index))
    {
        line.push_str(&format!(
            "  > {row}  {}/{}",
            app.map_search_sel + 1,
            app.map_search_results.len()
        ));
    } else if app.map_search.is_empty() {
        if let Some(reason) = walk_towns_unavailable(app.map_catalogue.as_deref()) {
            line.push_str(": ");
            line.push_str(reason);
        }
    }
    line
}

/// The first two search hits as one `POI:` preview line; `None` when
/// nothing labelled is in the results.
fn poi_preview(app: &TuiApp) -> Option<Line<'static>> {
    let rows = app
        .map_search_results
        .iter()
        .take(2)
        .filter_map(|&index| app.search_hit_label(index))
        .collect::<Vec<_>>()
        .join("  ");
    (!rows.is_empty()).then(|| Line::from(format!("POI: {rows}")))
}

/// The first four items (`name xN` for a stack) and how many more.
fn inv_line(app: &TuiApp, out: &mut TextLines) {
    struct Items<'a>(&'a [(String, i32)]);
    impl std::fmt::Display for Items<'_> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            for (index, (name, count)) in self.0.iter().take(4).enumerate() {
                let sep = if index > 0 { ", " } else { "" };
                if *count > 1 {
                    write!(f, "{sep}{name} x{count}")?;
                } else {
                    write!(f, "{sep}{name}")?;
                }
            }
            let more = self.0.len().saturating_sub(4);
            if more > 0 {
                write!(f, "  +{more} more")?;
            }
            Ok(())
        }
    }
    if app.inv_items.is_empty() {
        out.line(format_args!("inv: —"));
    } else {
        out.line(format_args!("inv: {}", Items(&app.inv_items)));
    }
}

/// The first six used skills, `name level` each.
fn stats_line(app: &TuiApp, out: &mut TextLines) {
    struct Stats<'a>(&'a [(String, i32)]);
    impl std::fmt::Display for Stats<'_> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            for (index, (name, level)) in self.0.iter().take(6).enumerate() {
                let sep = if index > 0 { "  " } else { "" };
                write!(f, "{sep}{name} {level}")?;
            }
            Ok(())
        }
    }
    if !app.stats_rows.is_empty() {
        out.line(format_args!("stats: {}", Stats(&app.stats_rows)));
    }
}

/// The three nearest named locs, `name (distance)` each.
fn locs_line(app: &TuiApp, out: &mut TextLines) {
    struct Locs<'a>(&'a [(i32, String)]);
    impl std::fmt::Display for Locs<'_> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            for (index, (distance, name)) in self.0.iter().take(3).enumerate() {
                let sep = if index > 0 { "  " } else { "" };
                write!(f, "{sep}{name} ({distance})")?;
            }
            Ok(())
        }
    }
    if app.locs_near.is_empty() {
        out.line(format_args!("locs: —"));
    } else {
        out.line(format_args!("locs: {}", Locs(&app.locs_near)));
    }
}

#[cfg(feature = "js")]
fn draw_script_failures(app: &TuiApp, frame: &mut Frame<'_>, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title("script — load failures");
    let inner = block.inner(area);
    block.render(area, frame.buffer_mut());
    crate::script_failures::render(
        frame.buffer_mut(),
        inner,
        &app.script_failures,
        app.failure_sel,
        app.failure_scroll,
    );
}

#[cfg(any(feature = "js", feature = "luau"))]
fn draw_script_load(app: &mut TuiApp, frame: &mut Frame<'_>, area: Rect) {
    let block = Block::default().borders(Borders::ALL).title("load script");
    let inner = block.inner(area);
    block.render(area, frame.buffer_mut());
    let luau_enabled = cfg!(feature = "luau") && app.luau_setting.enabled();
    let header = Rect::new(inner.x, inner.y, inner.width, inner.height.min(2));
    Paragraph::new(vec![
        Line::from(load_help(luau_enabled)),
        Line::from(app.script_load_dir.to_string_lossy().to_string()),
    ])
    .render(header, frame.buffer_mut());
    let rows = TuiApp::load_rows(&app.load_entries());
    let list = Rect::new(
        inner.x,
        inner.y + header.height,
        inner.width,
        inner.height - header.height,
    );
    app.load_list
        .draw(&rows, list, frame.buffer_mut(), &mut app.regions.picker);
}

#[cfg(any(feature = "js", feature = "luau"))]
fn load_help(luau_enabled: bool) -> &'static str {
    match (cfg!(feature = "js"), luau_enabled) {
        (true, true) => "Choose a .ts, .js or .luau bot file (out-of-tree):",
        (true, false) => "Choose a .ts or .js bot file (out-of-tree):",
        (false, true) => "Choose a .luau bot file (out-of-tree):",
        (false, false) => "Choose a bot file (out-of-tree):",
    }
}

/// The catalog popup's status rows under the folder line: the import
/// running, why the last one failed, or whether the index is here.
#[cfg(feature = "js")]
fn catalog_status_rows(app: &TuiApp, width: usize) -> Vec<String> {
    use super::types::CatalogImport;
    match &app.catalog_import {
        CatalogImport::Importing(root) => {
            let known = &app.catalog_known;
            let new = app
                .script_cards
                .iter()
                .filter(|card| !known.contains(card.identity()))
                .count();
            vec![
                format!("Importing rs2b0t catalog from {}", root.display()),
                format!("{new} new cards so far · Esc hides this, the import continues"),
            ]
        }
        CatalogImport::Choosing => {
            if let Some(reason) = &app.catalog_error {
                let mut rows =
                    crate::text::wrap_cells(&format!("Import failed: {reason}"), "", "  ", width);
                rows.truncate(3);
                return rows;
            }
            vec![if rs2b0t_root_has_index(&app.rs2b0t_catalog_dir) {
                "catalog index found".to_owned()
            } else {
                "no src/bot/scripts/index.ts here".to_owned()
            }]
        }
    }
}

/// What the catalog row under the cursor does.
#[cfg(feature = "js")]
fn catalog_row_note(app: &TuiApp, entry: Option<&CatalogEntry>) -> String {
    match entry {
        Some(CatalogEntry::UseFolder) => "Import the catalog from this folder.".to_owned(),
        Some(CatalogEntry::Up) => match app.rs2b0t_catalog_dir.parent() {
            Some(parent) => format!("Go up to {}", parent.display()),
            None => "This is the top folder.".to_owned(),
        },
        Some(CatalogEntry::Subdir(name)) => {
            format!("Open {}", app.rs2b0t_catalog_dir.join(name).display())
        }
        Some(CatalogEntry::NotNow) => {
            "Skip the catalog; Browse offers [Import catalog…] later.".to_owned()
        }
        None => String::new(),
    }
}

#[cfg(feature = "js")]
fn draw_script_catalog(app: &mut TuiApp, frame: &mut Frame<'_>, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title("import rs2b0t catalog");
    let inner = block.inner(area);
    block.render(area, frame.buffer_mut());
    let mut header = vec![
        "Choose clone root (src/bot/scripts/index.ts):".to_owned(),
        app.rs2b0t_catalog_dir.to_string_lossy().to_string(),
    ];
    header.extend(catalog_status_rows(app, usize::from(inner.width)));
    let header_h = (header.len() as u16).min(inner.height);
    Paragraph::new(header.into_iter().map(Line::from).collect::<Vec<_>>()).render(
        Rect::new(inner.x, inner.y, inner.width, header_h),
        frame.buffer_mut(),
    );
    if app.catalog_importing() || inner.height <= header_h + 1 {
        return;
    }
    let entries = app.catalog_entries();
    let rows = TuiApp::catalog_rows(&entries);
    let list = Rect::new(
        inner.x,
        inner.y + header_h,
        inner.width,
        inner.height - header_h - 1,
    );
    app.catalog_list
        .draw(&rows, list, frame.buffer_mut(), &mut app.regions.picker);
    let note = catalog_row_note(app, entries.get(app.catalog_list.cursor));
    draw_picker_note(frame.buffer_mut(), inner, &note);
}

#[cfg(feature = "js")]
/// The dim line on the last row of a picker popup that says what the
/// cursor row does.
fn draw_picker_note(buf: &mut ratatui::buffer::Buffer, inner: Rect, note: &str) {
    let dim = Style::default().add_modifier(ratatui::style::Modifier::DIM);
    buf.set_stringn(
        inner.x,
        inner.y + inner.height - 1,
        note,
        usize::from(inner.width),
        dim,
    );
}
