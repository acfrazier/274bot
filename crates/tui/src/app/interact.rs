//! Pointing at the 3D viewport: the hover and the selected target, WATCH and
//! CONTROL, and the keys and clicks that point, step and act.
//!
//! The viewport starts in WATCH, which sends nothing to the game: it hovers,
//! selects, turns the camera and examines. CONTROL (`g`) runs a target's first
//! action on a click or Enter and walks to a clicked tile. The mode belongs to
//! the session: it returns to WATCH when the BOT changes. The minimenu's rows
//! and what each sends are in `interact_menu`.

use crate::app::TerminalAction;
use api::snapshot::WorldTile;
use crossterm::event::KeyCode;

use crate::vector::scene::camera::Angles;
use crate::vector::scene::Target;

use super::compass::{compass_name, compass_step};
use super::interact_menu::{ActKind, GameAct};
use super::types::{AppAction, TuiApp};

/// Who has the bot's hands while the viewport is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Control {
    #[default]
    Watch,
    Control,
}

/// The viewport's pointing state; reset when the BOT changes.
#[derive(Default)]
pub struct Interaction {
    bot: Option<String>,
    pub(super) mode: Control,
    pub(super) hover: Option<Target>,
    pub(super) selected: Option<Target>,
    /// The scope cell the pointer is on while the hover follows it.
    pointer: Option<(u16, u16)>,
    /// The script run's interruption was agreed to.
    pub(super) script_ok: bool,
}

impl TuiApp {
    pub fn control(&self) -> Control {
        self.interact.mode
    }

    pub fn hover(&self) -> Option<Target> {
        self.interact.hover
    }

    pub fn selected(&self) -> Option<Target> {
        self.interact.selected
    }

    /// Reset the pointing state when the BOT changed, and forget an agreed
    /// script interruption once no script runs.
    pub(crate) fn sync_interaction(&mut self) {
        let current = self.focused.and_then(|i| self.names.get(i));
        if self.interact.bot.as_ref() != current {
            self.interact = Interaction {
                bot: current.cloned(),
                ..Interaction::default()
            };
            self.scene.follow(None);
        }
        if !self.script_active() {
            self.interact.script_ok = false;
        }
    }

    pub(super) fn script_active(&self) -> bool {
        use frontend_core::scripts::ScriptRunState as State;
        matches!(
            self.script_state,
            State::Starting | State::Running | State::Paused
        )
    }

    /// Whether the viewport can be pointed at.
    pub(super) fn scene_pointable(&self) -> bool {
        self.view_shows_scene() && self.scene.input.ready && !self.scene.area.is_empty()
    }

    /// The scope cell under terminal cell `(col, row)`.
    fn scope_cell(&self, col: u16, row: u16) -> Option<(u16, u16)> {
        let area = self.scene.area;
        crate::layout::contains(area, col, row).then(|| (col - area.x, row - area.y))
    }

    fn top_target(&self, cell: (u16, u16)) -> Option<Target> {
        self.scene.pick(cell.0, cell.1).into_iter().next()
    }

    /// `g`: take the bot's hands, or give them back.
    pub(crate) fn toggle_control(&mut self) {
        self.sync_interaction();
        self.interact.mode = match self.interact.mode {
            Control::Watch => Control::Control,
            Control::Control => Control::Watch,
        };
    }

    /// The pointer moved over `(col, row)`.
    pub(crate) fn pointer_moved(&mut self, col: u16, row: u16) {
        self.sync_interaction();
        if self.key_scope_is_popup() || !self.scene_pointable() {
            return;
        }
        self.interact.pointer = self.scope_cell(col, row);
        self.interact.hover = self.interact.pointer.and_then(|cell| self.top_target(cell));
    }

    /// Keep the hover on what it names: a pointer's hover is looked up
    /// again (things move), a stepped hover stays while its target is there.
    pub(crate) fn refresh_hover(&mut self) {
        self.sync_interaction();
        if !self.scene_pointable() {
            self.interact.hover = None;
            self.interact.pointer = None;
            return;
        }
        if let Some(cell) = self.interact.pointer {
            self.interact.hover = self.top_target(cell);
        }
        let gone = |app: &Self, target: Option<Target>| match target {
            Some(Target::Entity(entity)) => app.scene.input.book.entry(entity).is_none(),
            _ => false,
        };
        if gone(self, self.interact.hover) {
            self.interact.hover = None;
        }
        if gone(self, self.interact.selected) {
            self.interact.selected = None;
        }
    }

    /// `,` and `.`: step the hover through what is drawn, nearest the player
    /// first.
    pub(crate) fn step_target(&mut self, forward: bool) {
        self.sync_interaction();
        let order = self.scene.nearest_first();
        if order.is_empty() {
            self.interact.hover = None;
            return;
        }
        let at = match self.interact.hover {
            Some(Target::Entity(entity)) => order.iter().position(|other| *other == entity),
            _ => None,
        };
        let next = match (at, forward) {
            (Some(index), true) => (index + 1) % order.len(),
            (Some(index), false) => (index + order.len() - 1) % order.len(),
            (None, true) => 0,
            (None, false) => order.len() - 1,
        };
        self.interact.pointer = None;
        self.interact.hover = Some(Target::Entity(order[next]));
    }

