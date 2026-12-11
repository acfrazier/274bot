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

pub(super) fn classify_command(command: OperatorCommand) -> CommandRoute {
    const CLASSIFIERS: &[fn(OperatorCommand) -> Option<CommandRoute>] = &[
        classify_vault,
        classify_fleet_view,
        classify_fleet_plan,
        classify_preferences,
        classify_notices,
        classify_map,
        classify_script_runs,
        classify_script_settings,
        classify_script_catalog,
        classify_profile_form,
        classify_profile_import,
        classify_loadout,
        classify_session,
        classify_profile_commands,
        classify_world_render,
        classify_server_roster,
    ];
    for classify in CLASSIFIERS {
        if let Some(route) = classify(command) {
            return route;
        }
    }
    unreachable!("every OperatorCommand variant routes")
}

fn classify_vault(command: OperatorCommand) -> Option<CommandRoute> {
    use crate::session::vault_rows::VaultRow;
    match command {
        OperatorCommand::UnlockVault => Some(CommandRoute::Vault(VaultRow::Unlock)),
        OperatorCommand::CreateVault => Some(CommandRoute::Vault(VaultRow::Create)),
        OperatorCommand::ResetVault => Some(CommandRoute::Vault(VaultRow::Reset)),
        _ => None,
    }
}

fn classify_fleet_view(command: OperatorCommand) -> Option<CommandRoute> {
    use crate::session::fleet::FleetRow;
    match command {
        OperatorCommand::SetFleetFilter => Some(CommandRoute::Fleet(FleetRow::Filter)),
        OperatorCommand::SetFleetSort(order) => Some(CommandRoute::Fleet(FleetRow::Sort(order))),
        OperatorCommand::SetMark(on) => Some(CommandRoute::Fleet(FleetRow::Mark(on))),
        OperatorCommand::MarkAll => Some(CommandRoute::Fleet(FleetRow::MarkAll)),
        OperatorCommand::ClearMarks => Some(CommandRoute::Fleet(FleetRow::ClearMarks)),
        OperatorCommand::ReorderProfiles => Some(CommandRoute::Fleet(FleetRow::Reorder)),
        OperatorCommand::SetFleetCard => Some(CommandRoute::Fleet(FleetRow::Card)),
        _ => None,
    }
}

fn classify_fleet_plan(command: OperatorCommand) -> Option<CommandRoute> {
    use crate::session::fleet::FleetRow;
    match command {
        OperatorCommand::MarkFleet(op) => Some(CommandRoute::Fleet(FleetRow::MarkOp(op))),
        OperatorCommand::PlanFleetAction(action) => {
            Some(CommandRoute::Fleet(FleetRow::Plan(action)))
        }
        OperatorCommand::CancelFleetPlan => Some(CommandRoute::Fleet(FleetRow::CancelPlan)),
        OperatorCommand::SetMultiBox(on) => Some(CommandRoute::Fleet(FleetRow::MultiBox(on))),
        _ => None,
    }
}

fn classify_preferences(command: OperatorCommand) -> Option<CommandRoute> {
    use crate::session::prefs::PrefRow;
    match command {
        OperatorCommand::SetDraw(switch, on) => Some(CommandRoute::Pref(PrefRow::Draw(switch, on))),
        OperatorCommand::SetViewportResidency(residency) => {
            Some(CommandRoute::Pref(PrefRow::ViewportResidency(residency)))
        }
        OperatorCommand::SetNavPreference(pref, on) => {
            Some(CommandRoute::Pref(PrefRow::Nav(pref, on)))
        }
        OperatorCommand::SetDangerLevel(level) => Some(CommandRoute::Pref(PrefRow::Danger(level))),
        OperatorCommand::SetSessionLog(on) => Some(CommandRoute::Pref(PrefRow::SessionLog(on))),
        OperatorCommand::SetLuauRuntime(on) => Some(CommandRoute::Pref(PrefRow::LuauRuntime(on))),
        OperatorCommand::SetMapBakeChoice(choice) => {
            Some(CommandRoute::Pref(PrefRow::MapBake(choice)))
        }
        _ => classify_combat_preferences(command),
    }
}

