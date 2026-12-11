//! The operator command rows: each row's subject kind, mailbox intent, process
//! capabilities, settlement mode and operation report kind.

use api::lifecycle::{Intent, MemoryMode, WorldChoice};
use api::process_condition::ProcessCapability;

use crate::map_bake::MapBakeChoice;
use crate::nav_prefs::NavPreference;
use crate::operations::ActionKind;
use crate::prefs::ViewportResidency;
use crate::rs2b0t_import::ConflictPolicy;
use crate::walk_permissions::DangerLevel;

use super::kinds::{
    CardKind, DrawSwitch, FleetOrder, FormClose, LoadoutField, OperatorCommand, ProfileDraftField,
    RasterMode, Settles, SubjectKind,
};
use super::reports::Stage;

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

impl OperatorCommand {
    /// Every row once (parameterized rows with a representative value), for
    /// exhaustive checks.
    pub const ALL: [OperatorCommand; 107] = [
        Self::Load,
        Self::Remove,
        Self::Login,
        Self::Logout,
        Self::RelogNow,
        Self::SwitchWorld(1),
        Self::SetAutoLogin(true),
        Self::SetWorld(WorldChoice::Automatic),
        Self::SetMemoryMode(MemoryMode::Low),
        Self::SetGuardian,
        Self::SetSurvival,
        Self::Quit,
        Self::UnlockVault,
        Self::CreateVault,
        Self::ResetVault,
        Self::SetFleetFilter,
        Self::SetFleetSort(FleetOrder::Status),
        Self::StartScript,
        Self::PauseScript,
        Self::ResumeScript,
        Self::StopScript,
        Self::CancelQueuedStart,
        Self::PickBrowseCard,
        Self::SelectScriptCard,
        Self::PrepareScriptCard,
        Self::AssignScript,
        Self::AssignAndRestart,
        Self::SaveScriptSettings(CardKind::Native),
        Self::SaveOperatorScriptSettings,
        Self::EditParameterText,
        Self::DiscardParameterText,
        Self::ApplySettingsToMarked(CardKind::Native),
        Self::CancelSettingsSync,
        Self::RestartForSettings,
        Self::DeferSettingsRestart,
        Self::LoadScriptFile,
        Self::ReloadScripts,
        Self::ConfirmReload,
        Self::CancelReload,
        Self::ImportCatalog,
        Self::TranspileAll,
        Self::DeferCatalogImport,
        Self::ScriptPaintInput,
        Self::SaveProfile,
        Self::CreateProfile,
        Self::DeleteProfile,
        Self::OpenProfileForm,
        Self::OpenNewProfileForm,
        Self::EditProfileDraft(ProfileDraftField::Username),
        Self::DiscardProfileEdits,
        Self::KeepEditing,
        Self::CloseProfileForm(FormClose::Form),
        Self::SkipTutorial,
        Self::EditProfileImportPath,
        Self::PreviewProfileImport,
        Self::SetProfileImportPolicy(ConflictPolicy::Skip),
        Self::SetProfileImportIncludeUnusable(true),
        Self::ReturnToProfileImportPath,
        Self::SetProfileImportDeletePrompt(true),
        Self::DeleteProfileImportExport,
        Self::SelectLoadout,
        Self::EditLoadoutDraft(LoadoutField::Supplies),
        Self::CopyEquipmentToLoadout,
        Self::CreateLoadout,
        Self::DuplicateLoadout,
        Self::SaveLoadout,
        Self::DeleteLoadout,
        Self::Select,
        Self::SetMark(true),
        Self::MarkAll,
        Self::ClearMarks,
        Self::ReorderProfiles,
        Self::SetFleetCard,
        Self::MarkFleet(crate::fleet::MarkOp::Shown),
        Self::PlanFleetAction(crate::fleet_plan::FleetAction::Start),
        Self::CancelFleetPlan,
        Self::WalkTo,
        Self::GroupWalk,
        Self::Teleport,
        Self::DebugCommand,
        Self::GameInput,
        Self::SetMultiBox(true),
        Self::SetRaster(RasterMode::Gpu),
        Self::SetDraw(DrawSwitch::GameRenderer, true),
        Self::SetViewportResidency(ViewportResidency::ActiveOnly),
        Self::SetNavPreference(NavPreference::AllowTeleports, true),
        Self::SetDangerLevel(DangerLevel::Never),
        Self::SetSessionLog(true),
        Self::SetPvpStartFights(true),
        Self::SetTreatVaultProfilesAsFriendly(true),
        Self::AddExtraFriendlyName,
        Self::RemoveExtraFriendlyName,
        Self::SetLuauRuntime(true),
        Self::SetMapBakeChoice(MapBakeChoice::Ask),
        Self::OpenMapDemand,
        Self::ReleaseMapDemand,
        Self::BakeMapNow,
        Self::DeclineMapBake,
        Self::SetQuesterPaths,
        Self::ReloadQuesterPaths,
        Self::SetRenderAll(true),
        Self::AcknowledgeNotice,
        Self::SaveLog,
        Self::AddServer,
        Self::AddServerPreset,
        Self::EditServer,
        Self::RemoveServer,
    ];

