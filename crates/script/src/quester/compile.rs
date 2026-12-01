//! Lazy per-activation Path compiler and the `(revision, digest, ABI)` weak cache.
use super::families::{self, CompiledAcquireStep};
use super::path::{
    PathDocument, PredicateDocument, QuestItemDocument, QuestRequirementDocument,
    QuestRequirementKindDocument, StepDocument,
};
#[path = "incoming.rs"]
pub(crate) mod incoming;
#[path = "inventory.rs"]
pub(super) mod inventory;
pub use super::progress::CompiledProgress;
use crate::combat::RaisedPrayers;
use crate::local_state::OperatorLoadouts;
use crate::native::{ActionContext, ActionError, NativeActions, NativeTick};
use crate::native_bank::BankItem;
use crate::survival::{HazardStat, StepHazard};
use api::game_data::SelectedGameData;
use api::gather_methods::GatherCatalog;
use api::named_banks::NamedBank;
use api::quest_facts::QuestCatalog;
use api::quest_progress::{EvidenceStamp, QuestProgress};
use api::selected::{
    FactKey, FamilyPreparation, ItemAmount, QuestGate, RequirementKind, SkillMinimum, SourceSpan,
    Truth,
};
pub(crate) use inventory::{stage_inventory, StageInventory};
use nav_planner::contract::{PackId, ZoneTableView};
use sha2::{Digest, Sha256};
use std::{
    any::Any,
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    task::Poll,
};

pub struct CompileContext<'a> {
    pub path: &'a FactKey,
    pub kind: super::path::PathKind,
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
    pub loadouts: &'a super::loadouts::LoadoutOverlay,
    pub loadout_carry: &'a HashMap<Arc<str>, Arc<[CompiledCarry]>>,
}

#[derive(Clone, Copy)]
pub struct PairCompileContext<'a> {
    pub declaration: &'a super::pair::PartnerDeclaration,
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

#[macro_export]
macro_rules! step {
    ($kind:literal, $version:literal, $advance:ident, $args:ty, $compile:path) => {{
        $crate::quester::compile::StepHandler {
            kind: $kind,
            version: $version,
            advance: $crate::quester::compile::AdvanceClass::$advance,
            args_schema: $crate::quester::schema::args_schema::<$args>(),
            compile: |value, cx| {
                $compile($crate::quester::compile::decode_args::<$args>(value)?, cx)
            },
        }
    }};
}

#[macro_export]
macro_rules! fact {
    ($kind:literal, $version:literal, $progress:path, $args:ty, $compile:path) => {{
        $crate::quester::compile::PredicateHandler {
            kind: $kind,
            version: $version,
            progress: $progress,
            args_schema: $crate::quester::schema::args_schema::<$args>(),
            compile: |value, cx| {
                $compile($crate::quester::compile::decode_args::<$args>(value)?, cx)
            },
        }
    }};
}

pub(crate) use crate::{fact, step};

pub struct CompiledPath {
    pub id: FactKey,
    pub role: Option<FactKey>,
    pub kind: super::path::PathKind,
    pub partner: Option<super::pair::PartnerDeclaration>,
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
    pub survival: Option<Arc<super::survival::CompiledSurvival>>,
}

pub(super) fn food_reserves(
    items: &[CompiledQuestItem],
) -> Option<Arc<[crate::combat::FoodReserve]>> {
    let reserves: Vec<_> = items
        .iter()
        .filter(|item| item.kind == CompiledItemKind::MustHave && item.qty > 0)
        .map(|item| crate::combat::FoodReserve {
            id: item.id,
            qty: item.qty,
        })
        .collect();
    (!reserves.is_empty()).then(|| Arc::from(reserves))
}

const _: () = assert!(std::mem::size_of::<CompiledProvisioning>() <= 416);

pub struct CompiledSequence {
    pub stage: FactKey,
    pub terminal: bool,
    pub order: super::path::SequenceOrder,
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
    pub pairs: Option<&'a dyn super::pair::QuestPairPort>,
}
pub struct StepContext<'a, 'frame> {
    pub tick: &'a mut NativeTick<'frame>,
    pub quests: &'a QuestCatalog,
    pub progress: &'a [QuestProgress],
    pub required_after: EvidenceStamp,
    pub banks: &'a Arc<api::named_banks::NamedBankFacts>,
    /// Runtime account choices; never captured by a shared compiled plan.
    pub choices: &'a super::choices::QuestChoices,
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
            .map(|tile| super::families::reach::walk_request(tile, 0, None, evidence))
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
    /// the recipe starts again from its first step (restart `restart` of `max`).
    Restarted {
        restart: u8,
        max: u8,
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
    pub args_schema: super::schema::ArgsSchema,
}
pub struct PredicateHandler {
    pub kind: &'static str,
    pub version: u16,
    pub compile: CompilePredicate,
    pub progress: ProgressRead,
    pub args_schema: super::schema::ArgsSchema,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    revision: u16,
    digest: [u8; 32],
    abi: u64,
    gang: Option<super::pair::Gang>,
    /// The operator loadout rows the path was compiled against: an
    /// operator row overrides a compiled kit of the same name, so rows
    /// are part of the compiled identity.
    loadouts: [u8; 32],
    /// Pack that supplied the stable navigation-zone catalog.
    nav_pack: Option<PackId>,
}

static CACHE: std::sync::LazyLock<Mutex<HashMap<CacheKey, Weak<CompiledPath>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn step_handlers() -> impl Iterator<Item = &'static StepHandler> {
    families::handlers().iter().chain(super::handlers::steps())
}
pub fn predicate_handlers() -> impl Iterator<Item = &'static PredicateHandler> {
    families::predicate_handlers()
        .iter()
        .chain(super::handlers::predicates())
}

pub fn abi_set() -> u64 {
    let mut hasher = Sha256::new();
    let mut rows: Vec<_> = step_handlers()
        .map(|handler| ("step", handler.kind, handler.version))
        .chain(predicate_handlers().map(|handler| ("predicate", handler.kind, handler.version)))
        .collect();
    rows.sort_unstable();
    for (class, kind, version) in rows {
        hasher.update(class.as_bytes());
        hasher.update(kind.as_bytes());
        hasher.update(version.to_le_bytes());
    }
    let out = hasher.finalize();
    u64::from_le_bytes(
        out[..8]
            .try_into()
            .expect("SHA-256 prefix contains eight bytes"),
    )
}

pub fn digest_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Compile `bytes` against selected facts, the nav zone catalog, and operator
/// loadout rows (`operator`: the slot's local-state lease, or explicitly absent).
pub fn compile_path(
    bytes: &[u8],
    selected: &SelectedGameData,
    quests: &QuestCatalog,
    worker: &mut FamilyPreparation,
    operator: &OperatorLoadouts,
    zones: Option<ZoneTableView<'_>>,
) -> Result<Arc<CompiledPath>, CompileError> {
    compile_path_for_gang(bytes, selected, quests, worker, None, operator, zones)
}

/// Select an immutable gang role after the owned membership read.
pub fn compile_path_for_gang(
    bytes: &[u8],
    selected: &SelectedGameData,
    quests: &QuestCatalog,
    worker: &mut FamilyPreparation,
    gang: Option<super::pair::Gang>,
    operator: &OperatorLoadouts,
    zones: Option<ZoneTableView<'_>>,
) -> Result<Arc<CompiledPath>, CompileError> {
    let digest = digest_bytes(bytes);
    let revision = match selected.revision() {
        274 => 274,
        289 => 289,
        377 => 377,
        _ => return Err(CompileError::code("unsupported-revision")),
    };
    let key = CacheKey {
        revision,
        digest,
        abi: abi_set(),
        gang,
        loadouts: operator.digest(),
        nav_pack: zones.map(ZoneTableView::pack),
    };
    if let Ok(cache) = CACHE.lock() {
        if let Some(hit) = cache.get(&key).and_then(Weak::upgrade) {
            return Ok(hit);
        }
    }
    let document: PathDocument = serde_json::from_slice(bytes)
        .map_err(|error| CompileError::code("invalid-json").with_detail(error.to_string()))?;
    let gathering = prepare_gathering(&document, selected, worker)?;
    let compiled = Arc::new(compile_uncached(
        &document,
        digest,
        CompileInputs {
            selected,
            quests,
            gathering,
            gang,
            operator,
            zones,
        },
    )?);
    if let Ok(mut cache) = CACHE.lock() {
        cache.retain(|_, weak| weak.strong_count() > 0);
        cache.insert(key, Arc::downgrade(&compiled));
    }
    Ok(compiled)
}

pub(super) fn prepare_gathering(
    document: &PathDocument,
    selected: &SelectedGameData,
    worker: &mut FamilyPreparation,
) -> Result<Option<Arc<GatherCatalog>>, CompileError> {
    uses_gathering(document)
        .then(|| selected.prepare_gathering(worker))
        .transpose()
        .map_err(|_| CompileError::code("gathering-unavailable").with_path(document.id.clone()))
}

