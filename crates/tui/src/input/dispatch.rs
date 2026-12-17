use crate::app::{MarkAction, ProfileAction, SessionAction, SettingsAction, TerminalAction};
use frontend_core::{MarkOp, ReorderOp};

use crate::app::{AppAction, TuiApp};
use crate::commands::Command;
use crate::fleet::next_order;
use crate::fleet_card::CardPicker;
use crate::help::HelpState;
use crate::layout::{Pane, Screen};
use crate::log_pane::LogPaneState;
use crate::new_profile::NewProfileView;
use crate::overlay::{ConfirmKind, Modal};
use crate::palette::PaletteState;
#[cfg(feature = "js")]
use crate::profile_import::ImportView;

impl TuiApp {
    /// Run `command` if it is available now; otherwise say why on the
    /// message line. A fleet action goes to core as a plan; the dispatcher
    /// asks for confirmation only when the plan says so.
    pub fn run_command(&mut self, command: Command) -> AppAction {
        if let Err(reason) = command.availability(self) {
            return self.unavailable(command, reason);
        }
        dispatch_command(self, command)
    }
}

fn dispatch_command(app: &mut TuiApp, command: Command) -> AppAction {
    match command {
        Command::Help
        | Command::Palette
        | Command::ShowMessage
        | Command::ShowReason
        | Command::ManualWalk
        | Command::NewProfile => modal_command(app, command),
        Command::ShowFleet
        | Command::ShowView
        | Command::Show(_)
        | Command::CycleView
        | Command::ToggleMinimap
        | Command::ToggleFleetPane
        | Command::ToggleInspector => layout_command(app, command),
        Command::FocusNext
        | Command::FocusPrev
        | Command::SelectNextBot
        | Command::SelectPrevBot
        | Command::ToggleMouse => view_command(app, command),
        Command::PaneMenu | Command::CycleTheme | Command::ToggleSimpleMode => {
            pane_look_command(app, command)
        }
        Command::PickFleetCard
        | Command::CycleFleetSort
        | Command::FilterFleet
        | Command::PickWorld
        | Command::PickWorldMarked
        | Command::MarkAllShown
        | Command::UnmarkShown
        | Command::InvertShown
        | Command::MarkWhere(_)
        | Command::ClearMarks
        | Command::MoveProfileUp
        | Command::MoveProfileDown
        | Command::MoveMarkedToTop
        | Command::Login
        | Command::Logout
        | Command::Remove
        | Command::Fleet(_) => fleet_command(app, command),
        Command::Settings | Command::Loadouts | Command::Servers => popup_command(app, command),
        #[cfg(feature = "js")]
        Command::ImportProfiles => modal_command(app, command),
        _ => dispatch_rest(app, command),
    }
}

fn dispatch_rest(app: &mut TuiApp, command: Command) -> AppAction {
    match command {
        Command::ScriptBrowse
        | Command::ScriptStart
        | Command::ScriptPause
        | Command::ScriptStop
        | Command::ScriptParams => script_command(app, command),
        Command::MapSearch
        | Command::MapRecenter
        | Command::MapGroup
        | Command::MapWalk
        | Command::MapTeleport
        | Command::MapWilderness => map_command(app, command),
        Command::Quit
        | Command::DismissNotice
        | Command::SkipTutorial
        | Command::ToggleGameChat
        | Command::LogSave
        | Command::LogSessionFile => misc_command(app, command),
        #[cfg(any(feature = "js", feature = "luau"))]
        Command::ScriptLoad => script_command(app, command),
        #[cfg(feature = "js")]
        Command::ImportCatalog
        | Command::ScriptFailures
        | Command::ScriptReload
        | Command::ScriptReloadCancel => script_command(app, command),
        _ => AppAction::Terminal(TerminalAction::None),
    }
}

fn modal_command(app: &mut TuiApp, command: Command) -> AppAction {
    match command {
        Command::Help => {
            app.open_modal(Modal::Help(HelpState::default()));
            AppAction::Terminal(TerminalAction::None)
        }
        Command::Palette => {
            app.open_modal(Modal::Palette(PaletteState::default()));
            AppAction::Terminal(TerminalAction::None)
        }
        Command::ShowMessage => {
            let text = app.error.clone().unwrap_or_default();
            app.open_modal(Modal::Message {
                scroll: 0,
                title: "Message".into(),
                text,
            });
            AppAction::Terminal(TerminalAction::None)
        }
        Command::ShowReason => {
            let text = app
                .focused_reason()
                .map(|reason| reason.full().to_owned())
                .unwrap_or_default();
            app.open_modal(Modal::Message {
                scroll: 0,
                title: "Reason".into(),
                text,
            });
            AppAction::Terminal(TerminalAction::None)
        }
        Command::ManualWalk => {
            app.open_modal(Modal::Manual);
            AppAction::Terminal(TerminalAction::None)
        }
        Command::NewProfile => {
            app.open_modal(Modal::NewProfile(NewProfileView::default()));
            AppAction::Profile(ProfileAction::OpenNewProfile)
        }
        #[cfg(feature = "js")]
        Command::ImportProfiles => {
            app.open_modal(Modal::ProfileImport(ImportView::default()));
            AppAction::Terminal(TerminalAction::None)
        }
        _ => AppAction::Terminal(TerminalAction::None),
    }
}