    /// What the command's members are. A profile row has one member per
    /// targeted profile; an application row has exactly one member,
    /// [`Subject::Application`] in [`Scope::Process`].
    pub const fn subject(self) -> SubjectKind {
        match self {
            Self::UnlockVault
            | Self::CreateVault
            | Self::ResetVault
            | Self::SetFleetFilter
            | Self::SetFleetSort(_)
            | Self::PickBrowseCard
            | Self::PrepareScriptCard
            | Self::SaveOperatorScriptSettings
            | Self::EditParameterText
            | Self::DiscardParameterText
            | Self::CancelSettingsSync
            | Self::RestartForSettings
            | Self::DeferSettingsRestart
            | Self::LoadScriptFile
            | Self::ReloadScripts
            | Self::ConfirmReload
            | Self::CancelReload
            | Self::ImportCatalog
            | Self::TranspileAll
            | Self::DeferCatalogImport
            | Self::EditProfileImportPath
            | Self::PreviewProfileImport
            | Self::SetProfileImportPolicy(_)
            | Self::SetProfileImportIncludeUnusable(_)
            | Self::ReturnToProfileImportPath
            | Self::SetProfileImportDeletePrompt(_)
            | Self::DeleteProfileImportExport
            | Self::CreateProfile
            | Self::OpenNewProfileForm
            | Self::EditProfileDraft(_)
            | Self::DiscardProfileEdits
            | Self::KeepEditing
            | Self::CloseProfileForm(_)
            | Self::SelectLoadout
            | Self::EditLoadoutDraft(_)
            | Self::CreateLoadout
            | Self::DuplicateLoadout
            | Self::SaveLoadout
            | Self::DeleteLoadout
            | Self::MarkAll
            | Self::ClearMarks
            | Self::ReorderProfiles
            | Self::SetFleetCard
            | Self::MarkFleet(_)
            | Self::PlanFleetAction(_)
            | Self::CancelFleetPlan
            | Self::SetMultiBox(_)
            | Self::SetDraw(..)
            | Self::SetViewportResidency(_)
            | Self::SetNavPreference(..)
            | Self::SetDangerLevel(_)
            | Self::SetSessionLog(_)
            | Self::SetPvpStartFights(_)
            | Self::SetTreatVaultProfilesAsFriendly(_)
            | Self::AddExtraFriendlyName
            | Self::RemoveExtraFriendlyName
            | Self::SetLuauRuntime(_)
            | Self::SetMapBakeChoice(_)
            | Self::OpenMapDemand
            | Self::ReleaseMapDemand
            | Self::BakeMapNow
            | Self::DeclineMapBake
            | Self::SetQuesterPaths
            | Self::ReloadQuesterPaths
            | Self::SetRenderAll(_)
            | Self::AcknowledgeNotice
            | Self::SaveLog
            | Self::AddServer
            | Self::AddServerPreset
            | Self::EditServer
            | Self::RemoveServer => SubjectKind::Application,
            _ => SubjectKind::Profile,
        }
    }

    /// Whether this command accepts a member of `kind`.
    ///
    /// `WalkTo` also accepts the process member for an unfocused refusal
    /// receipt; its ordinary target remains a profile.
    pub(crate) fn accepts_subject(self, kind: SubjectKind) -> bool {
        self.subject() == kind || matches!((self, kind), (Self::WalkTo, SubjectKind::Application))
    }

