//! Rendering for the TUI world map: the bounded visible-window walk over
//! the collision field, the optional wilderness tint, the remaining-route
//! polyline, POI glyphs and the observed/selection/here markers. Kept
//! apart from the widget's state and keyboard handling in [`super::Map`].

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::Widget;

use api::snapshot::WorldTile;
use nav_planner::map::poi::PoiKind;
use nav_planner::paint::remaining_path_tiles;
use nav_planner::tile::Tile;

use super::{Map, ZOOMS};

const WILDERNESS_BG: Color = Color::Rgb(72, 16, 72);

/// Glyphs for the semantic terminal map. Collision dots are deliberately
/// simple: terminal cells are navigation diagnostics, not terrain artwork.
const WALKABLE_GLYPH: &str = ".";
const BLOCKED_GLYPH: &str = "#";
const HERE_GLYPH: &str = "@";
const PATH_GLYPH: &str = "*";
const SELECTION_GLYPH: &str = "+";
const OBSERVED_GLYPH: &str = "N";

/// The bounded visible window for one render: the view centre, the zoom
/// step and the world-tile range that maps onto `area`.
struct ViewWindow {
    area: Rect,
    centre: WorldTile,
    step: i32,
    x_lo: i32,
    z_lo: i32,
    x_hi: i32,
    z_hi: i32,
}

impl<'a, F: FnMut(Tile)> Map<'a, F> {
    /// The visible window for `area`: only the bounded tile range inside
    /// the collision world is visited. At coarse zoom, collision mode uses
    /// explicit mixed cells rather than claiming “walkable if any underlying
    /// tile happened to overwrite the cell”.
    fn window(&self, area: Rect) -> ViewWindow {
        let step = ZOOMS[self.view.zoom.min(ZOOMS.len() - 1)] as i32;
        let centre = self.centre();
        let (w, h) = (area.width as i32, area.height as i32);
        let half_x = (w * step) / 2;
        let half_z = (h * step) / 2;
        let collision = &self.world.collision;
        ViewWindow {
            area,
            centre,
            step,
            x_lo: (centre.x - half_x - step).max(collision.origin.x),
            z_lo: (centre.z - half_z - step).max(collision.origin.z),
            x_hi: (centre.x + half_x + step).min(collision.origin.x + collision.width as i32),
            z_hi: (centre.z + half_z + step).min(collision.origin.z + collision.height as i32),
        }
    }

    fn paint_terrain(&self, buf: &mut Buffer, win: &ViewWindow) {
        for z in win.z_lo..win.z_hi {
            for x in win.x_lo..win.x_hi {
                let Some((col, row)) =
                    cell_of(x, z, (win.centre.x, win.centre.z), win.step, win.area)
                else {
                    continue;
                };
                let tile = WorldTile {
                    x,
                    z,
                    level: win.centre.level,
                };
                let walkable = self.world.collision.walkable(tile);
                let glyph = self.terrain_glyph(walkable, win.step);
                if self.view.layers.dots || self.view.layers.collision {
                    put(buf, win.area, col, row, glyph);
                }
                if self.view.layers.reach {
                    self.paint_reach(buf, win, (col, row), tile, walkable);
                }
            }
        }
    }

