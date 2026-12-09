//! Operator commands: one vocabulary for pane keys, visible buttons, the
//! command palette, context menus and the help overlay. A command knows its
//! label, its target scope and whether it is available (with the reason
//! when not); `TuiApp::run_command` executes it. Keys are context
//! shortcuts: each table below is routed only while its pane has keyboard
//! focus, so no letter leaks into another pane or a text field.

use frontend_core::{FleetAction, MarkPredicate};

use crate::app::{Refusal, TuiApp, WalkSendMode};
use crate::layout::Screen;
use crate::script_shape::SCRIPT_KEYS;

mod availability;
mod labels;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Help,
    Palette,
    Quit,
    ShowFleet,
    /// Focus the View pane (the full layout's centre pane).
    ShowView,
    Show(Screen),
    FocusNext,
    FocusPrev,
    SelectNextBot,
    SelectPrevBot,
    ToggleMouse,
    /// `v` in the View pane: show the next View mode (3D, Map, Off).
    CycleView,
    /// `M`: the Large layout's minimap above the Inspector tab.
    ToggleMinimap,
    /// `[`: hide or show the Fleet column.
    ToggleFleetPane,
    /// `]`: hide or show the Inspector.
    ToggleInspector,
    /// Open the menu of the commands of the pane the keyboard points at:
    /// what its action bar and keybar had no room for.
    PaneMenu,
    /// Show the next colour theme (amber, green, mono) and save it as the
    /// TUI's own choice; the panel keeps its own.
    CycleTheme,
    /// Switch between the full layout and the simple one and save the
    /// choice.
    ToggleSimpleMode,
    ShowMessage,
    /// Show the whole park or wait reason the Status and Script panes cut
    /// to one line.
    ShowReason,
    FilterFleet,
    /// Choose the card the fleet actions use (opens the card picker).
    PickFleetCard,
    /// Show the next fleet order (`SetFleetSort`): Load order, Name, Status,
    /// then Load order again.
    CycleFleetSort,
    /// Choose the world the fleet row under the cursor moves to (opens the
    /// world picker over that profile).
    PickWorld,
    /// Choose the world the marked rows move to (opens the same picker, no
    /// profile staged; with nothing marked, the loaded shown rows).
    PickWorldMarked,
    /// Mark every shown row (`MarkFleet(Shown)`).
    MarkAllShown,
    /// Unmark every shown row; hidden marks stay (`MarkFleet(UnmarkShown)`).
    UnmarkShown,
    /// Flip the mark of every shown row (`MarkFleet(InvertShown)`).
    InvertShown,
    /// Mark the shown rows in one status (`MarkFleet(Where(_))`).
    MarkWhere(MarkPredicate),
    ClearMarks,
    MoveProfileUp,
    MoveProfileDown,
    MoveMarkedToTop,
    #[cfg(feature = "js")]
    ImportProfiles,
    /// Add a profile to the vault with its own password (opens the
    /// shared New profile form).
    NewProfile,
    /// A fleet action over the marked profiles, or the loaded shown rows
    /// with no marks: core plans it (`PlanFleetAction`), the confirm
    /// overlay shows its prompt when it asks first.
    Fleet(FleetAction),
    Login,
    Logout,
    Remove,
    Settings,
    Loadouts,
    Servers,
    ManualWalk,
    DismissNotice,
    /// Skip the focused bot's tutorial (local debug): the core's one
    /// `SkipTutorial` command, offered as the panel's TutSkip is
    /// (`OperatorSession::tutorial_skip`).
    SkipTutorial,
    ScriptBrowse,
    ScriptStart,
    ScriptPause,
    ScriptStop,
    #[cfg(any(feature = "js", feature = "luau"))]
    ScriptLoad,
    ScriptParams,
    #[cfg(feature = "js")]
    ScriptReload,
    #[cfg(feature = "js")]
    ScriptReloadCancel,
    #[cfg(feature = "js")]
    ImportCatalog,
    /// Open the list of script cards that failed to load (Script tab).
    #[cfg(feature = "js")]
    ScriptFailures,
    ToggleGameChat,
    MapSearch,
    MapRecenter,
    MapGroup,
    MapWalk,
    MapTeleport,
    MapWilderness,
    LogSave,
    LogSessionFile,
}

/// Palette and help grouping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    App,
    Fleet,
    Bot,
    Script,
    Chat,
    Map,
    Logs,
    View,
    Config,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::App => "app",
            Group::Fleet => "fleet",
            Group::Bot => "bot",
            Group::Script => "script",
            Group::Chat => "chat",
            Group::Map => "map",
            Group::Logs => "logs",
            Group::View => "view",
            Group::Config => "config",
        }
    }
}

