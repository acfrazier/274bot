use crate::app::TerminalAction;
use crossterm::event::{KeyCode, KeyEvent};

use crate::app::{AppAction, TuiApp};
use crate::commands::{INSPECTOR_KEYS, MAP_KEYS, VIEW_KEYS};
use crate::layout::Pane;
use crate::vector::scene::camera::{PITCH_STEP, YAW_STEP};

use super::{is_text, table_command};

impl TuiApp {
    /// The View pane's keys: its mode and the minimap; in 3D the camera's
    /// (arrows orbit, `+` `-` zoom, `0` resets); while it hosts the map, the
    /// map's own keys too (`V` is the map's cells/radar style).
    pub(crate) fn view_key(&mut self, key: KeyEvent) -> AppAction {
        if let Some(command) = table_command(VIEW_KEYS, &key) {
            return self.run_command(command);
        }
        if self.view_shows_scene() {
            return self.scene_key(&key);
        }
        if !self.view_hosts_map() {
            return AppAction::Terminal(TerminalAction::None);
        }
        if let Some(command) = table_command(MAP_KEYS, &key) {
            return self.run_command(command);
        }
        self.map_pane_key(key)
    }

    /// The 3D viewport's camera keys. An arrow orbits the client's camera;
    /// the zoom is the viewport's own.
    fn scene_key(&mut self, key: &KeyEvent) -> AppAction {
        if !is_text(key) {
            return AppAction::Terminal(TerminalAction::None);
        }
        match key.code {
            KeyCode::Left => self.orbit_view(-YAW_STEP, 0),
            KeyCode::Right => self.orbit_view(YAW_STEP, 0),
            KeyCode::Up => self.orbit_view(0, PITCH_STEP),
            KeyCode::Down => self.orbit_view(0, -PITCH_STEP),
            KeyCode::Char('0') => self.reset_view(),
            KeyCode::Char('x') => {
                self.scene.toggle_xray();
                AppAction::Terminal(TerminalAction::None)
            }
            KeyCode::Char('+' | '=') => self.zoom_view(1),
            KeyCode::Char('-' | '_') => self.zoom_view(-1),
            _ => self.scene_act_key(key.code),
        }
    }

    /// The 3D viewport's pointing keys: the minimenu, WATCH and CONTROL, a
    /// routed walk and the camera-relative steps.
    fn scene_act_key(&mut self, code: KeyCode) -> AppAction {
        match code {
            KeyCode::Enter => self.scene_enter(),
            KeyCode::Char('m') => self.scene_menu_key(),
            KeyCode::Char('g') => {
                self.toggle_control();
                AppAction::Terminal(TerminalAction::None)
            }
            KeyCode::Char('W') => self.scene_walk_key(),
            KeyCode::Char('w' | 'a' | 's' | 'd') => self.scene_step_key(code),
            KeyCode::Esc => {
                self.clear_pointing();
                AppAction::Terminal(TerminalAction::None)
            }
            _ => AppAction::Terminal(TerminalAction::None),
        }
    }

    /// `,` and `.` in the 3D viewport step the target nearest-first; they
    /// win over the global `.` (the pane menu: the palette still has it).
    pub(crate) fn scene_target_key(&mut self, key: &KeyEvent) -> Option<AppAction> {
        if self.key_focus != Pane::View
            || !self.view_shows_scene()
            || self.map_search_open
            || !is_text(key)
        {
            return None;
        }
        let forward = match key.code {
            KeyCode::Char('.') => true,
            KeyCode::Char(',') => false,
            _ => return None,
        };
        self.step_target(forward);
        Some(AppAction::Terminal(TerminalAction::None))
    }

    fn zoom_view(&mut self, steps: i32) -> AppAction {
        self.scene.camera.zoom_by(steps);
        AppAction::Terminal(TerminalAction::None)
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
