//! Compiled-card registration, validated configuration and shared output.
//! The action-machine facility is installed separately from card registration.
use std::any::Any;
use std::cell::RefCell;
use std::num::NonZeroU64;
use std::sync::{Arc, LazyLock};
use std::task::Poll;
use std::time::{Duration, Instant};

use crate::interact::InteractReq;
use crate::paint::ScriptPaint;
use crate::quester::pair::QuestPairPort;
use crate::{CompiledId, SettingDef};
use api::game_data::SelectedGameData;
use api::quest_progress::{EvidenceProvider, EvidenceStamp, QuestProgress};
use api::selected::{ClientRevision, FactError, FamilyPreparation, QuestGate, RunKey, Truth};
use api::snapshot::SnapshotView;
use api::{DetectedRandom, RandomClaim, WorldTile};

/// Minimal revision-289 data for synthetic slot tests that do not read game facts.
#[cfg(any(test, feature = "test-hooks"))]
pub fn minimal_selected_data_for_test() -> Arc<SelectedGameData> {
    static SELECTED: LazyLock<Arc<SelectedGameData>> = LazyLock::new(|| {
        let selected = serde_json::from_str(
            r#"{"schema_version":5,"revision":289,"items":[],"consumption":[],"pickpocket":[]}"#,
        )
        .expect("minimal selected game data fixture");
        Arc::new(selected)
    });
    Arc::clone(&SELECTED)
}

/// Check the generated source for a real revision-data test before loading it.
#[cfg(any(test, feature = "test-hooks"))]
pub fn has_local_game_data_for_test(revision: ClientRevision) -> bool {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../api/data/game-data")
        .join(format!("{}.json", revision.as_i32()));
    let path = path.to_string_lossy();
    let description = format!("R{} game data", revision.as_i32());
    if revision == ClientRevision::R377 {
        if api::test_support::local_asset_path_377("", &path, &description).is_none() {
            return false;
        }
        match api::game_data::for_revision(revision) {
            Ok(_) => true,
            Err(api::game_data::GameDataError::LocalDataUnavailable) => {
                eprintln!("Skipping R377 tests: optional local game data was not embedded");
                false
            }
            Err(error) => panic!("load {description}: {error}"),
        }
    } else {
        api::test_support::local_asset_path("", &path, &description).is_some()
    }
}

#[cfg(any(test, feature = "test-hooks"))]
#[macro_export]
macro_rules! require_local_game_data_for_test {
    ($revision:expr) => {
        if !$crate::native::has_local_game_data_for_test($revision) {
            return;
        }
    };
}

pub mod abi;
mod actions;
pub mod custody;
pub mod divergence;
pub mod recovery_hints;
pub mod request;
pub(crate) mod run_policy;
pub mod seat;
pub mod seat_rows;
pub mod services;
pub mod snapshot_source;
pub use request::NativeRequest;
pub use run_policy::RunPolicyLease;
pub use services::{
    LocalStateCapability, PromptPoint, ScriptServices, SeatPromptPort, ServiceAuthority,
    ServiceError,
};
pub mod death;
pub mod ledger;
mod owner;
mod prereq;
mod server_ordered;
pub mod thieve;
pub use prereq::{
    HandoverEntry, OuterIdentity, OuterWalk, PrereqAllow, PrereqFailure, PrereqMissing,
    PrereqRefusal, PrereqStepIdentity, PrereqSwitch, PrereqWaitName, TalkReachCause, WalkHandover,
};
pub mod thieving_core;
pub use server_ordered::ServerOrderedCompletion;
pub mod tickcycle;
pub mod walk;
pub use walk_recovery::{WalkAttempt, WalkRecovery, WalkRecoveryFailure, WalkRecoveryFrame};
pub mod walk_wait;
pub use ledger::{
    AfterHold, BankDepositTrace, HostAction, HostAuthority, HostEffect, QuietReadOwner,
};
/// Static avoid-catalog identities shared with external runtime adapters.
pub use nav_planner::contract::AVOID_CATALOG_IDS;

pub type SettingsBag = serde_json::Map<String, serde_json::Value>;

/// Why the host's latest walk ended, as the `isolate.fbs` `WalkCancelReason` enum reads it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WalkCancelReason {
    #[default]
    None,
    /// A manual movement took the walk over.
    UserInput,
}

/// Largest packable walk outcome sequence (bits 0-62); counted from 1, never wraps.
pub const WALK_OUTCOME_SEQ_MAX: u64 = u64::MAX >> 1;

/// A walk-local permission bit: Allow adds, Forbid narrows; Forbid on the danger bit reads as Inherit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WalkBit {
    #[default]
    Inherit,
    Allow,
    Forbid,
}

impl WalkBit {
    pub const fn resolve(self, global: bool, script: bool) -> bool {
        match self {
            Self::Inherit => global || script,
            Self::Allow => true,
            Self::Forbid => false,
        }
    }

    pub(crate) const fn explicit(self) -> Option<bool> {
        match self {
            Self::Inherit => None,
            Self::Allow => Some(true),
            Self::Forbid => Some(false),
        }
    }
}

impl From<Option<bool>> for WalkBit {
    fn from(value: Option<bool>) -> Self {
        match value {
            None => Self::Inherit,
            Some(true) => Self::Allow,
            Some(false) => Self::Forbid,
        }
    }
}
/// How the host judges a walk that may meet danger zones. `Proceed` walks
/// without the survival check (the global override); `Avoid` keeps the check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskPolicy {
    Proceed,
    Avoid,
}

/// Native navigation permissions for one request; native fetch is intentionally absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WalkOptions {
    pub allow_teleports: WalkBit,
    pub allow_wilderness: WalkBit,
    pub allow_danger_zones: WalkBit,
    pub allow_prereq_dialogue: WalkBit,
    pub allow_quest_start: WalkBit,
}

/// Path-level grants; an explicit walk-request `Forbid` is the only restriction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PrereqOptions {
    pub dialogue: bool,
    pub quest_start: bool,
}

impl PrereqOptions {
    fn apply(self, options: &mut WalkOptions) {
        if self.dialogue && options.allow_prereq_dialogue == WalkBit::Inherit {
            options.allow_prereq_dialogue = WalkBit::Allow;
        }
        if self.quest_start && options.allow_quest_start == WalkBit::Inherit {
            options.allow_quest_start = WalkBit::Allow;
        }
    }
}

/// The validated, per-script permission bits frozen into a prepared card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WalkPermissions {
    pub allow_teleports: bool,
    pub allow_wilderness: bool,
    pub allow_danger_zones: bool,
    pub allow_prereq_dialogue: bool,
    pub allow_quest_start: bool,
}

/// Operator's global PvP setting (`pvp.start_fights`), read once at `begin` for named-player fights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PvpGlobals {
    /// Whether any script may start a fight with a player without asking.
    pub start_fights: bool,
}

impl PvpGlobals {
    /// Reads as no global permission when the preference store is cold, refused or malformed.
    pub const fn fail_closed() -> Self {
        Self {
            start_fights: false,
        }
    }
}

/// The host's danger decision for a candidate's actual walk access tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkDanger<'a> {
    Allowed,
    Denied { zone: &'a str },
    Unavailable,
}

/// Wilderness level of a tile (0 outside every zone); host-lent so the combat machine reads no nav type.
pub trait WildernessLevels: std::fmt::Debug {
    fn level(&self, tile: WorldTile) -> i32;
}

/// Tick-borrowed query over effective native walk permissions; resolves lazily, retains no state.
pub trait WalkDangerQuery {
    fn check(
        &self,
        target: WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
    ) -> WalkDanger<'_>;

    /// Restrict only the chosen target's access goals; `None` keeps the approach, and nothing is
    /// allocated when no access tile is denied.
    fn safe_access_goals(
        &self,
        target: WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
        existing: Option<&WalkGoals>,
    ) -> Result<Option<WalkGoals>, WalkGoalsError>;

    /// This query for a request naming zones to cross; the host applies the same danger decision.
    fn crossing(&self) -> &dyn WalkDangerQuery;
}

/// Test fixtures with no host danger policy explicitly allow every access tile.
#[cfg(any(test, feature = "test-hooks"))]
pub struct AllowWalkDanger;

#[cfg(any(test, feature = "test-hooks"))]
impl WalkDangerQuery for AllowWalkDanger {
    fn check(
        &self,
        _target: WorldTile,
        _loc_id: Option<i32>,
        _radius: u16,
        _arrival: nav_planner::contract::ArrivalKind,
    ) -> WalkDanger<'_> {
        WalkDanger::Allowed
    }

    fn safe_access_goals(
        &self,
        _target: WorldTile,
        _loc_id: Option<i32>,
        _radius: u16,
        _arrival: nav_planner::contract::ArrivalKind,
        _existing: Option<&WalkGoals>,
    ) -> Result<Option<WalkGoals>, WalkGoalsError> {
        Ok(None)
    }

    fn crossing(&self) -> &dyn WalkDangerQuery {
        self
    }
}

impl WalkPermissions {
    fn from_bag(card: CompiledId, bag: &SettingsBag) -> Self {
        let (teleports, wilderness, danger_zones) = if card == CompiledId("Gatherer") {
            ("allowTeleports", "allowWilderness", "allowDangerZones")
        } else {
            ("allow_teleports", "allow_wilderness", "allow_danger_zones")
        };
        let read = |key| {
            bag.get(key)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
        };
        Self {
            allow_teleports: read(teleports),
            allow_wilderness: read(wilderness),
            allow_danger_zones: read(danger_zones),
            allow_prereq_dialogue: read("allow_prereq_dialogue")
                || (card == CompiledId("Gatherer") && read("allowPrereqDialogue")),
            allow_quest_start: read("allow_quest_start")
                || (card == CompiledId("Gatherer") && read("allowQuestStart")),
        }
    }
}

/// A registry-prepared card-owned value. Only card preparers can construct it.
pub struct PreparedConfig {
    card: CompiledId,
    schema: u16,
    revision: u64,
    bag: Arc<SettingsBag>,
    walk_permissions: WalkPermissions,
    value: Option<Box<dyn Any + Send + Sync>>,
}