    /// The `IntentMailbox` row this command posts to each member's slot, if
    /// it changes operator intent.
    pub const fn intent(self) -> Option<Intent> {
        match self {
            Self::Remove => Some(Intent::RemoveSlot),
            Self::Login => Some(Intent::Login),
            Self::Logout => Some(Intent::Logout),
            Self::RelogNow => Some(Intent::RelogNow),
            Self::SwitchWorld(world) => Some(Intent::SwitchWorld(world)),
            Self::SetAutoLogin(on) => Some(Intent::AutoLogin(on)),
            Self::SetWorld(world) => Some(Intent::WorldPreference(world)),
            Self::SetMemoryMode(mode) => Some(Intent::MemoryMode(mode)),
            Self::Quit => Some(Intent::ProcessShutdown),
            _ => self.script_intent(),
        }
    }

    /// The mailbox rows the script-run owner posts for a script row.
    /// Assign & restart and the settings restart are compositions
    /// (Stop, then Start) driven by their owner; they post no single row.
    const fn script_intent(self) -> Option<Intent> {
        match self {
            Self::StartScript => Some(Intent::StartScript),
            Self::PauseScript => Some(Intent::PauseScript),
            Self::ResumeScript => Some(Intent::ResumeScript),
            Self::StopScript => Some(Intent::StopScript),
            _ => None,
        }
    }

