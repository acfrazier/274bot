//! The operator command vocabulary: one row per command and the scalar types a
//! row's subject, parameters and settlement are expressed in.

use api::lifecycle::{MemoryMode, WorldChoice};

use crate::map_bake::MapBakeChoice;
use crate::nav_prefs::NavPreference;
use crate::prefs::ViewportResidency;
use crate::rs2b0t_import::ConflictPolicy;
use crate::selection::ProfileIdentity;
use crate::walk_permissions::DangerLevel;

/// One operator command. Parameters are scalars; subjects are supplied per member to [`CommandBook::open`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperatorCommand {
    Session(SessionCommand),
    Vault(VaultCommand),
    Fleet(FleetCommand),
    Scripts(ScriptsCommand),
    Profile(ProfileCommand),
    Loadout(LoadoutCommand),
    Map(MapCommand),
    Preferences(PreferencesCommand),
    Server(ServerCommand),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCommand {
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
    /// Quit the application; one member per loaded slot, each completed by its retirement.
    Quit,
    /// Select the focused member.
    Select,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultCommand {
    /// Unlock the vault with the staged password.
    UnlockVault,
    /// Create a new vault (panel `Create vault`).
    CreateVault,
    /// Reset the vault after confirmation (panel `Reset vault`).
    ResetVault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FleetCommand {
    /// Apply the fleet filter text staged in the core-owned fleet model. The text is
    /// owned state both surfaces share, not presentation.
    SetFleetFilter,
    /// Order the fleet rows (panel `Sort:` drop-down, `fleet.rs:400-416`).
    SetFleetSort(FleetOrder),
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptsCommand {
    Run(RunCommand),
    Parameters(ParametersCommand),
    Catalog(CatalogCommand),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunCommand {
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
    /// admission and terminal. Unlike [`CatalogCommand::TranspileAll`], it prepares only that card.
    PrepareScriptCard,
    /// Assign the staged script selection.
    AssignScript,
    /// Assign, then restart running members.
    AssignAndRestart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParametersCommand {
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogCommand {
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileCommand {
    Account(AccountCommand),
    Form(FormCommand),
    Import(ImportCommand),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountCommand {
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
    /// Save the profile form.
    SaveProfile,
    /// Create or rename a profile from the form; rename has no row of its own.
    CreateProfile,
    /// Delete a profile. With unsaved edits to it, the Discard / Keep editing decision is
    /// staged first.
    DeleteProfile,
    /// Queue `setvar tutorial 1000` on the slot, then save `tutorial_skipped`.
    /// Refuses the member, saving nothing, if the cheat cannot be queued.
    SkipTutorial,
    /// The focused member's raster mode. The renderer switches at once; the
    /// profile preference is written durably, and the member settles on that write.
    SetRaster(RasterMode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormCommand {
    /// Point the profile form at the member's profile. With unsaved edits on another
    /// target, or a save still being written, the target and draft are kept and the
    /// Discard / Keep editing decision is staged instead. Focus never retargets the form.
    OpenProfileForm,
    /// Point the profile form at a blank new-profile row; same staging rule.
    OpenNewProfileForm,
    /// Stage an edit of the profile form's draft. It changes the draft only;
    /// [`AccountCommand::SaveProfile`] writes it.
    EditProfileDraft(ProfileDraftField),
    /// Discard the draft and carry out the staged decision (open the target, close the
    /// form or Profiles, delete the target, or turn MultiBox off).
    DiscardProfileEdits,
    /// Keep editing: withdraw the staged Discard / Keep editing decision; the draft is untouched.
    KeepEditing,
    /// Close the profile form, or Profiles with it. While the form's save is still being
    /// written nothing closes; the Discard / Keep editing decision is staged instead.
    CloseProfileForm(FormClose),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportCommand {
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadoutCommand {
    /// Make the selected loadout the editing draft. Unsaved draft edits of the
    /// previous selection are dropped; `Skipped(NothingSelected)` with no loadout
    /// at the index.
    SelectLoadout,
    /// Stage an edit of the loadout draft (name, worn slot, or supplies).
    /// Changes the draft only; [`Self::SaveLoadout`] writes it.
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapCommand {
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreferencesCommand {
    Display(DisplayCommand),
    Navigation(NavigationCommand),
    Combat(CombatCommand),
    Notices(NoticesCommand),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayCommand {
    /// MultiBox on or off: whether the fleet adopts every running slot, and whether
    /// Load all focuses like MultiBox-on.
    SetMultiBox(bool),
    /// One draw-policy switch. Applies at once; a saved switch settles on the
    /// preference writer's receipt.
    SetDraw(DrawSwitch, bool),
    /// Set how 3D viewport worlds and render heads stay resident across slots.
    SetViewportResidency(ViewportResidency),
    /// Render every member, or only the selected one.
    SetRenderAll(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavigationCommand {
    /// Set one shared navigation preference.
    SetNavPreference(NavPreference, bool),
    /// Set the global danger-routing level.
    SetDangerLevel(DangerLevel),
    /// Persist the map-bake choice.
    SetMapBakeChoice(MapBakeChoice),
    /// Persist the staged Quester paths settings.
    SetQuesterPaths,
    /// Reload Quester paths.
    ReloadQuesterPaths,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombatCommand {
    /// Allow or forbid every script to start a fight with a player. Fighting back
    /// against a player is never affected.
    SetPvpStartFights(bool),
    /// Toggle whether unlocked vault character names are hard-locked out as friendly targets.
    SetTreatVaultProfilesAsFriendly(bool),
    /// Add the staged external friendly player name to `friendly_targets.extra_friendly_names`.
    AddExtraFriendlyName,
    /// Remove the staged external friendly player name from `friendly_targets.extra_friendly_names`.
    RemoveExtraFriendlyName,
    /// Persist the staged combat-engine choice (`combat_engine`).
    SetCombatEngine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticesCommand {
    /// Turn the session log file on or off.
    SetSessionLog(bool),
    /// Acknowledge a one-time notice. A saved acknowledgement settles on the
    /// preference writer's receipt.
    AcknowledgeNotice,
    /// Save the log view to a file (panel log `Save`, TUI log `w`).
    SaveLog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerCommand {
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
