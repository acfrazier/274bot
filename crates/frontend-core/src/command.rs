//! The operator command vocabulary and its pending/terminal reports.
//!
//! - [`OperatorCommand`]: one row per operator command or application decision,
//!   carrying only scalar parameters. A command's subject is a [`ProfileIdentity`]
//!   or the shared application state ([`Subject`]), never a row index or display
//!   name. Owned inputs (profile drafts, settings bags, filter text) are core-owned
//!   staged models that the command commits or changes.
//! - Each row exposes its subject kind, [`Intent`], capabilities, settlement and
//!   supersession through `OperatorCommand` accessors.
//! - Command identity is a host-namespace [`RequestId`], so a command, its member
//!   terminals and an [`UnavailableTerminal`] correlate by the same id.
//! - [`CommandBook`]: a command opens with its whole target set. Each accepted member
//!   is Pending, then settles exactly once into a `Settlement<Completion, CommandFailure>`.
//!   A member refused by a latched process condition is Failed at admission, never
//!   Pending. A mailbox member settles only on its slot owner's
//!   `SessionEventOut::IntentApplied` for its receipt's generation or a later one.
//!   Settled history is bounded; pending work is never evicted.
//!
//! UI strings are presentation: reports carry typed reasons; free text from a lower
//! layer survives only as [`MemberReport::detail`].

use std::collections::VecDeque;

use api::identity::{Cancellation, Event, RequestId, RequestNamespace, Scope, Settlement, SlotKey};
use api::lifecycle::{
    Intent, IntentCommand, IntentGeneration, IntentSnapshot, MailboxError, MemoryMode, ParkReason,
    PostReceipt, SessionEventOut, WorldChoice,
};
use api::process_condition::{
    ConditionId, ProcessCapability, ProcessConditions, ProcessServiceCondition, UnavailableTerminal,
};

use crate::map_bake::MapBakeChoice;
use crate::nav_prefs::NavPreference;
use crate::operations::ActionKind;
use crate::rs2b0t_import::ConflictPolicy;
use crate::selection::ProfileIdentity;
use crate::walk_permissions::DangerLevel;

/// Settled reports kept for inspection. A report with a pending member is never evicted.
pub const SETTLED_REPORT_CAP: usize = 64;

/// Evicted member lists kept for reuse.
const SPARE_MEMBER_LISTS: usize = 4;