    /// Process capabilities a new command needs at admission. A latched condition
    /// affecting one refuses it unless [`Self::retirement_dependent`]. A login is
    /// admitted unresolved, so it needs name resolution. A native card's settings
    /// save needs the background service to prepare; a JS or legacy save is staged
    /// synchronously and written by the durable writer.
    pub const fn capabilities(self) -> &'static [ProcessCapability] {
        match self {
            Self::Login | Self::RelogNow | Self::SwitchWorld(_) => SESSION_LOGIN,
            Self::Logout
            | Self::Remove
            | Self::Teleport
            | Self::DebugCommand
            | Self::SkipTutorial => NETWORK_EFFECT,
            Self::ScriptPaintInput | Self::GameInput => NETWORK_EFFECT,
            Self::SaveScriptSettings(CardKind::Native)
            | Self::ApplySettingsToMarked(CardKind::Native) => BACKGROUND_WORK,
            Self::SaveScriptSettings(CardKind::Script)
            | Self::ApplySettingsToMarked(CardKind::Script) => NO_CAPABILITY,
            Self::StartScript
            | Self::AssignAndRestart
            | Self::RestartForSettings
            | Self::PrepareScriptCard
            | Self::LoadScriptFile
            | Self::ReloadScripts
            | Self::ConfirmReload
            | Self::ImportCatalog
            | Self::TranspileAll
            | Self::OpenMapDemand
            | Self::BakeMapNow
            | Self::ReloadQuesterPaths => BACKGROUND_WORK,
            Self::WalkTo | Self::GroupWalk => ROUTED_MOVEMENT,
            _ => NO_CAPABILITY,
        }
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
            Self::SaveScriptSettings(CardKind::Native)
                | Self::ApplySettingsToMarked(CardKind::Native)
        )
    }

    /// Whether completion waits on a retirement predicate (no session, no run,
    /// no slot). A process condition never refuses or fails such a command; it
    /// stays Pending and its status exposes the blocker
    /// ([`CommandBook::blocked_by`]).
    pub const fn retirement_dependent(self) -> bool {
        matches!(
            self,
            Self::Logout | Self::Remove | Self::StopScript | Self::Quit
        )
    }

    /// How a pending member settles.
    pub const fn settles(self) -> Settles {
        match self {
            Self::Login | Self::Logout | Self::RelogNow => Settles::IntentApplied,
            Self::Select
            | Self::SetMark(_)
            | Self::MarkAll
            | Self::ClearMarks
            | Self::SetFleetCard
            | Self::MarkFleet(_)
            | Self::PlanFleetAction(_)
            | Self::CancelFleetPlan
            | Self::SetFleetFilter
            | Self::SetFleetSort(_)
            | Self::PickBrowseCard
            | Self::SelectScriptCard
            | Self::EditParameterText
            | Self::DiscardParameterText
            | Self::OpenProfileForm
            | Self::OpenNewProfileForm
            | Self::EditProfileDraft(_)
            | Self::DiscardProfileEdits
            | Self::KeepEditing
            | Self::CloseProfileForm(_)
            | Self::SelectLoadout
            | Self::EditLoadoutDraft(_)
            | Self::CopyEquipmentToLoadout
            | Self::EditProfileImportPath
            | Self::PreviewProfileImport
            | Self::SetProfileImportPolicy(_)
            | Self::SetProfileImportIncludeUnusable(_)
            | Self::ReturnToProfileImportPath
            | Self::SetProfileImportDeletePrompt(_)
            | Self::DeleteProfileImportExport
            | Self::CancelQueuedStart
            | Self::CancelSettingsSync
            | Self::DeferSettingsRestart
            | Self::CancelReload
            | Self::ReleaseMapDemand
            | Self::DeclineMapBake
            | Self::SetRenderAll(_)
            | Self::SetMultiBox(_)
            | Self::GameInput => Settles::AtDispatch,
            _ => Settles::Owner,
        }
    }

    /// Whether posting `self` supersedes an older pending `older` of the same
    /// member, which then settles `Cancelled(Superseded)`. Session rows (Log in,
    /// Log out, Relog now, Switch world) supersede each other; Remove and Quit
    /// supersede the login-wanting ones (Log in, Relog now, Switch world).
    pub const fn supersedes(self, older: OperatorCommand) -> bool {
        let older_session = matches!(
            older,
            Self::Login | Self::Logout | Self::RelogNow | Self::SwitchWorld(_)
        );
        match self {
            Self::Login | Self::Logout | Self::RelogNow | Self::SwitchWorld(_) => older_session,
            Self::Remove | Self::Quit => {
                matches!(older, Self::Login | Self::RelogNow | Self::SwitchWorld(_))
            }
            _ => false,
        }
    }

    /// The reason a member superseded by this row ([`Self::supersedes`]) reads
    /// as in its result. A posted Remove or Quit is still pending, so it reads
    /// as requested, not done. `None` if the row supersedes nothing.
    pub const fn took_over_words(self) -> Option<&'static str> {
        match self {
            Self::Login => Some("a later Log in took over"),
            Self::Logout => Some("a later Log out took over"),
            Self::RelogNow => Some("a later Relog now took over"),
            Self::SwitchWorld(_) => Some("a later Switch world took over"),
            Self::Remove => Some("Remove was requested"),
            Self::Quit => Some("Quit was requested"),
            _ => None,
        }
    }

    /// The operation report kind this row reports as, if it has one.
    pub const fn action_kind(self) -> Option<ActionKind> {
        match self {
            Self::Select => Some(ActionKind::Select),
            Self::Load => Some(ActionKind::Load),
            Self::Remove => Some(ActionKind::Remove),
            Self::Login => Some(ActionKind::Login),
            Self::Logout | Self::RelogNow => Some(ActionKind::Logout),
            Self::StartScript | Self::PauseScript | Self::ResumeScript | Self::StopScript => {
                self.script_action_kind()
            }
            Self::SaveProfile
            | Self::CreateProfile
            | Self::SetAutoLogin(_)
            | Self::SetWorld(_)
            | Self::SetMemoryMode(_)
            | Self::SetGuardian
            | Self::SetSurvival
            | Self::AssignScript
            | Self::SaveScriptSettings(_)
            | Self::SetRaster(_)
            | Self::SkipTutorial => Some(ActionKind::SaveProfile),
            Self::DeleteProfile => Some(ActionKind::DeleteProfile),
            Self::ApplySettingsToMarked(_) => Some(ActionKind::SyncSettings),
            _ => None,
        }
    }

    /// The operation report kind a script run row reports as.
    const fn script_action_kind(self) -> Option<ActionKind> {
        match self {
            Self::StartScript => Some(ActionKind::ScriptStart),
            Self::PauseScript => Some(ActionKind::ScriptPause),
            Self::ResumeScript => Some(ActionKind::ScriptResume),
            Self::StopScript => Some(ActionKind::ScriptStop),
            _ => None,
        }
    }

    /// Whether the command wants the member logged in when it completes.
    pub(crate) const fn wants_login(self) -> bool {
        matches!(self, Self::Login | Self::RelogNow | Self::SwitchWorld(_))
    }
}
