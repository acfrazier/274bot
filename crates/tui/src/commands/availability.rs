//! Command availability and execution: the first missing precondition per
//! command ([`Command::availability`]), the operator command a refusal
//! logs ([`Command::operator_command`]), and the reason text, the still-
//! missing check and the wait target of every [`Unavailable`] gate. Kept
//! apart from the command vocabulary in [`super::Command`].

#[cfg(feature = "js")]
use frontend_core::command::CatalogCommand;
use frontend_core::command::{
    AccountCommand, FleetCommand, MapCommand, NoticesCommand, PreferencesCommand, ProfileCommand,
    RunCommand, ScriptsCommand, SessionCommand,
};
use frontend_core::scripts::ScriptRunState;
use frontend_core::{MarkOp, OperatorCommand};

use crate::app::{ErrorNeed, TuiApp, WalkSendMode};

use super::{Command, Unavailable};

impl Command {
    /// `Err(reason)` when the command cannot run now: the first missing
    /// precondition, in the order the command checks them. The tutorial
    /// skip mirrors the core's enablement each pump.
    pub fn availability(self, app: &TuiApp) -> Result<(), Unavailable> {
        use Unavailable::*;
        if self == Command::SkipTutorial {
            return app.tutorial_skip.map_err(TutorialSkip);
        }
        match self
            .preconditions()
            .iter()
            .find(|reason| reason.missing(app))
        {
            Some(&reason) => Err(reason),
            None => Ok(()),
        }
    }

    /// The first missing preconditions of `self`, empty when the command
    /// has none.
    fn preconditions(self) -> &'static [Unavailable] {
        fleet_preconditions(self)
            .or_else(|| reorder_preconditions(self))
            .or_else(|| session_preconditions(self))
            .or_else(|| script_preconditions(self))
            .or_else(|| reload_preconditions(self))
            .or_else(|| map_preconditions(self))
            .unwrap_or(&[])
    }

    /// The operator command `self` runs, for the refusal line the command
    /// boundary writes when `self` is unavailable ([`Self::availability`]).
    /// `None` for a command that only changes what the screen shows (a
    /// pane, a picker, a popup, a map view toggle): refusing it refuses no
    /// operator command.
    pub(super) fn operator_command(self, app: &TuiApp) -> Option<OperatorCommand> {
        fleet_operator_command(self)
            .or_else(|| reorder_operator_command(self, app))
            .or_else(|| session_operator_command(self))
            .or_else(|| map_log_operator_command(self, app))
            .or_else(|| script_operator_command(self, app))
    }
}

/// The missing preconditions of the fleet-table mark and picker commands.
fn fleet_preconditions(command: Command) -> Option<&'static [Unavailable]> {
    use Unavailable::*;
    match command {
        Command::MarkAllShown | Command::InvertShown | Command::MarkWhere(_) => {
            Some(&[NoRowsShown])
        }
        Command::UnmarkShown => Some(&[NoShownRowMarked]),
        Command::ClearMarks => Some(&[NoRowsMarked]),
        Command::PickWorld => Some(&[NoCursorRow]),
        Command::PickWorldMarked => Some(&[NoRowsShownOrMarked]),
        Command::Fleet(action) if action.needs_card() => Some(&[NoFleetCard]),
        _ => None,
    }
}

/// The missing preconditions of the profile reorder commands.
fn reorder_preconditions(command: Command) -> Option<&'static [Unavailable]> {
    use Unavailable::*;
    match command {
        Command::MoveProfileUp => Some(&[NotLoadOrder, NoRowAbove]),
        Command::MoveProfileDown => Some(&[NotLoadOrder, NoRowBelow]),
        Command::MoveMarkedToTop => Some(&[NotLoadOrder, NoRowsMarkedToMove]),
        _ => None,
    }
}

/// The missing preconditions of the session and Bot-tab commands.
fn session_preconditions(command: Command) -> Option<&'static [Unavailable]> {
    use Unavailable::*;
    match command {
        Command::ShowMessage => Some(&[NoMessage]),
        Command::ShowReason => Some(&[NoReason]),
        Command::Logout => Some(&[NoFocusedBot, NotLoggedIn]),
        Command::Login | Command::Remove => Some(&[NoFocusedBot]),
        Command::ManualWalk => Some(&[NoFocusedBot, NoPosition]),
        Command::DismissNotice => Some(&[NoNotice]),
        _ => None,
    }
}