/// Fleet pane shortcuts: the card picker, the sort, the shown-row marks and
/// the fleet actions that live on the pane.
pub const FLEET_KEYS: &[(char, Command)] = &[
    ('c', Command::PickFleetCard),
    ('s', Command::CycleFleetSort),
    ('a', Command::MarkAllShown),
    ('A', Command::UnmarkShown),
    ('m', Command::Fleet(FleetAction::Login)),
    ('U', Command::Fleet(FleetAction::Logout)),
    ('W', Command::PickWorld),
    ('N', Command::NewProfile),
    ('T', Command::Fleet(FleetAction::Start)),
    ('E', Command::Fleet(FleetAction::Stop)),
];

/// Bot-tab shortcuts: they act on the selected bot, shown in the pane.
pub const BOT_KEYS: &[(char, Command)] = &[
    ('i', Command::Login),
    ('u', Command::Logout),
    ('x', Command::Remove),
    ('o', Command::Settings),
    ('l', Command::Loadouts),
    ('S', Command::Servers),
    ('w', Command::ManualWalk),
    ('n', Command::DismissNotice),
    ('k', Command::SkipTutorial),
];

/// View pane shortcuts.
pub const VIEW_KEYS: &[(char, Command)] =
    &[('v', Command::CycleView), ('M', Command::ToggleMinimap)];

/// Keys the Inspector takes on every tab.
pub const INSPECTOR_KEYS: &[(char, Command)] = &[('M', Command::ToggleMinimap)];

/// Config tab shortcuts: the popups, the layout and the colours.
pub const CONFIG_KEYS: &[(char, Command)] = &[
    ('o', Command::Settings),
    ('l', Command::Loadouts),
    ('S', Command::Servers),
    ('L', Command::ToggleSimpleMode),
    ('c', Command::CycleTheme),
];

pub const CHAT_KEYS: &[(char, Command)] = &[('p', Command::ToggleGameChat)];

pub const MAP_KEYS: &[(char, Command)] = &[
    ('/', Command::MapSearch),
    ('R', Command::MapRecenter),
    ('g', Command::MapGroup),
    ('t', Command::MapTeleport),
    ('w', Command::MapWilderness),
];

pub const LOG_KEYS: &[(char, Command)] = &[('w', Command::LogSave), ('F', Command::LogSessionFile)];

/// The script pane's command for one of `SCRIPT_KEYS`' names.
pub fn script_command(name: &str) -> Option<Command> {
    if let Some(command) = base_script_command(name) {
        return Some(command);
    }
    extended_script_command(name)
}

fn base_script_command(name: &str) -> Option<Command> {
    Some(match name {
        "Browse" => Command::ScriptBrowse,
        "Start" => Command::ScriptStart,
        "Pause" | "Resume" => Command::ScriptPause,
        "Stop" => Command::ScriptStop,
        "Params" => Command::ScriptParams,
        "Start fleet" => Command::Fleet(FleetAction::Start),
        "Stop fleet" => Command::Fleet(FleetAction::Stop),
        _ => return None,
    })
}

fn extended_script_command(name: &str) -> Option<Command> {
    match name {
        #[cfg(any(feature = "js", feature = "luau"))]
        "Load" => Some(Command::ScriptLoad),
        #[cfg(feature = "js")]
        "Reload" | "Confirm" => Some(Command::ScriptReload),
        #[cfg(feature = "js")]
        "Cancel" => Some(Command::ScriptReloadCancel),
        #[cfg(feature = "js")]
        "Failures" => Some(Command::ScriptFailures),
        _ => None,
    }
}

/// The script pane's key for `c`, if any (`SCRIPT_KEYS`, the same letters
/// the script buttons show).
pub fn script_key_command(c: char) -> Option<Command> {
    SCRIPT_KEYS
        .iter()
        .find(|(_, key)| *key == c)
        .and_then(|(name, _)| script_command(name))
}

fn table_key(table: &[(char, Command)], command: Command) -> Option<char> {
    table
        .iter()
        .find(|(_, bound)| *bound == command)
        .map(|(key, _)| *key)
}

/// The script pane's key bound to `command`, if any.
fn script_key_for_command(command: Command) -> Option<char> {
    SCRIPT_KEYS
        .iter()
        .find(|(name, _)| script_command(name) == Some(command))
        .map(|(_, key)| *key)
}

/// The pane key bound to `command`, for palette and button hints.
pub fn shortcut(command: Command) -> Option<char> {
    if command == Command::PaneMenu {
        return Some('.');
    }
    [
        FLEET_KEYS,
        BOT_KEYS,
        CONFIG_KEYS,
        VIEW_KEYS,
        CHAT_KEYS,
        MAP_KEYS,
        LOG_KEYS,
    ]
    .into_iter()
    .find_map(|table| table_key(table, command))
    .or_else(|| script_key_for_command(command))
}

