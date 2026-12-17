//! TUI world-map widget. Consumes the shared [`NavWorld`], the player's
//! tile, an optional routed [`Route`], the operator's [`MapView`] and
//! catalogue POIs; paints the walkable dot field, remaining-walk polyline,
//! here marker, POI glyphs and selection crosshair. Keyboard: arrows/hjkl
//! pan, `+`/`-` zoom, `/` search, Enter selects/arms through the shared map
//! model, and Esc clears or closes the map. The optional wilderness layer is
//! toggled from the command palette.

use frontend_core::nav_prefs::NavInterface;
mod render;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;

use api::snapshot::WorldTile;
use frontend_core::walk_map::WalkCatalogue;
use frontend_core::UiPreferences as Preferences;
use nav_planner::map::poi::PoiRecord;
use nav_planner::router::Route;
use nav_planner::tile::Tile;
use nav_planner::world::NavWorld;

/// Zoom steps in tiles per cell (coarse to fine): the TUI twin of the
/// picker's pixel `ZOOMS`. A cell covers this many world tiles per side.
pub const ZOOMS: [usize; 4] = [8, 4, 2, 1];

/// Default view centre while the player tile is unknown: the Lumbridge
/// courtyard, same default as the headed picker.
pub const DEFAULT_CENTRE: (i32, i32) = (3220, 3220);

/// Read the shared panel/TUI special-area preference from the process
/// service's preferences. `MapView::new` does not touch the operator's home.
/// (Changing it is the `SetNavPreference` command.)
fn persisted_wilderness(preferences: &Preferences) -> bool {
    frontend_core::nav_preference(
        preferences,
        frontend_core::NavPreference::Interface(NavInterface::ShowSpecialAreas),
    )
    .unwrap_or(false)
}

/// Optional map layers. Reach consumes the bound verified paint bitset,
/// never a runtime flood or terrain-image provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapLayers {
    pub dots: bool,
    pub collision: bool,
    pub reach: bool,
    /// Content-defined wilderness zones from the selected nav graph.
    pub wilderness: bool,
}

impl Default for MapLayers {
    fn default() -> Self {
        Self {
            dots: true,
            collision: false,
            reach: false,
            wilderness: false,
        }
    }
}

/// Compact observed-NPC marker. The TUI never retains snapshot NPC tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservedMark {
    pub x: i32,
    pub z: i32,
    pub level: i32,
}

/// One keyboard outcome from [`Map::on_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapAction {
    /// The walk was confirmed: walk to the selected tile.
    Walk(Tile),
    /// The view state changed (pan/zoom/selection) but nothing walked.
    Moved,
    /// The key was ignored.
    Ignored,
}

/// Mutable map view state kept across frames: pan offset, zoom step, and
/// the operator's selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapView {
    /// Pan offset in tiles from the follow centre; zero re-centres the
    /// view on the player tile.
    pub pan: (i32, i32),
    /// Index into [`ZOOMS`] (tiles per cell); higher zooms in.
    pub zoom: usize,
    /// Navigation plane shown by this view. Plane selection is independent
    /// of raster LOD (the TUI has no raster path).
    pub plane: u8,
    /// Optional semantic terminal layers.
    pub layers: MapLayers,
    /// The operator's selected tile (`+` crosshair); `None` once Esc
    /// clears it.
    pub selection: Option<Tile>,
}

impl MapView {
    /// A fresh view: centred on the player, finest zoom, no selection.
    /// Preference I/O goes through the process service's preferences.
    pub fn new() -> Self {
        Self {
            pan: (0, 0),
            zoom: ZOOMS.len() - 1,
            plane: 0,
            layers: MapLayers::default(),
            selection: None,
        }
    }

    /// Restore the wilderness toggle from the shared preferences.
    pub fn restore_persisted_wilderness(&mut self, preferences: &Preferences) {
        self.layers.wilderness = persisted_wilderness(preferences);
    }
}

impl Default for MapView {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Map<'a, F> {
    pub world: &'a NavWorld,
    /// Verified paint-reach words shared with the panel map.
    pub reach: Option<&'a [u64]>,
    /// The player's observed tile; `None` before the first snapshot.
    pub here: Option<WorldTile>,
    /// The armed route whose remaining tiles paint `*` (optional).
    pub route: Option<&'a Route>,
    /// Small shared catalogue projection. The TUI never owns one copy per
    /// bot and never decodes terrain images.
    pub pois: &'a [PoiRecord],
    pub catalogue: Option<&'a WalkCatalogue>,
    pub selected_poi: Option<usize>,
    /// Focused-bot live NPC services; dropped when the map closes.
    pub observed: &'a [ObservedMark],
    pub view: &'a mut MapView,
    /// Walk-confirm hook: called with the selected tile.
    pub walk: F,
}

impl<'a, F: FnMut(Tile)> Map<'a, F> {
    /// New map over the packed collision world with the view state `view`;
    /// `walk` receives the tile a confirmed selection walks to.
    pub fn new(world: &'a NavWorld, view: &'a mut MapView, walk: F) -> Self {
        Self {
            world,
            reach: None,
            here: None,
            route: None,
            pois: &[],
            catalogue: None,
            selected_poi: None,
            observed: &[],
            view,
            walk,
        }
    }