fn cross_id_error(
    document: &PathDocument,
    id: &str,
    owner: &str,
    step: Option<&FactKey>,
) -> CompileError {
    let mut error = CompileError::code("unknown-cross-id")
        .with_path(document.id.clone())
        .with_detail(format!(
            "{owner} references unknown navigation zone id {id:?}"
        ));
    error.step = step.cloned();
    error
}

fn is_route_cross_kind(kind: &str) -> bool {
    matches!(kind, "walk" | "combat" | "gather")
}

fn nested_step_parts(value: &serde_json::Value) -> Option<(&str, &str, &serde_json::Value)> {
    let object = value.as_object()?;
    if object.keys().any(|key| {
        ![
            "id", "kind", "version", "args", "comment", "advances", "skip_if", "settle",
        ]
        .contains(&key.as_str())
    }) || !object.contains_key("skip_if")
        || !object.contains_key("settle")
        || object
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .is_none_or(|version| version > u64::from(u16::MAX))
        || object
            .get("comment")
            .is_some_and(|comment| !comment.is_null() && !comment.is_string())
        || object
            .get("advances")
            .is_some_and(|advances| !advances.is_null() && !advances.is_boolean())
    {
        return None;
    }
    Some((
        object.get("id")?.as_str()?,
        object.get("kind")?.as_str()?,
        object.get("args")?,
    ))
}

