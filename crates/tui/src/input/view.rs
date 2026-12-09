use crossterm::event::{KeyCode, KeyEvent};

use crate::app::{AppAction, TuiApp};
use crate::commands::{INSPECTOR_KEYS, MAP_KEYS, VIEW_KEYS};
use crate::layout::Pane;

use super::table_command;

impl TuiApp {
    /// The View pane's keys: its mode and the minimap; while it hosts the
    /// map, the map's own keys too (`V` is the map's cells/radar style).
    pub(crate) fn view_key(&mut self, key: KeyEvent) -> AppAction {
        if let Some(command) = table_command(VIEW_KEYS, &key) {
            return self.run_command(command);
        }
        if !self.view_hosts_map() {
            return AppAction::None;
        }
        if let Some(command) = table_command(MAP_KEYS, &key) {
            return self.run_command(command);
        }
        self.map_pane_key(key)
    }

    /// The keys every Inspector tab shares.
    pub(crate) fn inspector_key(&mut self, key: &KeyEvent) -> Option<AppAction> {
        table_command(INSPECTOR_KEYS, key).map(|command| self.run_command(command))
    }

    /// Esc with nothing else to close: leave a zoom, or close a peeked
    /// Inspector back to the View pane. A fleet filter keeps its own Esc
    /// (it clears the filter first).
    pub(crate) fn esc_home(&mut self, key: &KeyEvent) -> bool {
        if key.code != KeyCode::Esc {
            return false;
        }
        if self.key_focus == Pane::Fleet && !self.fleet_model.filter().text().is_empty() {
            return false;
        }
        if self.arrange.zoom.take().is_some() {
            return true;
        }
        if self.arrange.peek && self.key_focus == Pane::Detail {
            self.focus_pane(Pane::View);
            return true;
        }
        false
    }
}