impl PreparedConfig {
    /// Create the typed value returned by a compiled card's registered preparer.
    pub fn new<T: Send + Sync + 'static>(
        card: CompiledId,
        schema: u16,
        revision: u64,
        bag: Arc<SettingsBag>,
        value: T,
    ) -> Arc<Self> {
        let walk_permissions = WalkPermissions::from_bag(card, &bag);
        Arc::new(Self {
            card,
            schema,
            revision,
            bag,
            walk_permissions,
            value: Some(Box::new(value)),
        })
    }

    /// Prepare settings for the fixed card installed by `SlotScript::start_test_script`.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn for_test_script(revision: u64, bag: Arc<SettingsBag>) -> Arc<Self> {
        Self::new(CompiledId("test"), 1, revision, bag, ())
    }

    /// Preserve card metadata while testing a factory's prepared-value type check.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn for_test_card<T: Send + Sync + 'static>(
        card: CompiledId,
        schema: u16,
        revision: u64,
        bag: Arc<SettingsBag>,
        value: T,
    ) -> Arc<Self> {
        Self::new(card, schema, revision, bag, value)
    }

    pub fn card(&self) -> CompiledId {
        self.card
    }
    pub fn schema_version(&self) -> u16 {
        self.schema
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn bag(&self) -> &SettingsBag {
        &self.bag
    }
    pub fn walk_permissions(&self) -> WalkPermissions {
        self.walk_permissions
    }
    pub fn get<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.value.as_deref()?.downcast_ref()
    }
}

impl Drop for PreparedConfig {
    fn drop(&mut self) {
        // UI, a rejected delivery, or a detached worker may release last; contain destructors at the owner.
        let value = self.value.take();
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(value)))
        {
            // A custom panic payload may itself panic when destroyed.
            std::mem::forget(payload);
        }
    }
}

impl std::fmt::Debug for PreparedConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedConfig")
            .field("card", &self.card)
            .field("schema", &self.schema)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

pub struct PrepareContext<'a> {
    pub selected: Arc<SelectedGameData>,
    pub revision: ClientRevision,
    pub banks: Arc<api::named_banks::NamedBankFacts>,
    pub families: &'a mut FamilyPreparation,
    pub zones: Option<nav_planner::contract::ZoneTableView<'a>>,
}

pub type PrepareCard =
    fn(&mut PrepareContext<'_>, u64, Arc<SettingsBag>) -> Result<Arc<PreparedConfig>, StartError>;
pub type CreateScript =
    fn(RunKey, Arc<PreparedConfig>, &mut RetainedMemory) -> Result<Box<dyn Script>, StartError>;

/// Static lifecycle hooks of a compiled card; no per-bot state, invoked on the slot's pump thread.
#[derive(Debug, Clone, Copy)]
pub struct CardLifecycle {
    pub on_stop: fn(),
    pub on_reset: fn(),
    pub on_resume: fn(),
    pub on_pause: fn(),
    pub on_hold: fn(bool),
}

#[derive(Debug, Clone, Copy)]
pub struct CompiledCard {
    pub id: CompiledId,
    pub native_kind: request::NativeKind,
    pub name: &'static str,
    pub description: &'static str,
    pub category: &'static str,
    pub schema_version: u16,
    /// Older schema versions this card reads as its own; missing settings take defaults.
    pub reads_schema_versions: &'static [u16],
    pub schema: fn() -> &'static [SettingDef],
    pub per_account_settings: &'static [&'static str],
    pub prepare: PrepareCard,
    pub create: CreateScript,
    pub lifecycle: Option<&'static CardLifecycle>,
}

impl CompiledCard {
    /// Whether saved settings stamped `version` load for this card.
    pub fn reads_saved_schema(&self, version: u16) -> bool {
        version == self.schema_version || self.reads_schema_versions.contains(&version)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    Busy,
    /// A typed refusal from preparation; temporary Full is retried first.
    WorkRefused(api::work::SubmissionRefusal),
    Unavailable(Arc<str>),
    Facts(FactError),
    Config(ConfigError),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub field: Arc<str>,
    pub code: Arc<str>,
    pub message: Arc<str>,
}

impl ConfigError {
    pub fn new(field: &str, code: &str, message: impl Into<Arc<str>>) -> Self {
        Self {
            field: field.into(),
            code: code.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => f.write_str("script already active: stop it first"),
            Self::WorkRefused(refusal) => write!(f, "preparation refused: {refusal}"),
            Self::Unavailable(reason) => f.write_str(reason),
            Self::Facts(error) => write!(f, "selected facts: {error:?}"),
            Self::Config(error) => write!(f, "{}: {} ({})", error.field, error.message, error.code),
        }
    }
}

impl std::error::Error for StartError {}

/// Slot-owned lazy recovery cells; clue retention lives outside action/card drops.
#[derive(Default)]
pub struct RetainedMemory {
    clue: crate::clue::ClueRecovery,
    gather: crate::gatherer::GatherRetained,
    quester: crate::quester::QuesterRetained,
    sherlock: SherlockRetained,
    walk_handover: Option<Box<RetainedWalkHandover>>,
}

struct RetainedWalkHandover {
    run: RunKey,
    handover: WalkHandover,
}

/// Watchdog-retained death state; active clue tokens and action ownership stay card-local.
#[derive(Default)]
pub struct SherlockRetained {
    death_seq: Option<i32>,
    death_pending: bool,
}

impl SherlockRetained {
    pub fn death_seq(&self) -> Option<i32> {
        self.death_seq
    }

    pub fn set_death_seq(&mut self, death_seq: Option<i32>) {
        self.death_seq = death_seq;
    }

    pub fn death_pending(&self) -> bool {
        self.death_pending
    }

    pub fn set_death_pending(&mut self, death_pending: bool) {
        self.death_pending = death_pending;
    }
}

impl RetainedMemory {
    pub fn clue(&mut self) -> &mut crate::clue::ClueRecovery {
        &mut self.clue
    }

    pub fn gather(&mut self) -> &mut crate::gatherer::GatherRetained {
        &mut self.gather
    }

    pub fn quester(&mut self) -> &mut crate::quester::QuesterRetained {
        &mut self.quester
    }

    pub fn sherlock(&mut self) -> &mut SherlockRetained {
        &mut self.sherlock
    }

    /// Reserve a one-shot factory input for this exact compiled run.
    pub fn set_walk_handover(
        &mut self,
        run: RunKey,
        handover: WalkHandover,
    ) -> Result<(), StartError> {
        if self.walk_handover.is_some() {
            return Err(StartError::Busy);
        }
        self.walk_handover = Some(Box::new(RetainedWalkHandover { run, handover }));
        Ok(())
    }

    /// A stale preparation cannot consume a newer run's input.
    /// The start owner also takes this value when preparation is cancelled.
    pub fn take_walk_handover(&mut self, run: RunKey) -> Option<WalkHandover> {
        if self.walk_handover.as_ref()?.run != run {
            return None;
        }
        self.walk_handover.take().map(|pending| pending.handover)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsApply {
    Applied,
    PendingBoundary,
    RestartRequired,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    Operator,
    Replaced,
    Completed,
    Error,
    Removed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interrupt {
    Pause,
    Resume,
    Hold(bool),
    SessionEnded,
    SessionReady,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptFlow {
    Continue,
    Blocked(ScriptFailure),
    Complete,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptFailure {
    pub code: Arc<str>,
    pub message: Arc<str>,
}

pub trait Script: Send {
    /// Visible per-account pairing intent; the Play broker never starts another slot.
    fn pair_settings(&self) -> Option<crate::quester::pair::PairSettings> {
        None
    }
    /// Paired Path currently active; no binding while queued, unpaired or finished.
    fn pair_binding(&self) -> Option<crate::quester::pair::PairBinding<'_>> {
        None
    }
    fn tick(&mut self, cx: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure>;
    fn configure(&mut self, _next: Arc<PreparedConfig>) -> Result<SettingsApply, ConfigError> {
        Err(ConfigError::new(
            "",
            "configuration-unsupported",
            "this instance has no configuration receiver",
        ))
    }
    /// Request one colour-first journal read at the next safe step boundary.
    fn read_journal(&mut self) -> Result<(), ScriptFailure> {
        Err(ScriptFailure {
            code: "read-journal-unsupported".into(),
            message: "this card does not read quest journals".into(),
        })
    }
    fn interrupt(&mut self, _event: Interrupt) {}
    /// Manual movement took over this card's foreground, whether or not a walk was in flight.
    fn user_input(&mut self) {}
    /// Accepted Combat raises still owed when the host retires this fight.
    fn prayer_cleanup(&self) -> crate::combat::RaisedPrayers {
        crate::combat::RaisedPrayers::empty()
    }
    /// Food this run's current step reserves from combat and route upkeep; a Guardian Fight child
    /// captures it at its offer so the reserve outlives the card.
    fn protected_items(&self) -> Option<Arc<[crate::combat::FoodReserve]>> {
        None
    }
    fn on_stop(&mut self, _reason: StopReason) {}
    fn on_stop_with_output(&mut self, reason: StopReason, _output: &mut dyn NativeOutput) {
        self.on_stop(reason);
    }
    fn on_random(&mut self, _event: &DetectedRandom) -> RandomClaim {
        RandomClaim::Host
    }
    /// A safe wait on new world evidence rather than elapsed time: true only when a fresh
    /// observation could enable work and no foreground action is in flight. Scheduler and
    /// missing-packet watchdogs remain active.
    fn waits_for_evidence(&self) -> bool {
        false
    }
    fn recovery_anchor(&self) -> Option<WorldTile> {
        None
    }
}

pub struct NativeTick<'a> {
    pub actions: &'a mut NativeActions,
    pub cx: ActionContext<'a>,
    pub output: &'a mut dyn NativeOutput,
    pub pairs: Option<&'a dyn QuestPairPort>,
    /// The slot's local-state capability: operator loadouts and durable account identity.
    pub state: Option<&'a crate::local_state::SlotState>,
    pub service_authority: Option<ServiceAuthority<'a>>,
    /// Borrow of the owner's admitted seat, not a second request scheduler.
    pub prompt_port: Option<&'a mut dyn SeatPromptPort>,
    /// Read-only danger admission for target selection, borrowed from the host.
    pub walk_danger: Option<&'a dyn WalkDangerQuery>,
    /// The operator's global PvP setting for this tick; `None` when preferences are not ready, so
    /// callers use [`PvpGlobals::fail_closed`].
    pub pvp_globals: Option<PvpGlobals>,
    pub(crate) frame: HostFrame<'a>,
}

impl<'frame> NativeTick<'frame> {
    pub fn frame(&self) -> &HostFrame<'frame> {
        &self.frame
    }

    pub fn frame_mut(&mut self) -> &mut HostFrame<'frame> {
        &mut self.frame
    }

    /// Bind the frame to the host's execution fence, session gate and optional state capability;
    /// a standalone test frame cannot mint a service.
    pub fn services<'service>(
        &'service mut self,
    ) -> Result<ScriptServices<'service, 'frame>, ServiceError>
    where
        'frame: 'service,
    {
        let authority = self
            .service_authority
            .ok_or(ServiceError::AuthorityUnavailable)?;
        let state = self
            .state
            .map(|state| LocalStateCapability::new(state.port(), state.account(), state.scope()));
        match self.prompt_port.as_deref_mut() {
            Some(port) => ScriptServices::new(authority, self.actions, &mut self.cx, state)?
                .with_prompt_port(port),
            None => ScriptServices::new(authority, self.actions, &mut self.cx, state),
        }
    }

    /// Loadout rows this tick may plan with; `NotReady` while the domain is cold, never fabricated
    /// empty rows.
    pub fn operator_loadouts(
        &self,
    ) -> Result<crate::local_state::OperatorLoadouts, api::local_state::ErrorCode> {
        match self.state {
            Some(state) => state.operator_loadouts(),
            None => Ok(crate::local_state::OperatorLoadouts::absent()),
        }
    }
    /// Report one confirmed gameplay change; consumed once by the progress watchdog, sends
    /// nothing and spends no event budget.
    pub fn note_progress(&mut self) {
        self.cx.note_progress();
    }
}

#[cfg(feature = "test-hooks")]
impl NativeTick<'_> {
    /// Admission-race fixtures use Sherlock's existing queue, never a second
    /// test dispatch path. Not present in production builds.
    pub fn queue_test_interaction(&mut self, request: InteractReq) {
        self.frame
            .compiled
            .interacts
            .as_mut()
            .expect("compiled test queue")
            .push(request);
    }
}

/// The Sherlock adapter's single borrowed host bridge; no driver or action facility escapes here.
pub struct HostFrame<'a> {
    pub(crate) here: Option<(i32, i32, i32)>,
    pub(crate) snapshot: Option<&'a api::snapshot::GameSnapshot>,
    pub(crate) obj_names: Option<&'a api::obj_names::ObjNames>,
    pub(crate) compiled: crate::CompiledTick<'a>,
}

