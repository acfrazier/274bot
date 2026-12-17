//! The operator command rows: each row's subject kind, mailbox intent, process
//! capabilities, settlement mode and operation report kind.

use super::kinds::*;
use super::reports::{FailureKind, Stage};
use crate::operations::ActionKind;
use api::lifecycle::Intent;
use api::process_condition::ProcessCapability;

const NO_CAPABILITY: &[ProcessCapability] = &[];
const SESSION_LOGIN: &[ProcessCapability] = &[
    ProcessCapability::NewConnection,
    ProcessCapability::Login,
    ProcessCapability::NameResolution,
];
const RESOLVED_LOGIN: &[ProcessCapability] = &[
    ProcessCapability::NewConnection,
    ProcessCapability::Login,
    ProcessCapability::ResolvedAddress,
];
const NETWORK_EFFECT: &[ProcessCapability] = &[ProcessCapability::NetworkEffect];
const BACKGROUND_WORK: &[ProcessCapability] = &[ProcessCapability::BackgroundWork];
const ROUTED_MOVEMENT: &[ProcessCapability] = &[
    ProcessCapability::BackgroundWork,
    ProcessCapability::NetworkEffect,
];

struct Row {
    subject: SubjectKind,
    settles: Settles,
    intent: Option<Intent>,
    capabilities: &'static [ProcessCapability],
    action: Option<ActionKind>,
    failure: FailureKind,
    takeover: Option<&'static str>,
}
const PROFILE: Row = Row {
    subject: SubjectKind::Profile,
    settles: Settles::Owner,
    intent: None,
    capabilities: NO_CAPABILITY,
    action: None,
    failure: FailureKind::WriteFailed,
    takeover: None,
};
const APPLICATION: Row = Row {
    subject: SubjectKind::Application,
    ..PROFILE
};
const APP_DISPATCH: Row = Row {
    settles: Settles::AtDispatch,
    ..APPLICATION
};
const PROFILE_DISPATCH: Row = Row {
    settles: Settles::AtDispatch,
    ..PROFILE
};

const fn preparation(kind: CardKind) -> &'static [ProcessCapability] {
    match kind {
        CardKind::Native => BACKGROUND_WORK,
        CardKind::Script => NO_CAPABILITY,
    }
}
const fn row_command(command: OperatorCommand) -> Row {
    match command {
        OperatorCommand::Session(inner) => row_session(inner),
        OperatorCommand::Vault(inner) => row_vault(inner),
        OperatorCommand::Fleet(inner) => row_fleet(inner),
        OperatorCommand::Scripts(inner) => row_scripts(inner),
        OperatorCommand::Profile(inner) => row_profile(inner),
        OperatorCommand::Loadout(inner) => row_loadout(inner),
        OperatorCommand::Map(inner) => row_map(inner),
        OperatorCommand::Preferences(inner) => row_preferences(inner),
        OperatorCommand::Server(inner) => row_server(inner),
    }
}

const fn row_session(command: SessionCommand) -> Row {
    match command {
        SessionCommand::Load => Row {
            action: Some(ActionKind::Load),
            failure: FailureKind::WorkerEnded,
            ..PROFILE
        },
        SessionCommand::Remove => Row {
            intent: Some(Intent::RemoveSlot),
            action: Some(ActionKind::Remove),
            takeover: Some("Remove was requested"),
            capabilities: NETWORK_EFFECT,
            failure: FailureKind::WorkerEnded,
            ..PROFILE
        },
        SessionCommand::Login => Row {
            intent: Some(Intent::Login),
            action: Some(ActionKind::Login),
            takeover: Some("a later Log in took over"),
            settles: Settles::IntentApplied,
            capabilities: SESSION_LOGIN,
            failure: FailureKind::LoginFailed,
            ..PROFILE
        },
        SessionCommand::Logout => Row {
            intent: Some(Intent::Logout),
            action: Some(ActionKind::Logout),
            takeover: Some("a later Log out took over"),
            settles: Settles::IntentApplied,
            capabilities: NETWORK_EFFECT,
            ..PROFILE
        },
        SessionCommand::RelogNow => Row {
            intent: Some(Intent::RelogNow),
            action: Some(ActionKind::Logout),
            takeover: Some("a later Relog now took over"),
            settles: Settles::IntentApplied,
            capabilities: SESSION_LOGIN,
            failure: FailureKind::LoginFailed,
            ..PROFILE
        },
        SessionCommand::SwitchWorld(world) => Row {
            intent: Some(Intent::SwitchWorld(world)),
            takeover: Some("a later Switch world took over"),
            capabilities: SESSION_LOGIN,
            ..PROFILE
        },
        SessionCommand::Quit => Row {
            intent: Some(Intent::ProcessShutdown),
            takeover: Some("Quit was requested"),
            ..PROFILE
        },
        SessionCommand::Select => Row {
            action: Some(ActionKind::Select),
            ..PROFILE_DISPATCH
        },
    }
}