fn classify_combat_preferences(command: OperatorCommand) -> Option<CommandRoute> {
    use crate::session::prefs::PrefRow;
    match command {
        OperatorCommand::SetPvpStartFights(on) => {
            Some(CommandRoute::Pref(PrefRow::PvpStartFights(on)))
        }
        OperatorCommand::SetTreatVaultProfilesAsFriendly(on) => {
            Some(CommandRoute::Pref(PrefRow::TreatVaultFriendly(on)))
        }
        OperatorCommand::AddExtraFriendlyName => {
            Some(CommandRoute::Pref(PrefRow::AddExtraFriendly))
        }
        OperatorCommand::RemoveExtraFriendlyName => {
            Some(CommandRoute::Pref(PrefRow::RemoveExtraFriendly))
        }
        _ => None,
    }
}

fn classify_notices(command: OperatorCommand) -> Option<CommandRoute> {
    use crate::session::prefs::PrefRow;
    match command {
        OperatorCommand::SetQuesterPaths => Some(CommandRoute::Pref(PrefRow::QuesterPaths)),
        OperatorCommand::ReloadQuesterPaths => {
            Some(CommandRoute::Pref(PrefRow::ReloadQuesterPaths))
        }
        OperatorCommand::AcknowledgeNotice => Some(CommandRoute::Pref(PrefRow::AcknowledgeNotice)),
        OperatorCommand::SaveLog => Some(CommandRoute::Pref(PrefRow::SaveLog)),
        _ => None,
    }
}

fn classify_map(command: OperatorCommand) -> Option<CommandRoute> {
    use crate::session::map::MapRow;
    match command {
        OperatorCommand::WalkTo => Some(CommandRoute::Map(MapRow::WalkTo)),
        OperatorCommand::GroupWalk => Some(CommandRoute::Map(MapRow::GroupWalk)),
        OperatorCommand::Teleport => Some(CommandRoute::Map(MapRow::Teleport)),
        OperatorCommand::DebugCommand => Some(CommandRoute::Map(MapRow::DebugCommand)),
        OperatorCommand::GameInput => Some(CommandRoute::Map(MapRow::GameInput)),
        OperatorCommand::OpenMapDemand => Some(CommandRoute::Map(MapRow::OpenDemand)),
        OperatorCommand::ReleaseMapDemand => Some(CommandRoute::Map(MapRow::ReleaseDemand)),
        OperatorCommand::BakeMapNow => Some(CommandRoute::Map(MapRow::BakeNow)),
        OperatorCommand::DeclineMapBake => Some(CommandRoute::Map(MapRow::DeclineBake)),
        _ => None,
    }
}

fn classify_script_runs(command: OperatorCommand) -> Option<CommandRoute> {
    use crate::session::scripts::ScriptRow;
    match command {
        OperatorCommand::StartScript => Some(CommandRoute::Script(ScriptRow::Start)),
        OperatorCommand::CancelQueuedStart => {
            Some(CommandRoute::Script(ScriptRow::CancelQueuedStart))
        }
        OperatorCommand::PickBrowseCard => Some(CommandRoute::Script(ScriptRow::PickBrowseCard)),
        OperatorCommand::SelectScriptCard => {
            Some(CommandRoute::Script(ScriptRow::SelectScriptCard))
        }
        OperatorCommand::PrepareScriptCard => {
            Some(CommandRoute::Script(ScriptRow::PrepareScriptCard))
        }
        OperatorCommand::AssignScript => Some(CommandRoute::Script(ScriptRow::Assign)),
        OperatorCommand::AssignAndRestart => {
            Some(CommandRoute::Script(ScriptRow::AssignAndRestart))
        }
        _ => None,
    }
}