/// The missing preconditions of the script commands.
fn script_preconditions(command: Command) -> Option<&'static [Unavailable]> {
    use Unavailable::*;
    match command {
        Command::ScriptStart => Some(&[NoFocusedBot, NoScriptPicked]),
        Command::ScriptPause => Some(&[NoFocusedBot, NoScriptToPause]),
        Command::ScriptStop => Some(&[NoFocusedBot, NoScriptToStop]),
        Command::ScriptParams => Some(&[NoParamsCard, ParamsUnavailable, NoParams]),
        Command::ToggleGameChat => Some(&[NoScriptPaint]),
        #[cfg(feature = "js")]
        Command::ScriptFailures => Some(&[NoLoadFailures]),
        _ => None,
    }
}

/// The missing preconditions of the reload commands.
fn reload_preconditions(command: Command) -> Option<&'static [Unavailable]> {
    match command {
        #[cfg(feature = "js")]
        Command::ScriptReload => Some(&[Unavailable::NoReloadCard]),
        #[cfg(feature = "js")]
        Command::ScriptReloadCancel => Some(&[Unavailable::NoReloadWaiting]),
        _ => None,
    }
}

/// The missing preconditions of the map commands.
fn map_preconditions(command: Command) -> Option<&'static [Unavailable]> {
    use Unavailable::*;
    match command {
        Command::MapSearch | Command::MapRecenter | Command::MapGroup | Command::MapWilderness => {
            Some(&[MapClosed])
        }
        Command::MapWalk | Command::MapTeleport => Some(&[MapClosed, NoTile]),
        _ => layout_preconditions(command),
    }
}

/// The missing preconditions of the pane layout commands.
fn layout_preconditions(command: Command) -> Option<&'static [Unavailable]> {
    use Unavailable::*;
    match command {
        Command::ShowView | Command::CycleView => Some(&[SimpleLayout]),
        Command::ToggleInspector => Some(&[SimpleLayout, CompactLayout]),
        Command::ToggleFleetPane => Some(&[CompactLayout]),
        Command::ToggleMinimap => Some(&[SimpleLayout, NotLargeLayout]),
        _ => None,
    }
}

/// The operator commands of the fleet-table mark and picker commands.
fn fleet_operator_command(command: Command) -> Option<OperatorCommand> {
    Some(match command {
        Command::Fleet(action) => OperatorCommand::Fleet(FleetCommand::PlanFleetAction(action)),
        Command::MarkAllShown => OperatorCommand::Fleet(FleetCommand::MarkFleet(MarkOp::Shown)),
        Command::UnmarkShown => {
            OperatorCommand::Fleet(FleetCommand::MarkFleet(MarkOp::UnmarkShown))
        }
        Command::InvertShown => {
            OperatorCommand::Fleet(FleetCommand::MarkFleet(MarkOp::InvertShown))
        }
        Command::MarkWhere(predicate) => {
            OperatorCommand::Fleet(FleetCommand::MarkFleet(MarkOp::Where(predicate)))
        }
        Command::ClearMarks => OperatorCommand::Fleet(FleetCommand::ClearMarks),
        _ => return None,
    })
}

/// The operator commands of the profile reorder and fleet sort commands.
fn reorder_operator_command(command: Command, app: &TuiApp) -> Option<OperatorCommand> {
    match command {
        Command::MoveProfileUp | Command::MoveProfileDown | Command::MoveMarkedToTop => {
            Some(OperatorCommand::Fleet(FleetCommand::ReorderProfiles))
        }
        Command::CycleFleetSort => Some(OperatorCommand::Fleet(FleetCommand::SetFleetSort(
            crate::fleet::next_order(app.fleet_model.order()),
        ))),
        _ => None,
    }
}

/// The operator commands of the session and Bot-tab commands.
fn session_operator_command(command: Command) -> Option<OperatorCommand> {
    Some(match command {
        Command::Login => OperatorCommand::Session(SessionCommand::Login),
        Command::Logout => OperatorCommand::Session(SessionCommand::Logout),
        Command::Remove => OperatorCommand::Session(SessionCommand::Remove),
        Command::DismissNotice => OperatorCommand::Preferences(PreferencesCommand::Notices(
            NoticesCommand::AcknowledgeNotice,
        )),
        Command::SkipTutorial => {
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SkipTutorial))
        }
        _ => return None,
    })
}

/// The operator commands of the map and log commands.
fn map_log_operator_command(command: Command, app: &TuiApp) -> Option<OperatorCommand> {
    Some(match command {
        Command::MapWalk if app.walk_send.mode == WalkSendMode::Group => {
            OperatorCommand::Map(MapCommand::GroupWalk)
        }
        Command::MapWalk => OperatorCommand::Map(MapCommand::WalkTo),
        Command::MapTeleport => OperatorCommand::Map(MapCommand::Teleport),
        Command::LogSave => {
            OperatorCommand::Preferences(PreferencesCommand::Notices(NoticesCommand::SaveLog))
        }
        _ => return None,
    })
}

