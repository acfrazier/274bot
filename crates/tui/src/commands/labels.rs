//! Command vocabulary tables: the palette labels, the short button labels,
//! the key hints and the target scope of every command. Kept apart from the
//! command definitions and availability in [`super::Command`].

use frontend_core::scripts::ScriptRunState;
use frontend_core::{FleetAction, MarkPredicate};

use super::{Command, Group};
use crate::app::{TuiApp, WalkSendMode};

/// The labels that do not depend on app state or a feature gate.
const STATIC_LABELS: &[(Command, &str)] = &[
    (Command::Help, "Help"),
    (Command::Palette, "Command palette"),
    (Command::Quit, "Quit"),
    (Command::ShowFleet, "Fleet"),
    (Command::ShowView, "View pane"),
    (Command::ToggleMinimap, "Minimap on/off (Large)"),
    (Command::ToggleFleetPane, "Hide / show the Fleet column"),
    (Command::ToggleInspector, "Hide / show the Inspector"),
    (Command::PaneMenu, "More commands of this pane…"),
    (Command::FocusNext, "Next pane"),
    (Command::FocusPrev, "Previous pane"),
    (Command::SelectNextBot, "Select next bot"),
    (Command::SelectPrevBot, "Select previous bot"),
    (Command::ShowMessage, "Show full message"),
    (Command::ShowReason, "Show full reason"),
    (Command::FilterFleet, "Filter fleet"),
    (Command::PickFleetCard, "Pick fleet card…"),
    (Command::CycleFleetSort, "Cycle fleet sort"),
    (Command::PickWorld, "Switch world of cursor row…"),
    (Command::PickWorldMarked, "Switch world of marked…"),
    (Command::MarkAllShown, "Mark shown rows"),
    (Command::UnmarkShown, "Unmark shown rows"),
    (Command::InvertShown, "Invert shown"),
    (Command::ClearMarks, "Clear row selection"),
    (Command::MoveProfileUp, "Move profile up"),
    (Command::MoveProfileDown, "Move profile down"),
    (Command::MoveMarkedToTop, "Move marked to top"),
    (Command::Login, "Log in"),
    (Command::Logout, "Log out"),
    (Command::NewProfile, "New profile"),
    (Command::Remove, "Remove from fleet…"),
    (Command::Settings, "Settings"),
    (Command::Loadouts, "Loadouts"),
    (Command::Servers, "Servers"),
    (Command::ManualWalk, "Manual walk (WASD)"),
    (Command::DismissNotice, "Got it (hide notice)"),
    (Command::ScriptBrowse, "Browse scripts"),
    (Command::ScriptStart, "Start script"),
    (Command::ScriptStop, "Stop script"),
    (Command::ScriptParams, "Script parameters"),
    (Command::ToggleGameChat, "Toggle game chat / script paint"),
    (Command::MapSearch, "Map: search, or pick a town"),
    (Command::MapRecenter, "Map: recenter"),
    (Command::MapGroup, "Map: toggle group send"),
    (Command::MapWalk, "Map: walk to selection"),
    (Command::MapTeleport, "Map: teleport (local debug)"),
    (Command::MapWilderness, "Map: toggle wilderness overlay"),
    (Command::LogSave, "Log: save"),
    (Command::LogSessionFile, "Log: session file on/off"),
];

/// The short button labels (the visible `[Label k]` buttons); every other
/// command's button falls back to its palette label.
const SHORT_BUTTONS: &[(Command, &str)] = &[
    (Command::Fleet(FleetAction::Login), "Login"),
    (Command::Fleet(FleetAction::Logout), "Logout"),
    (Command::Fleet(FleetAction::Start), "Start"),
    (Command::Fleet(FleetAction::Stop), "Stop"),
    (Command::NewProfile, "+New"),
    (Command::PickWorld, "World"),
    (Command::PaneMenu, "More"),
    (Command::Remove, "Remove"),
    (Command::ManualWalk, "Manual walk"),
    (Command::DismissNotice, "Got it"),
    (Command::MapWalk, "Walk"),
    (Command::MapTeleport, "Teleport"),
    (Command::MapWilderness, "Wilderness"),
    (Command::MapGroup, "Group"),
    (Command::MapSearch, "Search"),
    (Command::ShowMessage, "Full message"),
    (Command::ShowReason, "Full reason"),
    (Command::ToggleSimpleMode, "Layout"),
    (Command::CycleTheme, "Theme"),
];