fn classify_script_settings(command: OperatorCommand) -> Option<CommandRoute> {
    use crate::session::scripts::ScriptRow;
    match command {
        OperatorCommand::SaveScriptSettings(kind) => {
            Some(CommandRoute::Script(ScriptRow::SaveSettings(kind)))
        }
        OperatorCommand::SaveOperatorScriptSettings => {
            Some(CommandRoute::Script(ScriptRow::SaveOperatorSettings))
        }
        OperatorCommand::EditParameterText => {
            Some(CommandRoute::Script(ScriptRow::EditParameterText))
        }
        OperatorCommand::DiscardParameterText => {
            Some(CommandRoute::Script(ScriptRow::DiscardParameterText))
        }
        OperatorCommand::ApplySettingsToMarked(kind) => {
            Some(CommandRoute::Script(ScriptRow::ApplySettingsToMarked(kind)))
        }
        OperatorCommand::CancelSettingsSync => {
            Some(CommandRoute::Script(ScriptRow::CancelSettingsSync))
        }
        OperatorCommand::RestartForSettings => {
            Some(CommandRoute::Script(ScriptRow::RestartForSettings))
        }
        OperatorCommand::DeferSettingsRestart => {
            Some(CommandRoute::Script(ScriptRow::DeferSettingsRestart))
        }
        _ => None,
    }
}

fn classify_script_catalog(command: OperatorCommand) -> Option<CommandRoute> {
    use crate::session::scripts::ScriptRow;
    match command {
        OperatorCommand::LoadScriptFile => Some(CommandRoute::Script(ScriptRow::LoadScriptFile)),
        OperatorCommand::ReloadScripts => Some(CommandRoute::Script(ScriptRow::Reload)),
        OperatorCommand::ConfirmReload => Some(CommandRoute::Script(ScriptRow::ConfirmReload)),
        OperatorCommand::CancelReload => Some(CommandRoute::Script(ScriptRow::CancelReload)),
        OperatorCommand::ImportCatalog => Some(CommandRoute::Script(ScriptRow::ImportCatalog)),
        OperatorCommand::TranspileAll => Some(CommandRoute::Script(ScriptRow::TranspileAll)),
        OperatorCommand::DeferCatalogImport => {
            Some(CommandRoute::Script(ScriptRow::DeferCatalogImport))
        }
        OperatorCommand::ScriptPaintInput => Some(CommandRoute::Script(ScriptRow::PaintInput)),
        _ => None,
    }
}

fn classify_profile_form(command: OperatorCommand) -> Option<CommandRoute> {
    use crate::session::form::FormRow;
    match command {
        OperatorCommand::OpenProfileForm => Some(CommandRoute::Form(FormRow::Open)),
        OperatorCommand::OpenNewProfileForm => Some(CommandRoute::Form(FormRow::OpenNew)),
        OperatorCommand::EditProfileDraft(field) => Some(CommandRoute::Form(FormRow::Edit(field))),
        OperatorCommand::DiscardProfileEdits => Some(CommandRoute::Form(FormRow::Discard)),
        OperatorCommand::KeepEditing => Some(CommandRoute::Form(FormRow::KeepEditing)),
        OperatorCommand::CloseProfileForm(close) => Some(CommandRoute::Form(FormRow::Close(close))),
        _ => None,
    }
}

fn classify_profile_import(command: OperatorCommand) -> Option<CommandRoute> {
    use crate::session::form::FormRow;
    match command {
        OperatorCommand::EditProfileImportPath => Some(CommandRoute::Form(FormRow::ImportPath)),
        OperatorCommand::PreviewProfileImport => Some(CommandRoute::Form(FormRow::ImportPreview)),
        OperatorCommand::SetProfileImportPolicy(policy) => {
            Some(CommandRoute::Form(FormRow::ImportPolicy(policy)))
        }
        OperatorCommand::SetProfileImportIncludeUnusable(on) => {
            Some(CommandRoute::Form(FormRow::ImportIncludeUnusable(on)))
        }
        OperatorCommand::ReturnToProfileImportPath => Some(CommandRoute::Form(FormRow::ImportBack)),
        OperatorCommand::SetProfileImportDeletePrompt(on) => {
            Some(CommandRoute::Form(FormRow::ImportDeletePrompt(on)))
        }
        OperatorCommand::DeleteProfileImportExport => {
            Some(CommandRoute::Form(FormRow::ImportDeleteExport))
        }
        _ => None,
    }
}