fn visit_nested_step_documents(
    value: &serde_json::Value,
    visit: &mut impl FnMut(&str, &str, &serde_json::Value) -> Result<(), CompileError>,
) -> Result<(), CompileError> {
    match value {
        serde_json::Value::Object(object) => {
            if let Some((id, kind, args)) = nested_step_parts(value) {
                visit(id, kind, args)?;
                visit_nested_step_documents(args, visit)?;
            } else {
                for value in object.values() {
                    visit_nested_step_documents(value, visit)?;
                }
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                visit_nested_step_documents(value, visit)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_step_cross_array(
    document: &PathDocument,
    step_id: &FactKey,
    ids: &[serde_json::Value],
    zones: Option<ZoneTableView<'_>>,
) -> Result<(), CompileError> {
    if ids.iter().any(serde_json::Value::is_string) && zones.is_none() {
        let mut error = CompileError::code("cross-catalog-unavailable")
            .with_path(document.id.clone())
            .with_detail(format!(
                "the nav zone catalog is required to validate step {:?} cross ids",
                step_id.0
            ));
        error.step = Some(step_id.clone());
        return Err(error);
    }
    for id in ids.iter().filter_map(serde_json::Value::as_str) {
        if zones.is_some_and(|zones| zones.resolve(id).is_none()) {
            return Err(cross_id_error(
                document,
                id,
                &format!("step {:?}", step_id.0),
                Some(step_id),
            ));
        }
    }
    Ok(())
}

fn validate_route_step_cross(
    document: &PathDocument,
    step_id: &FactKey,
    args: &serde_json::Value,
    zones: Option<ZoneTableView<'_>>,
) -> Result<(), CompileError> {
    if let Some(ids) = args.get("cross").and_then(serde_json::Value::as_array) {
        validate_step_cross_array(document, step_id, ids, zones)?;
    }
    Ok(())
}

fn validate_step_cross(
    document: &PathDocument,
    step: &super::path::StepDocument,
    zones: Option<ZoneTableView<'_>>,
) -> Result<(), CompileError> {
    if is_route_cross_kind(&step.kind) {
        validate_route_step_cross(document, &step.id, &step.args, zones)?;
    }
    let mut validate_nested = |id: &str, kind: &str, args: &serde_json::Value| {
        if is_route_cross_kind(kind) {
            validate_route_step_cross(document, &FactKey::new(id), args, zones)?;
        }
        Ok(())
    };
    visit_nested_step_documents(&step.args, &mut validate_nested)
}

fn validate_cross_ids(
    document: &PathDocument,
    header: &super::path::QuestHeaderDocument,
    role: &super::path::PathRoleDocument,
    zones: Option<ZoneTableView<'_>>,
) -> Result<(), CompileError> {
    if role
        .sequences
        .iter()
        .any(|sequence| !sequence.cross.is_empty())
        && zones.is_none()
    {
        return Err(CompileError::code("cross-catalog-unavailable")
            .with_path(document.id.clone())
            .with_detail("the nav zone catalog is required to validate stage cross ids"));
    }

    for sequence in &role.sequences {
        if sequence.cross.iter().enumerate().any(|(index, zone)| {
            sequence.cross[..index]
                .iter()
                .any(|previous| previous.id == zone.id)
        }) {
            return Err(CompileError::code("duplicate-cross-id")
                .with_path(document.id.clone())
                .with_detail(format!("stage {:?} repeats a cross id", sequence.stage.0)));
        }
        for zone in &sequence.cross {
            if zone.id.trim().is_empty() {
                return Err(CompileError::code("empty-cross-id")
                    .with_path(document.id.clone())
                    .with_detail(format!(
                        "stage {:?} has an empty cross id",
                        sequence.stage.0
                    )));
            }
            if zone.name.trim().is_empty() || zone.reason.trim().is_empty() {
                return Err(CompileError::code("empty-cross-guide-text")
                    .with_path(document.id.clone())
                    .with_detail(format!(
                        "stage {:?} cross id {:?} needs non-empty name and reason",
                        sequence.stage.0, zone.id
                    )));
            }
            if zones.is_some_and(|zones| zones.resolve(&zone.id).is_none()) {
                return Err(cross_id_error(
                    document,
                    &zone.id,
                    &format!("stage {:?}", sequence.stage.0),
                    None,
                ));
            }
        }
    }

    for step in header
        .acquire
        .values()
        .flatten()
        .chain(role.prelude.iter())
        .chain(role.progress_reader.iter())
    {
        validate_step_cross(document, step, zones)?;
    }
    for sequence in &role.sequences {
        for step in &sequence.steps {
            validate_step_cross(document, step, zones)?;
        }
    }
    Ok(())
}

fn uses_gathering(document: &PathDocument) -> bool {
    document.roles.iter().any(|role| {
        role.prelude
            .iter()
            .chain(role.sequences.iter().flat_map(|sequence| &sequence.steps))
            .chain(role.progress_reader.iter())
            .any(|step| step.kind == "gather")
    }) || document.quest.as_ref().is_some_and(|header| {
        header
            .acquire
            .values()
            .flatten()
            .any(|step| step.kind == "gather")
    })
}

/// Run test-only family preparation on the same off-pump worker as production.
#[cfg(any(test, feature = "test-hooks"))]
pub fn prepare_for_test<R: Send + 'static>(
    work: impl FnOnce(&mut FamilyPreparation) -> R + Send + 'static,
) -> R {
    FamilyPreparation::run(work)
        .expect("start test family preparation")
        .join()
        .expect("join test family preparation")
}

/// Test helper: compile without the process cache and with no operator
/// loadout rows or zone catalog.
pub fn compile_uncached_for_test(
    document: &PathDocument,
    selected: &SelectedGameData,
    quests: &QuestCatalog,
) -> Result<Arc<CompiledPath>, CompileError> {
    compile_uncached_for_test_with_context(
        document,
        selected,
        quests,
        &OperatorLoadouts::absent(),
        None,
        None,
    )
}

/// Test helper: compile with one actual zone catalog.
pub fn compile_uncached_for_test_with_zones(
    document: &PathDocument,
    selected: &SelectedGameData,
    quests: &QuestCatalog,
    zones: ZoneTableView<'_>,
) -> Result<Arc<CompiledPath>, CompileError> {
    compile_uncached_for_test_with_context(
        document,
        selected,
        quests,
        &OperatorLoadouts::absent(),
        None,
        Some(zones),
    )
}
/// Test helper: compile without the process cache, against `operator`'s rows.
pub fn compile_uncached_for_test_with_loadouts(
    document: &PathDocument,
    selected: &SelectedGameData,
    quests: &QuestCatalog,
    operator: &OperatorLoadouts,
) -> Result<Arc<CompiledPath>, CompileError> {
    compile_uncached_for_test_with_context(document, selected, quests, operator, None, None)
}

fn compile_uncached_for_test_with_context(
    document: &PathDocument,
    selected: &SelectedGameData,
    quests: &QuestCatalog,
    operator: &OperatorLoadouts,
    gang: Option<super::pair::Gang>,
    zones: Option<ZoneTableView<'_>>,
) -> Result<Arc<CompiledPath>, CompileError> {
    let gathering = uses_gathering(document)
        .then(|| api::gather_methods::cached(selected))
        .flatten();
    compile_uncached(
        document,
        digest_bytes(b"test"),
        CompileInputs {
            selected,
            quests,
            gathering,
            gang,
            operator,
            zones,
        },
    )
    .map(Arc::new)
}

/// Test helper: compile a partner Path as the member of `gang`, without the
/// process cache and with no operator loadout rows.
pub fn compile_uncached_for_test_as(
    document: &PathDocument,
    selected: &SelectedGameData,
    quests: &QuestCatalog,
    gang: super::pair::Gang,
) -> Result<Arc<CompiledPath>, CompileError> {
    compile_uncached_for_test_with_context(
        document,
        selected,
        quests,
        &OperatorLoadouts::absent(),
        Some(gang),
        None,
    )
}

/// Test helper: compile a partner Path against one actual zone catalog.
pub fn compile_uncached_for_test_as_with_zones(
    document: &PathDocument,
    selected: &SelectedGameData,
    quests: &QuestCatalog,
    gang: super::pair::Gang,
    zones: ZoneTableView<'_>,
) -> Result<Arc<CompiledPath>, CompileError> {
    compile_uncached_for_test_with_context(
        document,
        selected,
        quests,
        &OperatorLoadouts::absent(),
        Some(gang),
        Some(zones),
    )
}

fn compile_requirement(
    selected: &SelectedGameData,
    requirement: &QuestRequirementDocument,
) -> Result<CompiledRequirement, CompileError> {
    let kind = match &requirement.kind {
        QuestRequirementKindDocument::QuestPoints(points) => RequirementKind::QuestPoints(*points),
        QuestRequirementKindDocument::Skill { skill, level } => {
            let skill_id = skill_index(skill)
                .ok_or_else(|| CompileError::code("unknown-skill").with_detail(skill.as_str()))?;
            RequirementKind::Skill(SkillMinimum {
                skill: skill_id,
                level: *level,
            })
        }
        QuestRequirementKindDocument::Quest(quest) => {
            RequirementKind::Quest(QuestGate::Complete(FactKey::new(quest)))
        }
        QuestRequirementKindDocument::Item { obj, qty } => {
            let item = selected
                .item_by_alias(obj)
                .ok_or_else(|| CompileError::code("unresolved-item").with_detail(obj.as_str()))?;
            RequirementKind::Item(ItemAmount {
                item: item.id,
                count: *qty,
            })
        }
        QuestRequirementKindDocument::MembersWorld => RequirementKind::MembersWorld,
    };
    Ok(CompiledRequirement {
        id: requirement.id.clone(),
        at_start: requirement.at.eq_ignore_ascii_case("start"),
        source: Arc::from(requirement.source.as_str()),
        kind,
    })
}

fn skill_index(name: &str) -> Option<u8> {
    const SKILLS: [&str; 23] = [
        "attack",
        "defence",
        "strength",
        "hitpoints",
        "ranged",
        "prayer",
        "magic",
        "cooking",
        "woodcutting",
        "fletching",
        "fishing",
        "firemaking",
        "crafting",
        "smithing",
        "mining",
        "herblore",
        "agility",
        "thieving",
        "slayer",
        "farming",
        "runecraft",
        "hunter",
        "construction",
    ];
    SKILLS
        .iter()
        .position(|skill| skill.eq_ignore_ascii_case(name.trim()))
        .and_then(|id| u8::try_from(id).ok())
}

pub(super) struct CompileInputs<'a> {
    pub selected: &'a SelectedGameData,
    pub quests: &'a QuestCatalog,
    pub gathering: Option<Arc<GatherCatalog>>,
    pub gang: Option<super::pair::Gang>,
    pub operator: &'a OperatorLoadouts,
    pub zones: Option<ZoneTableView<'a>>,
}

pub(super) fn compile_uncached(
    document: &PathDocument,
    digest: [u8; 32],
    inputs: CompileInputs<'_>,
) -> Result<CompiledPath, CompileError> {
    let CompileInputs {
        selected,
        quests,
        gathering,
        gang,
        operator,
        zones,
    } = inputs;
    if document.schema != super::path::PATH_SCHEMA {
        return Err(CompileError::code("unsupported-schema").with_path(document.id.clone()));
    }
    let header = document
        .quest
        .as_ref()
        .ok_or_else(|| CompileError::code("missing-quest-header").with_path(document.id.clone()))?;
    validate_header(header, selected).map_err(|err| err.with_path(document.id.clone()))?;
    validate_nav_coverage(document).map_err(|err| err.with_path(document.id.clone()))?;
    let role = if let Some(declaration) = &document.partner {
        if document.roles.len() != 2
            || declaration.roles[0].id == declaration.roles[1].id
            || declaration.roles[0].gang == declaration.roles[1].gang
        {
            return Err(CompileError::code("invalid-partner-roles").with_path(document.id.clone()));
        }
        let gang =
            gang.ok_or_else(|| CompileError::code("missing-gang").with_path(document.id.clone()))?;
        let selected_role = declaration
            .roles
            .iter()
            .find(|role| role.gang == gang)
            .ok_or_else(|| CompileError::code("invalid-partner-role"))?;
        document
            .roles
            .iter()
            .find(|role| role.role.as_ref() == Some(&selected_role.id))
            .ok_or_else(|| CompileError::code("missing-partner-role"))?
    } else {
        if document.roles.len() != 1 {
            return Err(CompileError::code("invalid-solo-roles").with_path(document.id.clone()));
        }
        &document.roles[0]
    };
    validate_cross_ids(document, header, role, zones)?;
    if document.kind == super::path::PathKind::Miniquest && role.progress_reader.is_none() {
        return Err(CompileError::code("missing-miniquest-reader").with_path(document.id.clone()));
    }
    let progress = role
        .progress
        .as_ref()
        .ok_or_else(|| CompileError::code("missing-progress").with_path(document.id.clone()))?;
    let compiled_progress = super::progress::compile_progress(document, role, progress, quests)
        .map_err(|err| err.with_path(document.id.clone()))?;
    let mut areas = HashMap::new();
    for (name, area) in &header.areas {
        areas.insert(name.clone(), area.boxes.clone());
    }
    let empty_recipes = HashMap::new();
    let (bank, bank_required) = match &header.bank {
        super::path::QuestBankDocument::Nearest(_) => (None, false),
        super::path::QuestBankDocument::Tile { tile, required, .. } => (
            Some(NamedBank::new(
                "Path bank",
                api::WorldTile {
                    x: tile[0],
                    z: tile[1],
                    level: tile[2],
                },
            )),
            *required,
        ),
    };
    // Path headers use config aliases; the shared Loadouts consumer uses
    // display names. Resolve each kit row once, without an intermediate copy.
    let loadout_item_name = |alias: &str| -> Result<&str, CompileError> {
        let item = selected
            .item_by_alias(alias)
            .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))?;
        if item.is_certificate() {
            return Err(CompileError::code("certificate-loadout-item"));
        }
        item.name
            .as_deref()
            .ok_or_else(|| CompileError::code("unresolved-obj-name"))
    };
    let compiled_loadouts: Vec<_> = header
        .loadouts
        .iter()
        .map(|(name, row)| {
            let mut out = api::loadout::Loadout::new(format!("{}/{name}", document.id.0));
            for (slot, item) in &row.worn {
                if !api::loadout::is_worn_slot(slot) {
                    return Err(CompileError::code("invalid-worn-slot"));
                }
                out = out.with_slot(slot, loadout_item_name(item)?);
            }
            for carry in &row.carry {
                let item = loadout_item_name(&carry.item)?;
                if carry.qty == 0 {
                    return Err(CompileError::code("invalid-quantity"));
                }
                out = out.with_carry(item, carry.qty);
            }
            Ok(out)
        })
        .collect::<Result<Vec<_>, CompileError>>()
        .map_err(|error| error.with_path(document.id.clone()))?;
    let loadouts =
        super::loadouts::LoadoutOverlay::new(operator.shared(), Arc::from(compiled_loadouts));
    let mut compiled_items: Vec<CompiledQuestItem> = header
        .items
        .iter()
        .map(|item| compile_quest_item(selected, item))
        .collect::<Result<Vec<_>, _>>()?;
    // Stage order is the compiled sequence order, so gates resolve here
    // against the authored role sequences before either consumer clones them.
    for item in compiled_items.iter_mut() {
        let Some(gate) = item.from_stage.as_ref() else {
            continue;
        };
        let index = role
            .sequences
            .iter()
            .position(|sequence| sequence.stage == *gate)
            .ok_or_else(|| {
                CompileError::code("unknown-from-stage")
                    .with_path(document.id.clone())
                    .with_detail(gate.0.as_ref())
            })?;
        item.from_stage_index = Some(index);
    }
    let mut recipe_peaks = HashMap::with_capacity(header.acquire.len());
    for (name, steps) in &header.acquire {
        let output_ids: Vec<_> = compiled_items
            .iter()
            .filter(|item| item.acquire.as_deref() == Some(name.as_str()))
            .map(|item| item.id)
            .collect();
        let (peak_items, consumed_ids) = recipe_inventory_peak(selected, steps, &output_ids)
            .map_err(|error| error.with_path(document.id.clone()))?;
        recipe_peaks.insert(name.clone(), (peak_items, consumed_ids));
    }
    let gather_steps = header
        .acquire
        .values()
        .flat_map(|steps| steps.iter())
        .chain(role.prelude.iter())
        .chain(
            role.sequences
                .iter()
                .flat_map(|sequence| sequence.steps.iter()),
        )
        .chain(role.progress_reader.iter());
    let mut gather_tool_needs = Vec::new();
    for step in gather_steps {
        if step.kind == "gather" && step.version == 1 {
            let catalog = gathering
                .as_ref()
                .ok_or_else(|| CompileError::code("gathering-unavailable"))?;
            gather_tool_needs.push(families::gather::provisioning_tool_need(
                &step.args,
                Arc::clone(catalog),
                selected,
            )?);
        }
    }
    let mut tools = Vec::with_capacity(header.tools.len());
    for tool in &header.tools {
        let alias = tool
            .strip_prefix("obj:")
            .ok_or_else(|| CompileError::code("invalid-tool"))?;
        tools.push(resolve_bank_item(selected, alias)?);
    }
    for need in &gather_tool_needs {
        for item in need.tools.iter() {
            if !tools.iter().any(|known: &BankItem| known.id == item.id) {
                tools.push(item.clone());
            }
        }
    }
    let mut loadout_carry: HashMap<Arc<str>, Arc<[CompiledCarry]>> = HashMap::new();
    let mut carry_row_count = 0usize;
    for (name, authored) in &header.loadouts {
        let qualified = format!("{}/{}", document.id.0, name);
        let loadout = loadouts
            .resolve(&qualified)
            .ok_or_else(|| CompileError::code("unknown-loadout"))?;
        let row = loadout.row();
        let operator_override = loadout.operator_override();
        let mut carry = Vec::with_capacity(if operator_override {
            row.carry.len()
        } else {
            authored.carry.len()
        });
        let mut add_carry = |key: &str, qty: u32| -> Result<(), CompileError> {
            let (item, stackable) = resolve_bank_item_with_stackable(selected, key)?;
            let qty = i32::try_from(qty).map_err(|_| CompileError::code("invalid-quantity"))?;
            if carry_row_count >= u64::BITS as usize {
                return Err(CompileError::code("too-many-carry-rows"));
            }
            let latch_index = carry_row_count as u8;
            carry_row_count += 1;
            carry.push(CompiledCarry {
                item,
                qty,
                stackable,
                latch_index,
            });
            Ok(())
        };
        if operator_override {
            for entry in &row.carry {
                add_carry(&entry.item, entry.qty)?;
            }
        } else {
            // Shared Loadouts rows use display names, but native consumers
            // retain authored aliases: different objects can share a name.
            for entry in &authored.carry {
                add_carry(&entry.item, entry.qty)?;
            }
        }
        loadout_carry.insert(Arc::from(qualified), Arc::from(carry));
    }
    let coin_float =
        i32::try_from(header.coin_float).map_err(|_| CompileError::code("invalid-coin-float"))?;
    let coin = (coin_float > 0)
        .then(|| resolve_bank_item_with_stackable(selected, "coins"))
        .transpose()?
        .map(|(item, stackable)| CompiledCarry {
            item,
            qty: coin_float,
            stackable,
            latch_index: u8::MAX,
        });
    let keep_ids = protected_item_ids(selected, &tools, &loadouts, &loadout_carry);
    let mut base_spillover_keep = keep_ids.clone();
    for item in compiled_items.iter() {
        push_unique_id(&mut base_spillover_keep, item.id);
    }
    for (peak_items, consumed_ids) in recipe_peaks.values() {
        for item in peak_items.iter() {
            push_unique_id(&mut base_spillover_keep, item.item.id);
        }
        for id in consumed_ids.iter().copied() {
            push_unique_id(&mut base_spillover_keep, id);
        }
    }
    if let Some(coin) = &coin {
        push_unique_id(&mut base_spillover_keep, coin.item.id);
    }
    let base_spillover_keep = Arc::from(base_spillover_keep);
    let keep_ids = Arc::from(keep_ids);
    let requirements = header
        .requirements
        .iter()
        .map(|requirement| compile_requirement(selected, requirement))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.with_path(document.id.clone()))?;
    let eligibility = CompiledEligibility {
        members: header.members,
        requirements: Arc::from(requirements),
        items: Arc::from(compiled_items.clone()),
    };
    let mut recipe_ctx = CompileContext {
        path: &document.id,
        kind: document.kind,
        progress: &compiled_progress,
        pair: document
            .partner
            .as_ref()
            .zip(role.role.as_ref())
            .map(|(declaration, role)| PairCompileContext {
                declaration,
                role,
                digest,
            }),
        selected,
        quests,
        gathering: gathering.as_ref(),
        areas: &areas,
        recipes: &empty_recipes,
        bank,
        bank_required,
        loadouts: &loadouts,
        loadout_carry: &loadout_carry,
        keep_ids: &keep_ids,
    };
    let mut recipes: HashMap<String, Arc<[CompiledAcquireStep]>> =
        HashMap::with_capacity(header.acquire.len());
    let mut bindings = HashMap::with_capacity(header.acquire.len());
    let mut active = Vec::with_capacity(header.acquire.len().min(MAX_RECIPE_NESTING_DEPTH));
    for name in header.acquire.keys() {
        compile_recipe(
            name,
            document,
            &recipe_ctx,
            &mut recipes,
            &mut bindings,
            &mut active,
        )?;
    }
    recipe_ctx.recipes = &recipes;
    let progress_reader = role
        .progress_reader
        .as_ref()
        .map(|reader| {
            compile_steps(std::slice::from_ref(reader), &recipe_ctx, document, false)
                .map(|mut steps| Box::new(steps.remove(0)))
        })
        .transpose()?;
    let mut warnings: Vec<Arc<str>> = Vec::new();
    if role.prelude.len() > 4 {
        warnings.push(Arc::from("prelude-size"));
    }
    let prelude = compile_steps(&role.prelude, &recipe_ctx, document, true)?;
    let mut sequences = Vec::new();
    let mut seen_stages = std::collections::HashSet::new();
    let mut global_ids = std::collections::HashSet::new();
    for step in header.acquire.values().flatten() {
        if !global_ids.insert(step.id.0.clone()) {
            return Err(CompileError {
                path: document.id.clone(),
                role: None,
                step: Some(step.id.clone()),
                code: Arc::from("duplicate-step"),
                detail: None,
                source: None,
            });
        }
    }
    for step in role
        .prelude
        .iter()
        .chain(role.sequences.iter().flat_map(|s| s.steps.iter()))
        .chain(role.progress_reader.iter())
    {
        if !global_ids.insert(step.id.0.clone()) {
            return Err(CompileError {
                path: document.id.clone(),
                role: None,
                step: Some(step.id.clone()),
                code: Arc::from("duplicate-step"),
                detail: None,
                source: None,
            });
        }
    }
    for sequence in &role.sequences {
        if !seen_stages.insert(sequence.stage.0.clone()) {
            return Err(CompileError::code("duplicate-stage").with_path(document.id.clone()));
        }
        if sequence.steps.is_empty() && !sequence.terminal {
            return Err(CompileError::code("empty-nonterminal").with_path(document.id.clone()));
        }
        let steps = compile_steps(&sequence.steps, &recipe_ctx, document, true)?;
        if sequence.order == super::path::SequenceOrder::Nearest
            && steps.iter().any(|step| step.plan.anchor().is_none())
        {
            return Err(
                CompileError::code("nearest-step-missing-anchor").with_path(document.id.clone())
            );
        }
        sequences.push(CompiledSequence {
            stage: sequence.stage.clone(),
            terminal: sequence.terminal,
            order: sequence.order,
            cross: sequence
                .cross
                .iter()
                .map(|zone| Arc::<str>::from(zone.id.as_str()))
                .collect::<Vec<_>>()
                .into(),
            trace_units: sequence_trace_units(&sequence.steps, &header.acquire),
            steps,
        });
    }
    let mut modal_roots = Vec::new();
    for plan in recipes
        .values()
        .flat_map(|steps| steps.iter())
        .map(|step| &step.plan)
        .chain(prelude.iter().map(|step| &step.plan))
        .chain(
            sequences
                .iter()
                .flat_map(|sequence| sequence.steps.iter().map(|step| &step.plan)),
        )
        .chain(progress_reader.iter().map(|step| &step.plan))
    {
        plan.append_modal_roots(&mut modal_roots);
    }
    modal_roots.sort_unstable();
    modal_roots.dedup();
    let modal_close = crate::interact::ModalCloseCapability::from_path_roots(modal_roots);

    for plan in recipes
        .values()
        .flat_map(|steps| steps.iter())
        .map(|step| &step.plan)
        .chain(prelude.iter().map(|step| &step.plan))
        .chain(
            sequences
                .iter()
                .flat_map(|seq| seq.steps.iter().map(|step| &step.plan)),
        )
    {
        if let Some(warning) = plan.compile_warning() {
            if !warnings.iter().any(|existing| existing.as_ref() == warning) {
                warnings.push(Arc::from(warning));
            }
        }
    }
    let (managed_items, carried_items) =
        inventory::compile_managed_items(header, role, &recipe_ctx)
            .map_err(|error| error.with_path(document.id.clone()))?;
    let survival = super::survival::CompiledSurvival::compile(
        &sequences,
        role,
        header,
        &recipe_ctx,
        zones,
        &prelude,
    )?;
    let provisioning_recipes: HashMap<Arc<str>, CompiledAcquireRecipe> = recipes
        .into_iter()
        .map(|(name, steps)| {
            let (peak_items, consumed_ids) = recipe_peaks
                .remove(&name)
                .expect("compiled recipe peak came from the validated header");
            Ok((
                Arc::from(name.as_str()),
                CompiledAcquireRecipe {
                    steps,
                    peak_items,
                    consumed_ids,
                },
            ))
        })
        .collect::<Result<_, CompileError>>()?;
    let food_reserves = food_reserves(&compiled_items);
    let provisioning = CompiledProvisioning {
        path: document.id.clone(),
        owns_inventory: header.owns_inventory,
        bank,
        bank_required,
        items: Arc::from(compiled_items),
        stages: sequences
            .iter()
            .map(|sequence| sequence.stage.clone())
            .collect(),
        tools: Arc::from(tools),
        gather_tool_needs: Arc::from(gather_tool_needs),
        managed_items,
        carried_items,
        food_reserves,
        keep_ids,
        coin_float,
        coin,
        loadout_carry,
        base_spillover_keep,
        recipes: provisioning_recipes,
        survival,
    };
    Ok(CompiledPath {
        id: document.id.clone(),
        role: role.role.clone(),
        kind: document.kind,
        partner: document.partner.clone(),
        prereq: document.prereq.options(),
        modal_close,
        display_name: Arc::from(document.display_name.as_str()),
        tested_stats: document.tested_stats.as_deref().map(Arc::from),
        digest,
        colour_not_started: progress.colour.not_started.clone(),
        colour_complete: progress.colour.complete.clone(),
        colour_in_progress: progress.colour.in_progress.clone(),
        progress: compiled_progress,
        progress_reader,
        eligibility,
        provisioning,
        prelude,
        sequences,
        warnings,
    })
}