/// The operator commands of the script commands.
fn script_operator_command(command: Command, app: &TuiApp) -> Option<OperatorCommand> {
    Some(match command {
        Command::ScriptStart => {
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::StartScript))
        }
        Command::ScriptPause if app.script_state == ScriptRunState::Paused => {
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::ResumeScript))
        }
        Command::ScriptPause => {
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::PauseScript))
        }
        Command::ScriptStop => {
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::StopScript))
        }
        #[cfg(feature = "js")]
        Command::ScriptReload if app.reload_confirm => {
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ConfirmReload))
        }
        #[cfg(feature = "js")]
        Command::ScriptReload => {
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ReloadScripts))
        }
        #[cfg(feature = "js")]
        Command::ScriptReloadCancel => {
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::CancelReload))
        }
        _ => return None,
    })
}

/// The reason text of every gate that is a plain string.
const UNAVAILABLE_TEXT: &[(Unavailable, &str)] = &[
    (Unavailable::NoMessage, "no message"),
    (Unavailable::NoReason, "no script reason to show"),
    #[cfg(feature = "js")]
    (Unavailable::NoLoadFailures, "no script failed to load"),
    (Unavailable::NoRowsShown, "no rows shown"),
    (Unavailable::NoShownRowMarked, "no shown row is marked"),
    (Unavailable::NoRowsMarked, "no rows selected"),
    (Unavailable::NoCursorRow, "no fleet row under the cursor"),
    (Unavailable::NoRowsShownOrMarked, "no rows shown or marked"),
    (Unavailable::NoFleetCard, "pick a card first"),
    (Unavailable::NotLoadOrder, "choose Load order to reorder"),
    (Unavailable::NoRowAbove, "no shown row above the cursor"),
    (Unavailable::NoRowBelow, "no shown row below the cursor"),
    (
        Unavailable::NoRowsMarkedToMove,
        "mark fleet rows first (Space)",
    ),
    (
        Unavailable::NoFocusedBot,
        "no bot selected (Fleet: Enter or click a row)",
    ),
    (
        Unavailable::NotLoggedIn,
        frontend_core::LogoutEligibility::REFUSAL,
    ),
    (
        Unavailable::NoPosition,
        "the bot has no observed position yet",
    ),
    (Unavailable::NoNotice, "no background-bots notice"),
    (Unavailable::NoScriptPicked, "browse to pick a script first"),
    (Unavailable::NoScriptToPause, "no running script"),
    (Unavailable::NoScriptToStop, "no script running"),
    (Unavailable::NoParamsCard, "pick a script first"),
    #[cfg(feature = "js")]
    (Unavailable::NoReloadCard, "pick a script first"),
    (
        Unavailable::ParamsUnavailable,
        "the selected script parameters are unavailable",
    ),
    (
        Unavailable::NoParams,
        "the selected script has no parameters",
    ),
    #[cfg(feature = "js")]
    (
        Unavailable::NoReloadWaiting,
        "no reload awaiting confirmation",
    ),
    (Unavailable::NoScriptPaint, "no script paint to toggle"),
    (Unavailable::MapClosed, "open the Map first (F6)"),
    (Unavailable::NoTile, "select a tile first (Enter or click)"),
    (Unavailable::NoCheckedBots, "no bots selected"),
    (
        Unavailable::SimpleLayout,
        "the simple layout has no View pane (Config: L switches layout)",
    ),
    (
        Unavailable::CompactLayout,
        "this terminal shows one pane (F2 opens the Fleet drawer)",
    ),
    (
        Unavailable::NotLargeLayout,
        "the minimap needs a Large terminal (160x45)",
    ),
];

impl Unavailable {
    /// The reason as the message line and the palette show it.
    pub fn text(self) -> &'static str {
        if let Unavailable::TutorialSkip(refusal) = self {
            return refusal.text();
        }
        UNAVAILABLE_TEXT
            .iter()
            .find(|(reason, _)| *reason == self)
            .map(|(_, text)| *text)
            .unwrap_or("unavailable")
    }

    /// Whether the precondition is still missing in `app`.
    pub fn missing(self, app: &TuiApp) -> bool {
        if let Unavailable::TutorialSkip(refusal) = self {
            return app.tutorial_skip == Err(refusal);
        }
        missing_reason(self, app)
    }

    /// What a refusal for this reason waits for: the precondition itself,
    /// so the action that supplies it clears the message. "No message" is
    /// the one exception: its own refusal is a message, so it would clear
    /// itself at once; a newer message or the timeout replaces it.
    pub fn need(self) -> Option<ErrorNeed> {
        match self {
            Unavailable::NoMessage => None,
            reason => Some(ErrorNeed::Precondition(reason)),
        }
    }
}

