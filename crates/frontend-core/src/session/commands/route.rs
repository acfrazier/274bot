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
        let skip = if reason.contains(SAVING) {
            SkipReason::ProfileSaving
        } else if reason.contains("not running") || reason.contains("no running") {
            SkipReason::NoRunningScript
        } else if reason.contains("no script") {
            SkipReason::NoScript
        } else if reason.contains("stopping") {
            SkipReason::AlreadyStopping
        } else {
            SkipReason::NotReady
        };
        return Some(Settlement::Completed(Completion::Skipped(skip)));
    }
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
    let kind = match command {
        OperatorCommand::Login | OperatorCommand::RelogNow => FailureKind::LoginFailed,
        OperatorCommand::Load | OperatorCommand::Remove => FailureKind::WorkerEnded,
        OperatorCommand::StartScript => FailureKind::StartFailed,
        _ => FailureKind::WriteFailed,
    };
    Some(Settlement::Failed(CommandFailure::Failed(kind)))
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

pub(super) fn classify_command(command: OperatorCommand) -> CommandRoute {
    use crate::session::fleet::FleetRow;
    use crate::session::form::FormRow;
    use crate::session::loadouts::LoadoutRow;
    use crate::session::map::MapRow;
    use crate::session::prefs::PrefRow;
    use crate::session::scripts::ScriptRow;
    use crate::session::vault_rows::VaultRow;

    match command {
        // --- Vault ---
        OperatorCommand::UnlockVault => CommandRoute::Vault(VaultRow::Unlock),
        OperatorCommand::CreateVault => CommandRoute::Vault(VaultRow::Create),
        OperatorCommand::ResetVault => CommandRoute::Vault(VaultRow::Reset),
        // --- Fleet view, marks, MultiBox ---
        OperatorCommand::SetFleetFilter => CommandRoute::Fleet(FleetRow::Filter),
        OperatorCommand::SetFleetSort(order) => CommandRoute::Fleet(FleetRow::Sort(order)),
        OperatorCommand::SetMark(on) => CommandRoute::Fleet(FleetRow::Mark(on)),
        OperatorCommand::MarkAll => CommandRoute::Fleet(FleetRow::MarkAll),
        OperatorCommand::ClearMarks => CommandRoute::Fleet(FleetRow::ClearMarks),
        OperatorCommand::ReorderProfiles => CommandRoute::Fleet(FleetRow::Reorder),
        OperatorCommand::SetFleetCard => CommandRoute::Fleet(FleetRow::Card),
        OperatorCommand::MarkFleet(op) => CommandRoute::Fleet(FleetRow::MarkOp(op)),
        OperatorCommand::PlanFleetAction(action) => CommandRoute::Fleet(FleetRow::Plan(action)),
        OperatorCommand::CancelFleetPlan => CommandRoute::Fleet(FleetRow::CancelPlan),
        OperatorCommand::SetMultiBox(on) => CommandRoute::Fleet(FleetRow::MultiBox(on)),
        // --- Preferences and notices ---
        OperatorCommand::SetDraw(switch, on) => CommandRoute::Pref(PrefRow::Draw(switch, on)),
        OperatorCommand::SetNavPreference(pref, on) => CommandRoute::Pref(PrefRow::Nav(pref, on)),
        OperatorCommand::SetDangerLevel(level) => CommandRoute::Pref(PrefRow::Danger(level)),
        OperatorCommand::SetSessionLog(on) => CommandRoute::Pref(PrefRow::SessionLog(on)),
        OperatorCommand::SetPvpStartFights(on) => CommandRoute::Pref(PrefRow::PvpStartFights(on)),
        OperatorCommand::SetLuauRuntime(on) => CommandRoute::Pref(PrefRow::LuauRuntime(on)),
        OperatorCommand::SetMapBakeChoice(choice) => CommandRoute::Pref(PrefRow::MapBake(choice)),
        OperatorCommand::SetQuesterPaths => CommandRoute::Pref(PrefRow::QuesterPaths),
        OperatorCommand::ReloadQuesterPaths => CommandRoute::Pref(PrefRow::ReloadQuesterPaths),
        OperatorCommand::AcknowledgeNotice => CommandRoute::Pref(PrefRow::AcknowledgeNotice),
        OperatorCommand::SaveLog => CommandRoute::Pref(PrefRow::SaveLog),
        // --- Map, movement and game input ---
        OperatorCommand::WalkTo => CommandRoute::Map(MapRow::WalkTo),
        OperatorCommand::GroupWalk => CommandRoute::Map(MapRow::GroupWalk),
        OperatorCommand::Teleport => CommandRoute::Map(MapRow::Teleport),
        OperatorCommand::DebugCommand => CommandRoute::Map(MapRow::DebugCommand),
        OperatorCommand::GameInput => CommandRoute::Map(MapRow::GameInput),
        OperatorCommand::OpenMapDemand => CommandRoute::Map(MapRow::OpenDemand),
        OperatorCommand::ReleaseMapDemand => CommandRoute::Map(MapRow::ReleaseDemand),
        OperatorCommand::BakeMapNow => CommandRoute::Map(MapRow::BakeNow),
        OperatorCommand::DeclineMapBake => CommandRoute::Map(MapRow::DeclineBake),
        // --- Script runs and the script coordinator ---
        OperatorCommand::StartScript => CommandRoute::Script(ScriptRow::Start),
        OperatorCommand::CancelQueuedStart => CommandRoute::Script(ScriptRow::CancelQueuedStart),
        OperatorCommand::PickBrowseCard => CommandRoute::Script(ScriptRow::PickBrowseCard),
        OperatorCommand::SelectScriptCard => CommandRoute::Script(ScriptRow::SelectScriptCard),
        OperatorCommand::PrepareScriptCard => CommandRoute::Script(ScriptRow::PrepareScriptCard),
        OperatorCommand::AssignScript => CommandRoute::Script(ScriptRow::Assign),
        OperatorCommand::AssignAndRestart => CommandRoute::Script(ScriptRow::AssignAndRestart),
        OperatorCommand::SaveScriptSettings(kind) => {
            CommandRoute::Script(ScriptRow::SaveSettings(kind))
        }
        OperatorCommand::SaveOperatorScriptSettings => {
            CommandRoute::Script(ScriptRow::SaveOperatorSettings)
        }
        OperatorCommand::EditParameterText => CommandRoute::Script(ScriptRow::EditParameterText),
        OperatorCommand::DiscardParameterText => {
            CommandRoute::Script(ScriptRow::DiscardParameterText)
        }
        OperatorCommand::ApplySettingsToMarked(kind) => {
            CommandRoute::Script(ScriptRow::ApplySettingsToMarked(kind))
        }
        OperatorCommand::CancelSettingsSync => CommandRoute::Script(ScriptRow::CancelSettingsSync),
        OperatorCommand::RestartForSettings => CommandRoute::Script(ScriptRow::RestartForSettings),
        OperatorCommand::DeferSettingsRestart => {
            CommandRoute::Script(ScriptRow::DeferSettingsRestart)
        }
        OperatorCommand::LoadScriptFile => CommandRoute::Script(ScriptRow::LoadScriptFile),
        OperatorCommand::ReloadScripts => CommandRoute::Script(ScriptRow::Reload),
        OperatorCommand::ConfirmReload => CommandRoute::Script(ScriptRow::ConfirmReload),
        OperatorCommand::CancelReload => CommandRoute::Script(ScriptRow::CancelReload),
        OperatorCommand::ImportCatalog => CommandRoute::Script(ScriptRow::ImportCatalog),
        OperatorCommand::TranspileAll => CommandRoute::Script(ScriptRow::TranspileAll),
        OperatorCommand::DeferCatalogImport => CommandRoute::Script(ScriptRow::DeferCatalogImport),
        OperatorCommand::ScriptPaintInput => CommandRoute::Script(ScriptRow::PaintInput),
        // --- The profile form and the rs2b0t profile import ---
        OperatorCommand::OpenProfileForm => CommandRoute::Form(FormRow::Open),
        OperatorCommand::OpenNewProfileForm => CommandRoute::Form(FormRow::OpenNew),
        OperatorCommand::EditProfileDraft(field) => CommandRoute::Form(FormRow::Edit(field)),
        OperatorCommand::DiscardProfileEdits => CommandRoute::Form(FormRow::Discard),
        OperatorCommand::KeepEditing => CommandRoute::Form(FormRow::KeepEditing),
        OperatorCommand::CloseProfileForm(close) => CommandRoute::Form(FormRow::Close(close)),
        OperatorCommand::EditProfileImportPath => CommandRoute::Form(FormRow::ImportPath),
        OperatorCommand::PreviewProfileImport => CommandRoute::Form(FormRow::ImportPreview),
        OperatorCommand::SetProfileImportPolicy(policy) => {
            CommandRoute::Form(FormRow::ImportPolicy(policy))
        }
        OperatorCommand::SetProfileImportIncludeUnusable(on) => {
            CommandRoute::Form(FormRow::ImportIncludeUnusable(on))
        }
        OperatorCommand::ReturnToProfileImportPath => CommandRoute::Form(FormRow::ImportBack),
        OperatorCommand::SetProfileImportDeletePrompt(on) => {
            CommandRoute::Form(FormRow::ImportDeletePrompt(on))
        }
        OperatorCommand::DeleteProfileImportExport => {
            CommandRoute::Form(FormRow::ImportDeleteExport)
        }
        // --- The loadout form ---
        OperatorCommand::SelectLoadout => CommandRoute::Loadout(LoadoutRow::Select),
        OperatorCommand::EditLoadoutDraft(field) => CommandRoute::Loadout(LoadoutRow::Edit(field)),
        OperatorCommand::CopyEquipmentToLoadout => CommandRoute::Loadout(LoadoutRow::CopyEquipment),
        OperatorCommand::CreateLoadout => CommandRoute::Loadout(LoadoutRow::Create),
        OperatorCommand::DuplicateLoadout => CommandRoute::Loadout(LoadoutRow::Duplicate),
        OperatorCommand::SaveLoadout => CommandRoute::Loadout(LoadoutRow::Save),
        OperatorCommand::DeleteLoadout => CommandRoute::Loadout(LoadoutRow::Delete),
        // --- Direct session commands ---
        OperatorCommand::Load => CommandRoute::Load,
        OperatorCommand::Remove => CommandRoute::Remove,
        OperatorCommand::Login => CommandRoute::Login,
        OperatorCommand::Logout => CommandRoute::Logout,
        OperatorCommand::RelogNow => CommandRoute::RelogNow,
        OperatorCommand::SetAutoLogin(on) => CommandRoute::SetAutoLogin(on),
        OperatorCommand::SetMemoryMode(mode) => CommandRoute::SetMemoryMode(mode),
        OperatorCommand::Select => CommandRoute::Select,
        OperatorCommand::PauseScript | OperatorCommand::ResumeScript => CommandRoute::PauseOrResume,
        OperatorCommand::StopScript => CommandRoute::StopScript,
        OperatorCommand::SaveProfile | OperatorCommand::CreateProfile => CommandRoute::ProfileWrite,
        OperatorCommand::DeleteProfile => CommandRoute::DeleteProfile,
        OperatorCommand::SetGuardian => CommandRoute::SetGuardian,
        OperatorCommand::SetSurvival => CommandRoute::SetSurvival,
        OperatorCommand::SetRaster(raster) => CommandRoute::SetRaster(raster),
        OperatorCommand::SkipTutorial => CommandRoute::SkipTutorial,
        OperatorCommand::SetWorld(world) => CommandRoute::SetWorld(world),
        OperatorCommand::Quit => CommandRoute::Quit,
        OperatorCommand::SwitchWorld(world) => CommandRoute::SwitchWorld(world),
        OperatorCommand::SetRenderAll(all) => CommandRoute::SetRenderAll(all),
        OperatorCommand::AddServer => CommandRoute::ServerRoster(ServerRosterRow::Add),
        OperatorCommand::AddServerPreset => CommandRoute::ServerRoster(ServerRosterRow::AddPreset),
        OperatorCommand::EditServer => CommandRoute::ServerRoster(ServerRosterRow::Edit),
        OperatorCommand::RemoveServer => CommandRoute::ServerRoster(ServerRosterRow::Remove),
    }
}