impl<'a> HostFrame<'a> {
    /// Test-only constructor that borrows the fixture's existing host frame.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn for_test(
        here: Option<(i32, i32, i32)>,
        snapshot: Option<&'a api::snapshot::GameSnapshot>,
        obj_names: Option<&'a api::obj_names::ObjNames>,
        compiled: crate::CompiledTick<'a>,
    ) -> Self {
        Self {
            here,
            snapshot,
            obj_names,
            compiled,
        }
    }

    /// Test-only replacement of the fixture's optional observed snapshot.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn set_test_snapshot(&mut self, snapshot: Option<&'a api::snapshot::GameSnapshot>) {
        self.snapshot = snapshot;
    }

    pub fn here(&self) -> Option<(i32, i32, i32)> {
        self.here
    }

    pub fn snapshot(&self) -> Option<&'a api::snapshot::GameSnapshot> {
        self.snapshot
    }

    pub fn obj_names(&self) -> Option<&'a api::obj_names::ObjNames> {
        self.obj_names
    }

    pub fn compiled(&self) -> &crate::CompiledTick<'a> {
        &self.compiled
    }

    pub fn compiled_mut(&mut self) -> &mut crate::CompiledTick<'a> {
        &mut self.compiled
    }
}

/// Test-only native tick over the fixture's existing frame, ledger and output.
#[cfg(any(test, feature = "test-hooks"))]
pub fn with_test_tick<R>(
    frame: HostFrame<'_>,
    evidence: EvidenceStamp,
    revision: ClientRevision,
    clock: (Duration, Instant),
    ledger: &mut Option<Box<ledger::Ledger>>,
    output: &mut dyn NativeOutput,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    let mut retained = RetainedMemory::default();
    let mut budget = ledger::TickBudget::default();
    budget.observe(evidence.tick);
    let mut run_policy = None;
    let mut actions = NativeActions { _private: () };
    let snapshot = SnapshotView::new(frame.snapshot(), evidence)
        .with_bank_memory(frame.compiled().bank_memory)
        .with_reach(frame.compiled().reach);
    let eligible = !frame.compiled().hold;
    let mut tick = NativeTick {
        walk_danger: None,
        pvp_globals: None,
        state: None,
        service_authority: None,
        prompt_port: None,
        actions: &mut actions,
        cx: ActionContext {
            stage_cross: None,
            stage_progress: None,
            protected_items: None,
            quester_npc_scope: Default::default(),
            walk_prereq: PrereqOptions::default(),
            condition: None,
            poison_unknown_pulse: u8::MAX,
            cure_poison: crate::survival::CurePoison::WhenNeeded,
            evidence,
            observed_walk_outcome_seq: 0,
            observed_walk_cancel_reason: WalkCancelReason::None,
            snapshot,
            bank_preferences: frame.compiled().bank_preferences,
            shop_keepers: frame.compiled().shop_keepers,
            revision,
            retained: &mut retained,
            action_id: 0,
            active_now: clock.0,
            eligible_ticks: evidence.tick,
            wall_now: clock.1,
            run_policy: &mut run_policy,
            ledger,
            pending_note_progress: None,
            budget: &mut budget,
            eligible,
            wilderness: None,
        },
        output,
        pairs: None,
        frame,
    };
    f(&mut tick)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativePhase {
    Preparing,
    Working,
    Waiting,
    Blocked,
    Complete,
}
#[derive(Debug, Clone)]
pub enum StatusValue {
    Text(Arc<str>),
    Integer(i64),
    Tile(WorldTile),
    Truth(Truth),
    Quest(Arc<QuestProgress>),
}

impl PartialEq for StatusValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Integer(a), Self::Integer(b)) => a == b,
            (Self::Tile(a), Self::Tile(b)) => a == b,
            (Self::Truth(a), Self::Truth(b)) => a == b,
            // Progress publications are immutable and shared on change.
            (Self::Quest(a), Self::Quest(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct StatusField {
    pub key: &'static str,
    pub label: &'static str,
    pub value: StatusValue,
}
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptStatus {
    pub run: RunKey,
    pub card: CompiledId,
    pub phase: NativePhase,
    pub active_settings: u64,
    pub pending_settings: Option<u64>,
    pub fields: Arc<[StatusField]>,
    /// Typed survival outcome from this runner's most recent poll.
    pub survival: crate::survival::SurvivalReport,
    pub failure: Option<ScriptFailure>,
}

pub trait NativeOutput {
    fn status(&mut self, status: ScriptStatus);
    fn paint(&mut self, frame: Arc<ScriptPaint>);
    fn log(&mut self, level: api::hostlog::Level, message: &str);
    fn settings_applied(&mut self, revision: u64);
}

/// Typed machine admission into the slot's foreground action ledger.
pub struct NativeActions {
    pub(crate) _private: (),
}
/// Host-only frame context; deliberately no public constructor or family preparation.
pub struct ActionContext<'a> {
    pub(crate) evidence: EvidenceStamp,
    pub(crate) walk_prereq: PrereqOptions,
    pub(crate) revision: ClientRevision,
    pub(crate) snapshot: SnapshotView<'a>,
    pub(crate) bank_preferences: api::named_banks::BankPreferences,
    /// Frame-local stage consent. Every route keeps the existing named `cross` path.
    pub(crate) stage_cross: Option<Arc<[Arc<str>]>>,
    pub(crate) stage_progress: Option<Arc<api::quest_progress::QuestProgress>>,
    /// The Quester's NPC-pin scope for this frame; the default outside a Quester tick.
    pub(crate) quester_npc_scope: crate::quester::npc_pin::NpcScope,
    pub(crate) condition: Option<api::condition::BotCondition>,
    pub(crate) poison_unknown_pulse: u8,
    pub(crate) cure_poison: crate::survival::CurePoison,
    pub(crate) shop_keepers: Option<&'a Arc<api::service_pick::ShopKeeperFacts>>,
    pub(crate) retained: &'a mut RetainedMemory,
    pub(crate) action_id: u64,
    pub(crate) active_now: Duration,
    /// Observed game ticks the run has spent eligible to act
    /// ([`ledger::EligibleTicks`]), as of this frame.
    pub(crate) eligible_ticks: u64,
    pub(crate) wall_now: Instant,
    /// Lazily allocated native and compatibility run-policy ownership.
    pub(crate) run_policy: &'a mut Option<Box<run_policy::NativeRunPolicyState>>,
    pub(crate) ledger: &'a mut Option<Box<ledger::Ledger>>,
    pub(crate) pending_note_progress: Option<&'a mut Option<RunKey>>,
    pub(crate) budget: &'a mut ledger::TickBudget,
    pub(crate) eligible: bool,
    pub(crate) observed_walk_outcome_seq: u64,
    /// The host's cancel reason for `observed_walk_outcome_seq`.
    pub(crate) observed_walk_cancel_reason: WalkCancelReason,
    /// Declared Path counts reserved from the active run's survival food.
    pub(crate) protected_items: Option<Arc<[crate::combat::FoodReserve]>>,
    /// Wilderness levels the host lends for this frame; `None` means no nav pack ("outside the wilderness").
    pub(crate) wilderness: Option<&'a dyn WildernessLevels>,
}
/// Track manual takeover outcomes relative to one native step's begin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ManualTakeoverWatch {
    baseline: u64,
}

impl ManualTakeoverWatch {
    /// Capture the latest observed walk outcome when the step begins.
    pub fn begin(cx: &ActionContext<'_>) -> Self {
        Self {
            baseline: cx.observed_walk_outcome_seq,
        }
    }

    /// Return true when a later outcome carries the `UserInput` reason.
    pub fn interrupted(&self, cx: &ActionContext<'_>) -> bool {
        cx.observed_walk_outcome_seq != self.baseline
            && cx.observed_walk_cancel_reason == WalkCancelReason::UserInput
    }
}

/// Revocable owner identity; no caller can mint a lease.
pub struct QuietReadLease {
    owner: Arc<owner::Owner>,
    lease_id: NonZeroU64,
}

/// Owner waits for the page its interaction opens; while live, the host holds auto-run
/// (`if_close`, `player_controls.rs2:34-35`). Revocable; no caller can mint a lease.
pub struct ModalWaitLease {
    owner: Arc<owner::Owner>,
    lease_id: NonZeroU64,
}

/// Self-enforced wait bound in the owner's own clock; the host ends its auto-run hold only when
/// the owner ends the wait, or after this deadline plus a margin. A renewed wait carries a new bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitDeadline {
    /// Undispatched: the owner's page deadline has not started; acceptance replaces this.
    AwaitingDispatch,
    /// The observed game tick (`ActionContext::evidence().tick`) on which
    /// the owner ends the wait (`tick >= deadline`).
    Tick(u64),
    /// Active time (`ActionContext::active_now`) from which the owner ends the wait at its next
    /// poll; pause, hold, not-ready and Blocked do not spend it.
    Active(Duration),
}

