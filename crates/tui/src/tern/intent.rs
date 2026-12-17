//! What a pointer does in the cockpit, as the app's own paths: every
//! intent resolves to the same method, command or key the Ratatui panes
//! call, so a WATCH bot stays unmoved without the take-control prompt, a
//! refusal is worded the same and the session dispatches the same action.

use crate::app::TerminalAction;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use frontend_core::{OpRef, ThemePreset};

use crate::app::{AppAction, TuiApp};
use crate::commands::Command;
use crate::layout::{Pane, Screen};
use crate::overlay::Modal;
use crate::vector::scene::Target;

/// A fleet row's inline action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FleetOp {
    Connect,
    Disconnect,
    Start,
    Stop,
}

impl FleetOp {
    fn command(self) -> Command {
        match self {
            Self::Connect => Command::Login,
            Self::Disconnect => Command::Logout,
            Self::Start => Command::ScriptStart,
            Self::Stop => Command::ScriptStop,
        }
    }
}

/// One pointer action of the cockpit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Intent {
    Tab(Screen),
    Select(String),
    FleetOp(String, FleetOp),
    Control,
    Xray,
    Simple(bool),
    Theme(ThemePreset),
    NewProfile,
    Quit,
    ConfirmYes,
    ConfirmNo,
    Target(OpRef),
    TargetRow(OpRef, usize, String),
    Script(usize),
    ScriptStart,
    ScriptPause,
    ScriptStop,
    ScriptImport,
    CancelWalk,
}

/// Run `intent` on `app`; the session dispatches the action it returns.
pub fn apply(app: &mut TuiApp, intent: Intent) -> AppAction {
    match intent {
        Intent::Tab(_) | Intent::Select(_) | Intent::FleetOp(..) | Intent::NewProfile => {
            apply_fleet(app, intent)
        }
        Intent::Control | Intent::Xray | Intent::Simple(_) | Intent::Theme(_) | Intent::Quit => {
            apply_chrome(app, intent)
        }
        Intent::ConfirmYes | Intent::ConfirmNo => apply_confirm(app, &intent),
        Intent::Target(_) | Intent::TargetRow(..) => apply_target(app, intent),
        other => apply_script(app, other),
    }
}

fn apply_fleet(app: &mut TuiApp, intent: Intent) -> AppAction {
    match intent {
        Intent::Tab(screen) => {
            let action = app.show_screen(screen);
            app.focus_pane(Pane::View);
            action
        }
        Intent::Select(name) => app.select_bot(&name),
        Intent::FleetOp(name, op) => {
            let select = app.select_bot(&name);
            AppAction::batch(select, app.run_command(op.command()))
        }
        _ => app.run_command(Command::NewProfile),
    }
}

fn apply_chrome(app: &mut TuiApp, intent: Intent) -> AppAction {
    match intent {
        Intent::Control => app.toggle_control(),
        Intent::Xray => app.scene.toggle_xray(),
        Intent::Theme(theme) => app.look.set_theme(theme),
        Intent::Simple(on) if on != app.look.simple_mode => {
            return app.run_command(Command::ToggleSimpleMode);
        }
        Intent::Quit => return app.run_command(Command::Quit),
        _ => {}
    }
    AppAction::Terminal(TerminalAction::None)
}

fn apply_confirm(app: &mut TuiApp, intent: &Intent) -> AppAction {
    if !matches!(app.modal, Some(Modal::Confirm(_))) {
        return AppAction::Terminal(TerminalAction::None);
    }
    let code = if *intent == Intent::ConfirmYes {
        KeyCode::Enter
    } else {
        KeyCode::Esc
    };
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn apply_target(app: &mut TuiApp, intent: Intent) -> AppAction {
    match intent {
        Intent::Target(op) => app.pick_target(Target::Entity(op)),
        Intent::TargetRow(op, index, label) => {
            let row = app
                .menu_rows(Target::Entity(op))
                .into_iter()
                .nth(index)
                .filter(|row| row.label == label);
            match row {
                Some(row) => app.run_scene_act(row.act),
                None => {
                    app.error = Some("The target changed: pick its action again".to_owned());
                    AppAction::Terminal(TerminalAction::None)
                }
            }
        }
        _ => AppAction::Terminal(TerminalAction::None),
    }
}

fn apply_script(app: &mut TuiApp, intent: Intent) -> AppAction {
    match intent {
        Intent::Script(index) => {
            app.pick_script_card(index);
            AppAction::Terminal(TerminalAction::None)
        }
        Intent::ScriptStart => app.run_command(Command::ScriptStart),
        Intent::ScriptPause => app.run_command(Command::ScriptPause),
        Intent::ScriptStop => app.run_command(Command::ScriptStop),
        Intent::ScriptImport => import_catalog(app),
        _ => {
            app.map_model.clear_selection();
            app.walk_dest = None;
            AppAction::Terminal(TerminalAction::None)
        }
    }
}

#[cfg(feature = "js")]
fn import_catalog(app: &mut TuiApp) -> AppAction {
    app.run_command(Command::ImportCatalog)
}

#[cfg(not(feature = "js"))]
fn import_catalog(_app: &mut TuiApp) -> AppAction {
    AppAction::Terminal(TerminalAction::None)
}

#[cfg(test)]
#[path = "intent_tests.rs"]
mod tests;