    fn terrain_glyph(&self, walkable: bool, step: i32) -> &'static str {
        if self.view.layers.collision && step > 1 {
            if walkable {
                WALKABLE_GLYPH
            } else {
                BLOCKED_GLYPH
            }
        } else if walkable {
            WALKABLE_GLYPH
        } else {
            " "
        }
    }

    fn paint_reach(
        &self,
        buf: &mut Buffer,
        win: &ViewWindow,
        cell: (usize, usize),
        tile: WorldTile,
        walkable: bool,
    ) {
        let Some(bits) = self.reach else {
            return;
        };
        if !walkable || nav_planner::paint::reached(bits, &self.world.collision, tile) {
            return;
        }
        let point = (win.area.x + cell.0 as u16, win.area.y + cell.1 as u16);
        buf[point].set_bg(Color::Rgb(64, 24, 24));
    }

    /// Paint area membership after the terrain field so one wilderness tile
    /// receives a background tint without replacing its diagnostic glyph.
    /// With step=1 this is exactly one tint per nav tile.
    fn paint_wilderness(&self, buf: &mut Buffer, win: &ViewWindow) {
        for z in win.z_lo..win.z_hi {
            for x in win.x_lo..win.x_hi {
                let tile = WorldTile {
                    x,
                    z,
                    level: win.centre.level,
                };
                if self.world.graph.wilderness.contains(tile) {
                    if let Some((col, row)) =
                        cell_of(x, z, (win.centre.x, win.centre.z), win.step, win.area)
                    {
                        tint(buf, win.area, col, row);
                    }
                }
            }
        }
    }

    fn paint_route(&self, buf: &mut Buffer, win: &ViewWindow) {
        let Some(route) = self
            .route
            .and_then(|route| nav_planner::producer::route_view(self.world, route).ok())
        else {
            return;
        };
        for pt in remaining_path_tiles(route, self.here) {
            if pt.tile.level != win.centre.level {
                continue;
            }
            if let Some((col, row)) = cell_of(
                pt.tile.x,
                pt.tile.z,
                (win.centre.x, win.centre.z),
                win.step,
                win.area,
            ) {
                put(buf, win.area, col, row, PATH_GLYPH);
            }
        }
    }

    /// Shared catalogue POIs are semantic glyphs, not a frozen destination
    /// list. Full names and provenance stay in the inspector/list pane.
    fn paint_pois(&self, buf: &mut Buffer, win: &ViewWindow) {
        if let Some(catalogue) = self.catalogue {
            for entry in catalogue.entries() {
                let anchor = entry.anchor();
                if anchor.level != i32::from(self.view.plane) {
                    continue;
                }
                let Some((col, row)) = cell_of(
                    anchor.x,
                    anchor.z,
                    (win.centre.x, win.centre.z),
                    win.step,
                    win.area,
                ) else {
                    continue;
                };
                let glyph = if self.selected_poi == Some(entry.index()) {
                    "*"
                } else {
                    poi_glyph(entry.kind())
                };
                put(buf, win.area, col, row, glyph);
            }
            return;
        }
        for (index, poi) in self.pois.iter().enumerate() {
            if poi.effective_plane != self.view.plane {
                continue;
            }
            let Some((col, row)) = cell_of(
                poi.display.x.floor() as i32,
                poi.display.z.floor() as i32,
                (win.centre.x, win.centre.z),
                win.step,
                win.area,
            ) else {
                continue;
            };
            let glyph = if self.selected_poi == Some(index) {
                "*"
            } else {
                poi_glyph(poi.kind)
            };
            put(buf, win.area, col, row, glyph);
        }
    }

    fn paint_marks(&self, buf: &mut Buffer, win: &ViewWindow) {
        for mark in self.observed {
            if mark.level == win.centre.level {
                self.put_at(buf, win, mark.x, mark.z, OBSERVED_GLYPH);
            }
        }
        if let Some(sel) = self.view.selection {
            if sel.level == win.centre.level {
                self.put_at(buf, win, sel.x, sel.z, SELECTION_GLYPH);
            }
        }
        if let Some(here) = self.here {
            if here.level == win.centre.level {
                self.put_at(buf, win, here.x, here.z, HERE_GLYPH);
            }
        }
    }

    fn put_at(&self, buf: &mut Buffer, win: &ViewWindow, x: i32, z: i32, glyph: &str) {
        if let Some((col, row)) = cell_of(x, z, (win.centre.x, win.centre.z), win.step, win.area) {
            put(buf, win.area, col, row, glyph);
        }
    }
}

impl<'a, F: FnMut(Tile)> Widget for Map<'a, F> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let win = self.window(area);
        self.paint_terrain(buf, &win);
        if self.view.layers.reach && self.reach.is_none() {
            buf.set_stringn(
                area.x,
                area.y,
                "reach unavailable",
                area.width as usize,
                Style::default(),
            );
        }
        if self.view.layers.wilderness {
            self.paint_wilderness(buf, &win);
        }
        self.paint_route(buf, &win);
        self.paint_pois(buf, &win);
        self.paint_marks(buf, &win);
    }
}

/// The buffer cell (col, row) whose tile range contains world `(x, z)`;
/// `None` when the tile is outside the view. +x is east (right), +z is
/// north (up) — the same orientation as the headed picker.
fn cell_of(x: i32, z: i32, centre: (i32, i32), step: i32, area: Rect) -> Option<(usize, usize)> {
    let w = area.width as i32;
    let h = area.height as i32;
    let col = w / 2 + (x - centre.0) / step;
    let row = h / 2 - (z - centre.1) / step;
    if col < 0 || row < 0 || col >= w || row >= h {
        return None;
    }
    Some((col as usize, row as usize))
}

/// Write `glyph` into the buffer cell unless it is outside `area`.
fn put(buf: &mut Buffer, area: Rect, col: usize, row: usize, glyph: &str) {
    if col < area.width as usize && row < area.height as usize {
        buf[(area.x + col as u16, area.y + row as u16)].set_symbol(glyph);
    }
}

/// Tint one wilderness cell without changing its diagnostic glyph.
fn tint(buf: &mut Buffer, area: Rect, col: usize, row: usize) {
    if col < area.width as usize && row < area.height as usize {
        let point = (area.x + col as u16, area.y + row as u16);
        let style = buf[point]
            .style()
            .bg(WILDERNESS_BG)
            .add_modifier(Modifier::DIM | Modifier::REVERSED);
        buf[point].set_style(style);
    }
}

fn poi_glyph(kind: PoiKind) -> &'static str {
    match kind {
        PoiKind::Bank => "B",
        PoiKind::Transport => "T",
        PoiKind::Teleport => "X",
        _ => "·",
    }
}