/// The global key hints the palette and help show; pane keys are not
/// listed (the pane shows them) and unbound commands show nothing.
const HINTS: &[(Command, &str)] = &[
    (Command::Help, "F1 ?"),
    (Command::Palette, "^P :"),
    (Command::Quit, "^Q q"),
    (Command::ShowFleet, "F2"),
    (Command::ShowView, "F3"),
    (Command::ToggleFleetPane, "["),
    (Command::ToggleInspector, "]"),
    (Command::FocusNext, "Tab"),
    (Command::FocusPrev, "S-Tab"),
    (Command::MoveProfileUp, "Alt-Up"),
    (Command::MoveProfileDown, "Alt-Down"),
    (Command::FilterFleet, "/"),
];

impl Command {
    pub fn label(self, app: &TuiApp) -> &'static str {
        if let Some(label) = state_label(self, app) {
            return label;
        }
        match self {
            Command::Show(screen) => screen.label(),
            Command::MarkWhere(predicate) => mark_where_label(predicate),
            Command::Fleet(action) => fleet_label(action),
            Command::SkipTutorial => frontend_core::TUTORIAL_SKIP_LABEL,
            _ => static_label(self),
        }
    }

    /// Short button label (the visible `[Label k]` buttons).
    pub fn button(self, app: &TuiApp) -> &'static str {
        SHORT_BUTTONS
            .iter()
            .find(|(command, _)| *command == self)
            .map_or(self.label(app), |(_, label)| *label)
    }

    /// The key hint the palette and help show (global keys or the pane key).
    pub fn hint(self) -> Option<&'static str> {
        if let Command::Show(screen) = self {
            return Some(screen.key());
        }
        HINTS
            .iter()
            .find(|(command, _)| *command == self)
            .map(|(_, hint)| *hint)
    }

    /// Who the command acts on, spelled out for the palette. The counts
    /// are the core fleet model's; the targets themselves are core's plan.
    pub fn scope(self, app: &TuiApp) -> String {
        if let Some(scope) = fleet_scope_text(self, app) {
            return scope;
        }
        if let Some(scope) = script_scope_text(self) {
            return scope;
        }
        group_scope(self, app)
    }
}

/// The labels that depend on app state: mouse capture, the script pause
/// state and the reload confirmation.
fn state_label(command: Command, app: &TuiApp) -> Option<&'static str> {
    if let Some(label) = look_label(command, app) {
        return Some(label);
    }
    match command {
        Command::ToggleMouse if app.mouse_capture => Some("Mouse capture off (terminal copy)"),
        Command::ToggleMouse => Some("Mouse capture on"),
        Command::ScriptPause if app.script_state == ScriptRunState::Paused => Some("Resume script"),
        Command::ScriptPause => Some("Pause script"),
        #[cfg(feature = "js")]
        Command::ScriptReload if app.reload_confirm => Some("Confirm reload"),
        #[cfg(feature = "js")]
        Command::ScriptReload => Some("Reload script"),
        _ => None,
    }
}

/// The labels of the commands that show what they will switch to: the
/// colour theme, the layout and the View mode.
fn look_label(command: Command, app: &TuiApp) -> Option<&'static str> {
    match command {
        Command::CycleTheme => Some(theme_label(app.look.theme)),
        Command::ToggleSimpleMode if app.look.simple_mode => {
            Some("Simple layout: on (switch to the full layout)")
        }
        Command::ToggleSimpleMode => Some("Simple layout: off (switch to the simple layout)"),
        Command::CycleView => Some(view_label(app.arrange.view_mode)),
        _ => None,
    }
}

/// The View command's label: the mode shown and the one it shows next.
fn view_label(mode: crate::arrange::ViewMode) -> &'static str {
    match mode {
        crate::arrange::ViewMode::ThreeD => "View: 3D (next: map)",
        crate::arrange::ViewMode::Map => "View: map (next: off)",
        crate::arrange::ViewMode::Off => "View: off (next: 3D)",
    }
}

/// The theme command's label: the theme in use and the one it shows next.
fn theme_label(theme: frontend_core::ThemePreset) -> &'static str {
    use frontend_core::ThemePreset;
    match theme {
        ThemePreset::Amber => "Theme: amber (next: green)",
        ThemePreset::Green => "Theme: green (next: mono)",
        ThemePreset::Mono => "Theme: mono (next: amber)",
    }
}

/// The labels of the feature-gated commands.
fn js_label(command: Command) -> Option<&'static str> {
    match command {
        #[cfg(feature = "js")]
        Command::ImportProfiles => Some("Import rs2b0t profiles…"),
        #[cfg(any(feature = "js", feature = "luau"))]
        Command::ScriptLoad => Some("Load script file"),
        #[cfg(feature = "js")]
        Command::ScriptReloadCancel => Some("Cancel reload"),
        #[cfg(feature = "js")]
        Command::ImportCatalog => Some("Import rs2b0t catalog"),
        #[cfg(feature = "js")]
        Command::ScriptFailures => Some("Script: load failures"),
        _ => None,
    }
}