impl WaitDeadline {
    /// Observed tick by which a polled owner ended its wait, read in the host sample of `tick`.
    /// An undispatched request stays not due; an active-clock bound converts at each sample to
    /// `now + (deadline - active_now)`, and the first sample past it fixes the deadline at that
    /// tick. A paused owner's clock does not advance, so the bound stays not due.
    pub fn owner_tick(&mut self, active_now: Duration, tick: u64) -> u64 {
        match *self {
            WaitDeadline::AwaitingDispatch => tick,
            WaitDeadline::Tick(deadline) => deadline,
            WaitDeadline::Active(at) if active_now < at => tick,
            WaitDeadline::Active(_) => {
                *self = WaitDeadline::Tick(tick);
                tick
            }
        }
    }

    /// Tick for a lease ending at wall time `at`: a read before it is not due, after it is past deadline.
    pub fn self_ending_tick(at: Instant, now: Instant, tick: u64) -> u64 {
        if now < at {
            tick
        } else {
            tick.saturating_sub(1)
        }
    }
}

/// Owner allowances for a followed walk: prayer must be allowed or `WalkGuard::begin` refuses
/// with `PrayerDisallowed`; food and escape default to allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkAllow {
    pub prayer: bool,
    pub food: bool,
    pub escape: bool,
}

impl Default for WalkAllow {
    fn default() -> Self {
        Self {
            prayer: true,
            food: true,
            escape: true,
        }
    }
}

/// Bounded exact alternatives for an Area walk; a reachable preferred goal wins over every fallback.
#[derive(Debug, Clone)]
pub struct WalkGoals {
    goals: Arc<Vec<WorldTile>>,
    preferred_len: usize,
}

/// A candidate request is rejected, never silently shortened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WalkGoalsError {
    #[error("candidate goal set is empty")]
    Empty,
    #[error("{count} unique candidate goals exceed the limit of {limit}")]
    TooMany { count: usize, limit: usize },
    #[error("candidate goals require exact Area arrival without a location")]
    IncompatibleArrival,
}

impl WalkGoals {
    /// Generated 274/289 movement rectangles need at most 810 goals (961 for stationary NPCs).
    pub const MAX: usize = 1024;

    /// All goals belong to the preferred tier.
    pub fn new(mut goals: Vec<WorldTile>) -> Result<Self, WalkGoalsError> {
        goals.sort_unstable_by_key(|tile| (tile.level, tile.x, tile.z));
        goals.dedup();
        let preferred_len = goals.len();
        Self::from_parts(goals, preferred_len)
    }

    /// Preserve the supplied preferred goals before trying the remaining goals.
    /// The cap applies to the unique union, not to either tier separately.
    pub fn with_preferred(
        mut goals: Vec<WorldTile>,
        preferred: &[WorldTile],
    ) -> Result<Self, WalkGoalsError> {
        goals.sort_unstable_by_key(|tile| (tile.level, tile.x, tile.z));
        goals.dedup();
        for &tile in preferred {
            let key = (tile.level, tile.x, tile.z);
            if let Err(index) =
                goals.binary_search_by_key(&key, |tile| (tile.level, tile.x, tile.z))
            {
                goals.insert(index, tile);
            }
        }
        let mut preferred_len = 0;
        for &tile in preferred {
            if let Some(index) = goals[preferred_len..].iter().position(|goal| *goal == tile) {
                goals[preferred_len..=preferred_len + index].rotate_right(1);
                preferred_len += 1;
            }
        }
        Self::from_parts(goals, preferred_len)
    }

    fn from_parts(goals: Vec<WorldTile>, preferred_len: usize) -> Result<Self, WalkGoalsError> {
        if goals.is_empty() {
            return Err(WalkGoalsError::Empty);
        }
        if goals.len() > Self::MAX {
            return Err(WalkGoalsError::TooMany {
                count: goals.len(),
                limit: Self::MAX,
            });
        }
        // Retain the producer's allocation instead of copying its tiles into
        // an Arc slice. A thin Arc plus the tier boundary stays two words.
        Ok(Self {
            goals: Arc::new(goals),
            preferred_len,
        })
    }

    pub fn as_slice(&self) -> &[WorldTile] {
        self.goals.as_slice()
    }

    pub fn preferred(&self) -> &[WorldTile] {
        &self.goals[..self.preferred_len]
    }

    pub fn fallback(&self) -> &[WorldTile] {
        &self.goals[self.preferred_len..]
    }

    /// Shared Vec header, Arc counters and the retained tile capacity.
    pub fn retained_bytes(&self) -> Option<usize> {
        std::mem::size_of::<Vec<WorldTile>>()
            .checked_add(2 * std::mem::size_of::<usize>())?
            .checked_add(
                self.goals
                    .capacity()
                    .checked_mul(std::mem::size_of::<WorldTile>())?,
            )
    }
}

#[derive(Clone)]
pub struct WalkRequest {
    pub target: WorldTile,
    /// Exact alternatives for an Area walk with radius zero and no loc; `None` keeps single-target behavior.
    pub candidate_goals: Option<WalkGoals>,
    /// Explicit identity for a loc-origin destination; `None` keeps the destination tile-based.
    pub loc_id: Option<i32>,
    /// Chebyshev arrival margin from `target`, or from the full rotated footprint with a loc;
    /// perimeter stands must be within it and pass the live wall/force-approach rule.
    pub radius: u16,
    /// Destination settlement mode; `Reach` remains the default behavior.
    pub arrival: nav_planner::contract::ArrivalKind,
    pub options: WalkOptions,
    pub required_after: EvidenceStamp,
    pub evidence: Option<Arc<dyn EvidenceProvider>>,
    pub cross: Box<[Arc<str>]>,
    pub avoid: Box<[Arc<str>]>,
    /// Create a [`crate::combat::WalkGuard`] for this followed route.
    pub protect: bool,
    /// Create a food-only `WalkGuard` when `protect` is false; a declared danger crossing arms it
    /// for ordinary walks.
    pub food_guard: bool,
    /// Retain held-cure upkeep without requesting protection or food upkeep; only the exhausted
    /// combat escape sets this.
    pub cure_guard: bool,
    /// Represented so a protect walk is still refused when the owner disallows prayer.
    pub allow: WalkAllow,
    /// Preferred crossing-dialogue answer fragments for this walk.
    pub dialogue_prefer: Option<api::crossing_dialogue::AnswerPreference>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkRefusal {
    SearchIncomplete {
        nodes_settled: Option<usize>,
    },
    NoRouteWithinBounds {
        tried: u8,
        last: Option<crate::combat::risk::Verdict>,
    },
    RouteTooLarge {
        required_bytes: usize,
        maximum_bytes: usize,
    },
    Unsurvivable,
    PoisonUnsettled {
        waited: u8,
        cause: api::condition::WindowReset,
    },
    Unknown(crate::combat::risk::UnknownWhy),
    EscapeInProgress,
    Prerequisite(Arc<PrereqRefusal>),
}

impl std::fmt::Display for WalkRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SearchIncomplete {
                nodes_settled: Some(settled),
            } => write!(f, "route search incomplete after {settled} settled nodes"),
            Self::SearchIncomplete {
                nodes_settled: None,
            } => f.write_str("route search incomplete"),
            Self::NoRouteWithinBounds { tried, last } => {
                write!(f, "no route within bounds after {tried} search attempts")?;
                if let Some(last) = last {
                    write!(f, " (last risk verdict: {last:?})")?;
                }
                Ok(())
            }
            Self::RouteTooLarge {
                required_bytes,
                maximum_bytes,
            } => write!(
                f,
                "route result needs {required_bytes} bytes, above the {maximum_bytes}-byte limit",
            ),
            Self::Unsurvivable => f.write_str("route is unsurvivable"),
            Self::PoisonUnsettled { waited, cause } => write!(
                f,
                "poison state remained unsettled after {waited} observed ticks ({cause:?})",
            ),
            Self::Unknown(why) => write!(f, "route risk is unknown: {why}"),
            Self::EscapeInProgress => f.write_str("escape in progress"),
            Self::Prerequisite(refusal) => std::fmt::Display::fmt(refusal, f),
        }
    }
}

/// A typed host walk refusal and any more specific diagnostic it supplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkDenial {
    pub reason: WalkRefusal,
    pub detail: Option<Arc<str>>,
}

impl std::fmt::Display for WalkDenial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.detail {
            Some(detail) => f.write_str(detail),
            None => std::fmt::Display::fmt(&self.reason, f),
        }
    }
}

/// Correlated advisory result from a compute-only walk assessment.
#[derive(Debug, Clone)]
pub struct AssessReceipt {
    pub request_id: u64,
    pub evidence: EvidenceStamp,
    pub assessment: Option<Arc<crate::combat::risk::RouteAssessment>>,
    pub refusal: Option<WalkRefusal>,
    pub detail: Option<Arc<str>>,
    pub route_ticks: u32,
    /// None explicitly means the walking hunt-range fallback, never zero exposure.
    pub food_route: Option<Arc<crate::quester::FoodRoute>>,
}

/// Native walk failure classification, independent of Traveller internals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkStallReason {
    /// The hop exhausted its budget after making partial progress.
    Expired,
    /// The hop exhausted its budget without leaving the send tile.
    Dropped,
    /// The live scene refused the route's final tile.
    EndBlocked,
}

/// Cold terminal data stays shared instead of enlarging every native ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkStall {
    pub at: WorldTile,
    pub aiming: WorldTile,
    pub why: WalkStallReason,
    pub tries: u32,
}

/// The server moved the player mid-walk: previous and current observed tiles (`api::query::is_teleport`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkRelocation {
    pub from: WorldTile,
    pub at: WorldTile,
}

impl std::fmt::Display for WalkRelocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the server moved the player from ({}, {}, {}) to ({}, {}, {}) during the walk",
            self.from.x, self.from.z, self.from.level, self.at.x, self.at.z, self.at.level
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkEnd {
    Arrived,
    /// The host route planner found no route satisfying the request.
    NoPath,
    UserInput,
    RouteEnded,
    /// A Traveller hop exhausted its budget before reaching its aim; keeps position, aim, reason
    /// and send count for the owner.
    Stalled(Arc<WalkStall>),
    /// The server moved the player while the walk followed its route with no hop in flight
    /// (Monkey Madness knock-outs, `mm_archer.rs2:66-91`); the old route is stale, so the walk ends
    /// at once and its owner reselects or replans from the new position.
    Relocated(Arc<WalkRelocation>),
    Refused,
    Blocked,
    Failed,
    Aborted,
    Cancelled,
    NeedsEvidence(Arc<[QuestGate]>),
    NeedsStep(Arc<[api::prereq_steps::ActionableGate]>),
    GateRefused(Arc<api::prereq_knowledge::RefusalObservation>),
}
/// One fresh plan from the observed position is the supported recovery.
const MAX_RETURN_RECOVERY_ATTEMPTS: u8 = 2;