/// The pane commands: which pane has the keys, the View mode, the side
/// panes and the minimap.
fn layout_command(app: &mut TuiApp, command: Command) -> AppAction {
    match command {
        Command::ShowFleet => app.show_fleet_pane(),
        Command::ShowView => app.show_view_pane(),
        Command::Show(screen) => return app.show_tab(screen),
        Command::CycleView => return app.cycle_view(),
        Command::ToggleMinimap => app.arrange.minimap = !app.arrange.minimap,
        Command::ToggleFleetPane => app.toggle_fleet_pane(),
        Command::ToggleInspector => app.toggle_inspector(),
        _ => {}
    }
    AppAction::Terminal(TerminalAction::None)
}

fn view_command(app: &mut TuiApp, command: Command) -> AppAction {
    match command {
        Command::FocusNext => {
            app.cycle_focus(true);
            AppAction::Terminal(TerminalAction::None)
        }
        Command::FocusPrev => {
            app.cycle_focus(false);
            AppAction::Terminal(TerminalAction::None)
        }
        Command::SelectNextBot => app.select_step(1),
        Command::SelectPrevBot => app.select_step(-1),
        Command::ToggleMouse => {
            app.mouse_capture = !app.mouse_capture;
            AppAction::Terminal(TerminalAction::MouseCapture(app.mouse_capture))
        }
        _ => AppAction::Terminal(TerminalAction::None),
    }
}

/// The pane menu and the saved look of the TUI.
fn pane_look_command(app: &mut TuiApp, command: Command) -> AppAction {
    match command {
        Command::PaneMenu => {
            let menu = app.pane_menu();
            app.open_modal(Modal::Context(menu));
            AppAction::Terminal(TerminalAction::None)
        }
        Command::CycleTheme => {
            app.look.cycle_theme();
            AppAction::Terminal(TerminalAction::None)
        }
        Command::ToggleSimpleMode => {
            app.look.toggle_simple_mode();
            AppAction::Terminal(TerminalAction::None)
        }
        _ => AppAction::Terminal(TerminalAction::None),
    }
}

fn fleet_command(app: &mut TuiApp, command: Command) -> AppAction {
    match command {
        Command::PickFleetCard
        | Command::CycleFleetSort
        | Command::FilterFleet
        | Command::PickWorld
        | Command::PickWorldMarked => fleet_sort_command(app, command),
        Command::MarkAllShown
        | Command::UnmarkShown
        | Command::InvertShown
        | Command::MarkWhere(_)
        | Command::ClearMarks => fleet_mark_command(command),
        _ => fleet_action_command(app, command),
    }
}

fn fleet_sort_command(app: &mut TuiApp, command: Command) -> AppAction {
    match command {
        Command::PickFleetCard => {
            app.open_modal(Modal::FleetCard(CardPicker::open(app)));
            AppAction::Terminal(TerminalAction::None)
        }
        Command::CycleFleetSort => AppAction::Fleet(crate::app::FleetAction::SetFleetSort(
            next_order(app.fleet_model.order()),
        )),
        Command::FilterFleet => {
            app.focus_pane(Pane::Fleet);
            app.table.editing = true;
            AppAction::Terminal(TerminalAction::None)
        }
        Command::PickWorld => {
            let Some(name) = app.cursor_profile() else {
                return AppAction::Terminal(TerminalAction::None);
            };
            AppAction::Fleet(crate::app::FleetAction::PickWorld(Some(name.to_owned())))
        }
        Command::PickWorldMarked => AppAction::Fleet(crate::app::FleetAction::PickWorld(None)),
        _ => AppAction::Terminal(TerminalAction::None),
    }
}

fn fleet_mark_command(command: Command) -> AppAction {
    match command {
        Command::MarkAllShown => AppAction::Marks(MarkAction::MarkFleet(MarkOp::Shown)),
        Command::UnmarkShown => AppAction::Marks(MarkAction::MarkFleet(MarkOp::UnmarkShown)),
        Command::InvertShown => AppAction::Marks(MarkAction::MarkFleet(MarkOp::InvertShown)),
        Command::MarkWhere(predicate) => {
            AppAction::Marks(MarkAction::MarkFleet(MarkOp::Where(predicate)))
        }
        Command::ClearMarks => AppAction::Marks(MarkAction::ClearMarks),
        _ => AppAction::Terminal(TerminalAction::None),
    }
}