fn push_unique_id(ids: &mut Vec<i32>, id: i32) {
    if !ids.contains(&id) {
        ids.push(id);
    }
}

pub(crate) fn protected_item_ids(
    selected: &SelectedGameData,
    path_tools: &[BankItem],
    loadouts: &super::loadouts::LoadoutOverlay,
    loadout_carry: &HashMap<Arc<str>, Arc<[CompiledCarry]>>,
) -> Vec<i32> {
    let mut ids = Vec::with_capacity(path_tools.len());
    for item in path_tools {
        push_unique_id(&mut ids, item.id);
    }
    for tool in api::gather_tools::AXES
        .iter()
        .chain(api::gather_tools::PICKAXES)
    {
        if let Some(item) = selected.item_by_alias(tool.alias) {
            push_unique_id(&mut ids, item.id);
        }
    }
    for carry in loadout_carry.values().flat_map(|rows| rows.iter()) {
        push_unique_id(&mut ids, carry.item.id);
    }
    for loadout in loadouts.list() {
        let row = loadout.row();
        for name in row.worn.values().chain(row.unassigned.iter()) {
            if let Some(item) = selected.resolve_item_name(name) {
                push_unique_id(&mut ids, item.id);
            }
        }
        if !loadout_carry.contains_key(row.name.as_str()) {
            for carry in &row.carry {
                if let Some(item) = selected.resolve_item_name(&carry.item) {
                    push_unique_id(&mut ids, item.id);
                }
            }
        }
    }
    ids
}

