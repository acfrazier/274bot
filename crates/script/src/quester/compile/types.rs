//! The compiled Path's output types: the shapes the runner and provisioning
//! consume, the step and predicate plan traits, and [`CompileError`].

use super::incoming;
use crate::combat::RaisedPrayers;
use crate::native::{ActionContext, ActionError, NativeActions, NativeTick};
use crate::native_bank::BankItem;
use crate::quester::families::CompiledAcquireStep;
use crate::quester::progress::CompiledProgress;
use crate::survival::StepHazard;
use api::game_data::SelectedGameData;
use api::gather_methods::GatherCatalog;
use api::named_banks::NamedBank;
use api::quest_facts::QuestCatalog;
use api::quest_progress::{EvidenceStamp, QuestProgress};
use api::selected::{FactKey, RequirementKind, SourceSpan, Truth};
use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;
use std::task::Poll;

pub struct CompileContext<'a> {
    pub path: &'a FactKey,
    pub kind: crate::quester::path::PathKind,
    pub progress: &'a CompiledProgress,
    pub pair: Option<PairCompileContext<'a>>,
    pub selected: &'a SelectedGameData,
    pub quests: &'a QuestCatalog,
    pub gathering: Option<&'a Arc<GatherCatalog>>,
    pub areas: &'a HashMap<String, Vec<[i32; 5]>>,
    pub recipes: &'a HashMap<String, Arc<[CompiledAcquireStep]>>,
    /// `None` uses the shared eligible-bank cost selector at step start.
    pub bank: Option<NamedBank>,
    pub bank_required: bool,
    pub keep_ids: &'a [i32],
    pub loadouts: &'a crate::quester::loadouts::LoadoutOverlay,
    pub loadout_carry: &'a HashMap<Arc<str>, Arc<[CompiledCarry]>>,
}

#[derive(Clone, Copy)]
pub struct PairCompileContext<'a> {
    pub declaration: &'a crate::quester::pair::PartnerDeclaration,
    pub role: &'a FactKey,
    pub digest: [u8; 32],
}
#[derive(Debug, Clone)]
pub struct CompileError {
    pub path: FactKey,
    pub role: Option<FactKey>,
    pub step: Option<FactKey>,
    pub code: Arc<str>,
    pub detail: Option<Arc<str>>,
    pub source: Option<SourceSpan>,
}

impl CompileError {
    pub fn code(code: &'static str) -> Self {
        Self {
            path: FactKey::new(""),
            role: None,
            step: None,
            code: Arc::from(code),
            detail: None,
            source: None,
        }
    }

    pub fn with_path(mut self, path: FactKey) -> Self {
        self.path = path;
        self
    }