impl Command {
    /// Every command the palette lists, in display order.
    pub const ALL: &'static [Command] = &[
        Command::Help,
        Command::Palette,
        Command::ShowFleet,
        Command::ShowView,
        Command::Show(crate::layout::Screen::Bot),
        Command::Show(crate::layout::Screen::Script),
        Command::Show(crate::layout::Screen::Map),
        Command::Show(crate::layout::Screen::Chat),
        Command::Show(crate::layout::Screen::Config),
        Command::Show(crate::layout::Screen::Logs),
        Command::CycleView,
        Command::ToggleMinimap,
        Command::ToggleFleetPane,
        Command::ToggleInspector,
        Command::FocusNext,
        Command::FocusPrev,
        Command::PaneMenu,
        Command::SelectNextBot,
        Command::SelectPrevBot,
        Command::FilterFleet,
        Command::PickFleetCard,
        Command::CycleFleetSort,
        Command::MarkAllShown,
        Command::UnmarkShown,
        Command::InvertShown,
        Command::MarkWhere(MarkPredicate::Ready),
        Command::MarkWhere(MarkPredicate::Idle),
        Command::MarkWhere(MarkPredicate::Running),
        Command::MarkWhere(MarkPredicate::LoggedOut),
        Command::MarkWhere(MarkPredicate::LoginError),
        Command::MarkWhere(MarkPredicate::NotLoaded),
        Command::ClearMarks,
        Command::MoveProfileUp,
        Command::MoveProfileDown,
        Command::MoveMarkedToTop,
        Command::Fleet(FleetAction::Login),
        Command::Fleet(FleetAction::Logout),
        Command::PickWorld,
        Command::PickWorldMarked,
        #[cfg(feature = "js")]
        Command::ImportProfiles,
        Command::Login,
        Command::Logout,
        Command::NewProfile,
        Command::Remove,
        Command::Settings,
        Command::Loadouts,
        Command::Servers,
        Command::ManualWalk,
        Command::DismissNotice,
        Command::SkipTutorial,
        Command::ScriptBrowse,
        Command::ScriptStart,
        Command::ScriptPause,
        Command::ScriptStop,
        #[cfg(any(feature = "js", feature = "luau"))]
        Command::ScriptLoad,
        Command::ScriptParams,
        #[cfg(feature = "js")]
        Command::ScriptReload,
        #[cfg(feature = "js")]
        Command::ScriptReloadCancel,
        Command::Fleet(FleetAction::Start),
        Command::Fleet(FleetAction::Stop),
        Command::Fleet(FleetAction::Assign),
        Command::Fleet(FleetAction::AssignRestart),
        Command::Fleet(FleetAction::CopySettings),
        #[cfg(feature = "js")]
        Command::ImportCatalog,
        #[cfg(feature = "js")]
        Command::ScriptFailures,
        Command::ToggleGameChat,
        Command::MapSearch,
        Command::MapRecenter,
        Command::MapGroup,
        Command::MapWalk,
        Command::MapTeleport,
        Command::MapWilderness,
        Command::LogSave,
        Command::LogSessionFile,
        Command::ShowMessage,
        Command::ShowReason,
        Command::CycleTheme,
        Command::ToggleSimpleMode,
        Command::ToggleMouse,
        Command::Quit,
    ];

    pub fn group(self) -> Group {
        if let Some(group) = js_group(self) {
            return group;
        }
        base_group(self)
    }

    /// The refusal of `self` for `reason` ([`Self::availability`]). The
    /// message line shows `"{label}: {reason}"`, and the message waits for
    /// `reason`'s precondition ([`Unavailable::need`]), so every key,
    /// palette entry and menu item that refuses gets the same resolution.
    /// When `self` runs an operator command, the session also logs the
    /// refusal at the command boundary; a command that only changes the
    /// screen logs nothing.
    pub fn refusal(self, app: &TuiApp, reason: Unavailable) -> Refusal {
        Refusal {
            command: self.operator_command(app),
            bot: self.refused_bot(app),
            reason: format!("{}: {}", self.label(app), reason.text()).into(),
            need: reason.need(),
        }
    }

    /// The bot `self` acts on, named on its refusal line: the focused bot
    /// for a command on the selected bot, none for a fleet or app command.
    fn refused_bot(self, app: &TuiApp) -> Option<String> {
        match self {
            Command::Login
            | Command::Logout
            | Command::Remove
            | Command::DismissNotice
            | Command::SkipTutorial
            | Command::ScriptStart
            | Command::ScriptPause
            | Command::ScriptStop
            | Command::MapTeleport => app.focused_name(),
            #[cfg(feature = "js")]
            Command::ScriptReload | Command::ScriptReloadCancel => app.focused_name(),
            Command::MapWalk if app.walk_send.mode != WalkSendMode::Group => app.focused_name(),
            _ => None,
        }
    }
}