fn fleet_action_command(app: &mut TuiApp, command: Command) -> AppAction {
    match command {
        Command::MoveProfileUp | Command::MoveProfileDown => fleet_reorder_profiles(app, &command),
        Command::MoveMarkedToTop => AppAction::Fleet(crate::app::FleetAction::ReorderProfiles(
            ReorderOp::MarkedToTop,
        )),
        Command::Login => AppAction::Session(SessionAction::Login),
        Command::Logout => AppAction::Session(SessionAction::Logout),
        Command::Remove => {
            if let Some(name) = app.focused_name() {
                app.confirm(ConfirmKind::Remove(name));
            }
            AppAction::Terminal(TerminalAction::None)
        }
        Command::Fleet(action) => AppAction::Fleet(crate::app::FleetAction::PlanFleet(action)),
        _ => AppAction::Terminal(TerminalAction::None),
    }
}

fn fleet_reorder_profiles(app: &mut TuiApp, command: &Command) -> AppAction {
    let delta = if *command == Command::MoveProfileUp {
        -1
    } else {
        1
    };
    if let Some(op) = app.table.reorder_step(&app.fleet_model, delta) {
        return AppAction::Fleet(crate::app::FleetAction::ReorderProfiles(op));
    }
    AppAction::Terminal(TerminalAction::None)
}

fn popup_command(app: &mut TuiApp, command: Command) -> AppAction {
    match command {
        Command::Settings => {
            app.modal = None;
            app.loadouts_state.open = false;
            app.params_state.open = false;
            if !app.settings_state.open {
                app.settings_state.open = true;
                app.settings_profile = None;
                app.settings_title.clear();
                app.settings_title.push_str(crate::settings::TITLE);
            }
            AppAction::Terminal(TerminalAction::None)
        }
        Command::Loadouts => {
            app.modal = None;
            app.settings_state.open = false;
            app.params_state.open = false;
            app.loadouts_state.reopen();
            AppAction::Terminal(TerminalAction::None)
        }
        Command::Servers => {
            app.modal = None;
            app.settings_state.open = false;
            app.loadouts_state.open = false;
            app.params_state.open = false;
            app.servers_state.reopen();
            AppAction::Terminal(TerminalAction::None)
        }
        _ => AppAction::Terminal(TerminalAction::None),
    }
}

fn script_command(app: &mut TuiApp, command: Command) -> AppAction {
    match command {
        Command::ScriptStart => {
            let quester_selected = app
                .script_sel
                .as_ref()
                .and_then(|selection| selection.compiled_id())
                == Some(frontend_core::scripts::CompiledCardId::QUESTER);
            if quester_selected && app.screen != Screen::Script {
                return app.show_screen(Screen::Script);
            }
            app.script_run(command)
        }
        Command::ScriptBrowse => script_show_run(app, command),
        #[cfg(any(feature = "js", feature = "luau"))]
        Command::ScriptLoad => script_show_run(app, command),
        #[cfg(feature = "js")]
        Command::ImportCatalog | Command::ScriptFailures => script_show_run(app, command),
        Command::ScriptPause | Command::ScriptStop | Command::ScriptParams => {
            app.script_run(command)
        }
        #[cfg(feature = "js")]
        Command::ScriptReload | Command::ScriptReloadCancel => app.script_run(command),
        _ => AppAction::Terminal(TerminalAction::None),
    }
}

fn script_show_run(app: &mut TuiApp, command: Command) -> AppAction {
    let show = if app.screen == Screen::Script {
        AppAction::Terminal(TerminalAction::None)
    } else {
        app.show_screen(Screen::Script)
    };
    let run = app.script_run(command);
    AppAction::batch(show, run)
}

fn map_command(app: &mut TuiApp, command: Command) -> AppAction {
    match command {
        Command::MapSearch => {
            app.open_map_search();
            AppAction::Terminal(TerminalAction::None)
        }
        Command::MapRecenter => {
            app.recenter_map();
            AppAction::Terminal(TerminalAction::None)
        }
        Command::MapGroup => app.toggle_walk_send_mode(),
        Command::MapWilderness => app.toggle_map_wilderness(),
        Command::MapWalk => app.map_enter(),
        Command::MapTeleport => {
            if let Some(pending) = app.map_model.pending() {
                return AppAction::Map(crate::app::MapAction::MapTeleport(pending.requested()));
            }
            AppAction::Terminal(TerminalAction::None)
        }
        _ => AppAction::Terminal(TerminalAction::None),
    }
}

fn misc_command(app: &mut TuiApp, command: Command) -> AppAction {
    match command {
        Command::Quit if app.names.is_empty() => {
            app.quit = true;
            AppAction::Session(SessionAction::Quit)
        }
        Command::Quit => {
            app.confirm(ConfirmKind::Quit);
            AppAction::Terminal(TerminalAction::None)
        }
        Command::DismissNotice => AppAction::Settings(SettingsAction::AckBackground),
        Command::SkipTutorial => AppAction::Settings(SettingsAction::SkipTutorial),
        Command::ToggleGameChat => {
            app.chat_data.show_game_chat = !app.chat_data.show_game_chat;
            AppAction::Terminal(TerminalAction::None)
        }
        Command::LogSave => AppAction::Terminal(TerminalAction::SaveLog),
        Command::LogSessionFile => AppAction::Terminal(TerminalAction::SetSessionLog(
            LogPaneState::session_file_toggled(),
        )),
        _ => AppAction::Terminal(TerminalAction::None),
    }
}