/// One operator command. Parameters are scalars; subjects are supplied per member to [`CommandBook::open`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperatorCommand {
    // --- Fleet and session lifecycle ---
    /// Add a profile to the fleet and spawn its slot. The mailbox starts from the
    /// saved auto-login preference; no intent is posted.
    Load,
    /// Remove a member: clean logout when connected, then stop. Its post closes the mailbox lifetime.
    Remove,
    /// Explicit Log in.
    Login,
    /// Clean Log out, latched until an explicit Log in.
    Logout,
    /// Relog now: clean turnover then a queued login, with no logout latch. Offline
    /// it is a plain login. Log in, Log out and Remove supersede its pending login half.
    RelogNow,
    /// Switch a logged-in bot to a public world: save it, then a turnover that relogs
    /// it through the login queue. Settled by the relog, not by the post.
    SwitchWorld(u16),
    /// Persist the auto-login preference.
    SetAutoLogin(bool),
    /// Persist the world preference for the next handshake.
    SetWorld(WorldChoice),
    /// Persist the memory mode for the next fresh handshake.
    SetMemoryMode(MemoryMode),
    /// Persist the random-event guardian fields staged in the profile form, or one
    /// hostile random's policy.
    SetGuardian,
    /// Persist the Cure poison setting staged for the profile; mirrored to a running
    /// slot once durable.
    SetSurvival,
    /// Quit the application; one member per loaded slot, each completed by its retirement.
    Quit,

    // --- Vault ---
    /// Unlock the vault with the staged password.
    UnlockVault,
    /// Create a new vault (panel `Create vault`).
    CreateVault,
    /// Reset the vault after confirmation (panel `Reset vault`).
    ResetVault,

    // --- Fleet view ---
    /// Apply the fleet filter text staged in the core-owned fleet model. The text is
    /// owned state both surfaces share, not presentation.
    SetFleetFilter,
    /// Order the fleet rows (panel `Sort:` drop-down, `fleet.rs:400-416`).
    SetFleetSort(FleetOrder),

    // --- Script runs ---
    /// Start the assigned script.
    StartScript,
    /// Pause the running script.
    PauseScript,
    /// Resume a paused script through the same operator row.
    ResumeScript,
    /// Stop the script.
    StopScript,
    /// Drop a queued Start-all or marked Start before it is admitted.
    CancelQueuedStart,
    /// Make a card the shared Browse selection, displayed by both surfaces. Application
    /// scoped; needs no profile. A focused-profile handler may then submit
    /// [`Self::SelectScriptCard`], or [`Self::PrepareScriptCard`] for a loaded card.
    PickBrowseCard,
    /// Apply the staged Browse card to the member's pending profile selection. Does not
    /// persist the assignment ([`Self::AssignScript`]) or start a run.
    SelectScriptCard,
    /// Queue worker preparation (transpilation) of one staged loaded card, with its own
    /// admission and terminal. Unlike [`Self::TranspileAll`], it prepares only that card.
    PrepareScriptCard,
    /// Assign the staged script selection.
    AssignScript,
    /// Assign, then restart running members.
    AssignAndRestart,
    /// Save the member's staged parameters of one card. A loaded JS card's value is
    /// coerced and written at once; a native card's bag is first prepared by a background
    /// job, then written ([`Stage::Prepared`], [`CommandBook::prepared`]).
    SaveScriptSettings(CardKind),
    /// Save a loaded JS card's parameter to operator defaults when no profile is
    /// focused. Completes after durable settlement.
    SaveOperatorScriptSettings,
    /// Stage an edit of the parameter editor's text buffer for one field. It changes the
    /// staged text only; [`Self::SaveScriptSettings`] commits it.
    EditParameterText,
    /// Cancel a field's staged text. A write the buffer already queued still settles first.
    DiscardParameterText,
    /// Apply the focused member's parameters to the marked same-card members ("Apply to
    /// all"). The card kind decides prerequisites as for [`Self::SaveScriptSettings`].
    ApplySettingsToMarked(CardKind),
    /// Withdraw a prepared Apply-to-all.
    CancelSettingsSync,
    /// Restart runs whose saved settings need a restart.
    RestartForSettings,
    /// Keep the restart prompt for later.
    DeferSettingsRestart,
    /// Load a JS script file chosen in the browser (panel `Load`, TUI `f`).
    LoadScriptFile,
    /// Begin a script reload.
    ReloadScripts,
    /// Confirm a reload that warned (`scripts/reload.rs:190`).
    ConfirmReload,
    /// Cancel a pending reload.
    CancelReload,
    /// Import or refresh the script catalogue.
    ImportCatalog,
    /// Queue preparation (transpile) of every loaded card that still needs it.
    TranspileAll,
    /// Defer the first-run catalogue import durably ("Not now"). A durable write, unlike
    /// closing the prompt.
    DeferCatalogImport,
    /// Answer a running script's paint or modal prompt.
    ScriptPaintInput,

    // --- Profiles and the profile form ---
    /// Save the profile form.
    SaveProfile,
    /// Create or rename a profile from the form; rename has no row of its own.
    CreateProfile,
    /// Delete a profile. With unsaved edits to it, the Discard / Keep editing decision is
    /// staged first.
    DeleteProfile,
    /// Point the profile form at the member's profile. With unsaved edits on another
    /// target, or a save still being written, the target and draft are kept and the
    /// Discard / Keep editing decision is staged instead. Focus never retargets the form.
    OpenProfileForm,
    /// Point the profile form at a blank new-profile row; same staging rule.
    OpenNewProfileForm,
    /// Stage an edit of the profile form's draft. It changes the draft only;
    /// [`Self::SaveProfile`] writes it.
    EditProfileDraft(ProfileDraftField),
    /// Discard the draft and carry out the staged decision (open the target, close the
    /// form or Profiles, delete the target, or turn MultiBox off).
    DiscardProfileEdits,
    /// Keep editing: withdraw the staged Discard / Keep editing decision; the draft is untouched.
    KeepEditing,
    /// Close the profile form, or Profiles with it. While the form's save is still being
    /// written nothing closes; the Discard / Keep editing decision is staged instead.
    CloseProfileForm(FormClose),
    /// Queue `setvar tutorial 1000` on the slot, then save `tutorial_skipped`.
    /// Refuses the member, saving nothing, if the cheat cannot be queued.
    SkipTutorial,
    // --- rs2b0t profile import ---
    /// Edit the shared export path held by the importer.
    EditProfileImportPath,
    /// Read and map the rs2b0t export into the preview without writing.
    PreviewProfileImport,
    /// Choose how an existing profile in the preview is handled.
    SetProfileImportPolicy(ConflictPolicy),
    /// Include accounts the 289 client cannot log into in the import.
    SetProfileImportIncludeUnusable(bool),
    /// Return to the path field, dropping the parsed preview and its passwords.
    ReturnToProfileImportPath,
    /// Show or withdraw the export-file deletion confirmation.
    SetProfileImportDeletePrompt(bool),
    /// Delete the plaintext export after explicit confirmation.
    DeleteProfileImportExport,

    // --- Loadouts ---
    /// Make the selected loadout the editing draft. Unsaved draft edits of the
    /// previous selection are dropped; `Skipped(NothingSelected)` with no loadout
    /// at the index.
    SelectLoadout,
    /// Stage an edit of the loadout draft (name, worn slot, supplies, unassigned
    /// gear). Changes the draft only; [`Self::SaveLoadout`] writes it.
    /// `Rejected(NotStaged)` without a draft.
    EditLoadoutDraft(LoadoutField),
    /// Copy the member's current equipment into the loadout draft, keeping its
    /// supplies. Writes nothing; `Skipped(NotLoggedIn)` without an in-game focused
    /// character, `NothingSelected` without a draft.
    CopyEquipmentToLoadout,
    /// Create a loadout and write the loadout file at once. A failed write is
    /// rolled back and settles `Failed(WriteFailed)`.
    CreateLoadout,
    /// Duplicate the selected loadout and write at once, rolled back on a failed
    /// write. `Skipped(NothingSelected)` without a selection.
    DuplicateLoadout,
    /// Save the edited loadout draft. `Rejected(NotStaged)` without a draft,
    /// `Rejected(NotApplicable)` for a blank name or a name another loadout has.
    /// A failed write is rolled back and the draft is kept.
    SaveLoadout,
    /// Delete the selected loadout, written at once. `Skipped(NothingSelected)`
    /// without a selection; a failed write is rolled back.
    DeleteLoadout,

    // --- Selection and marks ---
    /// Select the focused member.
    Select,
    /// Mark or unmark a member.
    SetMark(bool),
    /// Mark every shown member.
    MarkAll,
    /// Clear the marks.
    ClearMarks,
    /// Reorder the saved Load order with the staged [`crate::profile_order::ReorderOp`].
    /// A Fleet-list reorder is refused unless the fleet view shows Load order; a
    /// Profiles-list move is not. Settles `Done` once the order is durable.
    ReorderProfiles,
    /// Commit the fleet card staged on the fleet model ([`crate::FleetModel::stage_card`]).
    /// Changes no assignment, Browse pick, form or run.
    SetFleetCard,
    /// Mark, unmark or invert the shown fleet rows, or mark rows by status
    /// ([`crate::MarkOp`]).
    MarkFleet(crate::fleet::MarkOp),
    /// Freeze a fleet action into a plan ([`crate::fleet_plan`]): the marked
    /// profiles, or the shown loaded rows when none are marked. Runs with
    /// [`crate::Targets::Plan`].
    PlanFleetAction(crate::fleet_plan::FleetAction),
    /// Drop the pending fleet plan without running it. A settings copy's start
    /// hold is released; nothing is written.
    CancelFleetPlan,

    // --- Movement and game input ---
    /// Walk the focused member to the staged map destination.
    WalkTo,
    /// Walk the marked members.
    GroupWalk,
    /// Local debug teleport.
    Teleport,
    /// Send a confirmed debug command.
    DebugCommand,
    /// Game input for the focused member: captured keys, a manual WASD step, or a
    /// dialogue answer.
    GameInput,

    // --- Draw policy and fleet layout ---
    /// MultiBox on or off: whether the fleet adopts every running slot, and whether
    /// Load all focuses like MultiBox-on.
    SetMultiBox(bool),
    /// The focused member's raster mode. The renderer switches at once; the
    /// profile preference is written durably, and the member settles on that write.
    SetRaster(RasterMode),
    /// One draw-policy switch. Applies at once; a saved switch settles on the
    /// preference writer's receipt.
    SetDraw(DrawSwitch, bool),

    // --- Preferences and notices ---
    /// Set one shared navigation preference.
    SetNavPreference(NavPreference, bool),
    /// Set the global danger-routing level.
    SetDangerLevel(DangerLevel),
    /// Turn the session log file on or off.
    SetSessionLog(bool),
    /// Allow or forbid every script to start a fight with a player. Fighting back
    /// against a player is never affected.
    SetPvpStartFights(bool),
    /// Enable or hide experimental Luau cards. The first enable requires the stored
    /// notice acknowledgement.
    SetLuauRuntime(bool),
    /// Persist the map-bake choice.
    SetMapBakeChoice(MapBakeChoice),
    /// Open the map demand for the bound profile. It stays catalogue-only until bake
    /// consent is given; a held demand is custody, not presentation. Distinct from
    /// [`Self::WalkTo`] and [`Self::BakeMapNow`].
    OpenMapDemand,
    /// Release the held map demand and close the shared map model.
    ReleaseMapDemand,
    /// Consent to the local terrain bake for this process and reopen the images
    /// demand that starts it. Settled by the bake demand.
    BakeMapNow,
    /// Decline the map-bake prompt; the open demand stays catalogue-only.
    DeclineMapBake,
    /// Persist the staged Quester paths settings.
    SetQuesterPaths,
    /// Reload Quester paths.
    ReloadQuesterPaths,
    /// Render every member, or only the selected one.
    SetRenderAll(bool),
    /// Acknowledge a one-time notice. A saved acknowledgement settles on the
    /// preference writer's receipt.
    AcknowledgeNotice,
    /// Save the log view to a file (panel log `Save`, TUI log `w`).
    SaveLog,
    /// Add a custom server profile to the durable server roster.
    AddServer,
    /// Add a shipped preset from the catalog to the durable server roster.
    AddServerPreset,
    /// Replace an existing server profile in the durable server roster.
    EditServer,
    /// Remove an existing server profile from the durable server roster.
    RemoveServer,
}