const fn row_vault(command: VaultCommand) -> Row {
    match command {
        VaultCommand::UnlockVault => APPLICATION,
        VaultCommand::CreateVault => APPLICATION,
        VaultCommand::ResetVault => APPLICATION,
    }
}

const fn row_fleet(command: FleetCommand) -> Row {
    match command {
        FleetCommand::SetFleetFilter => APP_DISPATCH,
        FleetCommand::SetFleetSort(..) => APP_DISPATCH,
        FleetCommand::SetMark(..) => PROFILE_DISPATCH,
        FleetCommand::MarkAll => APP_DISPATCH,
        FleetCommand::ClearMarks => APP_DISPATCH,
        FleetCommand::ReorderProfiles => APPLICATION,
        FleetCommand::SetFleetCard => APP_DISPATCH,
        FleetCommand::MarkFleet(..) => APP_DISPATCH,
        FleetCommand::PlanFleetAction(..) => APP_DISPATCH,
        FleetCommand::CancelFleetPlan => APP_DISPATCH,
    }
}

const fn row_scripts(command: ScriptsCommand) -> Row {
    match command {
        ScriptsCommand::Run(inner) => row_run(inner),
        ScriptsCommand::Parameters(inner) => row_parameters(inner),
        ScriptsCommand::Catalog(inner) => row_catalog(inner),
    }
}

const fn row_run(command: RunCommand) -> Row {
    match command {
        RunCommand::StartScript => Row {
            intent: Some(Intent::StartScript),
            action: Some(ActionKind::ScriptStart),
            capabilities: BACKGROUND_WORK,
            failure: FailureKind::StartFailed,
            ..PROFILE
        },
        RunCommand::PauseScript => Row {
            intent: Some(Intent::PauseScript),
            action: Some(ActionKind::ScriptPause),
            ..PROFILE
        },
        RunCommand::ResumeScript => Row {
            intent: Some(Intent::ResumeScript),
            action: Some(ActionKind::ScriptResume),
            ..PROFILE
        },
        RunCommand::StopScript => Row {
            intent: Some(Intent::StopScript),
            action: Some(ActionKind::ScriptStop),
            ..PROFILE
        },
        RunCommand::CancelQueuedStart => PROFILE_DISPATCH,
        RunCommand::PickBrowseCard => APP_DISPATCH,
        RunCommand::SelectScriptCard => PROFILE_DISPATCH,
        RunCommand::PrepareScriptCard => Row {
            capabilities: BACKGROUND_WORK,
            ..APPLICATION
        },
        RunCommand::AssignScript => Row {
            action: Some(ActionKind::SaveProfile),
            ..PROFILE
        },
        RunCommand::AssignAndRestart => Row {
            capabilities: BACKGROUND_WORK,
            ..PROFILE
        },
    }
}

const fn row_parameters(command: ParametersCommand) -> Row {
    match command {
        ParametersCommand::SaveScriptSettings(kind) => Row {
            action: Some(ActionKind::SaveProfile),
            capabilities: preparation(kind),
            ..PROFILE
        },
        ParametersCommand::SaveOperatorScriptSettings => APPLICATION,
        ParametersCommand::EditParameterText => APP_DISPATCH,
        ParametersCommand::DiscardParameterText => APP_DISPATCH,
        ParametersCommand::ApplySettingsToMarked(kind) => Row {
            action: Some(ActionKind::SyncSettings),
            capabilities: preparation(kind),
            ..PROFILE
        },
        ParametersCommand::CancelSettingsSync => APP_DISPATCH,
        ParametersCommand::RestartForSettings => Row {
            capabilities: BACKGROUND_WORK,
            ..APPLICATION
        },
        ParametersCommand::DeferSettingsRestart => APP_DISPATCH,
    }
}