fn compile_quest_item(
    selected: &SelectedGameData,
    item: &QuestItemDocument,
) -> Result<CompiledQuestItem, CompileError> {
    let kind = match item.kind {
        super::path::QuestItemKindDocument::MustHave => CompiledItemKind::MustHave,
        super::path::QuestItemKindDocument::Acquirable => CompiledItemKind::Acquirable,
    };
    i32::try_from(item.qty).map_err(|_| CompileError::code("invalid-quantity"))?;
    let (resolved, stackable) = resolve_bank_item_with_stackable(selected, &item.obj)?;
    Ok(CompiledQuestItem {
        id: resolved.id,
        name: resolved.name,
        qty: item.qty,
        kind,
        acquire: item.acquire.as_deref().map(Arc::from),
        stackable,
        from_stage: item.from_stage.clone(),
        from_stage_index: None,
    })
}

fn resolve_bank_item(selected: &SelectedGameData, name: &str) -> Result<BankItem, CompileError> {
    resolve_bank_item_with_stackable(selected, name).map(|(item, _)| item)
}

fn resolve_bank_item_with_stackable(
    selected: &SelectedGameData,
    name: &str,
) -> Result<(BankItem, bool), CompileError> {
    let item = selected
        .resolve_item_name(name)
        .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(name))?;
    let display = item
        .name
        .as_deref()
        .ok_or_else(|| CompileError::code("unresolved-obj-name"))?;
    Ok((
        BankItem {
            id: item.id,
            name: Arc::from(display),
        },
        item.stackable,
    ))
}

fn step_compile_error(
    step: &StepDocument,
    document: &PathDocument,
    code: &'static str,
) -> CompileError {
    let mut error = CompileError::code(code).with_path(document.id.clone());
    error.step = Some(step.id.clone());
    error
}

fn compile_step_hazard(
    step: &StepDocument,
    document: &PathDocument,
) -> Result<(Option<StepHazard>, Option<Arc<str>>), CompileError> {
    let Some(hazard) = &step.hazard else {
        return Ok((None, None));
    };

    if hazard.source.trim().is_empty() {
        return Err(step_compile_error(
            step,
            document,
            "step-hazard-source-missing",
        ));
    }
    if hazard.div == 0
        || hazard.cap == Some(0)
        || (hazard.of != HazardStat::None && hazard.mul == 0)
        || (hazard.of == HazardStat::None && (hazard.mul != 0 || hazard.plus < 1))
    {
        return Err(step_compile_error(step, document, "step-hazard-bound"));
    }

    if matches!(step.kind.as_str(), "walk" | "combat") {
        return Err(step_compile_error(
            step,
            document,
            "step-hazard-unsupported",
        ));
    }

    let compiled = StepHazard {
        of: hazard.of,
        mul: hazard.mul,
        div: hazard.div,
        plus: hazard.plus,
        cap: hazard.cap,
    };
    if !(1..=99).any(|hp| compiled.max_damage(hp, hp) >= 1) {
        return Err(step_compile_error(step, document, "step-hazard-bound"));
    }

    Ok((Some(compiled), Some(Arc::from(hazard.source.as_str()))))
}

/// Give the plan its step's goal when the plan polls the goal itself. A
/// non-advancing step's settle is a live-frame goal. An advancing settle may
/// wait on a progress read that the plan cannot see, so only a plan that asks
/// for it ([`StepPlan::polls_goal_while_advancing`]) gets the goal then.
pub(crate) fn plan_with_step_goal(
    plan: Arc<dyn StepPlan>,
    advances: bool,
    goal: impl FnOnce() -> StepGoal,
) -> Arc<dyn StepPlan> {
    if advances && !plan.polls_goal_while_advancing() {
        return plan;
    }
    plan.with_goal(goal()).unwrap_or(plan)
}