    pub fn reach(mut self, reach: Option<&'a [u64]>) -> Self {
        self.reach = reach;
        self
    }

    /// Attach the shared POI projection. Records remain compact and
    /// revision-bound; no name/coordinate roster is invented in this widget.
    pub fn pois(mut self, pois: &'a [PoiRecord]) -> Self {
        self.pois = pois;
        self
    }

    pub fn catalogue(mut self, catalogue: &'a WalkCatalogue) -> Self {
        self.catalogue = Some(catalogue);
        self
    }

    pub fn selected_poi(mut self, selected: Option<usize>) -> Self {
        self.selected_poi = selected;
        self
    }

    pub fn observed(mut self, observed: &'a [ObservedMark]) -> Self {
        self.observed = observed;
        self
    }

    /// Set the player's observed tile (the `@` marker).
    pub fn here(mut self, here: WorldTile) -> Self {
        self.here = Some(here);
        self
    }

    /// Attach the armed route whose remaining tiles paint `*`.
    pub fn route(mut self, route: &'a Route) -> Self {
        self.route = Some(route);
        self
    }

    /// The tile the view centres on: the player tile (or the picker
    /// default) plus the pan offset, on the explicitly selected plane.
    pub fn centre(&self) -> WorldTile {
        let (bx, bz) = match self.here {
            Some(h) => (h.x, h.z),
            None => (DEFAULT_CENTRE.0, DEFAULT_CENTRE.1),
        };
        WorldTile {
            x: bx + self.view.pan.0,
            z: bz + self.view.pan.1,
            level: i32::from(self.view.plane),
        }
    }

    /// Handle one key event. Pan keys are scoped to Map focus (h/l are not
    /// global loadout shortcuts), Enter selects the centre or confirms a walk,
    /// Esc clears the selection, and +/- changes terminal zoom.
    pub fn on_key(&mut self, key: KeyEvent) -> MapAction {
        match key.code {
            KeyCode::Left
            | KeyCode::Char('h')
            | KeyCode::Right
            | KeyCode::Char('l')
            | KeyCode::Up
            | KeyCode::Char('k')
            | KeyCode::Down
            | KeyCode::Char('j') => {
                let (dx, dz) = pan_delta(key.code);
                self.pan_by(dx, dz)
            }
            KeyCode::Enter => self.confirm(),
            KeyCode::Esc => {
                self.view.selection = None;
                MapAction::Moved
            }
            KeyCode::Char('+') | KeyCode::Char('=') => self.zoom_by(1),
            KeyCode::Char('-') => self.zoom_by(-1),
            _ => MapAction::Ignored,
        }
    }

    /// Pan the view by one zoom step: the camera follows the key (Right
    /// east, Up north, Left west, Down south — +x east, +z north), the
    /// same orientation as the headed picker.
    fn pan_by(&mut self, dx: i32, dz: i32) -> MapAction {
        let step = ZOOMS[self.view.zoom.min(ZOOMS.len() - 1)] as i32;
        self.view.pan.0 += dx * step;
        self.view.pan.1 += dz * step;
        MapAction::Moved
    }

    fn zoom_by(&mut self, delta: i32) -> MapAction {
        let max = ZOOMS.len() as i32 - 1;
        self.view.zoom = (self.view.zoom as i32 + delta).clamp(0, max) as usize;
        MapAction::Moved
    }

    /// Enter: with a selection, confirm Walk; without one, select the
    /// view-centre tile as the requested destination. Blocked ground is
    /// allowed — Walk still needs the shared radius-16 snap on the model.
    fn confirm(&mut self) -> MapAction {
        if let Some(sel) = self.view.selection {
            (self.walk)(sel);
            return MapAction::Walk(sel);
        }
        let c = self.centre();
        if !(0..4).contains(&c.level) {
            return MapAction::Moved;
        }
        self.view.selection = Some(Tile {
            x: c.x,
            z: c.z,
            level: c.level,
        });
        MapAction::Moved
    }
}

/// The pan direction a pan key maps to: +x east, +z north, the same
/// orientation as the headed picker.
fn pan_delta(code: KeyCode) -> (i32, i32) {
    match code {
        KeyCode::Left | KeyCode::Char('h') => (-1, 0),
        KeyCode::Right | KeyCode::Char('l') => (1, 0),
        KeyCode::Up | KeyCode::Char('k') => (0, 1),
        _ => (0, -1),
    }
}

/// The world `(x, z)` a buffer cell shows: the inverse of `cell_of` for
/// the same centre, zoom step and area (a map click selects this tile).
/// `None` outside `area`.
pub fn cell_tile(
    centre: (i32, i32),
    step: i32,
    area: Rect,
    col: u16,
    row: u16,
) -> Option<(i32, i32)> {
    if col < area.x || row < area.y || col >= area.x + area.width || row >= area.y + area.height {
        return None;
    }
    let (w, h) = (i32::from(area.width), i32::from(area.height));
    let (c, r) = (i32::from(col - area.x), i32::from(row - area.y));
    Some((centre.0 + (c - w / 2) * step, centre.1 - (r - h / 2) * step))
}
