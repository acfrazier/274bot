//! Command routing: the exhaustive classification of every
//! [`OperatorCommand`] variant and the terminal an operation outcome stands
//! for.

use super::*;

/// A dispatch refusal's typed reason, from the core's refusal text.
pub(super) fn rejection(reason: &str) -> Rejection {
    if reason.contains(SAVING) {
        Rejection::ProfileSaving
    } else if reason.contains("vault locked") {
        Rejection::NoHost
    } else {
        Rejection::UnknownProfile
    }
}

/// The member terminal an operation outcome stands for; `None` while it is
/// pending.
pub(in crate::session) fn terminal_of(
    command: OperatorCommand,
    outcome: &Outcome,
) -> Option<Settlement<Completion, CommandFailure>> {
    if outcome.is_pending() {
        return None;
    }
    if outcome.is_completed() {
        return Some(Settlement::Completed(Completion::Done));
    }
    if outcome.is_cancelled() {
        return Some(Settlement::Cancelled(Cancellation::Superseded));
    }
    let reason = outcome.reason().unwrap_or_default();
    if outcome.is_skipped() {
        return Some(Settlement::Completed(Completion::Skipped(skip_reason(
            reason,
        ))));
    }
    failure_settlement(command, reason)
}

/// Exhaustive dispatch target for every [`OperatorCommand`] variant.
pub(super) enum CommandRoute {
    Vault(crate::session::vault_rows::VaultRow),
    Fleet(crate::session::fleet::FleetRow),
    Pref(crate::session::prefs::PrefRow),
    Map(crate::session::map::MapRow),
    Script(crate::session::scripts::ScriptRow),
    Form(crate::session::form::FormRow),
    Loadout(crate::session::loadouts::LoadoutRow),
    ServerRoster(ServerRosterRow),
    Load,
    Remove,
    Login,
    Logout,
    RelogNow,
    SetAutoLogin(bool),
    SetMemoryMode(api::lifecycle::MemoryMode),
    Select,
    PauseOrResume,
    StopScript,
    ProfileWrite,
    DeleteProfile,
    SetGuardian,
    SetSurvival,
    SetRaster(crate::command::RasterMode),
    SkipTutorial,
    SetWorld(api::lifecycle::WorldChoice),
    Quit,
    SwitchWorld(u16),
    SetRenderAll(bool),
}

use crate::command::*;
use crate::session::fleet::FleetRow;
use crate::session::form::FormRow;
use crate::session::loadouts::LoadoutRow;
use crate::session::map::MapRow;
use crate::session::prefs::PrefRow;
use crate::session::scripts::ScriptRow;
use crate::session::vault_rows::VaultRow;

pub(super) fn classify_command(command: OperatorCommand) -> CommandRoute {
    match command {
        OperatorCommand::Session(inner) => classify_session(inner),
        OperatorCommand::Vault(inner) => classify_vault(inner),
        OperatorCommand::Fleet(inner) => classify_fleet(inner),
        OperatorCommand::Scripts(inner) => classify_scripts(inner),
        OperatorCommand::Profile(inner) => classify_profile(inner),
        OperatorCommand::Loadout(inner) => classify_loadout(inner),
        OperatorCommand::Map(inner) => classify_map(inner),
        OperatorCommand::Preferences(inner) => classify_preferences(inner),
        OperatorCommand::Server(inner) => classify_server(inner),
    }
}

fn classify_session(command: SessionCommand) -> CommandRoute {
    match command {
        SessionCommand::Load => CommandRoute::Load,
        SessionCommand::Remove => CommandRoute::Remove,
        SessionCommand::Login => CommandRoute::Login,
        SessionCommand::Logout => CommandRoute::Logout,
        SessionCommand::RelogNow => CommandRoute::RelogNow,
        SessionCommand::SwitchWorld(world) => CommandRoute::SwitchWorld(world),
        SessionCommand::Quit => CommandRoute::Quit,
        SessionCommand::Select => CommandRoute::Select,
    }
}

fn classify_vault(command: VaultCommand) -> CommandRoute {
    match command {
        VaultCommand::UnlockVault => CommandRoute::Vault(VaultRow::Unlock),
        VaultCommand::CreateVault => CommandRoute::Vault(VaultRow::Create),
        VaultCommand::ResetVault => CommandRoute::Vault(VaultRow::Reset),
    }
}