fn compile_steps(
    steps: &[StepDocument],
    cx: &CompileContext<'_>,
    document: &PathDocument,
    supports_attempt_budget: bool,
) -> Result<Vec<CompiledStep>, CompileError> {
    let mut out = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for step in steps {
        if !ids.insert(step.id.0.clone()) {
            return Err(CompileError {
                path: document.id.clone(),
                role: None,
                step: Some(step.id.clone()),
                code: Arc::from("duplicate-step"),
                detail: None,
                source: None,
            });
        }
        if step.skip_if.constant_truth() == Some(true) {
            return Err(CompileError {
                path: document.id.clone(),
                role: None,
                step: Some(step.id.clone()),
                code: Arc::from("always-skipped"),
                detail: None,
                source: None,
            });
        }
        let step_error = |code: &'static str| {
            let mut error = CompileError::code(code).with_path(document.id.clone());
            error.step = Some(step.id.clone());
            error
        };
        if !supports_attempt_budget
            && (step.max_attempts.is_some() || step.stop.is_some() || step.failure_signal.is_some())
        {
            return Err(step_error("step-attempt-budget-unsupported"));
        }
        let attempt_budget = match (step.max_attempts, step.stop.as_deref()) {
            (None, None) => None,
            (Some(0), _) => return Err(step_error("step-max-attempts-zero")),
            (Some(max_attempts), Some(_)) if max_attempts > super::path::MAX_STEP_ATTEMPTS => {
                return Err(step_error("step-max-attempts-too-large"));
            }
            (Some(max_attempts), Some(stop)) if !stop.trim().is_empty() => {
                Some(StepAttemptBudget {
                    max_attempts,
                    stop: Arc::from(stop),
                })
            }
            (Some(_), _) => return Err(step_error("step-max-attempts-needs-stop")),
            (None, Some(_)) => return Err(step_error("step-stop-without-max-attempts")),
        };
        if step.failure_signal.is_some() && attempt_budget.is_none() {
            return Err(step_error("step-failure-signal-without-budget"));
        }
        let handler = step_handlers()
            .find(|handler| handler.kind == step.kind && handler.version == step.version)
            .ok_or_else(|| CompileError {
                path: document.id.clone(),
                role: None,
                step: Some(step.id.clone()),
                code: Arc::from("unknown-handler"),
                detail: None,
                source: None,
            })?;
        let (hazard, hazard_source) = compile_step_hazard(step, document)?;
        if handler.advance == AdvanceClass::Explicit && step.advances.is_none() {
            let mut error =
                CompileError::code("advances-undeclared").with_path(document.id.clone());
            error.step = Some(step.id.clone());
            return Err(error);
        }
        if step.advances != Some(true) {
            if let Some(fact) = direct_progress_fact(&step.settle) {
                let mut error = CompileError::code("settle-needs-advance")
                    .with_path(document.id.clone())
                    .with_detail(format!(
                        "settle contains direct progress fact `{fact}`; set advances: true"
                    ));
                error.step = Some(step.id.clone());
                return Err(error);
            }
        }
        let plan = (handler.compile)(&step.args, cx).map_err(|err| CompileError {
            path: document.id.clone(),
            role: None,
            step: Some(step.id.clone()),
            code: err.code,
            detail: err.detail,
            source: None,
        })?;
        let skip_if =
            families::compile_predicate(&step.skip_if, cx).map_err(|err| CompileError {
                path: document.id.clone(),
                role: None,
                step: Some(step.id.clone()),
                code: err.code,
                detail: err.detail,
                source: None,
            })?;
        let failure_signal = step
            .failure_signal
            .as_ref()
            .map(|signal| families::compile_predicate(signal, cx))
            .transpose()
            .map_err(|err| CompileError {
                path: document.id.clone(),
                role: None,
                step: Some(step.id.clone()),
                code: err.code,
                detail: err.detail,
                source: None,
            })?;
        let settle = families::compile_predicate(&step.settle, cx).map_err(|err| CompileError {
            path: document.id.clone(),
            role: None,
            step: Some(step.id.clone()),
            code: err.code,
            detail: err.detail,
            source: None,
        })?;
        let plan = plan_with_step_goal(plan, step.advances == Some(true), || StepGoal {
            skip_if: Arc::clone(&skip_if),
            settle: Arc::clone(&settle),
            summary: Arc::from(predicate_summary(&step.settle)),
        });
        let loadout: Option<Arc<str>> = if step.kind == "loadout" {
            step.args
                .get("loadout")
                .and_then(serde_json::Value::as_str)
                .map(|name| {
                    if name.contains('/') {
                        Arc::from(name)
                    } else {
                        Arc::from(format!("{}/{}", document.id.0, name))
                    }
                })
        } else {
            None
        };
        out.push(CompiledStep {
            id: step.id.clone(),
            kind: Arc::from(step.kind.as_str()),
            comment: step.comment.as_deref().map(Arc::from),
            loadout,
            tactic: (step.kind == "combat")
                .then(|| {
                    step.args
                        .get("tactic")?
                        .get("kind")?
                        .as_str()
                        .map(Arc::from)
                })
                .flatten(),
            advances: step.advances.unwrap_or(false),
            attempt_budget,
            failure_signal,
            skip_if,
            skip_if_summary: Arc::from(predicate_summary(&step.skip_if)),
            settle,
            incoming: incoming::StepIncoming::compile(step, cx)?,
            plan,
            hazard,
            hazard_source,
        });
    }
    Ok(out)
}
fn direct_progress_fact(predicate: &super::path::PredicateDocument) -> Option<&str> {
    match predicate {
        super::path::PredicateDocument::All(items) | super::path::PredicateDocument::Any(items) => {
            items.iter().find_map(direct_progress_fact)
        }
        super::path::PredicateDocument::Not(inner) => direct_progress_fact(inner),
        super::path::PredicateDocument::Fact { kind, version, .. } => predicate_handlers()
            .find(|handler| handler.kind == kind && handler.version == *version)
            .filter(|handler| handler.progress != ProgressRead::None)
            .map(|_| kind.as_str()),
    }
}

fn predicate_summary(predicate: &PredicateDocument) -> String {
    match predicate {
        PredicateDocument::All(items) | PredicateDocument::Any(items) => {
            let name = if matches!(predicate, PredicateDocument::All(_)) {
                "all"
            } else {
                "any"
            };
            format!(
                "{name}({})",
                items
                    .iter()
                    .map(predicate_summary)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        PredicateDocument::Not(inner) => format!("not {}", predicate_summary(inner)),
        PredicateDocument::Fact { kind, args, .. } => format!(
            "{kind}({})",
            serde_json::to_string(args).unwrap_or_else(|_| "{}".to_owned())
        ),
    }
}

type RecipeInventoryPeak = (Arc<[CompiledRecipeItem]>, Arc<[i32]>);

fn recipe_inventory_peak(
    selected: &SelectedGameData,
    steps: &[StepDocument],
    output_ids: &[i32],
) -> Result<RecipeInventoryPeak, CompileError> {
    let mut current = Vec::<CompiledRecipeItem>::new();
    let mut peak = Vec::<CompiledRecipeItem>::new();
    let mut consumed = Vec::new();
    let mut peak_slots = 0usize;
    for step in steps {
        let used_item = if step.kind == "use_on" {
            step.args
                .get("item")
                .and_then(serde_json::Value::as_str)
                .and_then(|alias| {
                    selected
                        .item_by_alias(alias)
                        .map(|item| CompiledRecipeItem {
                            item: BankItem {
                                id: item.id,
                                name: Arc::from(item.name.as_deref().unwrap_or(alias)),
                            },
                            qty: 1,
                            stackable: item.stackable,
                        })
                })
        } else {
            None
        };
        if let Some(source) = used_item {
            let id = source.item.id;
            consumed.retain(|consumed_id| *consumed_id != id);
            if let Some(existing) = current.iter_mut().find(|item| item.item.id == id) {
                existing.qty = existing.qty.max(source.qty);
            } else {
                current.push(source);
            }
            current.sort_unstable_by_key(|item| item.item.id);
            record_recipe_peak(&current, &mut peak, &mut peak_slots);
        }

        let mut absent = Vec::new();
        collect_proven_absent_ids(selected, &step.settle, &mut absent);
        for id in absent {
            current.retain(|item| item.item.id != id);
            push_unique_id(&mut consumed, id);
        }

        let mut settled = Vec::new();
        collect_settled_items(selected, &step.settle, &mut settled)?;
        for item in settled {
            consumed.retain(|id| *id != item.item.id);
            if output_ids.contains(&item.item.id) {
                continue;
            }
            if let Some(existing) = current
                .iter_mut()
                .find(|existing| existing.item.id == item.item.id)
            {
                existing.qty = existing.qty.max(item.qty);
            } else {
                current.push(item);
            }
        }
        current.sort_unstable_by_key(|item| item.item.id);
        record_recipe_peak(&current, &mut peak, &mut peak_slots);
    }
    Ok((Arc::from(peak), Arc::from(consumed)))
}

fn record_recipe_peak(
    current: &[CompiledRecipeItem],
    peak: &mut Vec<CompiledRecipeItem>,
    peak_slots: &mut usize,
) {
    let slots = current.iter().fold(0usize, |slots, item| {
        let item_slots = if item.stackable {
            usize::from(item.qty > 0)
        } else {
            usize::try_from(item.qty.max(0)).unwrap_or(usize::MAX)
        };
        slots.saturating_add(item_slots)
    });
    if slots > *peak_slots {
        *peak_slots = slots;
        peak.clear();
        peak.extend_from_slice(current);
    }
}

fn collect_proven_absent_ids(
    selected: &SelectedGameData,
    predicate: &PredicateDocument,
    out: &mut Vec<i32>,
) {
    match predicate {
        PredicateDocument::All(items) => {
            for item in items {
                collect_proven_absent_ids(selected, item, out);
            }
        }
        PredicateDocument::Any(items) => {
            let Some((first, remaining)) = items.split_first() else {
                return;
            };
            let mut common = Vec::new();
            collect_proven_absent_ids(selected, first, &mut common);
            for item in remaining {
                let mut branch = Vec::new();
                collect_proven_absent_ids(selected, item, &mut branch);
                common.retain(|id| branch.contains(id));
            }
            for id in common {
                push_unique_id(out, id);
            }
        }
        PredicateDocument::Not(inner) => {
            let id = match inner.as_ref() {
                PredicateDocument::Fact { kind, args, .. } if kind == "has_item" => args
                    .get("obj")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|alias| selected.item_by_alias(alias))
                    .map(|item| item.id),
                _ => None,
            };
            if let Some(id) = id {
                push_unique_id(out, id);
            }
        }
        PredicateDocument::Fact { .. } => {}
    }
}

fn collect_settled_items(
    selected: &SelectedGameData,
    predicate: &PredicateDocument,
    out: &mut Vec<CompiledRecipeItem>,
) -> Result<(), CompileError> {
    match predicate {
        PredicateDocument::All(items) => {
            for item in items {
                collect_settled_items(selected, item, out)?;
            }
        }
        PredicateDocument::Fact { kind, args, .. } if kind == "has_item" => {
            let alias = args
                .get("obj")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| CompileError::code("invalid-args"))?;
            let item = selected
                .item_by_alias(alias)
                .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))?;
            let name = item
                .name
                .as_deref()
                .ok_or_else(|| CompileError::code("unresolved-obj-name"))?;
            if let Some(existing) = out.iter_mut().find(|entry| entry.item.id == item.id) {
                existing.qty = existing.qty.max(1);
            } else {
                out.push(CompiledRecipeItem {
                    item: BankItem {
                        id: item.id,
                        name: Arc::from(name),
                    },
                    qty: 1,
                    stackable: item.stackable,
                });
            }
        }
        PredicateDocument::Any(_) | PredicateDocument::Not(_) | PredicateDocument::Fact { .. } => {}
    }
    Ok(())
}
const MAX_RECIPE_NESTING_DEPTH: usize = 32;