/// A raster mode for one member's game image, saved lowercase.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum RasterMode {
    /// No game image.
    Off,
    /// GPU raster.
    #[default]
    Gpu,
    /// CPU raster.
    Cpu,
}

/// A boolean draw-policy switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DrawSwitch {
    /// The focused member's game renderer.
    GameRenderer,
    /// Route keyboard input to the focused member's game.
    CaptureInput,
    /// Wall (sidecar) members draw at full rate.
    SidecarFullRate,
    /// The focused member draws at full rate.
    FocusedFullRate,
    /// Full rate for this run only.
    LiveFullRate,
}

/// The fleet row order, owned by the core fleet model
/// ([`crate::FleetModel`]). Load order is the default on every surface;
/// Name and Status are view sorts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FleetOrder {
    /// The order the universe holds the rows in (load order).
    LoadOrder,
    /// By profile name.
    Name,
    /// By status (phase label), then profile name.
    Status,
}

impl FleetOrder {
    /// The orders the Sort drop-down offers, the default first.
    pub const CHOICES: [FleetOrder; 3] = [Self::LoadOrder, Self::Name, Self::Status];

    /// The drop-down entry.
    pub fn label(self) -> &'static str {
        match self {
            Self::LoadOrder => "Load order",
            Self::Name => "Name",
            Self::Status => "Status",
        }
    }
}

/// Which part of the profile form's draft an edit changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProfileDraftField {
    /// The username.
    Username,
    /// The password.
    Password,
    /// A profile setting (capture, random events, clue partner, world,
    /// memory mode).
    Settings,
}

/// Which part of the loadout draft an edit changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoadoutField {
    /// The loadout's name.
    Name,
    /// A worn equipment slot.
    Equipment,
    /// A supply entry: added, removed, item or quantity changed.
    Supplies,
    /// The unassigned legacy gear list: cleared (panel `Clear unassigned`)
    /// or edited as free text committed as a list (TUI scratch row 3,
    /// `split_csv`).
    Unassigned,
}

/// The kind of card a parameter save is for; it decides what the save
/// needs from the process (`SaveScriptSettings`, `ApplySettingsToMarked`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardKind {
    /// A loaded JS or Luau card: the bag is coerced and staged synchronously and
    /// the durable writer takes the profile row; no background job.
    Script,
    /// A native (compiled) card: the bag is prepared off-pump by a
    /// background job before the row is staged and written.
    Native,
}

/// What a profile-form close leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FormClose {
    /// Close the form; Profiles stays open (the form's Cancel).
    Form,
    /// Close Profiles and the form with it (its Close button and its ✕).
    /// With no form open there is nothing to confirm: it completes at once.
    Window,
}

/// What a command's members are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubjectKind {
    /// One member per targeted profile.
    Profile,
    /// Exactly one member: the application's shared state (the vault, the
    /// fleet view, the profile form, the loadout set, a shared preference).
    Application,
}

/// The subject of one member of a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Subject {
    /// One profile, by its stable identity.
    Profile(ProfileIdentity),
    /// The application's shared state, in [`Scope::Process`].
    Application,
}

impl Subject {
    /// Which kind of subject this is.
    pub const fn kind(self) -> SubjectKind {
        match self {
            Self::Profile(_) => SubjectKind::Profile,
            Self::Application => SubjectKind::Application,
        }
    }
}

/// How a pending member of a command settles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Settles {
    /// Decided when the command is dispatched: the member never stays
    /// Pending past dispatch.
    AtDispatch,
    /// By the slot owner's `SessionEventOut::IntentApplied` for the
    /// member's receipt generation or a later one.
    IntentApplied,
    /// By its owner's report: the durable writer, the script-run owner, the
    /// preparation/route job, the slot retirement or the vault.
    Owner,
}

/// One login attempt a slot owner runs, keyed by the mailbox command it was
/// read as and the world fence it was read under. It stays current while the
/// mailbox still wants a login and neither fence moved; any other change
/// replaces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LoginAttempt {
    command: IntentCommand,
    world_generation: u64,
}

impl LoginAttempt {
    /// The attempt a slot owner read as `command` under `world_generation`.
    pub const fn new(command: IntentCommand, world_generation: u64) -> Self {
        Self {
            command,
            world_generation,
        }
    }

    /// The command the attempt was read as.
    pub const fn command(self) -> IntentCommand {
        self.command
    }

    /// The world fence the attempt was read under.
    pub const fn world_generation(self) -> u64 {
        self.world_generation
    }

    /// Whether the attempt is still the one the slot's mailbox asks for,
    /// judged by `snapshot`: the same test as `IntentMailbox::attempt_is_current`.
    pub fn is_current(self, snapshot: &IntentSnapshot) -> bool {
        snapshot.login_wanted()
            && snapshot.cancellation() == self.command.cancellation()
            && snapshot.world_generation() == self.world_generation
    }
}