fn classify_fleet(command: FleetCommand) -> CommandRoute {
    match command {
        FleetCommand::SetFleetFilter => CommandRoute::Fleet(FleetRow::Filter),
        FleetCommand::SetFleetSort(order) => CommandRoute::Fleet(FleetRow::Sort(order)),
        FleetCommand::SetMark(on) => CommandRoute::Fleet(FleetRow::Mark(on)),
        FleetCommand::MarkAll => CommandRoute::Fleet(FleetRow::MarkAll),
        FleetCommand::ClearMarks => CommandRoute::Fleet(FleetRow::ClearMarks),
        FleetCommand::ReorderProfiles => CommandRoute::Fleet(FleetRow::Reorder),
        FleetCommand::SetFleetCard => CommandRoute::Fleet(FleetRow::Card),
        FleetCommand::MarkFleet(op) => CommandRoute::Fleet(FleetRow::MarkOp(op)),
        FleetCommand::PlanFleetAction(action) => CommandRoute::Fleet(FleetRow::Plan(action)),
        FleetCommand::CancelFleetPlan => CommandRoute::Fleet(FleetRow::CancelPlan),
    }
}

fn classify_scripts(command: ScriptsCommand) -> CommandRoute {
    match command {
        ScriptsCommand::Run(inner) => classify_run(inner),
        ScriptsCommand::Parameters(inner) => classify_parameters(inner),
        ScriptsCommand::Catalog(inner) => classify_catalog(inner),
    }
}

fn classify_run(command: RunCommand) -> CommandRoute {
    match command {
        RunCommand::StartScript => CommandRoute::Script(ScriptRow::Start),
        RunCommand::PauseScript => CommandRoute::PauseOrResume,
        RunCommand::ResumeScript => CommandRoute::PauseOrResume,
        RunCommand::StopScript => CommandRoute::StopScript,
        RunCommand::CancelQueuedStart => CommandRoute::Script(ScriptRow::CancelQueuedStart),
        RunCommand::PickBrowseCard => CommandRoute::Script(ScriptRow::PickBrowseCard),
        RunCommand::SelectScriptCard => CommandRoute::Script(ScriptRow::SelectScriptCard),
        RunCommand::PrepareScriptCard => CommandRoute::Script(ScriptRow::PrepareScriptCard),
        RunCommand::AssignScript => CommandRoute::Script(ScriptRow::Assign),
        RunCommand::AssignAndRestart => CommandRoute::Script(ScriptRow::AssignAndRestart),
    }
}

fn classify_parameters(command: ParametersCommand) -> CommandRoute {
    match command {
        ParametersCommand::SaveScriptSettings(kind) => {
            CommandRoute::Script(ScriptRow::SaveSettings(kind))
        }
        ParametersCommand::SaveOperatorScriptSettings => {
            CommandRoute::Script(ScriptRow::SaveOperatorSettings)
        }
        ParametersCommand::EditParameterText => CommandRoute::Script(ScriptRow::EditParameterText),
        ParametersCommand::DiscardParameterText => {
            CommandRoute::Script(ScriptRow::DiscardParameterText)
        }
        ParametersCommand::ApplySettingsToMarked(kind) => {
            CommandRoute::Script(ScriptRow::ApplySettingsToMarked(kind))
        }
        ParametersCommand::CancelSettingsSync => {
            CommandRoute::Script(ScriptRow::CancelSettingsSync)
        }
        ParametersCommand::RestartForSettings => {
            CommandRoute::Script(ScriptRow::RestartForSettings)
        }
        ParametersCommand::DeferSettingsRestart => {
            CommandRoute::Script(ScriptRow::DeferSettingsRestart)
        }
    }
}

fn classify_catalog(command: CatalogCommand) -> CommandRoute {
    match command {
        CatalogCommand::LoadScriptFile => CommandRoute::Script(ScriptRow::LoadScriptFile),
        CatalogCommand::ReloadScripts => CommandRoute::Script(ScriptRow::Reload),
        CatalogCommand::ConfirmReload => CommandRoute::Script(ScriptRow::ConfirmReload),
        CatalogCommand::CancelReload => CommandRoute::Script(ScriptRow::CancelReload),
        CatalogCommand::ImportCatalog => CommandRoute::Script(ScriptRow::ImportCatalog),
        CatalogCommand::TranspileAll => CommandRoute::Script(ScriptRow::TranspileAll),
        CatalogCommand::DeferCatalogImport => CommandRoute::Script(ScriptRow::DeferCatalogImport),
        CatalogCommand::ScriptPaintInput => CommandRoute::Script(ScriptRow::PaintInput),
    }
}

fn classify_profile(command: ProfileCommand) -> CommandRoute {
    match command {
        ProfileCommand::Account(inner) => classify_account(inner),
        ProfileCommand::Form(inner) => classify_form(inner),
        ProfileCommand::Import(inner) => classify_import(inner),
    }
}