/// Distinct trace lines one stage can log: one per step of the stage, plus one
/// per step of every recipe an `acquire` step runs, counting a nested recipe's
/// steps through its own `acquire` children. The compile step and the trace's
/// per-stage budget must agree on this count, so both read it here.
pub(crate) fn sequence_trace_units(
    steps: &[StepDocument],
    recipes: &std::collections::BTreeMap<String, Vec<StepDocument>>,
) -> usize {
    let mut memo = HashMap::new();
    steps
        .iter()
        .map(|step| 1usize.saturating_add(step_recipe_units(step, recipes, &mut memo, 0)))
        .fold(0, usize::saturating_add)
}

/// Steps one stage step adds through its recipe, if any. Each recipe's count
/// is memoized, so a recipe shared by two branches is counted once per branch
/// without walking it twice.
fn step_recipe_units(
    step: &StepDocument,
    recipes: &std::collections::BTreeMap<String, Vec<StepDocument>>,
    memo: &mut HashMap<String, usize>,
    depth: usize,
) -> usize {
    if step.kind != "acquire" {
        return 0;
    }
    let Some(recipe) = step.args.get("recipe").and_then(serde_json::Value::as_str) else {
        return 0;
    };
    if let Some(units) = memo.get(recipe) {
        return *units;
    }
    let Some(steps) = recipes.get(recipe) else {
        return 0;
    };
    if depth >= MAX_RECIPE_NESTING_DEPTH {
        return 0;
    }
    let units = steps
        .iter()
        .map(|step| 1usize.saturating_add(step_recipe_units(step, recipes, memo, depth + 1)))
        .fold(0, usize::saturating_add);
    memo.insert(recipe.to_owned(), units);
    units
}

enum RecipeBinding {
    Active { index: usize },
    Bound { depth: usize },
}

fn recipe_nesting_error(document: &PathDocument, name: &str, depth: usize) -> CompileError {
    let mut error = CompileError::code("recipe-nesting-limit").with_path(document.id.clone());
    error.detail = Some(Arc::from(format!(
        "Recipe {name} needs nesting depth {depth}. The limit is {MAX_RECIPE_NESTING_DEPTH}."
    )));
    error
}

fn compile_recipe<'a>(
    name: &'a str,
    document: &'a PathDocument,
    base: &CompileContext<'_>,
    recipes: &mut HashMap<String, Arc<[CompiledAcquireStep]>>,
    bindings: &mut HashMap<&'a str, RecipeBinding>,
    active: &mut Vec<&'a str>,
) -> Result<usize, CompileError> {
    match bindings.get(name) {
        Some(RecipeBinding::Bound { depth }) => return Ok(*depth),
        Some(RecipeBinding::Active { index }) => {
            let mut error = CompileError::code("recipe-cycle").with_path(document.id.clone());
            error.detail = Some(Arc::from(format!(
                "Acquisition recipe cycle: {} -> {name}",
                active[*index..].join(" -> ")
            )));
            return Err(error);
        }
        None => {}
    }
    let steps = document
        .quest
        .as_ref()
        .expect("recipe compilation follows header validation")
        .acquire
        .get(name)
        .ok_or_else(|| CompileError::code("unresolved-recipe").with_path(document.id.clone()))?;
    if active.len() >= MAX_RECIPE_NESTING_DEPTH {
        return Err(recipe_nesting_error(document, name, active.len() + 1));
    }
    bindings.insert(
        name,
        RecipeBinding::Active {
            index: active.len(),
        },
    );
    active.push(name);
    let mut depth = 1;
    for step in steps.iter().filter(|step| step.kind == "acquire") {
        let dependency = step
            .args
            .get("recipe")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                let mut error = CompileError::code("invalid-args").with_path(document.id.clone());
                error.step = Some(step.id.clone());
                error
            })?;
        let child_depth = compile_recipe(dependency, document, base, recipes, bindings, active)
            .map_err(|mut error| {
                if error.step.is_none() {
                    error.step = Some(step.id.clone());
                }
                error
            })?;
        depth = depth.max(child_depth + 1);
        if depth > MAX_RECIPE_NESTING_DEPTH {
            return Err(recipe_nesting_error(document, name, depth));
        }
    }
    let context = CompileContext { recipes, ..*base };
    let compiled: Arc<[CompiledAcquireStep]> = Arc::from(
        compile_steps(steps, &context, document, false)?
            .into_iter()
            .map(|step| CompiledAcquireStep {
                id: step.id,
                advances: step.advances,
                skip_if: step.skip_if,
                skip_if_summary: step.skip_if_summary,
                settle: step.settle,
                incoming: step.incoming,
                plan: step.plan,
            })
            .collect::<Vec<_>>(),
    );
    recipes.insert(name.to_owned(), compiled);
    bindings.insert(name, RecipeBinding::Bound { depth });
    active.pop();
    Ok(depth)
}

fn validate_header(
    header: &super::path::QuestHeaderDocument,
    selected: &SelectedGameData,
) -> Result<(), CompileError> {
    let obj = |alias: &str| {
        selected
            .item_by_alias(alias)
            .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))
    };
    for item in &header.items {
        obj(&item.obj)?;
        if item.qty == 0 {
            return Err(CompileError::code("invalid-quantity"));
        }
        if let Some(recipe) = &item.acquire {
            if !header.acquire.contains_key(recipe) {
                return Err(CompileError::code("unresolved-recipe"));
            }
        }
    }
    for tool in &header.tools {
        obj(tool
            .strip_prefix("obj:")
            .ok_or_else(|| CompileError::code("invalid-tool"))?)?;
    }
    match &header.bank {
        super::path::QuestBankDocument::Nearest(_) => {}
        super::path::QuestBankDocument::Tile { tile, source, .. } => {
            families::validate_tile(*tile, source)?;
        }
    }
    for area in header.areas.values() {
        if area.boxes.is_empty() {
            return Err(CompileError::code("invalid-area"));
        }
        for &[x1, z1, x2, z2, level] in &area.boxes {
            families::validate_tile([x1, z1, level], &area.source)?;
            families::validate_tile([x2, z2, level], &area.source)?;
            if x1 > x2 || z1 > z2 {
                return Err(CompileError::code("invalid-area"));
            }
        }
    }
    Ok(())
}