/// Shared bounded-recovery policy, not a content timer: one initial route plus two fresh replans.
pub(crate) const QUEST_WALK_MAX_ATTEMPTS: u8 = 3;

/// Shares Quester's walk-step retry budget and next-tick recovery state with
/// every family that owns an approach walk.
pub(crate) struct WalkRetryState {
    recovery: ReturnStallRecovery,
    // Read only while recovery is pending.
    retry_after_tick: u64,
}

impl Default for WalkRetryState {
    fn default() -> Self {
        Self {
            recovery: ReturnStallRecovery::with_max_attempts(QUEST_WALK_MAX_ATTEMPTS),
            retry_after_tick: 0,
        }
    }
}

impl WalkRetryState {
    pub(crate) fn observe_failure(&mut self, receipt: &WalkReceipt, tick: u64) -> bool {
        if self.recovery.observe_receipt(receipt) {
            self.retry_after_tick = tick;
            true
        } else {
            false
        }
    }

    pub(crate) fn observe_approach_failure(&mut self, receipt: &WalkReceipt, tick: u64) -> bool {
        self.observe_approach_retry(receipt, tick, Self::retryable_receipt(receipt))
    }

    pub(crate) fn observe_wall_approach_failure(
        &mut self,
        receipt: &WalkReceipt,
        tick: u64,
        has_wall_fallback: bool,
    ) -> bool {
        let retryable = if has_wall_fallback
            && receipt.end == WalkEnd::Refused
            && matches!(receipt.refusal, Some(WalkRefusal::SearchIncomplete { .. }))
        {
            receipt
                .blocked
                .as_deref()
                .is_none_or(|blocked| blocked.is_empty())
        } else {
            Self::retryable_receipt(receipt)
        };
        self.observe_approach_retry(receipt, tick, retryable)
    }

    fn observe_approach_retry(
        &mut self,
        receipt: &WalkReceipt,
        tick: u64,
        retryable: bool,
    ) -> bool {
        if !self.recovery.observe_retryable(retryable) {
            return false;
        }
        self.retry_after_tick = tick;
        let attempt = self.retry_attempt_number();
        let detail = receipt.failure_detail();
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "walk-approach-retry tick={tick} attempt={attempt}/{} end={:?} detail={detail:?}",
            self.recovery.max_attempts,
            receipt.end,
        );
        true
    }

    /// Whether an approach or walk owner may plan again toward the same goal; a relocation is
    /// never retryable here because the goal belonged to the old position.
    pub(crate) fn retryable_receipt(receipt: &WalkReceipt) -> bool {
        let has_blocked_zones = receipt
            .blocked
            .as_deref()
            .is_some_and(|blocked| !blocked.is_empty());
        receipt.refusal.is_none()
            && !has_blocked_zones
            && matches!(
                &receipt.end,
                WalkEnd::NoPath | WalkEnd::RouteEnded | WalkEnd::Stalled(_) | WalkEnd::Failed
            )
    }

    pub(crate) fn pending(&self) -> bool {
        self.recovery.pending()
    }

    pub(crate) fn waiting_for_next_tick(&self, tick: u64) -> bool {
        self.pending() && tick <= self.retry_after_tick
    }

    pub(crate) fn defer_until_next_tick(&mut self, tick: u64) {
        if self.pending() {
            self.retry_after_tick = tick;
        }
    }

    pub(crate) fn action_submitted(&mut self) {
        self.recovery.action_submitted();
        self.retry_after_tick = 0;
    }

    pub(crate) fn reset(&mut self) {
        self.recovery.reset();
        self.retry_after_tick = 0;
    }

    pub(crate) fn retry_attempt_number(&self) -> u8 {
        self.recovery.retry_attempt_number()
    }
}

/// Counts recovery submissions separately; `max_attempts` includes the initial action.
pub(crate) struct ReturnStallRecovery {
    actions: u8,
    max_attempts: u8,
    pending: bool,
}

impl Default for ReturnStallRecovery {
    fn default() -> Self {
        Self {
            actions: 0,
            max_attempts: MAX_RETURN_RECOVERY_ATTEMPTS,
            pending: false,
        }
    }
}

impl ReturnStallRecovery {
    /// Set a total request limit, including the initial request.
    pub(crate) fn with_max_attempts(max_attempts: u8) -> Self {
        Self {
            max_attempts: max_attempts.max(1),
            ..Self::default()
        }
    }

    pub(crate) fn observe_receipt(&mut self, receipt: &WalkReceipt) -> bool {
        self.observe_retryable(WalkRetryState::retryable_receipt(receipt))
    }

    /// Dialogue also retries expired assessments, which have no walk receipt.
    pub(crate) fn observe_retryable(&mut self, retryable: bool) -> bool {
        retryable && self.admit(self.max_attempts.saturating_sub(1))
    }

    fn admit(&mut self, budget: u8) -> bool {
        if self.actions < budget && !self.pending {
            self.pending = true;
            true
        } else {
            false
        }
    }

    pub(crate) fn pending(&self) -> bool {
        self.pending
    }

    pub(crate) fn action_submitted(&mut self) {
        if self.pending {
            self.actions = self.actions.saturating_add(1);
            self.pending = false;
        }
    }

    pub(crate) fn reset(&mut self) {
        self.actions = 0;
        self.pending = false;
    }

    /// Number of the next request after the initial request.
    pub(crate) fn retry_attempt_number(&self) -> u8 {
        self.actions.saturating_add(2)
    }
}

#[derive(Debug, Clone)]
pub struct WalkReceipt {
    pub request_id: u64,
    pub evidence: EvidenceStamp,
    /// Chosen destination of a successful exact Area walk; other arrivals report `None`.
    pub goal: Option<WorldTile>,
    pub end: WalkEnd,
    pub blocked: Option<Arc<[nav_planner::contract::ZoneKey]>>,
    pub detail: Option<Arc<str>>,
    pub refusal: Option<WalkRefusal>,
    pub assessment: Option<Arc<crate::combat::risk::RouteAssessment>>,
    pub escape: Option<crate::combat::guard::Escape>,
    /// Effective prerequisite grants captured by host admission. Missing means denied.
    pub prereq_allow: Option<PrereqAllow>,
}

// Measured 216 bytes on 64-bit builds; allow one word of headroom.
const _: () = assert!(std::mem::size_of::<WalkReceipt>() <= 224);

impl WalkReceipt {
    /// Prefer host detail and a typed stall over a model reason, then a typed refusal; a route
    /// assessment is not a reason for early end.
    pub fn failure_detail(&self) -> Option<Arc<str>> {
        self.detail
            .as_ref()
            .map(Arc::clone)
            .or_else(|| match &self.end {
                WalkEnd::Stalled(stall) => Some(Arc::from(format!(
                    "walk stalled ({:?}) at {:?}, aiming at {:?}, tries: {}",
                    stall.why, stall.at, stall.aiming, stall.tries
                ))),
                WalkEnd::Relocated(relocation) => Some(Arc::from(relocation.to_string())),
                _ => None,
            })
            .or_else(|| {
                if matches!(&self.end, WalkEnd::RouteEnded) {
                    None
                } else {
                    self.assessment
                        .as_ref()
                        .map(|assessment| Arc::clone(&assessment.reason))
                }
            })
            .or_else(|| {
                self.refusal
                    .as_ref()
                    .map(|refusal| Arc::from(refusal.to_string()))
            })
    }
    /// Return the host or typed detail, with the same fallback used by `into_arrival`.
    pub(crate) fn failure_detail_or_fallback(&self) -> Arc<str> {
        self.failure_detail().unwrap_or_else(|| {
            Arc::from(match &self.end {
                WalkEnd::NoPath => "walk has no route",
                WalkEnd::RouteEnded => "walk route ended before arrival",
                _ => "walk failed",
            })
        })
    }

    /// Accept a walk only when the adapter proved its requested arrival.
    /// Route completion alone does not satisfy an area or reach goal.
    pub fn into_arrival(self) -> Result<EvidenceStamp, ActionError> {
        let failure_detail = self.failure_detail();
        match self.end {
            WalkEnd::Arrived => Ok(self.evidence),
            WalkEnd::UserInput => Err(ActionError::UserInput),
            WalkEnd::NeedsEvidence(gates) => Err(ActionError::NeedsEvidence(gates)),
            WalkEnd::NeedsStep(gates) => Err(ActionError::NeedsStep(gates)),
            WalkEnd::GateRefused(observation) => Err(ActionError::GateRefused(observation)),
            WalkEnd::Cancelled => Err(ActionError::Cancelled),
            WalkEnd::Relocated(relocation) => Err(ActionError::Relocated(relocation)),
            WalkEnd::NoPath => Err(ActionError::Blocked(failure_detail.unwrap_or_else(|| {
                static REASON: LazyLock<Arc<str>> =
                    LazyLock::new(|| Arc::from("walk has no route"));
                Arc::clone(&REASON)
            }))),
            WalkEnd::RouteEnded => Err(ActionError::Blocked(failure_detail.unwrap_or_else(|| {
                static REASON: LazyLock<Arc<str>> =
                    LazyLock::new(|| Arc::from("walk route ended before arrival"));
                Arc::clone(&REASON)
            }))),
            WalkEnd::Stalled(_)
            | WalkEnd::Aborted
            | WalkEnd::Refused
            | WalkEnd::Blocked
            | WalkEnd::Failed => Err(ActionError::Blocked(failure_detail.unwrap_or_else(|| {
                static REASON: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("walk failed"));
                Arc::clone(&REASON)
            }))),
        }
    }
}

/// Non-terminal evidence from a followed walk; observing it never revokes the route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkEventKind {
    Unprotectable {
        protect: crate::combat::GuardProtect,
    },
}

#[derive(Debug, Clone)]
pub struct WalkEvent {
    pub request_id: u64,
    pub evidence: EvidenceStamp,
    pub kind: WalkEventKind,
    pub detail: Arc<str>,
}

/// Result of the host's dispatch attempt, not proof of a server-side change; machines must still
/// observe the corresponding transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractionReceipt {
    pub request_id: u64,
    pub evidence: EvidenceStamp,
    pub accepted: bool,
    /// Newest chat sequence in the host's pre-send snapshot, not the later one that consumes it.
    pub chat_since: i32,
}

