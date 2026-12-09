//! What the operator chose about the shell's panes: the View pane's mode,
//! hidden side panes, the zoomed pane and the Compact main pane. Plain
//! state; [`crate::layout::shell_rects`] turns it into rectangles and
//! `TuiApp` keeps it consistent with where the keyboard points.

use crate::layout::{Pane, Zoom};

/// What the centre View pane shows. `ThreeD` is the live vector viewport
/// of the selected bot's scene; `Map` hosts the walk map (cells or radar)
/// while the Map tab is shown; `Off` is the quiet placeholder that costs
/// nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    ThreeD,
    Map,
    Off,
}

impl ViewMode {
    /// `v`: 3D, then Map, then Off, then 3D again.
    pub fn next(self) -> Self {
        match self {
            ViewMode::ThreeD => ViewMode::Map,
            ViewMode::Map => ViewMode::Off,
            ViewMode::Off => ViewMode::ThreeD,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ViewMode::ThreeD => "3D",
            ViewMode::Map => "map",
            ViewMode::Off => "off",
        }
    }
}

/// The pane a zoom fills.
pub fn zoom_pane(zoom: Zoom) -> Pane {
    match zoom {
        Zoom::Fleet => Pane::Fleet,
        Zoom::View => Pane::View,
        Zoom::Inspector => Pane::Detail,
    }
}

/// The operator's pane choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arrangement {
    pub view_mode: ViewMode,
    /// The mode to go back to when the Map tab is left.
    pub view_before_map: Option<ViewMode>,
    /// `[`: the Fleet column is hidden.
    pub fleet_hidden: bool,
    /// `]`: the Inspector, `None` while the size decides.
    pub inspector: Option<bool>,
    /// A hidden Inspector opened by an F-key until the focus leaves it.
    pub peek: bool,
    /// `M`: the Large minimap.
    pub minimap: bool,
    pub zoom: Option<Zoom>,
    /// Compact: the View pane, not the Inspector tab, is the main pane.
    pub main_view: bool,
}

impl Default for Arrangement {
    fn default() -> Self {
        Self {
            view_mode: ViewMode::ThreeD,
            view_before_map: None,
            fleet_hidden: false,
            inspector: None,
            peek: false,
            minimap: true,
            zoom: None,
            main_view: false,
        }
    }
}

impl Arrangement {
    /// The keyboard moved to `pane`: a zoom of another pane ends, a peeked
    /// Inspector closes and Compact remembers its main pane.
    pub fn focus_changed(&mut self, pane: Pane) {
        if self.zoom.is_some_and(|zoom| zoom_pane(zoom) != pane) {
            self.zoom = None;
        }
        if pane != Pane::Detail {
            self.peek = false;
        }
        match pane {
            Pane::View => self.main_view = true,
            Pane::Detail => self.main_view = false,
            Pane::Fleet | Pane::Drawer => {}
        }
    }

    /// Zoom `zoom`, or leave the zoom it already is.
    pub fn toggle_zoom(&mut self, zoom: Zoom) {
        self.zoom = if self.zoom == Some(zoom) {
            None
        } else {
            Some(zoom)
        };
    }

    /// The Map tab was shown: the View pane hosts the map until the tab is
    /// left.
    pub fn map_entered(&mut self) {
        if self.view_mode != ViewMode::Map {
            self.view_before_map = Some(self.view_mode);
            self.view_mode = ViewMode::Map;
        }
    }

    /// The Map tab was left: the View pane returns to what it showed.
    pub fn map_left(&mut self) {
        if self.view_mode == ViewMode::Map {
            self.view_mode = self.view_before_map.unwrap_or_default();
        }
        self.view_before_map = None;
    }
}