/// The groups of the feature-gated commands.
fn js_group(command: Command) -> Option<Group> {
    match command {
        #[cfg(feature = "js")]
        Command::ImportProfiles => Some(Group::Fleet),
        #[cfg(any(feature = "js", feature = "luau"))]
        Command::ScriptLoad => Some(Group::Script),
        #[cfg(feature = "js")]
        Command::ScriptReload
        | Command::ScriptReloadCancel
        | Command::ImportCatalog
        | Command::ScriptFailures => Some(Group::Script),
        _ => None,
    }
}

/// The groups of every command the features leave enabled.
fn base_group(command: Command) -> Group {
    match command {
        Command::Help
        | Command::Palette
        | Command::Quit
        | Command::ShowFleet
        | Command::ShowView
        | Command::Show(_)
        | Command::FocusNext
        | Command::FocusPrev
        | Command::ToggleMouse
        | Command::ToggleFleetPane
        | Command::ToggleInspector
        | Command::PaneMenu
        | Command::ShowMessage
        | Command::ShowReason => Group::App,
        Command::CycleView | Command::ToggleMinimap => Group::View,
        Command::CycleTheme | Command::ToggleSimpleMode => Group::Config,
        Command::SelectNextBot
        | Command::SelectPrevBot
        | Command::FilterFleet
        | Command::PickFleetCard
        | Command::CycleFleetSort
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
        | Command::Fleet(FleetAction::Login | FleetAction::Logout | FleetAction::SwitchWorld(_))
        | Command::NewProfile => Group::Fleet,
        Command::Login
        | Command::Logout
        | Command::Remove
        | Command::Settings
        | Command::Loadouts
        | Command::Servers
        | Command::ManualWalk
        | Command::DismissNotice
        | Command::SkipTutorial => Group::Bot,
        Command::ScriptBrowse
        | Command::ScriptStart
        | Command::ScriptPause
        | Command::ScriptStop
        | Command::ScriptParams
        | Command::Fleet(
            FleetAction::Start
            | FleetAction::Stop
            | FleetAction::Assign
            | FleetAction::AssignRestart
            | FleetAction::CopySettings,
        ) => Group::Script,
        Command::ToggleGameChat => Group::Chat,
        Command::MapSearch
        | Command::MapRecenter
        | Command::MapGroup
        | Command::MapWalk
        | Command::MapTeleport
        | Command::MapWilderness => Group::Map,
        Command::LogSave | Command::LogSessionFile => Group::Logs,
        #[cfg(any(feature = "js", feature = "luau"))]
        _ => unreachable!("feature-gated commands are handled by js_group"),
    }
}

/// Why a command cannot run now ([`Command::availability`]): one missing
/// precondition each. The same value says what its refusal waits for
/// ([`Self::need`]) and checks whether that still holds ([`Self::missing`]),
/// so a refusal clears when, and only when, the gate that made it would
/// no longer give it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unavailable {
    NoMessage,
    /// The focused bot's script has no park or wait reason to show.
    NoReason,
    /// No script card failed to load.
    #[cfg(feature = "js")]
    NoLoadFailures,
    NoRowsShown,
    NoShownRowMarked,
    NoRowsMarked,
    NoCursorRow,
    NoRowsShownOrMarked,
    NoFleetCard,
    NotLoadOrder,
    NoRowAbove,
    NoRowBelow,
    NoRowsMarkedToMove,
    NoFocusedBot,
    /// Log out has nothing to cancel on the focused bot
    /// ([`frontend_core::LogoutEligibility`]).
    NotLoggedIn,
    NoPosition,
    NoNotice,
    NoScriptPicked,
    NoScriptToPause,
    NoScriptToStop,
    NoParamsCard,
    ParamsUnavailable,
    NoParams,
    #[cfg(feature = "js")]
    NoReloadCard,
    #[cfg(feature = "js")]
    NoReloadWaiting,
    NoScriptPaint,
    MapClosed,
    NoTile,
    /// The map's group walk has no checked bot (`TuiApp::map_enter`).
    NoCheckedBots,
    /// The simple layout has no View pane, minimap or Inspector column.
    SimpleLayout,
    /// Compact shows one pane; there are no side panes to hide.
    CompactLayout,
    /// The minimap needs the Large layout.
    NotLargeLayout,
    /// The core refuses the tutorial skip for this reason
    /// ([`frontend_core::OperatorSession::tutorial_skip`]).
    TutorialSkip(frontend_core::TutorialSkipRefusal),
}