fn validate_nav_coverage(document: &PathDocument) -> Result<(), CompileError> {
    fn walk(value: &serde_json::Value) -> Result<(), CompileError> {
        match value {
            serde_json::Value::Object(map) => {
                if let Some(tile) = map.get("tile").and_then(serde_json::Value::as_array) {
                    if tile.len() == 3 {
                        let x = tile[0].as_i64().and_then(|x| i32::try_from(x).ok());
                        let z = tile[1].as_i64().and_then(|z| i32::try_from(z).ok());
                        if !x
                            .zip(z)
                            .is_some_and(|(x, z)| super::nav_coverage::covered_289(x, z))
                        {
                            return Err(CompileError::code("nav-tile-uncovered"));
                        }
                    }
                }
                for child in map.values() {
                    walk(child)?;
                }
            }
            serde_json::Value::Array(rows) => {
                for row in rows {
                    walk(row)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    let header = document
        .quest
        .as_ref()
        .ok_or_else(|| CompileError::code("missing-quest-header"))?;
    if let super::path::QuestBankDocument::Tile { tile, .. } = &header.bank {
        if !super::nav_coverage::covered_289(tile[0], tile[1]) {
            return Err(CompileError::code("nav-tile-uncovered"));
        }
    }
    for area in header.areas.values() {
        for row in &area.boxes {
            if !super::nav_coverage::covered_289(row[0], row[1])
                || !super::nav_coverage::covered_289(row[2], row[3])
            {
                return Err(CompileError::code("nav-tile-uncovered"));
            }
        }
    }
    for step in header
        .acquire
        .values()
        .flatten()
        .chain(document.roles.iter().flat_map(|role| {
            role.prelude
                .iter()
                .chain(role.sequences.iter().flat_map(|seq| &seq.steps))
        }))
    {
        walk(&step.args)?;
    }
    Ok(())
}

pub const COOK_JSON: &str = include_str!("../../paths/289/cook.json");
pub const SHEEP_JSON: &str = include_str!("../../paths/289/sheep.json");
pub const RUNE_MYSTERIES_JSON: &str = include_str!("../../paths/289/runemysteries.json");
pub const ROMEO_AND_JULIET_JSON: &str = include_str!("../../paths/289/romeojuliet.json");
pub const IMP_JSON: &str = include_str!("../../paths/289/imp.json");
pub const VAMPIRE_JSON: &str = include_str!("../../paths/289/vampire.json");
pub const DORIC_JSON: &str = include_str!("../../paths/289/doric.json");
pub const GOBLIN_DIPLOMACY_JSON: &str = include_str!("../../paths/289/gobdip.json");
pub const HETTY_JSON: &str = include_str!("../../paths/289/hetty.json");
pub const PRINCE_JSON: &str = include_str!("../../paths/289/prince.json");
pub const HUNT_JSON: &str = include_str!("../../paths/289/hunt.json");
pub const DEMON_JSON: &str = include_str!("../../paths/289/demon.json");
pub const SQUIRE_JSON: &str = include_str!("../../paths/289/squire.json");
pub const DEATH_JSON: &str = include_str!("../../paths/289/death.json");
pub const DESERT_RESCUE_JSON: &str = include_str!("../../paths/289/desertrescue.json");
pub const PRIEST_PERIL_JSON: &str = include_str!("../../paths/289/priestperil.json");
pub const CLOCK_TOWER_JSON: &str = include_str!("../../paths/289/cog.json");
pub const MONKS_FRIEND_JSON: &str = include_str!("../../paths/289/drunkmonk.json");
pub const HAZEEL_CULT_JSON: &str = include_str!("../../paths/289/hazeelcult.json");
pub const PLAGUE_CITY_JSON: &str = include_str!("../../paths/289/elena.json");
pub const DRUID_JSON: &str = include_str!("../../paths/289/druid.json");
pub const FLUFFS_JSON: &str = include_str!("../../paths/289/fluffs.json");
pub const JUNGLE_POTION_JSON: &str = include_str!("../../paths/289/junglepotion.json");
pub const SEA_SLUG_JSON: &str = include_str!("../../paths/289/seaslug.json");
pub const TRIBAL_TOTEM_JSON: &str = include_str!("../../paths/289/totem.json");
pub const INDEX_JSON: &str = include_str!("../../paths/289/index.json");

pub fn path_bytes(id: &str) -> Option<&'static [u8]> {
    match id {
        "cook" => Some(COOK_JSON.as_bytes()),
        "sheep" => Some(SHEEP_JSON.as_bytes()),
        "runemysteries" => Some(RUNE_MYSTERIES_JSON.as_bytes()),
        "romeojuliet" => Some(ROMEO_AND_JULIET_JSON.as_bytes()),
        "imp" => Some(IMP_JSON.as_bytes()),
        "vampire" => Some(VAMPIRE_JSON.as_bytes()),
        "doric" => Some(DORIC_JSON.as_bytes()),
        "gobdip" => Some(GOBLIN_DIPLOMACY_JSON.as_bytes()),
        "hetty" => Some(HETTY_JSON.as_bytes()),
        "prince" => Some(PRINCE_JSON.as_bytes()),
        "hunt" => Some(HUNT_JSON.as_bytes()),
        "demon" => Some(DEMON_JSON.as_bytes()),
        "squire" => Some(SQUIRE_JSON.as_bytes()),
        "death" => Some(DEATH_JSON.as_bytes()),
        "desertrescue" => Some(DESERT_RESCUE_JSON.as_bytes()),
        "priestperil" => Some(PRIEST_PERIL_JSON.as_bytes()),
        "cog" => Some(CLOCK_TOWER_JSON.as_bytes()),
        "drunkmonk" => Some(MONKS_FRIEND_JSON.as_bytes()),
        "hazeelcult" => Some(HAZEEL_CULT_JSON.as_bytes()),
        "elena" => Some(PLAGUE_CITY_JSON.as_bytes()),
        "druid" => Some(DRUID_JSON.as_bytes()),
        "fluffs" => Some(FLUFFS_JSON.as_bytes()),
        "junglepotion" => Some(JUNGLE_POTION_JSON.as_bytes()),
        "seaslug" => Some(SEA_SLUG_JSON.as_bytes()),
        "totem" => Some(TRIBAL_TOTEM_JSON.as_bytes()),
        "priest" => Some(include_str!("../../paths/289/priest.json").as_bytes()),
        "fortress" => Some(include_str!("../../paths/289/fortress.json").as_bytes()),
        "haunted" => Some(include_str!("../../paths/289/haunted.json").as_bytes()),
        "fishingcompo" => Some(include_str!("../../paths/289/fishingcompo.json").as_bytes()),
        "elemental_workshop" => {
            Some(include_str!("../../paths/289/elemental_workshop.json").as_bytes())
        }
        "arthur" => Some(include_str!("../../paths/289/arthur.json").as_bytes()),
        "zanaris" => Some(include_str!("../../paths/289/zanaris.json").as_bytes()),
        "tree" => Some(include_str!("../../paths/289/tree.json").as_bytes()),
        "scorpcatcher" => Some(include_str!("../../paths/289/scorpcatcher.json").as_bytes()),
        "itgronigen" => Some(include_str!("../../paths/289/itgronigen.json").as_bytes()),
        "blackarmgang" => Some(include_str!("../../paths/289/blackarmgang.json").as_bytes()),
        "hero" => Some(include_str!("../../paths/289/hero.json").as_bytes()),
        "ikov" => Some(include_str!("../../paths/289/ikov.json").as_bytes()),
        "grail" => Some(include_str!("../../paths/289/grail.json").as_bytes()),
        "itwatchtower" => Some(include_str!("../../paths/289/itwatchtower.json").as_bytes()),
        "itexam" => Some(include_str!("../../paths/289/itexam.json").as_bytes()),
        "biohazard" => Some(include_str!("../../paths/289/biohazard.json").as_bytes()),
        "murder" => Some(include_str!("../../paths/289/murder.json").as_bytes()),
        "ball" => Some(include_str!("../../paths/289/ball.json").as_bytes()),
        "chompybird" => Some(include_str!("../../paths/289/chompybird.json").as_bytes()),
        "mcannon" => Some(include_str!("../../paths/289/mcannon.json").as_bytes()),
        "crest" => Some(include_str!("../../paths/289/crest.json").as_bytes()),
        "arena" => Some(include_str!("../../paths/289/arena.json").as_bytes()),
        "grandtree" => Some(include_str!("../../paths/289/grandtree.json").as_bytes()),
        "dragon" => Some(include_str!("../../paths/289/dragon.json").as_bytes()),
        "horror" => Some(include_str!("../../paths/289/horror.json").as_bytes()),
        "zombiequeen" => Some(include_str!("../../paths/289/zombiequeen.json").as_bytes()),
        "tbwt" => Some(include_str!("../../paths/289/tbwt.json").as_bytes()),
        "druidspirit" => Some(include_str!("../../paths/289/druidspirit.json").as_bytes()),
        "routequest" => Some(include_str!("../../paths/289/routequest.json").as_bytes()),
        "troll" => Some(include_str!("../../paths/289/troll.json").as_bytes()),
        "eadgar" => Some(include_str!("../../paths/289/eadgar.json").as_bytes()),
        "troll_love" => Some(include_str!("../../paths/289/troll_love.json").as_bytes()),
        "misc" => Some(include_str!("../../paths/289/misc.json").as_bytes()),
        "waterfall" => Some(include_str!("../../paths/289/waterfall.json").as_bytes()),
        "legends" => Some(include_str!("../../paths/289/legends.json").as_bytes()),
        "sheepherder" => Some(include_str!("../../paths/289/sheepherder.json").as_bytes()),
        "upass" => Some(include_str!("../../paths/289/upass.json").as_bytes()),
        "regicide" => Some(include_str!("../../paths/289/regicide.json").as_bytes()),
        "mortton" => Some(include_str!("../../paths/289/mortton.json").as_bytes()),
        "viking" => Some(include_str!("../../paths/289/viking.json").as_bytes()),
        "mm" => Some(include_str!("../../paths/289/mm.json").as_bytes()),
        _ => None,
    }
}

pub fn cook_bytes() -> &'static [u8] {
    COOK_JSON.as_bytes()
}

pub fn decode_cook() -> Result<PathDocument, CompileError> {
    serde_json::from_str(COOK_JSON).map_err(|_| CompileError::code("invalid-json"))
}