fn classify_loadout(command: OperatorCommand) -> Option<CommandRoute> {
    use crate::session::loadouts::LoadoutRow;
    match command {
        OperatorCommand::SelectLoadout => Some(CommandRoute::Loadout(LoadoutRow::Select)),
        OperatorCommand::EditLoadoutDraft(field) => {
            Some(CommandRoute::Loadout(LoadoutRow::Edit(field)))
        }
        OperatorCommand::CopyEquipmentToLoadout => {
            Some(CommandRoute::Loadout(LoadoutRow::CopyEquipment))
        }
        OperatorCommand::CreateLoadout => Some(CommandRoute::Loadout(LoadoutRow::Create)),
        OperatorCommand::DuplicateLoadout => Some(CommandRoute::Loadout(LoadoutRow::Duplicate)),
        OperatorCommand::SaveLoadout => Some(CommandRoute::Loadout(LoadoutRow::Save)),
        OperatorCommand::DeleteLoadout => Some(CommandRoute::Loadout(LoadoutRow::Delete)),
        _ => None,
    }
}

fn classify_session(command: OperatorCommand) -> Option<CommandRoute> {
    match command {
        OperatorCommand::Load => Some(CommandRoute::Load),
        OperatorCommand::Remove => Some(CommandRoute::Remove),
        OperatorCommand::Login => Some(CommandRoute::Login),
        OperatorCommand::Logout => Some(CommandRoute::Logout),
        OperatorCommand::RelogNow => Some(CommandRoute::RelogNow),
        OperatorCommand::SetAutoLogin(on) => Some(CommandRoute::SetAutoLogin(on)),
        OperatorCommand::SetMemoryMode(mode) => Some(CommandRoute::SetMemoryMode(mode)),
        _ => None,
    }
}

fn classify_profile_commands(command: OperatorCommand) -> Option<CommandRoute> {
    match command {
        OperatorCommand::Select => Some(CommandRoute::Select),
        OperatorCommand::PauseScript | OperatorCommand::ResumeScript => {
            Some(CommandRoute::PauseOrResume)
        }
        OperatorCommand::StopScript => Some(CommandRoute::StopScript),
        OperatorCommand::SaveProfile | OperatorCommand::CreateProfile => {
            Some(CommandRoute::ProfileWrite)
        }
        OperatorCommand::DeleteProfile => Some(CommandRoute::DeleteProfile),
        OperatorCommand::SetGuardian => Some(CommandRoute::SetGuardian),
        OperatorCommand::SetSurvival => Some(CommandRoute::SetSurvival),
        _ => None,
    }
}

fn classify_world_render(command: OperatorCommand) -> Option<CommandRoute> {
    match command {
        OperatorCommand::SetRaster(raster) => Some(CommandRoute::SetRaster(raster)),
        OperatorCommand::SkipTutorial => Some(CommandRoute::SkipTutorial),
        OperatorCommand::SetWorld(world) => Some(CommandRoute::SetWorld(world)),
        OperatorCommand::Quit => Some(CommandRoute::Quit),
        OperatorCommand::SwitchWorld(world) => Some(CommandRoute::SwitchWorld(world)),
        OperatorCommand::SetRenderAll(all) => Some(CommandRoute::SetRenderAll(all)),
        _ => None,
    }
}

fn classify_server_roster(command: OperatorCommand) -> Option<CommandRoute> {
    match command {
        OperatorCommand::AddServer => Some(CommandRoute::ServerRoster(ServerRosterRow::Add)),
        OperatorCommand::AddServerPreset => {
            Some(CommandRoute::ServerRoster(ServerRosterRow::AddPreset))
        }
        OperatorCommand::EditServer => Some(CommandRoute::ServerRoster(ServerRosterRow::Edit)),
        OperatorCommand::RemoveServer => Some(CommandRoute::ServerRoster(ServerRosterRow::Remove)),
        _ => None,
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
    let kind = match command {
        OperatorCommand::Login | OperatorCommand::RelogNow => FailureKind::LoginFailed,
        OperatorCommand::Load | OperatorCommand::Remove => FailureKind::WorkerEnded,
        OperatorCommand::StartScript => FailureKind::StartFailed,
        _ => FailureKind::WriteFailed,
    };
    Some(Settlement::Failed(CommandFailure::Failed(kind)))
}