/// How far a pending member's work has progressed toward the process
/// capabilities it needs. Only an owner moves it past [`Stage::Admitted`]: the
/// slot owner's resolution ([`CommandBook::address_resolved`]) or the
/// preparation owner's completion ([`CommandBook::prepared`]). The slot's
/// mailbox snapshot ([`CommandBook::observe_intent`]) revokes a stale resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Nothing the row needs is secured: it needs every capability of
    /// [`OperatorCommand::capabilities`].
    Admitted,
    /// A login-wanting member whose handshake address the slot owner
    /// resolved for this attempt, which is still current: it needs the
    /// transport (new connection, login) and the resolved address, no
    /// longer name resolution: an already-resolved handshake continues. Once the
    /// attempt is replaced the member is [`Stage::Admitted`] again.
    AddressResolved(LoginAttempt),
    /// A native settings member whose preparation job completed: the
    /// durable writer holds it, and it needs no process service any more.
    Prepared,
}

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
    pub const ALL: [OperatorCommand; 103] = [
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
        Self::SetNavPreference(NavPreference::AllowTeleports, true),
        Self::SetDangerLevel(DangerLevel::Never),
        Self::SetSessionLog(true),
        Self::SetPvpStartFights(true),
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
            | Self::SetNavPreference(..)
            | Self::SetDangerLevel(_)
            | Self::SetSessionLog(_)
            | Self::SetPvpStartFights(_)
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
            // Assign & restart and the settings restart are compositions
            // (Stop, then Start) driven by their owner; they post no single row.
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
            Self::StartScript => Some(ActionKind::ScriptStart),
            Self::PauseScript => Some(ActionKind::ScriptPause),
            Self::ResumeScript => Some(ActionKind::ScriptResume),
            Self::StopScript => Some(ActionKind::ScriptStop),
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

    /// Whether the command wants the member logged in when it completes.
    const fn wants_login(self) -> bool {
        matches!(self, Self::Login | Self::RelogNow | Self::SwitchWorld(_))
    }
}

/// A successful terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Completion {
    /// The requested effect holds.
    Done,
    /// Nothing was done because the member did not need it or could not
    /// take part; not a failure.
    Skipped(SkipReason),
}

/// Why a member was skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkipReason {
    /// No script on the member.
    NoScript,
    /// No running script to pause.
    NoRunningScript,
    /// A script is already starting or running.
    AlreadyActive,
    /// The script is already stopping.
    AlreadyStopping,
    /// Already logged in.
    AlreadyLoggedIn,
    /// A login is already in progress.
    AlreadyLoggingIn,
    /// Not logged in (also Copy current equipment without an in-game character).
    NotLoggedIn,
    /// Not loaded in the fleet.
    NotLoaded,
    /// Not ready.
    NotReady,
    /// The profile has no durable row or is unknown.
    ProfileUnavailable,
    /// The profile's first save is still being written.
    ProfileSaving,
    /// A running script blocks a plain assignment.
    ScriptActive,
    /// The member was excluded from a group walk.
    WalkExcluded,
    /// No loadout is selected to copy into or duplicate.
    NothingSelected,
    /// The profile form has unsaved edits or a save still being written; the
    /// Discard / Keep editing decision was staged instead.
    DecisionStaged,
    /// The bot is already on the requested world (Switch world).
    AlreadyOnWorld,
}

/// Why a member failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandFailure {
    /// A latched process condition refused the new command; it was never Pending.
    Refused {
        /// The latched condition.
        condition: ConditionId,
        /// The capability the command needed.
        capability: ProcessCapability,
    },
    /// The outage made an accepted pending command impossible: the one logical
    /// Failed/Unavailable terminal.
    Unavailable(UnavailableTerminal),
    /// Refused by the owner at dispatch.
    Rejected(Rejection),
    /// The owner reported a failure.
    Failed(FailureKind),
}

impl CommandFailure {
    /// The process condition this failure references, if any.
    pub const fn condition(&self) -> Option<ConditionId> {
        match self {
            Self::Refused { condition, .. } => Some(*condition),
            Self::Unavailable(terminal) => Some(terminal.condition()),
            Self::Rejected(_) | Self::Failed(_) => None,
        }
    }

    /// The restart-required operator text for a failure caused by a process condition.
    pub const fn operator_text(&self) -> Option<&'static str> {
        match self.condition() {
            Some(condition) => Some(condition.code().operator_text()),
            None => None,
        }
    }
}

/// A refusal by the owner before anything was accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rejection {
    /// No host session: the vault is locked or `Play` is gone.
    NoHost,
    /// The profile does not exist.
    UnknownProfile,
    /// The profile's first save is still being written.
    ProfileSaving,
    /// The script start was refused (`script::StartLoadError`).
    StartRefused,
    /// The front end that issued the command does not hold the model the
    /// row changes (for example the TUI and the panel's profile form):
    /// nothing was changed.
    NoModel,
    /// The row commits a staged input and nothing was staged (no
    /// passphrase, no destination, no selected card, no loadout draft).
    NotStaged,
    /// The vault could not be opened or created with the staged
    /// passphrase, or the vault file could not be reset.
    VaultRefused,
    /// The row's target state already holds or does not apply to this
    /// member (a mark on an unknown row, a walk with no map bound).
    NotApplicable,
    /// A saved-setting write was refused before the preference queue
    /// accepted it (the queue is full, hydration has not finished, or the
    /// value is invalid). Nothing was saved and nothing is pending: a write
    /// the queue accepted and that failed later is
    /// [`FailureKind::WriteFailed`].
    WriteRefused,
}

/// An owner-reported failure after acceptance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureKind {
    /// A terminal login/startup error.
    LoginFailed,
    /// The slot worker ended.
    WorkerEnded,
    /// The world preference was refused; the login is held until the
    /// operator changes something (`ParkReason::WorldError`).
    WorldRejected,
    /// The script failed to start.
    StartFailed,
    /// A durable write failed.
    WriteFailed,
    /// Saved but the live run rejected the settings.
    LiveRejected,
    /// A preparation, validation or route job failed.
    JobFailed,
    /// The slot's mailbox refused the row because a generation is
    /// exhausted (`MailboxError::Exhausted`): nothing was posted and the
    /// mailbox is unchanged.
    IntentExhausted,
}

/// What a pending member waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pending {
    /// Accepted; its owner has not settled it and, for a mailbox row,
    /// nothing is posted yet.
    Accepted,
    /// Posted to its admitted slot's mailbox; waits for `IntentApplied` of
    /// `generation` or later from that slot (or its owner's report).
    Posted {
        /// The slot whose mailbox received the post: always the member's
        /// admitted slot.
        slot: SlotKey,
        /// The receipt's generation.
        generation: IntentGeneration,
    },
}