const fn row_catalog(command: CatalogCommand) -> Row {
    match command {
        CatalogCommand::LoadScriptFile => Row {
            capabilities: BACKGROUND_WORK,
            ..APPLICATION
        },
        CatalogCommand::ReloadScripts => Row {
            capabilities: BACKGROUND_WORK,
            ..APPLICATION
        },
        CatalogCommand::ConfirmReload => Row {
            capabilities: BACKGROUND_WORK,
            ..APPLICATION
        },
        CatalogCommand::CancelReload => APP_DISPATCH,
        CatalogCommand::ImportCatalog => Row {
            capabilities: BACKGROUND_WORK,
            ..APPLICATION
        },
        CatalogCommand::TranspileAll => Row {
            capabilities: BACKGROUND_WORK,
            ..APPLICATION
        },
        CatalogCommand::DeferCatalogImport => APPLICATION,
        CatalogCommand::ScriptPaintInput => Row {
            capabilities: NETWORK_EFFECT,
            ..PROFILE
        },
    }
}

const fn row_profile(command: ProfileCommand) -> Row {
    match command {
        ProfileCommand::Account(inner) => row_account(inner),
        ProfileCommand::Form(inner) => row_form(inner),
        ProfileCommand::Import(inner) => row_import(inner),
    }
}

const fn row_account(command: AccountCommand) -> Row {
    match command {
        AccountCommand::SetAutoLogin(on) => Row {
            intent: Some(Intent::AutoLogin(on)),
            action: Some(ActionKind::SaveProfile),
            ..PROFILE
        },
        AccountCommand::SetWorld(world) => Row {
            intent: Some(Intent::WorldPreference(world)),
            action: Some(ActionKind::SaveProfile),
            ..PROFILE
        },
        AccountCommand::SetMemoryMode(mode) => Row {
            intent: Some(Intent::MemoryMode(mode)),
            action: Some(ActionKind::SaveProfile),
            ..PROFILE
        },
        AccountCommand::SetGuardian => Row {
            action: Some(ActionKind::SaveProfile),
            ..PROFILE
        },
        AccountCommand::SetSurvival => Row {
            action: Some(ActionKind::SaveProfile),
            ..PROFILE
        },
        AccountCommand::SaveProfile => Row {
            action: Some(ActionKind::SaveProfile),
            ..PROFILE
        },
        AccountCommand::CreateProfile => Row {
            action: Some(ActionKind::SaveProfile),
            ..APPLICATION
        },
        AccountCommand::DeleteProfile => Row {
            action: Some(ActionKind::DeleteProfile),
            ..PROFILE
        },
        AccountCommand::SkipTutorial => Row {
            action: Some(ActionKind::SaveProfile),
            capabilities: NETWORK_EFFECT,
            ..PROFILE
        },
        AccountCommand::SetRaster(..) => Row {
            action: Some(ActionKind::SaveProfile),
            ..PROFILE
        },
    }
}

const fn row_form(command: FormCommand) -> Row {
    match command {
        FormCommand::OpenProfileForm => PROFILE_DISPATCH,
        FormCommand::OpenNewProfileForm => APP_DISPATCH,
        FormCommand::EditProfileDraft(..) => APP_DISPATCH,
        FormCommand::DiscardProfileEdits => APP_DISPATCH,
        FormCommand::KeepEditing => APP_DISPATCH,
        FormCommand::CloseProfileForm(..) => APP_DISPATCH,
    }
}

const fn row_import(command: ImportCommand) -> Row {
    match command {
        ImportCommand::EditProfileImportPath => APP_DISPATCH,
        ImportCommand::PreviewProfileImport => APP_DISPATCH,
        ImportCommand::SetProfileImportPolicy(..) => APP_DISPATCH,
        ImportCommand::SetProfileImportIncludeUnusable(..) => APP_DISPATCH,
        ImportCommand::ReturnToProfileImportPath => APP_DISPATCH,
        ImportCommand::SetProfileImportDeletePrompt(..) => APP_DISPATCH,
        ImportCommand::DeleteProfileImportExport => APP_DISPATCH,
    }
}