    pub fn with_detail(mut self, detail: impl Into<Arc<str>>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdvanceClass {
    Explicit,
    Default,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressRead {
    None,
    Colour,
    Journal,
}

pub fn decode_args<A: serde::de::DeserializeOwned>(
    value: &serde_json::Value,
) -> Result<A, CompileError> {
    serde_json::from_value(value.clone())
        .map_err(|error| CompileError::code("invalid-args").with_detail(error.to_string()))
}

pub struct CompiledPath {
    pub id: FactKey,
    pub role: Option<FactKey>,
    pub kind: crate::quester::path::PathKind,
    pub partner: Option<crate::quester::pair::PartnerDeclaration>,
    pub(crate) prereq: crate::native::PrereqOptions,
    pub(crate) modal_close: crate::interact::ModalCloseCapability,
    pub display_name: Arc<str>,
    pub tested_stats: Option<Arc<[api::selected::SkillMinimum]>>,
    pub digest: [u8; 32],
    pub colour_not_started: FactKey,
    pub colour_in_progress: FactKey,
    pub colour_complete: FactKey,
    pub progress: CompiledProgress,
    pub progress_reader: Option<Box<CompiledStep>>,
    pub eligibility: CompiledEligibility,
    pub provisioning: CompiledProvisioning,
    pub prelude: Vec<CompiledStep>,
    pub sequences: Vec<CompiledSequence>,
    pub warnings: Vec<Arc<str>>,
}

impl CompiledPath {
    /// Return the deterministic narrow set of items owned by this compiled Path.
    pub fn managed_item_ids(&self) -> &[i32] {
        &self.provisioning.managed_items
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompiledItemKind {
    MustHave,
    Acquirable,
}

#[derive(Clone)]
pub struct CompiledQuestItem {
    pub id: i32,
    pub name: Arc<str>,
    pub qty: u32,
    pub kind: CompiledItemKind,
    pub acquire: Option<Arc<str>>,
    pub stackable: bool,
    /// Authored gate key, if any.
    pub from_stage: Option<FactKey>,
    /// Index into the compiled sequence list from which the item is due.
    pub from_stage_index: Option<usize>,
}

pub struct CompiledRequirement {
    pub id: FactKey,
    pub at_start: bool,
    pub source: Arc<str>,
    pub kind: RequirementKind,
}

pub struct CompiledEligibility {
    pub members: bool,
    pub requirements: Arc<[CompiledRequirement]>,
    pub items: Arc<[CompiledQuestItem]>,
}

#[derive(Clone)]
pub struct CompiledCarry {
    pub item: BankItem,
    pub qty: i32,
    pub stackable: bool,
    /// Unique per-Path bit in `Provisioner::carry_drawn`.
    pub latch_index: u8,
}

#[derive(Clone)]
pub struct CompiledRecipeItem {
    pub item: BankItem,
    pub qty: i32,
    pub stackable: bool,
}

pub struct CompiledAcquireRecipe {
    pub steps: Arc<[CompiledAcquireStep]>,
    /// The largest simultaneous recipe-input inventory observed by the compiler.
    /// The final quest output is planned separately.
    pub peak_items: Arc<[CompiledRecipeItem]>,
    /// Items explicitly proven absent by an authored recipe settle predicate.
    pub consumed_ids: Arc<[i32]>,
}
#[derive(Clone)]
pub struct CompiledGatherToolNeed {
    pub item_id: i32,
    pub catalog: Arc<GatherCatalog>,
    pub methods: Arc<[usize]>,
    pub tools: Arc<[BankItem]>,
}

pub struct CompiledProvisioning {
    pub path: FactKey,
    pub owns_inventory: bool,
    pub bank: Option<NamedBank>,
    pub bank_required: bool,
    pub items: Arc<[CompiledQuestItem]>,
    /// Managed items owned by this compiled Path, excluding unrelated global
    /// tool families and unrelated operator loadout rows.
    pub managed_items: Arc<[i32]>,
    /// Managed items that a Path step or predicate requires in the pack.
    pub carried_items: Arc<[i32]>,
    /// Exact must-have counts; carried-ID ownership is not a food exclusion.
    pub food_reserves: Option<Arc<[crate::combat::FoodReserve]>>,
    /// Stage keys in compiled sequence order; item gates resolve against this.
    pub stages: Arc<[FactKey]>,
    pub tools: Arc<[BankItem]>,
    pub gather_tool_needs: Arc<[CompiledGatherToolNeed]>,
    pub keep_ids: Arc<[i32]>,
    pub coin_float: i32,
    pub coin: Option<CompiledCarry>,
    pub loadout_carry: HashMap<Arc<str>, Arc<[CompiledCarry]>>,
    pub base_spillover_keep: Arc<[i32]>,
    pub recipes: HashMap<Arc<str>, CompiledAcquireRecipe>,
    pub survival: Option<Arc<crate::quester::survival::CompiledSurvival>>,
}

const _: () = assert!(std::mem::size_of::<CompiledProvisioning>() <= 416);

pub struct CompiledSequence {
    pub stage: FactKey,
    pub terminal: bool,
    pub order: crate::quester::path::SequenceOrder,
    pub cross: Arc<[Arc<str>]>,
    pub steps: Vec<CompiledStep>,
    /// Distinct trace lines this stage can log: one per step, plus one per
    /// step of every recipe an `acquire` step runs, counting nested recipes.
    /// The run trace sizes the stage's budget from it; see
    /// `super::runner::stage_event_limit`.
    pub trace_units: usize,
}

#[derive(Clone)]
pub struct StepAttemptBudget {
    pub max_attempts: u32,
    pub stop: Arc<str>,
}

pub struct CompiledStep {
    pub id: FactKey,
    pub kind: Arc<str>,
    pub comment: Option<Arc<str>>,
    pub loadout: Option<Arc<str>>,
    pub tactic: Option<Arc<str>>,
    pub advances: bool,
    pub attempt_budget: Option<StepAttemptBudget>,
    /// Content signal that a counted attempt ran and failed; see
    /// `StepDocument::failure_signal`.
    pub failure_signal: Option<Arc<dyn PredicatePlan>>,
    pub skip_if: Arc<dyn PredicatePlan>,
    pub skip_if_summary: Arc<str>,
    pub settle: Arc<dyn PredicatePlan>,
    pub(crate) incoming: Option<Arc<incoming::StepIncoming>>,
    pub plan: Arc<dyn StepPlan>,
    pub hazard: Option<StepHazard>,
    pub hazard_source: Option<Arc<str>>,
}

/// The frame a predicate reads. Bank facts come from `cx.snapshot().stock()`:
/// the account's bank memory rides on the frame borrow
/// (design-bank-snapshot §1.2).
pub struct PredicateContext<'a, 'frame> {
    pub cx: &'a ActionContext<'frame>,
    pub quests: &'a QuestCatalog,
    pub progress: &'a [QuestProgress],
    pub required_after: EvidenceStamp,
    pub chat_since: i32,
    pub outcome: Option<&'a StepOutcome>,
    pub pairs: Option<&'a dyn crate::quester::pair::QuestPairPort>,
}
pub struct StepContext<'a, 'frame> {
    pub tick: &'a mut NativeTick<'frame>,
    pub quests: &'a QuestCatalog,
    pub progress: &'a [QuestProgress],
    pub required_after: EvidenceStamp,
    pub banks: &'a Arc<api::named_banks::NamedBankFacts>,
    /// Runtime account choices; never captured by a shared compiled plan.
    pub choices: &'a crate::quester::choices::QuestChoices,
}
pub trait FamilyReceipt: Send + Sync + 'static {
    fn as_any(&self) -> &dyn Any;
    fn attempt_count(&self) -> Option<u32> {
        None
    }
    fn attempt_stop(&self) -> Option<&Arc<str>> {
        None
    }
}
pub(crate) struct StepAttemptReceipt {
    inner: Option<Arc<dyn FamilyReceipt>>,
    attempts: u32,
    stop: Arc<str>,
}
impl StepAttemptReceipt {
    pub(crate) fn new(
        inner: Option<Arc<dyn FamilyReceipt>>,
        attempts: u32,
        stop: Arc<str>,
    ) -> Self {
        Self {
            inner,
            attempts,
            stop,
        }
    }
}
impl FamilyReceipt for StepAttemptReceipt {
    fn as_any(&self) -> &dyn Any {
        match self.inner.as_deref() {
            Some(inner) => inner.as_any(),
            None => self,
        }
    }
    fn attempt_count(&self) -> Option<u32> {
        Some(self.attempts)
    }
    fn attempt_stop(&self) -> Option<&Arc<str>> {
        Some(&self.stop)
    }
}
pub struct StepOutcome {
    pub progress: Option<Arc<QuestProgress>>,
    pub evidence: EvidenceStamp,
    pub receipt: Option<Arc<dyn FamilyReceipt>>,
}
pub trait PredicatePlan: Send + Sync {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth;
    /// Whether an `Unknown` answer can be resolved by observing the bank: the
    /// runner then runs one provisioning scan while the memory is `Unknown`.
    fn requires_bank(&self) -> bool {
        false
    }
}
pub trait StepPlan: Send + Sync {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError>;
    /// Append the main-interface roots this step's content-selected operation can open.
    fn append_modal_roots(&self, _roots: &mut Vec<i32>) {}
    /// Begin the retry of a step that failed while a dialogue page was still
    /// open. A family that drives dialogue continues that page from the
    /// current tile instead of walking to the step's anchor; every other
    /// family begins as usual.
    fn begin_open_page(
        &self,
        cx: &mut StepContext<'_, '_>,
    ) -> Result<Box<dyn StepRun>, ActionError> {
        self.begin(cx)
    }
    /// Stable authored world anchor for nearest-first selection.
    fn anchor(&self) -> Option<api::WorldTile> {
        None
    }
    /// Destination that optional provisioning must be able to return to.
    /// This is separate from the anchor used by nearest-first selection.
    fn provisioning_anchor(&self) -> Option<api::WorldTile> {
        self.anchor()
    }
    /// The actual walk permissions and arrival margin used for food sizing.
    fn provisioning_walk_request(
        &self,
        evidence: api::quest_progress::EvidenceStamp,
    ) -> Option<crate::native::WalkRequest> {
        self.provisioning_anchor()
            .map(|tile| crate::quester::families::reach::walk_request(tile, 0, None, evidence))
    }
    /// Post-machine predicate window, measured on the eligible clock.
    fn settle_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(8)
    }
    fn compile_warning(&self) -> Option<&'static str> {
        None
    }
    /// Declared fights expose their immutable request to stage provisioning.
    fn combat_request(&self) -> Option<&crate::combat::CombatRequest> {
        None
    }
    /// A copy of this plan that knows its step's own `skip_if` and `settle`.
    /// `acquire` uses it to restart its recipe while the goal is false.
    /// `herd` uses the settle signal to stop when content records arrival.
    /// Other families return `None` and keep their plans.
    fn with_goal(&self, _goal: StepGoal) -> Option<Arc<dyn StepPlan>> {
        None
    }
    /// A walk step's target and its declared `cross` zones. The D8 poison
    /// stop (`super::poison_stop`) reads them to tell whether the walk leaves
    /// the stage's danger area. Every other family returns `None`.
    fn walk_target(&self) -> Option<(api::WorldTile, &[Arc<str>])> {
        None
    }
    /// Whether `with_goal` also applies to a step with `advances: true`.
    /// `herd` needs it: its final Prod is the content signal that the
    /// advancing step then reads from the journal.
    fn polls_goal_while_advancing(&self) -> bool {
        false
    }
}
/// A step's compiled `skip_if` and `settle`, plus the authored settle
/// summary, handed to the plan by [`StepPlan::with_goal`].
#[derive(Clone)]
pub struct StepGoal {
    pub skip_if: Arc<dyn PredicatePlan>,
    pub settle: Arc<dyn PredicatePlan>,
    pub summary: Arc<str>,
}
#[derive(Debug, Clone)]
pub enum StepTraceEvent {
    Acquisition {
        recipe: Arc<str>,
        child_step: Arc<str>,
        outcome: AcquisitionTraceOutcome,
    },
    CombatSubOperationEnd {
        target: crate::combat::Target,
        end: crate::combat::CombatEnd,
    },
    WalkRetry {
        attempt: u8,
        failure_detail: Arc<str>,
    },
}

#[derive(Debug, Clone)]
pub enum AcquisitionTraceOutcome {
    Begin,
    Skipped(Arc<str>),
    Settled,
    Failed(Arc<str>),
    /// The last child settled but the acquire step's goal is still false, so
    /// the recipe starts again from its first step (`max: None` means unbounded).
    Restarted {
        restart: u32,
        max: Option<u8>,
        goal: Arc<str>,
    },
}

pub trait StepRun: Send {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>>;
    fn cancel(&mut self, actions: &mut NativeActions);
    fn transfer_in_flight(&self) -> bool {
        false
    }
    fn interrupt_transfer(&mut self, _actions: &mut NativeActions) {}
    /// Current admitted survival action owned by this step.
    fn survival_action(&self) -> Option<crate::survival::SurvivalReport> {
        None
    }
    /// Combat raises retained for a cancellation/error hygiene handoff.
    fn prayer_cleanup(&self) -> RaisedPrayers {
        RaisedPrayers::empty()
    }
    /// Recipe steps delegate journal ownership to the runner while remaining
    /// alive; no family opens a second journal transaction.
    fn needs_progress_read(&self) -> bool {
        false
    }
    fn progress_read_completed(&mut self, _now: std::time::Duration) {}
    fn needs_bank_scan(&self) -> bool {
        false
    }
    fn bank_scan_completed(&mut self) {}
    /// A recipe paused before an inventory-producing child. The runner's
    /// existing provisioner owns any capacity trip and its bank lease.
    fn incoming_capacity(&self) -> Option<&Arc<incoming::StepIncoming>> {
        None
    }
    /// Borrowed wait detail; machines do not allocate on pending polls.
    fn waiting_for(&self) -> Option<(&'static str, &Arc<str>)> {
        None
    }
    /// Latest completed sub-operation, borrowed for change-only status reporting.
    /// This does not replace the final outcome returned by `poll`.
    fn in_flight_outcome(&self) -> Option<&StepOutcome> {
        None
    }
    /// Current acquisition child identity, without replacing the root step id.
    fn child_step_id(&self) -> Option<&FactKey> {
        None
    }
    /// Current acquisition recipe, available without formatting during polls.
    fn child_recipe_id(&self) -> Option<&Arc<str>> {
        None
    }
    fn take_trace_event(&mut self) -> Option<StepTraceEvent> {
        None
    }
}
pub type CompileStep =
    fn(&serde_json::Value, &CompileContext<'_>) -> Result<Arc<dyn StepPlan>, CompileError>;
pub type CompilePredicate =
    fn(&serde_json::Value, &CompileContext<'_>) -> Result<Arc<dyn PredicatePlan>, CompileError>;

pub struct StepHandler {
    pub kind: &'static str,
    pub version: u16,
    pub compile: CompileStep,
    pub advance: AdvanceClass,
    pub args_schema: crate::quester::schema::ArgsSchema,
}
pub struct PredicateHandler {
    pub kind: &'static str,
    pub version: u16,
    pub compile: CompilePredicate,
    pub progress: ProgressRead,
    pub args_schema: crate::quester::schema::ArgsSchema,
}