/// Whether a fleet-model gate is still missing.
fn fleet_missing(reason: Unavailable, app: &TuiApp) -> Option<bool> {
    match reason {
        Unavailable::NoRowsShown => Some(app.fleet_model.shown().is_empty()),
        Unavailable::NoShownRowMarked => Some(app.fleet_model.counts().shown_marked() == 0),
        Unavailable::NoRowsMarked | Unavailable::NoRowsMarkedToMove => {
            Some(app.fleet_model.marks().is_empty())
        }
        Unavailable::NoRowsShownOrMarked => {
            Some(app.fleet_model.marks().is_empty() && app.fleet_model.shown().is_empty())
        }
        Unavailable::NoFleetCard => Some(app.fleet_model.card().is_own()),
        Unavailable::NotLoadOrder => {
            Some(app.fleet_model.order() != frontend_core::FleetOrder::LoadOrder)
        }
        _ => None,
    }
}

/// Whether a fleet-table gate (cursor row, reorder step) is still missing.
fn table_missing(reason: Unavailable, app: &TuiApp) -> Option<bool> {
    match reason {
        Unavailable::NoCursorRow => Some(app.cursor_profile().is_none()),
        Unavailable::NoRowAbove => Some(app.table.reorder_step(&app.fleet_model, -1).is_none()),
        Unavailable::NoRowBelow => Some(app.table.reorder_step(&app.fleet_model, 1).is_none()),
        _ => None,
    }
}

/// Whether a session gate (message, reason, focus, position, notice) is
/// still missing.
fn session_missing(reason: Unavailable, app: &TuiApp) -> Option<bool> {
    match reason {
        Unavailable::NoMessage => Some(app.error.is_none()),
        Unavailable::NoReason => Some(app.focused_reason().is_none()),
        Unavailable::NoFocusedBot => Some(!app.has_focus()),
        Unavailable::NotLoggedIn => Some(!app.focused_logout_eligible()),
        Unavailable::NoPosition => Some(app.here.is_none()),
        Unavailable::NoNotice => Some(app.background_notice.is_none()),
        _ => None,
    }
}

/// Whether a script gate is still missing.
fn script_missing(reason: Unavailable, app: &TuiApp) -> Option<bool> {
    match reason {
        Unavailable::NoScriptPicked | Unavailable::NoParamsCard => Some(app.script_sel.is_none()),
        Unavailable::NoScriptToPause => Some(!matches!(
            app.script_state,
            ScriptRunState::Running | ScriptRunState::Paused
        )),
        Unavailable::NoScriptToStop => {
            Some(app.script_state == ScriptRunState::Idle && !app.script_queued)
        }
        Unavailable::ParamsUnavailable => Some(app.params_unavailable.is_some()),
        Unavailable::NoParams => Some(app.params_schema.as_ref().is_empty()),
        _ => None,
    }
}

/// Whether a reload or paint gate is still missing.
fn reload_missing(reason: Unavailable, app: &TuiApp) -> Option<bool> {
    match reason {
        #[cfg(feature = "js")]
        Unavailable::NoLoadFailures => Some(app.script_failures.is_empty()),
        #[cfg(feature = "js")]
        Unavailable::NoReloadCard => Some(!app.reload_confirm && app.script_sel.is_none()),
        #[cfg(feature = "js")]
        Unavailable::NoReloadWaiting => Some(!app.reload_confirm),
        Unavailable::NoScriptPaint => Some(app.chat_data.script_paint.is_none()),
        _ => None,
    }
}

/// Whether a map gate is still missing.
fn map_missing(reason: Unavailable, app: &TuiApp) -> Option<bool> {
    match reason {
        Unavailable::MapClosed => Some(!app.map_active),
        Unavailable::NoTile => Some(app.map_model.pending().is_none()),
        Unavailable::NoCheckedBots => {
            Some(app.walk_send.checked_count(app.fleet_model.marks()) == 0)
        }
        _ => None,
    }
}

/// Whether a layout gate is still missing.
fn layout_missing(reason: Unavailable, app: &TuiApp) -> Option<bool> {
    use crate::layout::SizeClass;
    match reason {
        Unavailable::SimpleLayout => Some(app.look.simple_mode),
        Unavailable::CompactLayout => Some(app.regions.class == SizeClass::Compact),
        Unavailable::NotLargeLayout => Some(app.regions.class != SizeClass::Large),
        _ => None,
    }
}

/// The still-missing check of every gate the domain helpers do not claim.
fn missing_reason(reason: Unavailable, app: &TuiApp) -> bool {
    fleet_missing(reason, app)
        .or_else(|| table_missing(reason, app))
        .or_else(|| session_missing(reason, app))
        .or_else(|| script_missing(reason, app))
        .or_else(|| reload_missing(reason, app))
        .or_else(|| map_missing(reason, app))
        .or_else(|| layout_missing(reason, app))
        .unwrap_or(false)
}