/// A book operation that does not match the protocol. A refused operation
/// changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    /// Command identities are host-namespace ids.
    #[error("command identity {0:?} is not a host request id")]
    IsolateRequest(RequestId),
    /// The identity was already used.
    #[error("command identity {0:?} is already in use")]
    DuplicateRequest(RequestId),
    /// A command names at least one subject.
    #[error("command {0:?} has no members")]
    NoMembers(RequestId),
    /// No such command (or it was evicted after settling).
    #[error("unknown command {0:?}")]
    UnknownRequest(RequestId),
    /// The subject was named twice in one command.
    #[error("{subject:?} is already a member of command {request:?}")]
    DuplicateMember {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
    },
    /// The subject's kind is not the row's ([`OperatorCommand::subject`]),
    /// or an application member is not in [`Scope::Process`].
    #[error("{subject:?} in {scope:?} cannot be a member of command {request:?}")]
    WrongSubject {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
        /// The scope it was offered in.
        scope: Scope,
    },
    /// No such member of this command.
    #[error("{subject:?} is not a member of command {request:?}")]
    UnknownMember {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
    },
    /// The member already has its one terminal.
    #[error("{subject:?} of command {request:?} is already settled")]
    AlreadySettled {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
    },
    /// Only a mailbox row's member can record a post.
    #[error("command {0:?} posts no intent")]
    NoIntentRow(RequestId),
    /// The member's one post is already recorded; a second receipt is
    /// never accepted.
    #[error("{subject:?} of command {request:?} is already posted")]
    AlreadyPosted {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
    },
    /// Only a row with a preparation phase ([`OperatorCommand::prepares`])
    /// can report a completed preparation.
    #[error("command {0:?} has no preparation phase")]
    NoPreparation(RequestId),
    /// The member's preparation is already recorded; a second report is
    /// never accepted.
    #[error("{subject:?} of command {request:?} is already prepared")]
    AlreadyPrepared {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
    },
    /// The post named a slot other than the member's admitted slot.
    #[error("{subject:?} of command {request:?} was not admitted on {slot:?}")]
    WrongSlot {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
        /// The slot the post named.
        slot: SlotKey,
    },
    /// Condition terminals come only from admission, the slot owner's
    /// `Unavailable` event and [`CommandBook::fail_unavailable`]; an owner
    /// report cannot carry one.
    #[error(
        "{subject:?} of command {request:?}: an owner report cannot carry a condition terminal"
    )]
    ConditionTerminal {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
    },
}

#[derive(Debug)]
enum MemberState {
    Pending(Pending),
    Settled(Settlement<Completion, CommandFailure>),
}

/// One targeted member of a command.
#[derive(Debug)]
pub struct MemberReport {
    subject: Subject,
    scope: Scope,
    stage: Stage,
    state: MemberState,
    detail: Option<Box<str>>,
}

impl MemberReport {
    /// The member's subject.
    pub fn subject(&self) -> Subject {
        self.subject
    }

    /// The scope the member was admitted in and its terminal is reported in.
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// How far its work has progressed ([`OperatorCommand::needs`]).
    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// What the member waits for, while Pending.
    pub fn pending(&self) -> Option<Pending> {
        match self.state {
            MemberState::Pending(pending) => Some(pending),
            MemberState::Settled(_) => None,
        }
    }

    /// The member's one terminal, once settled.
    pub fn terminal(&self) -> Option<&Settlement<Completion, CommandFailure>> {
        match &self.state {
            MemberState::Pending(_) => None,
            MemberState::Settled(terminal) => Some(terminal),
        }
    }

    /// Presentation-only text a lower layer attached to the terminal (a
    /// server login message, a write error). Never drives behaviour.
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    fn on_slot(&self, slot: SlotKey) -> bool {
        self.scope.slot() == Some(slot)
    }
}

/// One command's report: Pending members, then one terminal each.
#[derive(Debug)]
pub struct CommandReport {
    request: RequestId,
    command: OperatorCommand,
    members: Vec<MemberReport>,
}

impl CommandReport {
    /// The command identity.
    pub fn request(&self) -> RequestId {
        self.request
    }

    /// The command: the operation a report names.
    pub fn command(&self) -> OperatorCommand {
        self.command
    }

    /// Every member, in the order the command named them.
    pub fn members(&self) -> &[MemberReport] {
        &self.members
    }

    /// One member.
    pub fn member(&self, subject: Subject) -> Option<&MemberReport> {
        self.members.iter().find(|m| m.subject == subject)
    }

    /// Whether every member has its terminal. A command's members are all
    /// named when it opens, so a settled report never gains another.
    pub fn is_settled(&self) -> bool {
        self.members.iter().all(|m| m.pending().is_none())
    }

    fn member_mut(&mut self, subject: Subject) -> Result<&mut MemberReport, CommandError> {
        let request = self.request;
        self.members
            .iter_mut()
            .find(|m| m.subject == subject)
            .ok_or(CommandError::UnknownMember { request, subject })
    }
}

/// The bounded command history and its settlement protocol. Reports with a
/// pending member are kept in the order they opened; once a report's last
/// member settles it joins the settled history, which keeps the
/// [`SETTLED_REPORT_CAP`] most recently settled reports.
#[derive(Debug, Default)]
pub struct CommandBook {
    pending: Vec<CommandReport>,
    settled: VecDeque<CommandReport>,
    /// Member buffers of evicted reports, reused by [`Self::open`] so a
    /// steady stream of commands allocates no member lists.
    spare: Vec<Vec<MemberReport>>,
}

impl CommandBook {
    /// An empty book.
    pub fn new() -> Self {
        Self::default()
    }