    /// Esc in the viewport: let go of the target and the camera's follow.
    pub(crate) fn clear_pointing(&mut self) {
        self.interact.hover = None;
        self.interact.selected = None;
        self.interact.pointer = None;
        self.scene.follow(None);
    }

    /// A left click that did not turn the view, at terminal cell
    /// `(col, row)`: WATCH selects, CONTROL acts.
    pub(crate) fn scene_click(&mut self, col: u16, row: u16) -> AppAction {
        self.sync_interaction();
        if !self.scene_pointable() {
            return AppAction::Terminal(TerminalAction::None);
        }
        let Some(target) = self
            .scope_cell(col, row)
            .and_then(|cell| self.top_target(cell))
        else {
            return AppAction::Terminal(TerminalAction::None);
        };
        self.pick_target(target)
    }

    /// `target` was clicked: WATCH selects it, CONTROL runs its first action.
    pub(crate) fn pick_target(&mut self, target: Target) -> AppAction {
        match self.interact.mode {
            Control::Watch => {
                self.interact.selected = Some(target);
                AppAction::Terminal(TerminalAction::None)
            }
            Control::Control => self.first_action(target),
        }
    }

    /// Enter: the minimenu in WATCH, the first action in CONTROL.
    pub(crate) fn scene_enter(&mut self) -> AppAction {
        self.sync_interaction();
        let Some(target) = self.keyed_target() else {
            return self.no_target();
        };
        match self.interact.mode {
            Control::Watch => {
                self.open_minimenu(target, None);
                AppAction::Terminal(TerminalAction::None)
            }
            Control::Control => self.first_action(target),
        }
    }

    /// `m`: the minimenu at the target.
    pub(crate) fn scene_menu_key(&mut self) -> AppAction {
        self.sync_interaction();
        match self.keyed_target() {
            Some(target) => self.open_minimenu(target, None),
            None => return self.no_target(),
        }
        AppAction::Terminal(TerminalAction::None)
    }

    /// Right click: the minimenu of what is under the pointer. `false` when
    /// there is nothing to point at (the pane's own menu opens instead).
    pub(crate) fn scene_right_click(&mut self, col: u16, row: u16) -> bool {
        self.sync_interaction();
        if !self.scene_pointable() {
            return false;
        }
        let Some(target) = self
            .scope_cell(col, row)
            .and_then(|cell| self.top_target(cell))
        else {
            return false;
        };
        self.open_minimenu(target, Some((col, row)));
        true
    }

    /// `W`: arm a routed walk to the target.
    pub(crate) fn scene_walk_key(&mut self) -> AppAction {
        self.sync_interaction();
        let Some(target) = self.keyed_target() else {
            return self.no_target();
        };
        match self.target_tile(target) {
            Some(tile) => self.run_game(GameAct {
                kind: ActKind::Routed(tile),
                label: "WalkTo (routed)".to_owned(),
            }),
            None => AppAction::Terminal(TerminalAction::None),
        }
    }

    /// `w a s d`: one tile relative to the camera, in CONTROL only.
    pub(crate) fn scene_step_key(&mut self, code: KeyCode) -> AppAction {
        self.sync_interaction();
        if self.interact.mode == Control::Watch {
            self.error = Some("WATCH: w a s d are off; g takes control".to_owned());
            return AppAction::Terminal(TerminalAction::None);
        }
        let Some(here) = self.here else {
            return AppAction::Terminal(TerminalAction::None);
        };
        let yaw = self.camera_yaw();
        let Some(delta) = compass_step(code, yaw) else {
            return AppAction::Terminal(TerminalAction::None);
        };
        let tile = WorldTile {
            x: here.x + delta.0,
            z: here.z + delta.1,
            level: here.level,
        };
        self.run_game(GameAct {
            kind: ActKind::Step(tile),
            label: format!("Step {}", compass_name(delta)),
        })
    }

    /// The camera's yaw as the viewport shows it, or north-up when it shows
    /// none.
    pub(crate) fn camera_yaw(&self) -> i32 {
        if self.scene_pointable() {
            self.scene.camera.angles().yaw
        } else {
            Angles::default().yaw
        }
    }

    /// What Enter, `m` and `W` act on: the hover, else the selection.
    fn keyed_target(&self) -> Option<Target> {
        self.interact.hover.or(self.interact.selected)
    }

    fn no_target(&mut self) -> AppAction {
        self.error = Some("No target: point at something, or press . to step to one".to_owned());
        AppAction::Terminal(TerminalAction::None)
    }
}
