//! The pane arrangement commands: F2 and F3, the Inspector tabs' zoom, the
//! View mode, `[` `]` `M`, and keeping the keyboard on a pane that is on
//! screen. The state is [`crate::arrange::Arrangement`]; the rectangles come
//! from [`crate::layout::shell_rects`].

use crate::app::TerminalAction;
use crate::arrange::ViewMode;
use crate::layout::{inspector_default, LayoutSpec, Pane, Screen, ShellRects, SizeClass, Zoom};

use super::types::{AppAction, TuiApp};

impl TuiApp {
    /// What the geometry needs of the app for a terminal of class `class`.
    pub(crate) fn layout_spec(&self, class: SizeClass) -> LayoutSpec {
        let simple = self.look.simple_mode;
        let arrange = &self.arrange;
        LayoutSpec {
            screen: self.screen,
            simple,
            fleet_hidden: arrange.fleet_hidden,
            inspector: arrange.inspector,
            peek: arrange.peek,
            minimap: arrange.minimap,
            zoom: arrange.zoom,
            fleet_drawer: class == SizeClass::Compact && self.key_focus == Pane::Fleet,
            main_view: !simple && (arrange.main_view || self.key_focus == Pane::View),
        }
    }

    /// Whether `pane` can take the keyboard now (from the last draw).
    pub(crate) fn pane_on_screen(&self, pane: Pane) -> bool {
        let rects = &self.regions.rects;
        let simple = self.look.simple_mode;
        if self.regions.class == SizeClass::Compact {
            let main_view = !simple && self.arrange.main_view;
            return match pane {
                Pane::Fleet => true,
                Pane::View => main_view,
                Pane::Detail => !main_view,
                Pane::Drawer => false,
            };
        }
        match pane {
            Pane::Fleet => !rects.fleet.is_empty(),
            Pane::View => !rects.view.is_empty(),
            Pane::Detail => !rects.detail.is_empty(),
            Pane::Drawer => self.drawer_focusable(),
        }
    }

    /// F2: focus the Fleet; pressed while it has the keys, zoom it (the
    /// full table) or leave the zoom. Compact: the drawer, then the full
    /// table.
    pub(crate) fn show_fleet_pane(&mut self) {
        let again = self.key_focus == Pane::Fleet && !self.arrange.fleet_hidden;
        self.focus_pane(Pane::Fleet);
        if again {
            self.arrange.toggle_zoom(Zoom::Fleet);
        }
    }

    /// F3: focus the View pane; pressed again, zoom it.
    pub(crate) fn show_view_pane(&mut self) {
        let again = self.key_focus == Pane::View;
        self.focus_pane(Pane::View);
        if again && self.regions.class != SizeClass::Compact {
            self.arrange.toggle_zoom(Zoom::View);
        }
    }

    /// F4-F9: show an Inspector tab and focus it; pressed again while it
    /// has the keys, zoom the Inspector (Compact already shows one pane).
    pub(crate) fn show_tab(&mut self, screen: Screen) -> AppAction {
        let again = self.key_focus == Pane::Detail
            && self.screen == screen
            && self.regions.class != SizeClass::Compact;
        if again {
            self.arrange.toggle_zoom(Zoom::Inspector);
            return AppAction::Terminal(TerminalAction::None);
        }
        self.show_screen(screen)
    }

    /// A hidden Inspector opens for the tab just shown and closes when the
    /// keyboard leaves it.
    pub(crate) fn peek_inspector(&mut self) {
        let regions = &self.regions;
        let hidden = !regions.area.is_empty()
            && regions.class != SizeClass::Compact
            && !self.look.simple_mode
            && self.arrange.zoom.is_none()
            && regions.rects.detail.is_empty();
        if hidden {
            self.arrange.peek = true;
        }
    }

    /// `v` in the View pane: the next View mode. Map shows the Map tab (the
    /// View pane hosts its map) and keeps the keyboard on the View pane.
    pub(crate) fn cycle_view(&mut self) -> AppAction {
        let next = self.arrange.view_mode.next();
        if next != ViewMode::Map {
            self.arrange.view_mode = next;
            return AppAction::Terminal(TerminalAction::None);
        }
        let action = self.show_screen(Screen::Map);
        self.arrange.view_mode = ViewMode::Map;
        self.focus_pane(Pane::View);
        action
    }

    /// `[`: hide or show the Fleet column.
    pub(crate) fn toggle_fleet_pane(&mut self) {
        self.arrange.fleet_hidden = !self.arrange.fleet_hidden;
        if self.arrange.fleet_hidden {
            self.arrange.zoom = self.arrange.zoom.filter(|zoom| *zoom != Zoom::Fleet);
        }
    }

    /// `]`: hide or show the Inspector.
    pub(crate) fn toggle_inspector(&mut self) {
        let area = self.regions.area;
        let default = inspector_default(self.regions.class, area.width);
        let shown = self.arrange.inspector.unwrap_or(default) || self.arrange.peek;
        self.arrange.inspector = Some(!shown);
        self.arrange.peek = false;
    }

    /// Whether the View pane hosts the walk map (the Map tab is shown, the
    /// map is open and the View mode is Map).
    pub(crate) fn view_hosts_map(&self) -> bool {
        !self.look.simple_mode
            && self.map_active
            && self.screen == Screen::Map
            && self.arrange.view_mode == ViewMode::Map
    }

    /// The map's body is in the View pane and its controls in the Inspector
    /// tab, both on screen at once.
    pub(crate) fn map_split(&self) -> bool {
        let rects = &self.regions.rects;
        self.view_hosts_map() && !rects.view.is_empty() && !rects.detail.is_empty()
    }

    /// Keep the keyboard on a pane that is on screen (a hidden pane takes no
    /// keys). Returns whether it moved, so the caller lays out again.
    pub(crate) fn settle_focus(&mut self, rects: &ShellRects) -> bool {
        let focused = match self.key_focus {
            Pane::Fleet => rects.fleet,
            Pane::View => rects.view,
            Pane::Detail => rects.detail,
            Pane::Drawer => return false,
        };
        if !focused.is_empty() {
            return false;
        }
        let fallback = [
            (Pane::View, rects.view),
            (Pane::Detail, rects.detail),
            (Pane::Fleet, rects.fleet),
        ];
        let Some((pane, _)) = fallback.into_iter().find(|(_, rect)| !rect.is_empty()) else {
            return false;
        };
        self.arrange.focus_changed(pane);
        self.key_focus = pane;
        true
    }
}