    /// Open a command under `request`, minted by the composition's host
    /// `RequestIdMinter`, naming every member at once as `(subject, scope)`.
    /// A member whose command needs a capability a latched condition
    /// affects is refused here (unless the row is retirement-dependent): it
    /// settles at once as `Failed(CommandFailure::Refused)`, keeping the
    /// command identity and scope, and is never Pending. Every other member
    /// is Pending. A refused open changes nothing.
    pub fn open(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        targets: &[(Subject, Scope)],
        conditions: &ProcessConditions,
    ) -> Result<(), CommandError> {
        if request.namespace() != RequestNamespace::Host {
            return Err(CommandError::IsolateRequest(request));
        }
        if self.report(request).is_some() {
            return Err(CommandError::DuplicateRequest(request));
        }
        if targets.is_empty() {
            return Err(CommandError::NoMembers(request));
        }
        for (index, &(subject, scope)) in targets.iter().enumerate() {
            let application_in_process =
                subject.kind() != SubjectKind::Application || scope == Scope::Process;
            if !command.accepts_subject(subject.kind()) || !application_in_process {
                return Err(CommandError::WrongSubject {
                    request,
                    subject,
                    scope,
                });
            }
            if targets[..index].iter().any(|&(seen, _)| seen == subject) {
                return Err(CommandError::DuplicateMember { request, subject });
            }
        }
        let blocked = if command.retirement_dependent() {
            None
        } else {
            first_block(command.capabilities(), conditions)
        };
        let state = match blocked {
            Some((condition, capability)) => {
                MemberState::Settled(Settlement::Failed(CommandFailure::Refused {
                    condition,
                    capability,
                }))
            }
            None => MemberState::Pending(Pending::Accepted),
        };
        let mut members = self.spare.pop().unwrap_or_default();
        members.extend(targets.iter().map(|&(subject, scope)| MemberReport {
            subject,
            scope,
            stage: Stage::Admitted,
            state: match &state {
                MemberState::Pending(pending) => MemberState::Pending(*pending),
                MemberState::Settled(terminal) => MemberState::Settled(terminal.clone()),
            },
            detail: None,
        }));
        self.pending.push(CommandReport {
            request,
            command,
            members,
        });
        self.file_settled();
        Ok(())
    }

    /// Whether any report still has a pending member.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The report for `request`.
    pub fn report(&self, request: RequestId) -> Option<&CommandReport> {
        self.reports().find(|r| r.request == request)
    }

    /// Every retained report: the settled history, oldest settled first,
    /// then the reports with a pending member, in the order they opened.
    pub fn reports(&self) -> impl Iterator<Item = &CommandReport> {
        self.settled.iter().chain(&self.pending)
    }

    /// Whether [`Self::posted`] would record a post of `request`'s intent
    /// row to `slot` for `subject`. An owner that posts the row itself asks
    /// first, so a refused member never reaches the slot's mailbox.
    pub fn may_post(
        &self,
        request: RequestId,
        subject: Subject,
        slot: SlotKey,
    ) -> Result<(), CommandError> {
        self.postable(request, subject, slot).map(|_| ())
    }

    /// Record that `subject`'s intent row for `request` was posted to `slot`,
    /// superseding the older pending commands this one replaces
    /// ([`OperatorCommand::supersedes`]). Only a pending, accepted member can
    /// be posted, once, to the slot it was admitted on; anything else is
    /// refused and changes nothing.
    pub fn posted(
        &mut self,
        request: RequestId,
        subject: Subject,
        slot: SlotKey,
        receipt: PostReceipt,
    ) -> Result<(), CommandError> {
        let command = self.postable(request, subject, slot)?;
        if let Some(member) = self.pending_member_mut(request, subject) {
            member.state = MemberState::Pending(Pending::Posted {
                slot,
                generation: receipt.generation(),
            });
        }
        for older in self.pending.iter_mut().filter(|r| r.request != request) {
            if !command.supersedes(older.command) {
                continue;
            }
            for member in older.members.iter_mut().filter(|m| m.subject == subject) {
                if matches!(member.state, MemberState::Pending(_)) {
                    member.state =
                        MemberState::Settled(Settlement::Cancelled(Cancellation::Superseded));
                    // Results name what took the member over.
                    member.detail = command.took_over_words().map(Box::from);
                }
            }
        }
        self.file_settled();
        Ok(())
    }

    /// The slot's mailbox refused the member's row; the mailbox changes nothing.
    /// A closed slot lifetime (`MailboxError::Closed`) invalidates the member's
    /// scope, except that a retirement-dependent member stays pending until the
    /// slot retires ([`Self::slot_retired`]). An exhausted generation fails the
    /// member with `IntentExhausted`. Nothing supersedes anything: the row was
    /// never posted.
    pub fn post_refused(
        &mut self,
        request: RequestId,
        subject: Subject,
        slot: SlotKey,
        error: MailboxError,
    ) -> Result<(), CommandError> {
        let command = self.postable(request, subject, slot)?;
        let terminal = match error {
            MailboxError::Closed if command.retirement_dependent() => return Ok(()),
            MailboxError::Closed => Settlement::Cancelled(Cancellation::ScopeInvalidated),
            MailboxError::Exhausted(_) => {
                Settlement::Failed(CommandFailure::Failed(FailureKind::IntentExhausted))
            }
        };
        if let Some(member) = self.pending_member_mut(request, subject) {
            member.state = MemberState::Settled(terminal);
        }
        self.file_settled();
        Ok(())
    }

    /// The slot owner resolved the handshake address of login `attempt`, which
    /// it read on `slot`. Pending login-wanting members posted to `slot` at or
    /// before the attempt's generation skip name resolution
    /// ([`Stage::AddressResolved`]) while that attempt stays current; later
    /// posts still need it. An attempt the mailbox already replaced changes
    /// nothing. Returns how many members moved.
    pub fn address_resolved(
        &mut self,
        slot: SlotKey,
        attempt: LoginAttempt,
        snapshot: &IntentSnapshot,
    ) -> usize {
        if !attempt.is_current(snapshot) {
            return 0;
        }
        let through = attempt.command().generation();
        let mut moved = 0;
        for report in self.pending.iter_mut().filter(|r| r.command.wants_login()) {
            for member in &mut report.members {
                if let MemberState::Pending(Pending::Posted {
                    slot: posted,
                    generation,
                }) = member.state
                {
                    if posted == slot && generation <= through && member.stage == Stage::Admitted {
                        member.stage = Stage::AddressResolved(attempt);
                        moved += 1;
                    }
                }
            }
        }
        moved
    }

    /// The preparation job finished and the durable writer holds the row
    /// ([`Stage::Prepared`]), so the member no longer needs the background
    /// service. Only a pending, unprepared member of a row with a preparation
    /// phase ([`OperatorCommand::prepares`]) accepts this; anything else is
    /// refused and changes nothing. The writer's own terminal still settles it.
    pub fn prepared(&mut self, request: RequestId, subject: Subject) -> Result<(), CommandError> {
        let report = self
            .report(request)
            .ok_or(CommandError::UnknownRequest(request))?;
        if !report.command.prepares() {
            return Err(CommandError::NoPreparation(request));
        }
        let member = self.locate_pending(request, subject)?;
        if member.stage == Stage::Prepared {
            return Err(CommandError::AlreadyPrepared { request, subject });
        }
        member.stage = Stage::Prepared;
        Ok(())
    }

