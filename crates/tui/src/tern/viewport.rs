//! The 3D viewport over TSP: when it exists, what it draws and what can be
//! pointed at. The scope is the scene's own (`SceneState`, its camera,
//! governor, wire cache and picking book) drawn through the SVG beam; the
//! target chips are the nearest drawn entities with the exact actions of
//! their snapshot entries.

use frontend_core::OpRef;
use ratatui::layout::Rect;

use super::palette::Palette;
use super::svg_scene::{document, Marks, CELLS, DOTS, PATH_BUDGET};
use crate::app::{SceneAct, TuiApp};
use crate::vector::ramp::Ramp;
use crate::vector::scene::models::ModelFeed;
use crate::vector::scene::svg::StrokeLayer;
use crate::vector::scene::{Pointer, SceneView, Target};

/// Targets that get a chip.
const CHIPS: usize = 6;

/// A nearby drawn entity: what the chip says and what its menu offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    pub target: OpRef,
    pub name: String,
    /// The first row, as the client words it.
    pub primary: String,
    /// Menu rows by their index in the app's minimenu, without Cancel.
    pub rows: Vec<(usize, String)>,
}

/// The last frame: its strokes, the document built from them and the chips.
#[derive(Default)]
pub struct Viewport {
    layers: Vec<StrokeLayer>,
    size: (u32, u32),
    built: Option<(Marks, Palette)>,
    svg: Option<String>,
    chips: Vec<Chip>,
    hud: String,
}

impl Viewport {
    /// The viewport is on screen exactly when the app would draw it: the
    /// full layout in 3D mode for a selected bot. The scope's cells are
    /// then a fixed grid; otherwise the area is empty and nothing is asked
    /// of the core.
    pub fn gate(app: &mut TuiApp) {
        app.scene.area = if app.viewport_residency != frontend_core::ViewportResidency::Headless
            && app.view_shows_scene()
            && app.focused_name().is_some()
        {
            Rect::new(0, 0, CELLS.0, CELLS.1)
        } else {
            Rect::default()
        };
    }

    /// The SVG document, once the scene is ready.
    pub fn svg(&self) -> Option<&str> {
        self.svg.as_deref()
    }

    /// The document's size in SVG units.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn chips(&self) -> &[Chip] {
        &self.chips
    }

    /// The hovered or selected target's first action and option count.
    pub fn hud(&self) -> &str {
        &self.hud
    }

    /// Paint when a frame is due; rebuild the document when the marks or the
    /// theme moved. `true` when the document changed. Nothing is stroked
    /// while the scene is not visible.
    pub fn update(&mut self, app: &mut TuiApp) -> bool {
        if !app.scene_visible() {
            *self = Self::default();
            return false;
        }
        app.refresh_hover();
        let fresh = self.stroke(app);
        let marks = Marks {
            hover: app.hover().and_then(|target| app.scene.reticle(target)),
            selected: app.selected().and_then(|target| app.scene.reticle(target)),
        };
        let palette = Palette::of(app.look.theme);
        let key = (marks, palette);
        if !fresh && self.built.as_ref() == Some(&key) {
            return false;
        }
        self.svg = Some(document(&self.layers, self.size, &key.1, &key.0));
        self.built = Some(key);
        self.chips = chips(app);
        self.hud = hud_line(app);
        true
    }

    fn stroke(&mut self, app: &mut TuiApp) -> bool {
        let source = app.wire_source();
        let view = SceneView {
            world: app.world.as_deref(),
            route: app.route.as_deref(),
            ramp: Ramp::default(),
            models: source.as_deref().map(|source| ModelFeed {
                cache: &mut app.wires,
                source,
            }),
            pointer: Pointer::default(),
        };
        match app.scene.paint_svg(DOTS, view, PATH_BUDGET) {
            Some((layers, size)) => {
                self.layers = layers;
                self.size = size;
                true
            }
            None => false,
        }
    }
}

fn hud_line(app: &TuiApp) -> String {
    app.hover()
        .or(app.selected())
        .map_or_else(String::new, |target| app.target_line(target))
}

/// The nearest drawn entities, nearest first, with their menus.
fn chips(app: &TuiApp) -> Vec<Chip> {
    app.scene
        .nearest_first()
        .into_iter()
        .filter_map(|target| chip(app, target))
        .take(CHIPS)
        .collect()
}

fn chip(app: &TuiApp, target: OpRef) -> Option<Chip> {
    let entry = app.scene.input.book.entry(target)?;
    let target = Target::Entity(target);
    let rows: Vec<(usize, String)> = app
        .menu_rows(target)
        .into_iter()
        .enumerate()
        .filter(|(_, row)| row.act != SceneAct::Cancel)
        .map(|(index, row)| (index, row.label))
        .collect();
    Some(Chip {
        target: entry.target,
        name: entry.name.clone(),
        primary: rows.first().map(|(_, label)| label.clone())?,
        rows,
    })
}

#[cfg(test)]
#[path = "viewport_tests.rs"]
mod tests;