/// How an interaction's approach ended without the engine operating its target; typed so an owner
/// can re-route or fail instead of waiting on a deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApproachEnd {
    /// The host refused to send: no route and no approach script reaches the target
    /// (`SendReason::Unreachable`); sending alone would stall silently.
    Unreachable,
    /// The host sent, the target was out of reach, and the player did not move for `ticks` observed
    /// ticks (`api::interact::APPROACH_STALL_TICKS`).
    Stalled { ticks: u32 },
}

/// The typed end of one interaction request's approach (`ActionContext::approach_end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApproachReceipt {
    pub request_id: u64,
    pub evidence: EvidenceStamp,
    pub end: ApproachEnd,
}

/// Where one interaction request is in the host's dispatch lifecycle. Only a dispatching
/// observation pass takes and receipts queued work (`script_observe.rs:1344-1363`,
/// `1649-1664`); a held pass drops queued gameplay instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionDispatch<'a> {
    /// The host still holds the request: no pass that may dispatch has run
    /// since it was queued. The wait belongs to the host's lifecycle.
    Queued,
    /// The host dropped the request unsent (held tick, guardian hold, seat refusal, session
    /// reset), or this action no longer owns it; no receipt will come.
    Unsent,
    /// The host took the request in a pass that could dispatch it and
    /// settled it: `accepted` is the dispatch result.
    Settled(&'a InteractionReceipt),
}

impl<'a> ActionContext<'a> {
    pub fn run(&self) -> RunKey {
        self.evidence.run
    }
    pub fn active_now(&self) -> Duration {
        self.active_now
    }
    /// Observed ticks the run spent eligible to act; skips pause, guardian hold, not-ready and
    /// Blocked spans.
    pub fn eligible_ticks(&self) -> u64 {
        self.eligible_ticks
    }
    pub fn wall_now(&self) -> Instant {
        self.wall_now
    }
    pub fn evidence(&self) -> EvidenceStamp {
        self.evidence
    }
    pub fn revision(&self) -> ClientRevision {
        self.revision
    }
    pub fn snapshot(&self) -> SnapshotView<'a> {
        self.snapshot
    }
    /// The Wilderness levels the host lends for this frame, when it has a nav
    /// pack.
    pub fn wilderness(&self) -> Option<&'a dyn WildernessLevels> {
        self.wilderness
    }
    /// The host's complete live condition, checked against the frame at entry.
    pub fn condition(&self) -> Option<&api::condition::BotCondition> {
        self.condition.as_ref()
    }
    /// Strongest poison pulse in the selected content, or the saturated bound.
    pub fn poison_unknown_pulse(&self) -> u8 {
        self.poison_unknown_pulse
    }
    pub fn eligible(&self) -> bool {
        self.eligible
    }
    /// The profile's Cure poison setting for this frame.
    pub fn cure_poison(&self) -> crate::survival::CurePoison {
        self.cure_poison
    }
    pub(crate) fn protected_items(&self) -> &[crate::combat::FoodReserve] {
        self.protected_items.as_deref().unwrap_or(&[])
    }
    pub fn retained(&mut self) -> &mut RetainedMemory {
        self.retained
    }
    /// Sighting of the NPC the Quester's last interaction chose in this frame's scope.
    pub(crate) fn quester_npc_pin(&self) -> Option<crate::quester::npc_pin::NpcSighting> {
        self.retained
            .quester
            .npc_pin
            .sighting(self.quester_npc_scope)
    }
    /// Pin the NPC at `index` in this frame's scope; an NPC absent from the frame or too large for
    /// the compact sighting clears the pin.
    pub(crate) fn set_quester_npc_pin(&mut self, index: usize) {
        let sighting = self
            .snapshot
            .npcs()
            .and_then(|npcs| npcs.value.iter().find(|npc| npc.index == index))
            .and_then(crate::quester::npc_pin::NpcSighting::of);
        self.retained
            .quester
            .npc_pin
            .set(self.quester_npc_scope, sighting);
    }
    pub fn action_id(&self) -> u64 {
        self.action_id
    }
    pub(crate) fn note_progress(&mut self) {
        if !self.eligible {
            return;
        }
        if let Some(pending) = self.pending_note_progress.as_deref_mut() {
            *pending = Some(self.evidence.run);
        }
    }
}

/// Non-Clone guard. Dropping it revokes host work before local cleanup.
#[must_use]
pub struct ActionHandle<M: NativeMachine> {
    owner: Arc<owner::Owner>,
    machine: RefCell<Option<M>>,
}

/// Revocation only: a Play-owned pair lease can fence queued work without
/// taking the actor's slot lock or accessing its machine.
#[derive(Clone)]
pub struct ActionRevoker(RevokerTarget);
#[derive(Clone)]
enum RevokerTarget {
    Owner(Arc<owner::Owner>),
    Logical(Arc<parking_lot::Mutex<LogicalRevocation>>),
}
struct LogicalRevocation {
    run: RunKey,
    revoked: bool,
    current: Option<ActionRevoker>,
}