fn classify_account(command: AccountCommand) -> CommandRoute {
    match command {
        AccountCommand::SetAutoLogin(on) => CommandRoute::SetAutoLogin(on),
        AccountCommand::SetWorld(world) => CommandRoute::SetWorld(world),
        AccountCommand::SetMemoryMode(mode) => CommandRoute::SetMemoryMode(mode),
        AccountCommand::SetGuardian => CommandRoute::SetGuardian,
        AccountCommand::SetSurvival => CommandRoute::SetSurvival,
        AccountCommand::SaveProfile => CommandRoute::ProfileWrite,
        AccountCommand::CreateProfile => CommandRoute::ProfileWrite,
        AccountCommand::DeleteProfile => CommandRoute::DeleteProfile,
        AccountCommand::SkipTutorial => CommandRoute::SkipTutorial,
        AccountCommand::SetRaster(raster) => CommandRoute::SetRaster(raster),
    }
}

fn classify_form(command: FormCommand) -> CommandRoute {
    match command {
        FormCommand::OpenProfileForm => CommandRoute::Form(FormRow::Open),
        FormCommand::OpenNewProfileForm => CommandRoute::Form(FormRow::OpenNew),
        FormCommand::EditProfileDraft(field) => CommandRoute::Form(FormRow::Edit(field)),
        FormCommand::DiscardProfileEdits => CommandRoute::Form(FormRow::Discard),
        FormCommand::KeepEditing => CommandRoute::Form(FormRow::KeepEditing),
        FormCommand::CloseProfileForm(close) => CommandRoute::Form(FormRow::Close(close)),
    }
}

fn classify_import(command: ImportCommand) -> CommandRoute {
    match command {
        ImportCommand::EditProfileImportPath => CommandRoute::Form(FormRow::ImportPath),
        ImportCommand::PreviewProfileImport => CommandRoute::Form(FormRow::ImportPreview),
        ImportCommand::SetProfileImportPolicy(policy) => {
            CommandRoute::Form(FormRow::ImportPolicy(policy))
        }
        ImportCommand::SetProfileImportIncludeUnusable(on) => {
            CommandRoute::Form(FormRow::ImportIncludeUnusable(on))
        }
        ImportCommand::ReturnToProfileImportPath => CommandRoute::Form(FormRow::ImportBack),
        ImportCommand::SetProfileImportDeletePrompt(on) => {
            CommandRoute::Form(FormRow::ImportDeletePrompt(on))
        }
        ImportCommand::DeleteProfileImportExport => CommandRoute::Form(FormRow::ImportDeleteExport),
    }
}

fn classify_loadout(command: LoadoutCommand) -> CommandRoute {
    match command {
        LoadoutCommand::SelectLoadout => CommandRoute::Loadout(LoadoutRow::Select),
        LoadoutCommand::EditLoadoutDraft(field) => CommandRoute::Loadout(LoadoutRow::Edit(field)),
        LoadoutCommand::CopyEquipmentToLoadout => CommandRoute::Loadout(LoadoutRow::CopyEquipment),
        LoadoutCommand::CreateLoadout => CommandRoute::Loadout(LoadoutRow::Create),
        LoadoutCommand::DuplicateLoadout => CommandRoute::Loadout(LoadoutRow::Duplicate),
        LoadoutCommand::SaveLoadout => CommandRoute::Loadout(LoadoutRow::Save),
        LoadoutCommand::DeleteLoadout => CommandRoute::Loadout(LoadoutRow::Delete),
    }
}

fn classify_map(command: MapCommand) -> CommandRoute {
    match command {
        MapCommand::WalkTo => CommandRoute::Map(MapRow::WalkTo),
        MapCommand::GroupWalk => CommandRoute::Map(MapRow::GroupWalk),
        MapCommand::Teleport => CommandRoute::Map(MapRow::Teleport),
        MapCommand::DebugCommand => CommandRoute::Map(MapRow::DebugCommand),
        MapCommand::GameInput => CommandRoute::Map(MapRow::GameInput),
        MapCommand::OpenMapDemand => CommandRoute::Map(MapRow::OpenDemand),
        MapCommand::ReleaseMapDemand => CommandRoute::Map(MapRow::ReleaseDemand),
        MapCommand::BakeMapNow => CommandRoute::Map(MapRow::BakeNow),
        MapCommand::DeclineMapBake => CommandRoute::Map(MapRow::DeclineBake),
    }
}