const fn row_loadout(command: LoadoutCommand) -> Row {
    match command {
        LoadoutCommand::SelectLoadout => APP_DISPATCH,
        LoadoutCommand::EditLoadoutDraft(..) => APP_DISPATCH,
        LoadoutCommand::CopyEquipmentToLoadout => PROFILE_DISPATCH,
        LoadoutCommand::CreateLoadout => APPLICATION,
        LoadoutCommand::DuplicateLoadout => APPLICATION,
        LoadoutCommand::SaveLoadout => APPLICATION,
        LoadoutCommand::DeleteLoadout => APPLICATION,
    }
}

const fn row_map(command: MapCommand) -> Row {
    match command {
        MapCommand::WalkTo => Row {
            capabilities: ROUTED_MOVEMENT,
            ..PROFILE
        },
        MapCommand::GroupWalk => Row {
            capabilities: ROUTED_MOVEMENT,
            ..PROFILE
        },
        MapCommand::Teleport => Row {
            capabilities: NETWORK_EFFECT,
            ..PROFILE
        },
        MapCommand::DebugCommand => Row {
            capabilities: NETWORK_EFFECT,
            ..PROFILE
        },
        MapCommand::GameInput => Row {
            capabilities: NETWORK_EFFECT,
            ..PROFILE_DISPATCH
        },
        MapCommand::OpenMapDemand => Row {
            capabilities: BACKGROUND_WORK,
            ..APPLICATION
        },
        MapCommand::ReleaseMapDemand => APP_DISPATCH,
        MapCommand::BakeMapNow => Row {
            capabilities: BACKGROUND_WORK,
            ..APPLICATION
        },
        MapCommand::DeclineMapBake => APP_DISPATCH,
    }
}

const fn row_preferences(command: PreferencesCommand) -> Row {
    match command {
        PreferencesCommand::Display(inner) => row_display(inner),
        PreferencesCommand::Navigation(inner) => row_navigation(inner),
        PreferencesCommand::Combat(inner) => row_combat(inner),
        PreferencesCommand::Notices(inner) => row_notices(inner),
    }
}

const fn row_display(command: DisplayCommand) -> Row {
    match command {
        DisplayCommand::SetMultiBox(..) => APP_DISPATCH,
        DisplayCommand::SetDraw(..) => APPLICATION,
        DisplayCommand::SetViewportResidency(..) => APPLICATION,
        DisplayCommand::SetRenderAll(..) => APP_DISPATCH,
    }
}

const fn row_navigation(command: NavigationCommand) -> Row {
    match command {
        NavigationCommand::SetNavPreference(..) => APPLICATION,
        NavigationCommand::SetDangerLevel(..) => APPLICATION,
        NavigationCommand::SetMapBakeChoice(..) => APPLICATION,
        NavigationCommand::SetQuesterPaths => APPLICATION,
        NavigationCommand::ReloadQuesterPaths => Row {
            capabilities: BACKGROUND_WORK,
            ..APPLICATION
        },
    }
}

const fn row_combat(command: CombatCommand) -> Row {
    match command {
        CombatCommand::SetPvpStartFights(..) => APPLICATION,
        CombatCommand::SetTreatVaultProfilesAsFriendly(..) => APPLICATION,
        CombatCommand::AddExtraFriendlyName => APPLICATION,
        CombatCommand::RemoveExtraFriendlyName => APPLICATION,
        CombatCommand::SetCombatEngine => APPLICATION,
    }
}

const fn row_notices(command: NoticesCommand) -> Row {
    match command {
        NoticesCommand::SetSessionLog(..) => APPLICATION,
        NoticesCommand::AcknowledgeNotice => APPLICATION,
        NoticesCommand::SaveLog => APPLICATION,
    }
}

const fn row_server(command: ServerCommand) -> Row {
    match command {
        ServerCommand::AddServer => APPLICATION,
        ServerCommand::AddServerPreset => APPLICATION,
        ServerCommand::EditServer => APPLICATION,
        ServerCommand::RemoveServer => APPLICATION,
    }
}

impl OperatorCommand {
    /// What the command's members are. A profile row has one member per
    /// targeted profile; an application row has exactly one member,
    /// [`Subject::Application`] in [`Scope::Process`].
    pub const fn subject(self) -> SubjectKind {
        row_command(self).subject
    }

