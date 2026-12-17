//! The View pane's 3D viewport: when it shows, what it asks of the core,
//! drawing it, and the operator's camera input.
//!
//! The viewport asks the core for the selected bot's projection scene only
//! while it is on screen ([`TuiApp::scene_demand`]); in the simple layout,
//! with View set to Map or Off, with no bot selected, or in a pane too small
//! to draw it, nothing is asked and nothing is allocated.

use crate::app::TerminalAction;
use std::time::Instant;

use ratatui::layout::Rect;

use crate::arrange::ViewMode;
use crate::vector::scene::models::{ConfigSource, WireSource};

use super::types::{AppAction, TuiApp};

/// A frame's [`WireSource`], held by value so asking for it each frame
/// allocates nothing.
pub(crate) enum Wires {
    Config(ConfigSource),
    #[cfg(test)]
    Fixed(std::sync::Arc<dyn WireSource>),
}

impl std::ops::Deref for Wires {
    type Target = dyn WireSource;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Config(source) => source,
            #[cfg(test)]
            Self::Fixed(source) => source.as_ref(),
        }
    }
}

/// The smallest scope the viewport draws in, in cells.
pub const MIN_COLS: u16 = 24;
pub const MIN_ROWS: u16 = 8;
/// Concise status banner shown in the 3D View pane when `ViewportResidency::Headless` is active.
pub const HEADLESS_VIEWPORT_BANNER: &str =
    "Viewport residency: Headless (switch to Active only in Settings to enable 3D view)";
/// Camera angle units a drag of one cell turns the view by.
const DRAG_YAW: i32 = 16;
const DRAG_PITCH: i32 = 8;

impl TuiApp {
    /// Whether the View pane is the 3D viewport: the full layout, mode 3D.
    pub(crate) fn view_shows_scene(&self) -> bool {
        !self.look.simple_mode && self.arrange.view_mode == ViewMode::ThreeD
    }

    /// Where model wireframes come from: the process-wide config cache, once
    /// a client has published it.
    pub(crate) fn wire_source(&self) -> Option<Wires> {
        #[cfg(test)]
        if let Some(source) = &self.model_source {
            return Some(Wires::Fixed(std::sync::Arc::clone(source)));
        }
        ConfigSource::current().map(Wires::Config)
    }

    /// Whether the viewport is on screen for a selected bot: it then wants
    /// that bot's projection scene, and nobody else's.
    pub fn scene_wanted(&self) -> bool {
        self.viewport_residency != frontend_core::ViewportResidency::Headless
            && self.view_shows_scene()
            && !self.scene.area.is_empty()
            && self.has_focus()
    }

    /// The bot whose projection scene the core should build, if any.
    pub fn scene_demand(&self) -> Option<String> {
        self.scene_wanted().then(|| self.focused_name()).flatten()
    }

    /// Whether a scene is drawn (the loop then polls at the governor's
    /// rate).
    pub fn scene_visible(&self) -> bool {
        self.scene_wanted() && self.scene.input.ready
    }

    /// Why the viewport has nothing to draw in `inner`, if it does not. A
    /// pane that waits on the scene still asks for it unless residency is Headless.
    pub(crate) fn scene_waiting(&mut self, inner: Rect) -> Option<std::borrow::Cow<'static, str>> {
        if self.viewport_residency == frontend_core::ViewportResidency::Headless {
            return Some(HEADLESS_VIEWPORT_BANNER.into());
        }
        if !self.has_focus() {
            return Some("No BOT selected: F2, then Enter on a row.".into());
        }
        if inner.width < MIN_COLS || inner.height < MIN_ROWS {
            return Some(
                format!(
                    "Pane too small for 3D (needs {MIN_COLS}x{MIN_ROWS}); F3 zooms it, v switches the mode."
                )
                .into(),
            );
        }
        self.scene.area = inner;
        (!self.scene.input.ready)
            .then_some("Waiting for the scene: the BOT must be in game.".into())
    }

    /// The operator turned the camera by `yaw` and `pitch` client units:
    /// the new angles go to the client and show at once.
    pub(crate) fn orbit_view(&mut self, yaw: i32, pitch: i32) -> AppAction {
        if !self.scene.input.ready {
            return AppAction::Terminal(TerminalAction::None);
        }
        let target = self.scene.camera.orbit(yaw, pitch, Instant::now());
        AppAction::Map(crate::app::MapAction::Camera {
            yaw: target.yaw,
            pitch: target.pitch,
        })
    }

    /// `0`: the client's initial camera and the default zoom.
    pub(crate) fn reset_view(&mut self) -> AppAction {
        self.scene.follow(None);
        if !self.scene.input.ready {
            return AppAction::Terminal(TerminalAction::None);
        }
        let home = self.scene.camera.reset(Instant::now());
        AppAction::Map(crate::app::MapAction::Camera {
            yaw: home.yaw,
            pitch: home.pitch,
        })
    }

    /// A left press in the viewport starts a drag; moving the pointer with
    /// the button down orbits (`on_scene_drag`).
    pub(crate) fn begin_scene_drag(&mut self, col: u16, row: u16) {
        let over = crate::layout::contains(self.scene.area, col, row);
        self.scene.dragged = false;
        if over && self.view_shows_scene() && !self.key_scope_is_popup() {
            self.scene.drag = Some((col, row));
        }
    }

    /// The pointer moved to `(col, row)` with the left button down.
    pub(crate) fn on_scene_drag(&mut self, col: u16, row: u16) -> AppAction {
        let Some((last_col, last_row)) = self.scene.drag else {
            return AppAction::Terminal(TerminalAction::None);
        };
        self.scene.drag = Some((col, row));
        let (dx, dy) = (
            i32::from(col) - i32::from(last_col),
            i32::from(row) - i32::from(last_row),
        );
        if dx == 0 && dy == 0 {
            return AppAction::Terminal(TerminalAction::None);
        }
        self.scene.dragged = true;
        self.orbit_view(-dx * DRAG_YAW, dy * DRAG_PITCH)
    }

    /// The button went up. `true` when the press began in the viewport and
    /// did not turn the view: it was a click.
    pub(crate) fn end_scene_drag(&mut self) -> bool {
        let pressed = self.scene.drag.take().is_some();
        pressed && !std::mem::take(&mut self.scene.dragged)
    }

    /// The wheel over the viewport zooms it.
    pub(crate) fn scene_wheel(&mut self, col: u16, row: u16, delta: isize) -> bool {
        if !self.view_shows_scene() || !crate::layout::contains(self.scene.area, col, row) {
            return false;
        }
        self.scene.camera.zoom_by(-delta.signum() as i32);
        true
    }
}