    /// Apply one slot-scoped session event; returns how many members settled.
    ///
    /// - `IntentApplied { generation }` completes pending members posted to the
    ///   slot at `generation` or earlier; a later post is untouched.
    /// - `Unavailable { capability, condition }` fails the pending,
    ///   non-retirement members admitted on the slot whose current stage needs
    ///   `capability`. A `NameResolution` loss first revokes the resolved stage
    ///   ([`Stage::AddressResolved`]) of the slot's login-wanting members.
    ///   Retirement-dependent members stay pending.
    /// - Every other event settles nothing: a session end is not a command's end.
    pub fn observe(&mut self, event: &Event<SessionEventOut>) -> usize {
        let Some(slot) = event.scope().slot() else {
            return 0;
        };
        let settled = match *event.payload() {
            SessionEventOut::IntentApplied { generation } => self.applied(slot, generation),
            SessionEventOut::Unavailable {
                capability,
                condition,
            } => self.unavailable_on(slot, capability, condition),
            _ => 0,
        };
        self.file_settled();
        settled
    }

    /// Why a login the slot no longer wants was withdrawn, in the operator's
    /// words, from the snapshot's park reason alone. A logout row this book did
    /// not post reads as requested and names no command: Remove logs the bot
    /// out first, and the row may still be under way. `None` when no cause is
    /// named, and for a world error, which fails the member instead.
    pub(crate) const fn withdrawn_words(reason: Option<ParkReason>) -> Option<&'static str> {
        match reason {
            Some(ParkReason::RepeatGuard) => {
                Some("the automatic login guard stopped repeated logins")
            }
            Some(ParkReason::OperatorLogout) => Some("a logout was requested"),
            Some(ParkReason::PersistedLogout) => Some("the bot is set to stay logged out"),
            Some(ParkReason::NoIntent | ParkReason::WorldError | ParkReason::ServerRefusal)
            | None => None,
        }
    }

    /// Apply the slot's mailbox snapshot, read after its events were observed.
    /// First, a pending login-wanting member posted to `slot` whose resolved
    /// attempt the mailbox no longer asks for returns to [`Stage::Admitted`] to
    /// resolve its replacement; it is neither completed nor cancelled. Then a
    /// pending login-wanting member posted to `slot` whose want a later
    /// generation withdrew settles: a world error as `Failed(WorldRejected)`,
    /// a latch or withdrawal as `Cancelled(Superseded)`, with the park reason
    /// as its detail ([`Self::withdrawn_words`]). Other slots are untouched.
    /// Returns how many settled.
    pub fn observe_intent(&mut self, slot: SlotKey, snapshot: &IntentSnapshot) -> usize {
        for report in self.pending.iter_mut().filter(|r| r.command.wants_login()) {
            for member in report.members.iter_mut().filter(|m| m.on_slot(slot)) {
                if let Stage::AddressResolved(attempt) = member.stage {
                    if !attempt.is_current(snapshot) {
                        member.stage = Stage::Admitted;
                    }
                }
            }
        }
        if snapshot.login_wanted() {
            return 0;
        }
        // A row this book posted settled the members it superseded when it
        // was posted; what is left was withdrawn by the slot's own latch or
        // failed by an error hold.
        let terminal = || match snapshot.park_reason() {
            Some(ParkReason::WorldError) => {
                Settlement::Failed(CommandFailure::Failed(FailureKind::WorldRejected))
            }
            Some(ParkReason::ServerRefusal) => {
                Settlement::Failed(CommandFailure::Failed(FailureKind::LoginFailed))
            }
            _ => Settlement::Cancelled(Cancellation::Superseded),
        };
        let detail = match snapshot.park_reason() {
            Some(ParkReason::ServerRefusal) => match snapshot.login_hold() {
                Some(api::lifecycle::LoginHold::ServerRefusal(refusal)) => {
                    Some(refusal.explanation())
                }
                _ => None,
            },
            other => Self::withdrawn_words(other),
        };
        let mut settled = 0;
        for report in self.pending.iter_mut().filter(|r| r.command.wants_login()) {
            for member in &mut report.members {
                if let MemberState::Pending(Pending::Posted {
                    slot: posted,
                    generation,
                }) = member.state
                {
                    if posted == slot && generation < snapshot.generation() {
                        member.state = MemberState::Settled(terminal());
                        member.detail = detail.map(Box::from);
                        settled += 1;
                    }
                }
            }
        }
        self.file_settled();
        settled
    }

    /// Settle one member with its owner's terminal (a dispatch result, a
    /// durable receipt, a run-state report, a job terminal). Exactly once:
    /// a second terminal is refused and changes nothing. A condition
    /// terminal is refused here ([`CommandError::ConditionTerminal`]).
    pub fn settle(
        &mut self,
        request: RequestId,
        subject: Subject,
        terminal: Settlement<Completion, CommandFailure>,
        detail: Option<&str>,
    ) -> Result<(), CommandError> {
        if let Settlement::Failed(failure) = &terminal {
            if failure.condition().is_some() {
                return Err(CommandError::ConditionTerminal { request, subject });
            }
        }
        let member = self.locate_pending(request, subject)?;
        member.state = MemberState::Settled(terminal);
        // Store one short line whoever settled; `settle_brief` logs the long form first.
        member.detail = detail.map(|text| Box::from(&*crate::notice_line(text)));
        self.file_settled();
        Ok(())
    }

    /// The slot's lifetime ended (removed or its worker reaped). A withdrawal
    /// whose goal now holds (Log out, Remove, Stop, Quit) completes; Pause and
    /// Resume have no script left to act on; anything else is
    /// `Cancelled(ScopeInvalidated)`. A settled member keeps its terminal.
    /// Returns how many settled.
    pub fn slot_retired(&mut self, slot: SlotKey) -> usize {
        let mut settled = 0;
        for report in &mut self.pending {
            let terminal = match report.command {
                command if command.retirement_dependent() => {
                    Settlement::Completed(Completion::Done)
                }
                OperatorCommand::PauseScript => {
                    Settlement::Completed(Completion::Skipped(SkipReason::NoRunningScript))
                }
                OperatorCommand::ResumeScript => {
                    Settlement::Completed(Completion::Skipped(SkipReason::NoScript))
                }
                _ => Settlement::Cancelled(Cancellation::ScopeInvalidated),
            };
            for member in &mut report.members {
                if matches!(member.state, MemberState::Pending(_)) && member.on_slot(slot) {
                    member.state = MemberState::Settled(terminal.clone());
                    settled += 1;
                }
            }
        }
        self.file_settled();
        settled
    }

    /// Settle every accepted pending member that the latched conditions make
    /// impossible, with one `Failed(Unavailable)` terminal that keeps the
    /// command identity and scope. Impossibility is per member: a condition
    /// fails a member only when its current stage needs an affected capability
    /// ([`OperatorCommand::needs`]). Retirement-dependent members stay pending.
    /// This settles result custody only; it acknowledges no retirement.
    pub fn fail_unavailable(&mut self, conditions: &ProcessConditions) -> usize {
        let mut settled = 0;
        for report in self
            .pending
            .iter_mut()
            .filter(|r| !r.command.retirement_dependent())
        {
            let request = report.request;
            for member in &mut report.members {
                if !matches!(member.state, MemberState::Pending(_)) {
                    continue;
                }
                if let Some((condition, _)) =
                    first_block(report.command.needs(member.stage), conditions)
                {
                    member.state =
                        MemberState::Settled(Settlement::Failed(CommandFailure::Unavailable(
                            UnavailableTerminal::new(condition, request, member.scope),
                        )));
                    settled += 1;
                }
            }
        }
        self.file_settled();
        settled
    }

    /// The latched condition blocking a capability that a pending member's
    /// current stage still needs: what its status shows while a
    /// retirement-dependent command waits.
    pub fn blocked_by(
        &self,
        request: RequestId,
        subject: Subject,
        conditions: &ProcessConditions,
    ) -> Option<ConditionId> {
        let report = self.report(request)?;
        let member = report.member(subject)?;
        member.pending()?;
        first_block(report.command.needs(member.stage), conditions).map(|(condition, _)| condition)
    }

    /// Complete the IntentApplied members posted to `slot` at `generation`
    /// or earlier.
    fn applied(&mut self, slot: SlotKey, generation: IntentGeneration) -> usize {
        let mut settled = 0;
        for report in self
            .pending
            .iter_mut()
            .filter(|r| r.command.settles() == Settles::IntentApplied)
        {
            for member in &mut report.members {
                if let MemberState::Pending(Pending::Posted {
                    slot: posted,
                    generation: at,
                }) = member.state
                {
                    if posted == slot && at <= generation {
                        member.state =
                            MemberState::Settled(Settlement::Completed(Completion::Done));
                        settled += 1;
                    }
                }
            }
        }
        settled
    }

    /// Fail the non-retirement members admitted on `slot` whose stage still
    /// needs `capability`; the owner's need for name resolution revokes
    /// the slot's resolved stages first.
    fn unavailable_on(
        &mut self,
        slot: SlotKey,
        capability: ProcessCapability,
        condition: ConditionId,
    ) -> usize {
        let mut settled = 0;
        for report in self
            .pending
            .iter_mut()
            .filter(|r| !r.command.retirement_dependent())
        {
            let request = report.request;
            for member in report
                .members
                .iter_mut()
                .filter(|m| m.on_slot(slot) && matches!(m.state, MemberState::Pending(_)))
            {
                if capability == ProcessCapability::NameResolution
                    && matches!(member.stage, Stage::AddressResolved(_))
                {
                    member.stage = Stage::Admitted;
                }
                if report.command.needs(member.stage).contains(&capability) {
                    member.state =
                        MemberState::Settled(Settlement::Failed(CommandFailure::Unavailable(
                            UnavailableTerminal::new(condition, request, member.scope),
                        )));
                    settled += 1;
                }
            }
        }
        settled
    }

    /// Check that `subject` of `request` may record its one post on `slot`,
    /// returning the command.
    fn postable(
        &self,
        request: RequestId,
        subject: Subject,
        slot: SlotKey,
    ) -> Result<OperatorCommand, CommandError> {
        let report = self
            .report(request)
            .ok_or(CommandError::UnknownRequest(request))?;
        let command = report.command;
        if command.intent().is_none() {
            return Err(CommandError::NoIntentRow(request));
        }
        let member = report
            .member(subject)
            .ok_or(CommandError::UnknownMember { request, subject })?;
        match member.state {
            MemberState::Settled(_) => Err(CommandError::AlreadySettled { request, subject }),
            MemberState::Pending(Pending::Posted { .. }) => {
                Err(CommandError::AlreadyPosted { request, subject })
            }
            MemberState::Pending(Pending::Accepted) if !member.on_slot(slot) => {
                Err(CommandError::WrongSlot {
                    request,
                    subject,
                    slot,
                })
            }
            MemberState::Pending(Pending::Accepted) => Ok(command),
        }
    }

    /// The pending member `subject` of `request`, or why there is none.
    fn locate_pending(
        &mut self,
        request: RequestId,
        subject: Subject,
    ) -> Result<&mut MemberReport, CommandError> {
        let report = match self.pending.iter_mut().find(|r| r.request == request) {
            Some(report) => report,
            None => self
                .settled
                .iter_mut()
                .find(|r| r.request == request)
                .ok_or(CommandError::UnknownRequest(request))?,
        };
        let member = report.member_mut(subject)?;
        match member.state {
            MemberState::Pending(_) => Ok(member),
            MemberState::Settled(_) => Err(CommandError::AlreadySettled { request, subject }),
        }
    }

    fn pending_member_mut(
        &mut self,
        request: RequestId,
        subject: Subject,
    ) -> Option<&mut MemberReport> {
        self.pending
            .iter_mut()
            .find(|r| r.request == request)?
            .members
            .iter_mut()
            .find(|m| m.subject == subject)
    }

    /// Move every report whose last member just settled into the settled
    /// history (in the order they opened) and evict the oldest settled
    /// reports beyond [`SETTLED_REPORT_CAP`]. Pending reports are never
    /// evicted.
    fn file_settled(&mut self) {
        let mut index = 0;
        while index < self.pending.len() {
            if self.pending[index].is_settled() {
                let report = self.pending.remove(index);
                self.settled.push_back(report);
            } else {
                index += 1;
            }
        }
        while self.settled.len() > SETTLED_REPORT_CAP {
            if let Some(evicted) = self.settled.pop_front() {
                let mut members = evicted.members;
                members.clear();
                if self.spare.len() < SPARE_MEMBER_LISTS {
                    self.spare.push(members);
                }
            }
        }
    }
}

/// The first latched condition affecting one of `needs`.
fn first_block(
    needs: &[ProcessCapability],
    conditions: &ProcessConditions,
) -> Option<(ConditionId, ProcessCapability)> {
    needs.iter().find_map(|&capability| {
        conditions
            .blocks(capability)
            .map(|condition: &ProcessServiceCondition| (condition.id(), capability))
    })
}