    /// Whether this command accepts a member of `kind`.
    ///
    /// `WalkTo` also accepts the process member for an unfocused refusal
    /// receipt; its ordinary target remains a profile.
    pub(crate) fn accepts_subject(self, kind: SubjectKind) -> bool {
        self.subject() == kind
            || matches!(
                (self, kind),
                (
                    OperatorCommand::Map(MapCommand::WalkTo),
                    SubjectKind::Application
                )
            )
    }

    /// The `IntentMailbox` row this command posts to each member's slot, if
    /// it changes operator intent.
    pub const fn intent(self) -> Option<Intent> {
        row_command(self).intent
    }

    /// Process capabilities a new command needs at admission. A latched condition
    /// affecting one refuses it unless [`OperatorCommand::retirement_dependent`]. A login is
    /// admitted unresolved, so it needs name resolution. A native card's settings
    /// save needs the background service to prepare; a JS or legacy save is staged
    /// synchronously and written by the durable writer.
    pub const fn capabilities(self) -> &'static [ProcessCapability] {
        row_command(self).capabilities
    }

    /// Capabilities an accepted member still needs at `stage`. Past resolution a
    /// login-wanting member no longer needs the resolver; a prepared native
    /// settings save needs nothing more.
    pub const fn needs(self, stage: Stage) -> &'static [ProcessCapability] {
        match stage {
            Stage::AddressResolved(_) if self.wants_login() => RESOLVED_LOGIN,
            Stage::Prepared if self.prepares() => NO_CAPABILITY,
            Stage::Admitted | Stage::AddressResolved(_) | Stage::Prepared => self.capabilities(),
        }
    }

    /// Whether the row has a background preparation phase before its durable
    /// write ([`CommandBook::prepared`]).
    pub const fn prepares(self) -> bool {
        matches!(
            self,
            OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::SaveScriptSettings(CardKind::Native)
            )) | OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::ApplySettingsToMarked(CardKind::Native)
            ))
        )
    }

    /// Whether completion waits on a retirement predicate (no session, no run,
    /// no slot). A process condition never refuses or fails such a command; it
    /// stays Pending and its status exposes the blocker
    /// ([`CommandBook::blocked_by`]).
    pub const fn retirement_dependent(self) -> bool {
        matches!(
            self,
            OperatorCommand::Session(SessionCommand::Logout)
                | OperatorCommand::Session(SessionCommand::Remove)
                | OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::StopScript))
                | OperatorCommand::Session(SessionCommand::Quit)
        )
    }

    /// How a pending member settles.
    pub const fn settles(self) -> Settles {
        row_command(self).settles
    }

    /// Whether posting `self` supersedes an older pending `older` of the same
    /// member, which then settles `Cancelled(Superseded)`. Session rows (Log in,
    /// Log out, Relog now, Switch world) supersede each other; Remove and Quit
    /// supersede the login-wanting ones (Log in, Relog now, Switch world).
    pub const fn supersedes(self, older: OperatorCommand) -> bool {
        if matches!(
            self,
            OperatorCommand::Session(SessionCommand::Remove)
                | OperatorCommand::Session(SessionCommand::Quit)
        ) {
            return older.wants_login();
        }
        (self.wants_login() || matches!(self, OperatorCommand::Session(SessionCommand::Logout)))
            && (older.wants_login()
                || matches!(older, OperatorCommand::Session(SessionCommand::Logout)))
    }

    /// The reason a member superseded by this row ([`OperatorCommand::supersedes`]) reads
    /// as in its result. A posted Remove or Quit is still pending, so it reads
    /// as requested, not done. `None` if the row supersedes nothing.
    pub const fn took_over_words(self) -> Option<&'static str> {
        row_command(self).takeover
    }

    /// The operation report kind this row reports as, if it has one.
    pub const fn action_kind(self) -> Option<ActionKind> {
        row_command(self).action
    }

    /// Whether the command wants the member logged in when it completes.
    pub(crate) const fn wants_login(self) -> bool {
        matches!(
            self,
            OperatorCommand::Session(SessionCommand::Login)
                | OperatorCommand::Session(SessionCommand::RelogNow)
                | OperatorCommand::Session(SessionCommand::SwitchWorld(_))
        )
    }
    pub(crate) const fn failure_kind(self) -> FailureKind {
        row_command(self).failure
    }
}