/// The static-table label of `command`, after the state and feature-gated
/// labels had their chance.
fn static_label(command: Command) -> &'static str {
    if let Some(label) = js_label(command) {
        return label;
    }
    STATIC_LABELS
        .iter()
        .find(|(entry, _)| *entry == command)
        .map(|(_, label)| *label)
        .unwrap_or("Command")
}

fn fleet_label(action: FleetAction) -> &'static str {
    match action {
        FleetAction::Start => "Start fleet",
        FleetAction::Stop => "Stop fleet",
        FleetAction::Assign => "Assign",
        FleetAction::AssignRestart => "Assign & restart",
        FleetAction::Login => "Load + log in fleet",
        FleetAction::Logout => "Log out fleet",
        FleetAction::CopySettings => "Copy settings",
        FleetAction::SwitchWorld(_) => "Switch world",
    }
}

/// The palette label of a status mark: `Mark by status: <label>`. The
/// label text is core's ([`MarkPredicate::label`]); the pair is spelled
/// out because a command label is a `&'static str`.
fn mark_where_label(predicate: MarkPredicate) -> &'static str {
    match predicate {
        MarkPredicate::Ready => "Mark by status: ready",
        MarkPredicate::Idle => "Mark by status: idle",
        MarkPredicate::Running => "Mark by status: running",
        MarkPredicate::LoggedOut => "Mark by status: logged out",
        MarkPredicate::LoginError => "Mark by status: login error",
        MarkPredicate::NotLoaded => "Mark by status: not loaded",
    }
}

/// The scope text of the fleet-table commands.
fn fleet_scope_text(command: Command, app: &TuiApp) -> Option<String> {
    match command {
        Command::Fleet(FleetAction::CopySettings) => {
            let source = app.focused_name().unwrap_or_else(|| "no bot".into());
            Some(format!("{source} to {}", fleet_scope(app)))
        }
        Command::Fleet(_) => Some(fleet_scope(app)),
        Command::PickFleetCard => Some("fleet card".into()),
        Command::CycleTheme | Command::ToggleSimpleMode => Some("TUI look".into()),
        Command::CycleFleetSort => Some("fleet order".into()),
        Command::PickWorld => Some(app.cursor_profile().map_or_else(
            || "no row under the cursor".to_string(),
            |name| format!("BOT {name}"),
        )),
        Command::PickWorldMarked => Some(fleet_scope(app)),
        Command::MarkAllShown
        | Command::UnmarkShown
        | Command::InvertShown
        | Command::MarkWhere(_) => Some("shown rows".into()),
        _ => None,
    }
}

/// The scope text of the script and vault commands.
fn script_scope_text(command: Command) -> Option<String> {
    match command {
        Command::NewProfile => Some("vault".into()),
        #[cfg(feature = "js")]
        Command::ImportProfiles => Some("vault".into()),
        Command::ScriptBrowse => Some("script library".into()),
        #[cfg(any(feature = "js", feature = "luau"))]
        Command::ScriptLoad => Some("script library".into()),
        #[cfg(feature = "js")]
        Command::ImportCatalog | Command::ScriptFailures => Some("script library".into()),
        _ => None,
    }
}

/// The scope of every command the fleet and script tables leave to its
/// group, with the walk and bot exceptions.
fn group_scope(command: Command, app: &TuiApp) -> String {
    match command.group() {
        Group::App => "app".into(),
        Group::Logs => "log".into(),
        Group::View => "view".into(),
        Group::Config => "app".into(),
        Group::Fleet => "fleet table".into(),
        Group::Map
            if matches!(command, Command::MapWalk) && app.walk_send.mode == WalkSendMode::Group =>
        {
            format!(
                "{} selected bots",
                app.walk_send.checked_count(app.fleet_model.marks())
            )
        }
        Group::Map if !matches!(command, Command::MapWalk | Command::MapTeleport) => "map".into(),
        Group::Bot if command == Command::Loadouts => "loadout store".into(),
        Group::Bot if command == Command::Servers => "server roster".into(),
        Group::Script | Group::Bot | Group::Chat | Group::Map => bot_scope(app),
    }
}

/// The focused bot, named for the scope line.
fn bot_scope(app: &TuiApp) -> String {
    match app.focused_name() {
        Some(name) => format!("BOT {name}"),
        None => "no bot selected".to_string(),
    }
}

/// The marked rows, or every shown loaded row, as the fleet scope line.
fn fleet_scope(app: &TuiApp) -> String {
    let counts = app.fleet_model.counts();
    if counts.marked() > 0 {
        format!("{} marked bots", counts.marked())
    } else {
        format!("all {} shown", counts.shown_loaded())
    }
}