fn classify_preferences(command: PreferencesCommand) -> CommandRoute {
    match command {
        PreferencesCommand::Display(inner) => classify_display(inner),
        PreferencesCommand::Navigation(inner) => classify_navigation(inner),
        PreferencesCommand::Combat(inner) => classify_combat(inner),
        PreferencesCommand::Notices(inner) => classify_notices(inner),
    }
}

fn classify_display(command: DisplayCommand) -> CommandRoute {
    match command {
        DisplayCommand::SetMultiBox(on) => CommandRoute::Fleet(FleetRow::MultiBox(on)),
        DisplayCommand::SetDraw(switch, on) => CommandRoute::Pref(PrefRow::Draw(switch, on)),
        DisplayCommand::SetViewportResidency(residency) => {
            CommandRoute::Pref(PrefRow::ViewportResidency(residency))
        }
        DisplayCommand::SetRenderAll(all) => CommandRoute::SetRenderAll(all),
    }
}

fn classify_navigation(command: NavigationCommand) -> CommandRoute {
    match command {
        NavigationCommand::SetNavPreference(pref, on) => CommandRoute::Pref(PrefRow::Nav(pref, on)),
        NavigationCommand::SetDangerLevel(level) => CommandRoute::Pref(PrefRow::Danger(level)),
        NavigationCommand::SetMapBakeChoice(choice) => CommandRoute::Pref(PrefRow::MapBake(choice)),
        NavigationCommand::SetQuesterPaths => CommandRoute::Pref(PrefRow::QuesterPaths),
        NavigationCommand::ReloadQuesterPaths => CommandRoute::Pref(PrefRow::ReloadQuesterPaths),
    }
}

fn classify_combat(command: CombatCommand) -> CommandRoute {
    match command {
        CombatCommand::SetPvpStartFights(on) => CommandRoute::Pref(PrefRow::PvpStartFights(on)),
        CombatCommand::SetTreatVaultProfilesAsFriendly(on) => {
            CommandRoute::Pref(PrefRow::TreatVaultFriendly(on))
        }
        CombatCommand::AddExtraFriendlyName => CommandRoute::Pref(PrefRow::AddExtraFriendly),
        CombatCommand::RemoveExtraFriendlyName => CommandRoute::Pref(PrefRow::RemoveExtraFriendly),
        CombatCommand::SetCombatEngine => CommandRoute::Pref(PrefRow::CombatEngine),
    }
}

fn classify_notices(command: NoticesCommand) -> CommandRoute {
    match command {
        NoticesCommand::SetSessionLog(on) => CommandRoute::Pref(PrefRow::SessionLog(on)),
        NoticesCommand::AcknowledgeNotice => CommandRoute::Pref(PrefRow::AcknowledgeNotice),
        NoticesCommand::SaveLog => CommandRoute::Pref(PrefRow::SaveLog),
    }
}

fn classify_server(command: ServerCommand) -> CommandRoute {
    match command {
        ServerCommand::AddServer => CommandRoute::ServerRoster(ServerRosterRow::Add),
        ServerCommand::AddServerPreset => CommandRoute::ServerRoster(ServerRosterRow::AddPreset),
        ServerCommand::EditServer => CommandRoute::ServerRoster(ServerRosterRow::Edit),
        ServerCommand::RemoveServer => CommandRoute::ServerRoster(ServerRosterRow::Remove),
    }
}

fn skip_reason(reason: &str) -> SkipReason {
    if reason.contains(SAVING) {
        SkipReason::ProfileSaving
    } else if reason.contains("not running") || reason.contains("no running") {
        SkipReason::NoRunningScript
    } else if reason.contains("no script") {
        SkipReason::NoScript
    } else if reason.contains("stopping") {
        SkipReason::AlreadyStopping
    } else {
        SkipReason::NotReady
    }
}

fn failure_settlement(
    command: OperatorCommand,
    reason: &str,
) -> Option<Settlement<Completion, CommandFailure>> {
    if reason.contains(SAVING) {
        return Some(Settlement::Failed(CommandFailure::Rejected(
            Rejection::ProfileSaving,
        )));
    }
    if reason.contains("vault locked") || reason == "no play" {
        return Some(Settlement::Failed(CommandFailure::Rejected(
            Rejection::NoHost,
        )));
    }
    if reason.starts_with("no profile") {
        return Some(Settlement::Failed(CommandFailure::Rejected(
            Rejection::UnknownProfile,
        )));
    }
    let kind = command.failure_kind();
    Some(Settlement::Failed(CommandFailure::Failed(kind)))
}