/// A lazily allocated revocation link for a logical action whose native owner
/// changes. Installing after a concurrent revoke fences the new owner too.
pub(crate) struct ActionLink(Arc<parking_lot::Mutex<LogicalRevocation>>);
impl ActionLink {
    pub(crate) fn new(current: ActionRevoker) -> Self {
        Self(Arc::new(parking_lot::Mutex::new(LogicalRevocation {
            run: current.run(),
            revoked: false,
            current: Some(current),
        })))
    }
    pub(crate) fn revoker(&self) -> ActionRevoker {
        ActionRevoker(RevokerTarget::Logical(Arc::clone(&self.0)))
    }
    pub(crate) fn revoked(&self) -> bool {
        self.0.lock().revoked
    }
    pub(crate) fn replace(&self, current: Option<ActionRevoker>) {
        let mut state = self.0.lock();
        if state.revoked {
            drop(state);
            if let Some(current) = current {
                current.revoke();
            }
        } else {
            state.current = current;
        }
    }
}
impl ActionRevoker {
    pub fn run(&self) -> RunKey {
        match &self.0 {
            RevokerTarget::Owner(owner) => owner.run,
            RevokerTarget::Logical(state) => state.lock().run,
        }
    }
    pub fn revoke(&self) {
        match &self.0 {
            RevokerTarget::Owner(owner) => owner.revoke(),
            RevokerTarget::Logical(state) => {
                let current = {
                    let mut state = state.lock();
                    state.revoked = true;
                    state.current.take()
                };
                if let Some(current) = current {
                    current.revoke();
                }
            }
        }
    }
}
impl<M: NativeMachine> ActionHandle<M> {
    pub fn revoker(&self) -> ActionRevoker {
        ActionRevoker(RevokerTarget::Owner(Arc::clone(&self.owner)))
    }
}
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ActionError {
    #[error("the native action owner is busy")]
    Busy,
    #[error("the native action is held")]
    Held,
    #[error("this native runtime exhausted its observed-tick emission allowance or owner storage")]
    BudgetExhausted,
    #[error("the native action identity is stale")]
    Stale,
    #[error("the native action was cancelled")]
    Cancelled,
    /// A step adapter was interrupted by manual movement, not owner revocation.
    #[error("manual input interrupted the native action")]
    UserInput,
    #[error("the native action is unavailable: {0}")]
    Unavailable(Arc<str>),
    #[error("the native action failed: {0}")]
    Failed(Arc<str>),
    /// A typed permanent refusal from the shared bank-deposit machine.
    #[error("bank deposit was refused: {0:?}")]
    BankDeposit(crate::bank::ops::DepositFailure),
    /// A hit on the local player closed the dialogue before it finished.
    #[error("combat interrupted the dialogue")]
    CombatInterrupted,
    /// The server moved the player mid walk or approach (`WalkEnd::Relocated`); the owning step
    /// reselects from the new position.
    #[error("{0}")]
    Relocated(Arc<WalkRelocation>),
    /// The step cannot continue safely without an explicit operator retry.
    #[error("the native action is blocked: {0}")]
    Blocked(Arc<str>),
    /// The action requires typed quest evidence before it can continue.
    #[error("the native action needs quest evidence: {0:?}")]
    NeedsEvidence(Arc<[QuestGate]>),
    #[error("the native action needs a navigation prerequisite: {0:?}")]
    NeedsStep(Arc<[api::prereq_steps::ActionableGate]>),
    #[error("a navigation crossing refused the account: {0:?}")]
    GateRefused(Arc<api::prereq_knowledge::RefusalObservation>),
    #[error(transparent)]
    Prerequisite(Arc<PrereqRefusal>),
    /// Typed capacity or duplicate refusal from exact ground-item Take.
    #[error("ground-item Take was refused: {0:?}")]
    GroundTake(api::ground_take::GroundRefusal),
    /// A typed permanent refusal of a player-combat request at `begin`.
    #[error("player combat was refused: {0:?}")]
    PvpRefused(crate::combat::PvpRefusal),
    /// Invalid bounded candidate-goal request, rejected before host admission.
    #[error("walk goals were refused: {0}")]
    WalkGoals(WalkGoalsError),
    /// The host denied a walk with a typed admission reason.
    #[error("walk refused: {0}")]
    WalkRefused(Arc<WalkDenial>),
    /// A typed server-ordered admission refusal, before host dispatch.
    #[error(transparent)]
    ServerOrdered(#[from] api::interact::server_ordered::ServerOrderedError),
}

/// A poll-time admission that has used this tick's event must retry later.
/// Callers commit request state only after this returns `Ready(Ok(_))`.
pub fn defer_budget<T>(result: Result<T, ActionError>) -> Poll<Result<T, ActionError>> {
    match result {
        Err(ActionError::BudgetExhausted) => Poll::Pending,
        result => Poll::Ready(result),
    }
}

/// What a machine did when it resumed after a guardian hold; `NativeActions::poll` logs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldResume {
    /// The request needs nothing: its goal is already met, or the host still
    /// holds it, or the machine has none in flight. The text says which.
    Kept(&'static str),
    /// The machine sent its request again, once. The text names the request.
    Reissued(&'static str),
    /// The host dropped the request unsent; the machine ends so its owner checks the goal first.
    Returned(&'static str),
}

/// The one `info` line for a resume after a guardian hold.
pub fn log_hold_resume(action: &str, resume: HoldResume) {
    let (what, text) = match resume {
        HoldResume::Kept(text) => ("kept its request", text),
        HoldResume::Reissued(text) => ("re-issued its request once", text),
        HoldResume::Returned(text) => ("returned its dropped request to its owner", text),
    };
    api::host_log!(
        api::hostlog::Category::ScriptLifecycle,
        api::hostlog::Level::Info,
        "native action {action} resumed after a guardian hold and {what}: {text}"
    );
}

pub trait NativeMachine: Send + 'static {
    type Args: Send;
    type Output: Send;
    /// Set by a machine that keeps a request in flight across a guardian hold. The hold may lose
    /// or take over the request with no observable failure, so `NativeActions::poll` leaves the
    /// machine alone for one tick and calls `after_hold` on the next.
    const RESUMES_AFTER_HOLD: bool = false;
    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError>
    where
        Self: Sized;
    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>>;
    /// Called once on the first observed tick after a guardian hold's settle tick. Re-check the
    /// goal and re-issue at most once only if the request was lost. A machine that does not know
    /// its owner's goal returns `HoldResume::Returned`; `BudgetExhausted` retries next tick.
    fn after_hold(&mut self, _cx: &mut ActionContext<'_>) -> Result<HoldResume, ActionError> {
        Ok(HoldResume::Kept(
            "this machine keeps no request across a hold",
        ))
    }
    /// Cancel an unfinished machine; the owner must then not call `poll` or `after_hold`.
    fn cancel(&mut self) {}
    fn interrupt(&mut self) {}
    fn prayer_cleanup(&self) -> crate::combat::RaisedPrayers {
        crate::combat::RaisedPrayers::empty()
    }
}

mod walk_recovery {
    //! Tick-driven recovery for one logical walk. The owner still owns the goal,
    //! the request's grants, and the ranked list of alternative goals.

    use super::{ActionContext, ActionError, WalkDenial, WalkEnd, WalkReceipt, WalkRefusal};
    use crate::combat::guard::{DropWhy, Escape, EscapeOwner, EscapeState, RetireWhy};
    use crate::combat::risk::RiskInput;
    use api::condition::{PoisonState, SessionMark};
    use api::quest_progress::EvidenceStamp;
    use api::selected::RunKey;
    use api::WorldTile;
    use std::sync::Arc;
    use std::task::Poll;

    #[cfg(test)]
    mod tests;

    /// One observation edge. The escape record is optional slot evidence, not a walk receipt.
    #[derive(Clone, Copy)]
    pub struct WalkRecoveryFrame<'a> {
        evidence: EvidenceStamp,
        here: Option<WorldTile>,
        eligible: bool,
        escape: Option<&'a Escape>,
        context: Option<&'a ActionContext<'a>>,
    }

    impl<'a> WalkRecoveryFrame<'a> {
        pub fn new(cx: &'a ActionContext<'a>, escape: Option<&'a Escape>) -> Self {
            Self {
                evidence: cx.evidence(),
                here: cx.snapshot().here().map(|here| here.value),
                eligible: cx.eligible(),
                escape,
                context: Some(cx),
            }
        }

        fn risk(self) -> Option<RiskInput> {
            let cx = self.context?;
            let frame = crate::combat::frame::Frame::borrow(cx.snapshot())?;
            let tables = crate::combat::guard::shared_tables_ref_for(cx.revision())?;
            let mut threats = crate::combat::threats::ThreatSet::default();
            threats.observe(&frame, tables, frame.tick);
            let condition = cx.condition().filter(|fact| {
                fact.session == SessionMark::Live && u64::from(fact.tick) == self.evidence.tick
            })?;
            Some(RiskInput::capture_excluding(
                &frame,
                tables,
                &threats,
                condition.poison,
                false,
                cx.protected_items(),
            ))
        }
    }

    /// The next request the owner may issue. Alternative indexes are zero-based
    /// and consumed in order. A fresh plan always keeps the current goal's grants.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WalkAttempt {
        Initial,
        Fresh,
        Alternative(usize),
        /// Re-admit the original goal and grants after suspension or a refusal
        /// that prevented the walk from starting.
        Reissue,
    }

    #[derive(Debug)]
    pub enum WalkRecoveryFailure {
        Receipt(Box<WalkReceipt>),
        Interrupted(ActionError),
    }

    impl WalkRecoveryFailure {
        pub fn is_death(&self) -> bool {
            match self {
                Self::Receipt(receipt) => {
                    receipt_reports_death(receipt) || receipt_drop(receipt) == Some(DropWhy::Death)
                }
                Self::Interrupted(ActionError::Failed(detail)) => detail.as_ref() == DEATH_DETAIL,
                Self::Interrupted(_) => false,
            }
        }

        pub fn into_action_error(self) -> ActionError {
            match self {
                Self::Receipt(receipt) if receipt_drop(&receipt) == Some(DropWhy::UserInput) => {
                    ActionError::UserInput
                }
                Self::Receipt(receipt) => match receipt.refusal {
                    Some(WalkRefusal::Prerequisite(reason)) => ActionError::Prerequisite(reason),
                    Some(reason) if matches!(receipt.end, WalkEnd::Refused) => {
                        let WalkReceipt {
                            detail, assessment, ..
                        } = *receipt;
                        ActionError::WalkRefused(Arc::new(WalkDenial {
                            reason,
                            detail: detail.or_else(|| {
                                assessment.map(|assessment| Arc::clone(&assessment.reason))
                            }),
                        }))
                    }
                    _ => match receipt.into_arrival() {
                        Err(error) => error,
                        Ok(_) => unreachable!("an arrival is not a recovery failure"),
                    },
                },
                Self::Interrupted(error) => error,
            }
        }
    }

    const DEATH_DETAIL: &str = "died during walk";

    fn receipt_drop(receipt: &WalkReceipt) -> Option<DropWhy> {
        match receipt.escape?.state {
            EscapeState::Dropped(why) => Some(why),
            _ => None,
        }
    }

    fn receipt_reports_death(receipt: &WalkReceipt) -> bool {
        receipt.end == WalkEnd::Failed
            && receipt
                .detail
                .as_deref()
                .is_some_and(|detail| detail.starts_with("died at "))
    }

    #[derive(Clone, Copy)]
    enum Retry {
        FreshFirst,
        DifferentTile(Option<WorldTile>),
        FreshOnly,
        Reissue,
        ChangedRisk(Option<WorldTile>),
        Escape {
            generation: Option<u64>,
            reissue: bool,
        },
        Reconnect,
    }

    struct Recovery {
        after: EvidenceStamp,
        retry: Retry,
        receipt: WalkReceipt,
        risk: Option<RiskInput>,
    }

    enum Phase {
        Initial,
        Following {
            floor: EvidenceStamp,
            from: Option<WorldTile>,
            request: Option<u64>,
        },
        Suspended(EvidenceStamp),
        Recover,
        Ended,
    }

    /// One initial request, one fresh plan, and at most one request per ranked
    /// alternative. Only the owner that issues a request calls `submitted`.
    /// Waiting or seeing a duplicate receipt cannot change the allowance.
    pub struct WalkRecovery {
        phase: Phase,
        recovery: Option<Box<Recovery>>,
        alternatives: usize,
        next_alternative: usize,
        alternatives_exhausted: bool,
        fresh_spent: bool,
        reissued: bool,
    }

    impl Default for WalkRecovery {
        fn default() -> Self {
            Self::new(0)
        }
    }

    impl WalkRecovery {
        pub const fn new(alternatives: usize) -> Self {
            Self {
                phase: Phase::Initial,
                recovery: None,
                alternatives,
                next_alternative: 0,
                alternatives_exhausted: false,
                fresh_spent: false,
                reissued: false,
            }
        }

        pub fn reset(&mut self) {
            *self = Self::new(self.alternatives);
        }

        pub fn recovering(&self) -> bool {
            matches!(self.phase, Phase::Recover | Phase::Suspended(_))
        }

        /// The most recent real failure in this episode, even across re-issues.
        pub fn last_receipt(&self) -> Option<&WalkReceipt> {
            self.recovery.as_ref().map(|recovery| &recovery.receipt)
        }

        /// Register a successful submission, not a decision to submit. For a raw
        /// request supply its id. With a logical child, its owned handle correlates
        /// the receipt even when a prerequisite changes the raw request id.
        pub fn submitted(
            &mut self,
            attempt: WalkAttempt,
            frame: WalkRecoveryFrame<'_>,
            request: Option<u64>,
        ) {
            match attempt {
                WalkAttempt::Initial => {}
                WalkAttempt::Fresh => self.fresh_spent = true,
                WalkAttempt::Alternative(index) => self.next_alternative = index + 1,
                WalkAttempt::Reissue => {}
            }
            // A suspension does not consume or refresh the escape re-issue.
            if !matches!(self.phase, Phase::Suspended(_)) {
                self.reissued = attempt == WalkAttempt::Reissue;
            }
            self.phase = Phase::Following {
                floor: frame.evidence,
                from: frame.here,
                request,
            };
        }

        /// An owner-initiated pause, hold or reconnection revokes the current
        /// handle, not the plan allowance or its last actual failure.
        pub fn suspend_follow(&mut self) {
            if let Phase::Following { floor, .. } = self.phase {
                self.phase = Phase::Suspended(floor);
            }
        }

        /// A pause re-issues under new host authority without starting a new episode.
        pub(crate) fn resumed(&mut self, frame: WalkRecoveryFrame<'_>, request: u64) {
            self.phase = Phase::Following {
                floor: frame.evidence,
                from: frame.here,
                request: Some(request),
            };
        }

        pub(crate) fn correlates(
            &self,
            receipt: &WalkReceipt,
            frame: WalkRecoveryFrame<'_>,
        ) -> bool {
            matches!(self.phase, Phase::Following { floor, request, .. }
            if frame.evidence.run == floor.run && receipt.evidence.meets(floor)
                && request.is_none_or(|id| id == receipt.request_id))
        }

        /// Store one terminal from the owned walk. `None` means a stale receipt or
        /// that recovery is pending. A terminal arrival or error ends the episode.
        pub fn observe(
            &mut self,
            receipt: WalkReceipt,
            frame: WalkRecoveryFrame<'_>,
            recover_untyped_refusal: bool,
        ) -> Option<Result<WalkReceipt, WalkRecoveryFailure>> {
            let Phase::Following { from, .. } = self.phase else {
                return None;
            };
            if !self.correlates(&receipt, frame) {
                return None;
            }
            if receipt.end == WalkEnd::Arrived {
                self.end();
                return Some(Ok(receipt));
            }
            let retry = classify(
                &receipt,
                from,
                frame.here,
                frame.escape,
                self.reissued,
                recover_untyped_refusal,
            );
            let Some(retry) = retry else {
                self.end();
                return Some(Err(WalkRecoveryFailure::Receipt(Box::new(receipt))));
            };
            if let Retry::Escape { generation, .. } = retry {
                let observed = frame
                    .escape
                    .filter(|escape| generation == Some(escape.generation))
                    .or_else(|| matching_escape(receipt.escape.as_ref(), generation));
                if let Some(escape) = observed {
                    if let Some(error) = escape_interruption(escape.state) {
                        self.end();
                        return Some(Err(error));
                    }
                }
            }
            if self.fresh_spent
                && self.remaining_alternative().is_none()
                && !matches!(retry, Retry::Escape { .. } | Retry::Reconnect)
            {
                self.end();
                return Some(Err(WalkRecoveryFailure::Receipt(Box::new(receipt))));
            }
            let risk = if !self.fresh_spent && matches!(retry, Retry::ChangedRisk(_)) {
                receipt
                    .assessment
                    .as_ref()
                    .map(|assessment| assessment.input)
                    .filter(|input| !input.missing_facts() && !input.overflow())
                    .or_else(|| frame.risk())
            } else {
                None
            };
            let recovery = Recovery {
                after: frame.evidence,
                retry,
                receipt,
                risk,
            };
            match self.recovery.as_mut() {
                Some(previous) => **previous = recovery,
                None => self.recovery = Some(Box::new(recovery)),
            }
            self.phase = Phase::Recover;
            None
        }

        /// Poll only observed frames. Pending is not permission to issue again.
        pub fn next(
            &mut self,
            frame: WalkRecoveryFrame<'_>,
        ) -> Poll<Result<WalkAttempt, WalkRecoveryFailure>> {
            let after = match &self.phase {
                Phase::Initial if frame.eligible => return Poll::Ready(Ok(WalkAttempt::Initial)),
                Phase::Initial | Phase::Ended => return Poll::Pending,
                Phase::Following { floor, .. } | Phase::Suspended(floor) => *floor,
                Phase::Recover => self.pending_recovery().after,
            };
            if !same_run(after.run, frame.evidence.run) {
                self.end();
                return Poll::Ready(Err(WalkRecoveryFailure::Interrupted(ActionError::Stale)));
            }
            let new_session = after.run.session != frame.evidence.run.session;
            if matches!(self.phase, Phase::Recover) {
                let recovery = self.recovery.as_mut().expect("pending walk recovery");
                if let Retry::Escape {
                    generation,
                    reissue,
                } = &mut recovery.retry
                {
                    let escape = frame
                        .escape
                        .filter(|escape| generation.is_none_or(|id| id == escape.generation))
                        .or_else(|| matching_escape(recovery.receipt.escape.as_ref(), *generation));
                    if let Some(escape) = escape {
                        *generation = Some(escape.generation);
                        if let Some(error) = escape_interruption(escape.state) {
                            self.end();
                            return Poll::Ready(Err(error));
                        }
                        recovery.retry = match (escape.state, escape.retired) {
                            (EscapeState::Dropped(DropWhy::Reconnect), _) => Retry::Reconnect,
                            (_, Some(RetireWhy::Stop)) => Retry::FreshOnly,
                            (_, Some(RetireWhy::Safe | RetireWhy::Quiet | RetireWhy::Bound)) => {
                                if *reissue {
                                    Retry::Reissue
                                } else {
                                    Retry::FreshOnly
                                }
                            }
                            _ if !new_session => return Poll::Pending,
                            _ => Retry::Reconnect,
                        };
                    } else if !new_session {
                        return Poll::Pending;
                    } else {
                        recovery.retry = Retry::Reconnect;
                    }
                }
            }
            if !frame.eligible
                || frame.here.is_none()
                || (!new_session && frame.evidence.tick <= after.tick)
            {
                return Poll::Pending;
            }
            let fresh = (!self.fresh_spent).then_some(WalkAttempt::Fresh);
            let alternative = self.remaining_alternative();
            let candidate = match &self.phase {
                Phase::Following { .. } if new_session => {
                    if let Some(attempt) = fresh {
                        return Poll::Ready(Ok(attempt));
                    }
                    self.end();
                    return Poll::Ready(Err(WalkRecoveryFailure::Interrupted(
                        ActionError::Failed(Arc::from("walk dropped on reconnect")),
                    )));
                }
                Phase::Suspended(_) => Some(WalkAttempt::Reissue),
                Phase::Recover => {
                    let recovery = self.pending_recovery();
                    match recovery.retry {
                        Retry::FreshFirst => fresh.or(alternative),
                        Retry::DifferentTile(from) => {
                            alternative.or_else(|| fresh.filter(|_| moved(from, frame.here)))
                        }
                        Retry::ChangedRisk(from) => alternative.or_else(|| {
                            fresh.filter(|_| {
                                moved(from, frame.here)
                                    || recovery.risk.is_some_and(|before| {
                                        frame
                                            .risk()
                                            .is_some_and(|after| risk_changed(&before, &after))
                                    })
                            })
                        }),
                        Retry::FreshOnly => fresh,
                        Retry::Reissue => Some(WalkAttempt::Reissue),
                        Retry::Reconnect if new_session => fresh,
                        Retry::Escape { .. } | Retry::Reconnect => return Poll::Pending,
                    }
                }
                _ => return Poll::Pending,
            };
            candidate.map_or_else(|| self.finish(), |attempt| Poll::Ready(Ok(attempt)))
        }

        /// The owner found no remaining distinct target. Keep the last failure;
        /// searching for an alternative does not itself spend a request.
        pub fn alternatives_exhausted(&mut self) {
            self.alternatives_exhausted = true;
        }

        fn remaining_alternative(&self) -> Option<WalkAttempt> {
            (!self.alternatives_exhausted && self.next_alternative < self.alternatives)
                .then_some(WalkAttempt::Alternative(self.next_alternative))
        }

        fn pending_recovery(&self) -> &Recovery {
            self.recovery.as_deref().expect("pending walk recovery")
        }

        fn end(&mut self) {
            self.phase = Phase::Ended;
            self.recovery = None;
        }

        pub fn finish(&mut self) -> Poll<Result<WalkAttempt, WalkRecoveryFailure>> {
            let Phase::Recover = std::mem::replace(&mut self.phase, Phase::Ended) else {
                self.recovery = None;
                return Poll::Pending;
            };
            let recovery = self.recovery.take().expect("pending walk recovery");
            Poll::Ready(Err(WalkRecoveryFailure::Receipt(Box::new(
                recovery.receipt,
            ))))
        }
    }

    fn same_run(a: RunKey, b: RunKey) -> bool {
        a.slot == b.slot && a.run == b.run
    }

    fn moved(before: Option<WorldTile>, after: Option<WorldTile>) -> bool {
        before
            .zip(after)
            .is_some_and(|(before, after)| before != after)
    }

    fn risk_changed(before: &RiskInput, after: &RiskInput) -> bool {
        let before_live = &before.live[..usize::from(before.live_len)];
        let after_live = &after.live[..usize::from(after.live_len)];
        let same_live = before_live.len() == after_live.len()
            && before_live.iter().all(|row| {
                after_live
                    .iter()
                    .any(|other| row.actor == other.actor && row.ident == other.ident)
            });
        let poison_changed = match (before.poison, after.poison) {
            (PoisonState::Unknown { .. }, PoisonState::Unknown { .. }) => false,
            (before, after) => before != after,
        };
        !before.missing_facts()
            && !after.missing_facts()
            && !before.overflow()
            && !after.overflow()
            && (before.hp != after.hp
                || before.food_ids != after.food_ids
                || before.food_counts != after.food_counts
                || poison_changed
                || !same_live)
    }

    fn matching_escape(escape: Option<&Escape>, generation: Option<u64>) -> Option<&Escape> {
        escape.filter(|escape| generation == Some(escape.generation))
    }

    fn escape_interruption(state: EscapeState) -> Option<WalkRecoveryFailure> {
        let error = match state {
            EscapeState::Dropped(DropWhy::UserInput) => ActionError::UserInput,
            EscapeState::Dropped(DropWhy::Death) => ActionError::Failed(Arc::from(DEATH_DETAIL)),
            _ => return None,
        };
        Some(WalkRecoveryFailure::Interrupted(error))
    }

    fn classify(
        receipt: &WalkReceipt,
        from: Option<WorldTile>,
        here: Option<WorldTile>,
        escape: Option<&Escape>,
        reissued: bool,
        recover_untyped_refusal: bool,
    ) -> Option<Retry> {
        if matches!(receipt.refusal, Some(WalkRefusal::Prerequisite(_)))
            || receipt_reports_death(receipt)
        {
            return None;
        }
        match receipt_drop(receipt) {
            Some(DropWhy::Reconnect) => return Some(Retry::Reconnect),
            Some(DropWhy::Death | DropWhy::UserInput) => return None,
            None => {}
        }
        let blocked = receipt
            .blocked
            .as_ref()
            .is_some_and(|zones| !zones.is_empty());
        match &receipt.end {
            WalkEnd::Refused => match &receipt.refusal {
                Some(
                    WalkRefusal::Unsurvivable
                    | WalkRefusal::Unknown(_)
                    | WalkRefusal::NoRouteWithinBounds { .. },
                ) => Some(Retry::ChangedRisk(
                    receipt
                        .assessment
                        .as_ref()
                        .filter(|assessment| !assessment.input.missing_facts())
                        .map_or(here, |assessment| Some(assessment.input.pos)),
                )),
                Some(WalkRefusal::EscapeInProgress) if !reissued => Some(Retry::Escape {
                    generation: receipt
                        .escape
                        .as_ref()
                        .or(escape)
                        .map(|escape| escape.generation),
                    reissue: true,
                }),
                None if recover_untyped_refusal && !blocked => Some(Retry::FreshFirst),
                _ => None,
            },
            WalkEnd::NoPath if !blocked => Some(Retry::DifferentTile(from)),
            WalkEnd::Blocked
            | WalkEnd::Failed
            | WalkEnd::RouteEnded
            | WalkEnd::Stalled(_)
            | WalkEnd::Relocated(_) => Some(Retry::FreshFirst),
            WalkEnd::Aborted => match receipt.escape {
                Some(Escape {
                    state: EscapeState::Unresolved,
                    owner: EscapeOwner::Host,
                    generation,
                    ..
                }) => Some(Retry::Escape {
                    generation: Some(generation),
                    reissue: false,
                }),
                None
                | Some(Escape {
                    state: EscapeState::Done,
                    ..
                }) => Some(Retry::FreshFirst),
                Some(_) => None,
            },
            WalkEnd::Arrived
            | WalkEnd::NoPath
            | WalkEnd::Cancelled
            | WalkEnd::UserInput
            | WalkEnd::NeedsEvidence(_)
            | WalkEnd::NeedsStep(_)
            | WalkEnd::GateRefused(_) => None,
        }
    }
}
