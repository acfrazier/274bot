//! Compiled registration transaction and shared presentation, owned by SlotScript.
use super::*;
use crate::native::HostFrame;
#[cfg(not(test))]
use crate::native::NativePhase;
use crate::native::{
    ActionContext, ConfigError, Interrupt, NativeActions, NativeOutput, NativeTick, PrepareContext,
    PreparedConfig, RetainedMemory, Script, ScriptFailure, ScriptFlow, ScriptStatus, SettingsApply,
    SettingsBag, StartError, StopReason, WalkHandover,
};
use crate::preparation::{self, PreparationInput, PreparationKind, PreparedTask};
use api::quest_progress::EvidenceStamp;
use api::selected::{ClientRevision, FamilyPreparation, RunKey};
use std::sync::Mutex;

mod control;
mod output;
mod prepare;
mod run;
mod start;
mod status;
mod test_output;
#[cfg(any(test, feature = "test-hooks"))]
pub use self::test_output::TestOutput;

pub use self::prepare::*;
pub(crate) use self::run::*;
#[cfg(not(test))]
use self::status::*;

pub(crate) fn selected_revision(
    selected: &api::game_data::SelectedGameData,
) -> Result<ClientRevision, StartError> {
    match selected.revision() {
        274 => Ok(ClientRevision::R274),
        289 => Ok(ClientRevision::R289),
        377 => Ok(ClientRevision::R377),
        _ => Err(StartError::Unavailable(
            "selected game-data revision is unsupported".into(),
        )),
    }
}

pub(super) struct CompiledRun {
    pub script: ScriptOwner,
    pub config: Arc<PreparedConfig>,
    pub pending: Option<PendingConfig>,
    pub run: RunKey,
    pub selected: Arc<api::game_data::SelectedGameData>,
    pub revision: ClientRevision,
    pub output: Output,
    pub actions: NativeActions,
    pending_registry: Option<Box<crate::quester::registry::PreparedRegistry>>,
}

pub(super) struct PendingConfig {
    config: Arc<PreparedConfig>,
    boundary: bool,
}

impl PendingConfig {
    pub(super) fn revision(&self) -> u64 {
        self.config.revision()
    }
}

/// Also guards a factory result discarded on its worker after Stop/removal.
/// No callback or destructor may unwind into the host or a reaper.
pub(super) struct ScriptOwner(Option<Box<dyn Script>>);

impl std::ops::Deref for ScriptOwner {
    type Target = dyn Script;
    fn deref(&self) -> &Self::Target {
        self.0.as_deref().expect("live script owner")
    }
}

impl std::ops::DerefMut for ScriptOwner {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_deref_mut().expect("live script owner")
    }
}

impl ScriptOwner {
    pub(super) fn stop(&mut self, reason: StopReason) -> Option<String> {
        let mut script = self.0.take()?;
        let stopped = catch_unwind(AssertUnwindSafe(|| script.on_stop(reason)));
        let dropped = catch_unwind(AssertUnwindSafe(|| drop(script)));
        stopped
            .err()
            .or_else(|| dropped.err())
            .map(|payload| format!("script teardown panic: {}", panic_message(&payload)))
    }
    pub(super) fn stop_with_output(
        &mut self,
        reason: StopReason,
        output: &mut dyn NativeOutput,
    ) -> Option<String> {
        let mut script = self.0.take()?;
        let stopped = catch_unwind(AssertUnwindSafe(|| {
            script.on_stop_with_output(reason, output)
        }));
        let dropped = catch_unwind(AssertUnwindSafe(|| drop(script)));
        stopped
            .err()
            .or_else(|| dropped.err())
            .map(|payload| format!("script teardown panic: {}", panic_message(&payload)))
    }
}

impl Drop for ScriptOwner {
    fn drop(&mut self) {
        let _ = self.stop(StopReason::Replaced);
    }
}

pub(super) enum PrepareRunError {
    Full,
    Other(StartError),
}

impl From<StartError> for PrepareRunError {
    fn from(error: StartError) -> Self {
        Self::Other(error)
    }
}

/// One native Start demand. The slot retains it while work admission is full.
#[derive(Clone)]
pub(super) struct PendingCompiledStart {
    pub(super) card: &'static crate::native::CompiledCard,
    pub(super) run: RunKey,
    pub(super) bag: Arc<SettingsBag>,
    pub(super) selected: Arc<api::game_data::SelectedGameData>,
    pub(super) banks: Arc<api::named_banks::NamedBankFacts>,
    pub(super) retained: Arc<Mutex<RetainedMemory>>,
    pub(super) nav: Option<nav_planner::contract::NavLease>,
    pub(super) account: String,
}

impl PendingCompiledStart {
    fn try_admit(&self) -> Result<Preparation, PrepareRunError> {
        prepare_run(self.clone())
    }
}

pub(super) struct Preparation {
    generation: u64,
    worker: PreparedTask<PreparationResult>,
}

impl Preparation {
    pub(super) fn is_finished(&self) -> bool {
        self.worker.is_finished()
    }

    pub(super) fn join(self) -> Result<CompiledRun, StartError> {
        self.worker
            .join()
            .map_err(|error| StartError::Unavailable(error.to_string().into()))?
            .0
            .take()
            .expect("preparation result")
    }
}

/// An unconsumed WorkAdmission result may be destroyed on the service
/// worker. Never let a card-owned configuration destructor unwind there.
struct PreparationResult(Option<Result<CompiledRun, StartError>>);

impl Drop for PreparationResult {
    fn drop(&mut self) {
        let result = self.0.take();
        let _ = catch_unwind(AssertUnwindSafe(|| drop(result)));
    }
}

/// Settings admission is distinct from persistence and from Load delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompiledDelivery {
    Applied,
    PendingBoundary,
    RestartRequired,
    Unchanged,
    Stale,
    NotRunning,
    Rejected(ConfigError),
}

#[derive(Default)]
pub(super) struct Output {
    pub status: Option<Arc<ScriptStatus>>,
    pub paint: Option<Arc<crate::paint::ScriptPaint>>,
    pub applied: Option<std::num::NonZeroU64>,
    pub account: Option<Box<str>>,
}

/// Borrowed, owner-controlled seat capabilities passed to one compiled tick.
pub struct SeatTickPorts<'a> {
    pub(crate) authority: Option<crate::native::ServiceAuthority<'a>>,
    pub(crate) prompt: Option<&'a mut dyn crate::native::SeatPromptPort>,
}

/// The captured inputs of one compiled-card Start.
pub struct CompiledStartInputs {
    pub id: crate::CompiledId,
    pub bag: Arc<SettingsBag>,
    pub selected: Arc<api::game_data::SelectedGameData>,
    pub banks: Arc<api::named_banks::NamedBankFacts>,
    pub nav: Option<nav_planner::contract::NavLease>,
}

// `pub(crate)`: the process host-log sink installs once, so the slot
// tests capture their finish line through this module's one sink.
