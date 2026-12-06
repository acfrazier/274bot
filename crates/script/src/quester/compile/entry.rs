//! Compile entry points: the weak compile cache, the handler registry and
//! ABI set, and the cached and uncached compile functions.

use super::pipeline;
use super::recipes::RecipeInventoryPeak;
use super::steps::compile_steps;
use super::types::{
    CompileContext, CompileError, CompiledCarry, CompiledEligibility, CompiledGatherToolNeed,
    CompiledPath, CompiledQuestItem, CompiledSequence, CompiledStep, PairCompileContext,
    PredicateHandler, StepHandler,
};
use super::validation::{validate_cross_ids, validate_header, validate_nav_coverage};
use crate::local_state::OperatorLoadouts;
use crate::native_bank::BankItem;
use crate::quester::families;
use crate::quester::loadouts::LoadoutOverlay;
use crate::quester::path::{PathDocument, PathRoleDocument, ProgressDocument};
use api::game_data::SelectedGameData;
use api::gather_methods::GatherCatalog;
use api::named_banks::NamedBank;
use api::quest_facts::QuestCatalog;
use api::selected::FamilyPreparation;
use nav_planner::contract::{PackId, ZoneTableView};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

#[derive(Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    revision: u16,
    digest: [u8; 32],
    abi: u64,
    gang: Option<crate::quester::pair::Gang>,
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
    families::handlers()
        .iter()
        .chain(crate::quester::handlers::steps())
}
pub fn predicate_handlers() -> impl Iterator<Item = &'static PredicateHandler> {
    families::predicate_handlers()
        .iter()
        .chain(crate::quester::handlers::predicates())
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
    compile_path_for_gang(
        bytes,
        CompileSources {
            selected,
            quests,
            operator,
            zones,
        },
        worker,
        None,
    )
}

/// The shared inputs a Path compiles against: selected facts, the quest
/// catalog, the operator's loadout rows and the nav zone table.
pub struct CompileSources<'a> {
    pub selected: &'a SelectedGameData,
    pub quests: &'a QuestCatalog,
    pub operator: &'a OperatorLoadouts,
    pub zones: Option<ZoneTableView<'a>>,
}

/// Select an immutable gang role after the owned membership read.
pub fn compile_path_for_gang(
    bytes: &[u8],
    sources: CompileSources<'_>,
    worker: &mut FamilyPreparation,
    gang: Option<crate::quester::pair::Gang>,
) -> Result<Arc<CompiledPath>, CompileError> {
    let CompileSources {
        selected,
        quests,
        operator,
        zones,
    } = sources;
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

pub(in crate::quester) fn prepare_gathering(
    document: &PathDocument,
    selected: &SelectedGameData,
    worker: &mut FamilyPreparation,
) -> Result<Option<Arc<GatherCatalog>>, CompileError> {
    uses_gathering(document)
        .then(|| selected.prepare_gathering(worker))
        .transpose()
        .map_err(|_| CompileError::code("gathering-unavailable").with_path(document.id.clone()))
}

fn role_uses_gathering(role: &crate::quester::path::PathRoleDocument) -> bool {
    role.prelude
        .iter()
        .chain(role.sequences.iter().flat_map(|sequence| &sequence.steps))
        .chain(role.progress_reader.iter())
        .any(|step| step.kind == "gather")
}

fn header_uses_gathering(header: &crate::quester::path::QuestHeaderDocument) -> bool {
    header
        .acquire
        .values()
        .flatten()
        .any(|step| step.kind == "gather")
}

fn uses_gathering(document: &PathDocument) -> bool {
    document.roles.iter().any(role_uses_gathering)
        || document.quest.as_ref().is_some_and(header_uses_gathering)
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
    gang: Option<crate::quester::pair::Gang>,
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
    gang: crate::quester::pair::Gang,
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
    gang: crate::quester::pair::Gang,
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

pub(in crate::quester) struct CompileInputs<'a> {
    pub selected: &'a SelectedGameData,
    pub quests: &'a QuestCatalog,
    pub gathering: Option<Arc<GatherCatalog>>,
    pub gang: Option<crate::quester::pair::Gang>,
    pub operator: &'a OperatorLoadouts,
    pub zones: Option<ZoneTableView<'a>>,
}

/// Long-lived compiled header parts: recipe compilation borrows them and the
/// final provisioning assembly consumes them. Bundling keeps `compile_uncached`
/// within its local-variable budget.
pub(super) struct CompiledParts<'a> {
    pub selected: &'a SelectedGameData,
    pub quests: &'a QuestCatalog,
    pub gathering: Option<&'a Arc<GatherCatalog>>,
    pub compiled_progress: crate::quester::progress::CompiledProgress,
    pub areas: HashMap<String, Vec<[i32; 5]>>,
    pub bank: Option<NamedBank>,
    pub bank_required: bool,
    pub loadouts: LoadoutOverlay,
    pub items: Vec<CompiledQuestItem>,
    pub recipe_peaks: HashMap<String, RecipeInventoryPeak>,
    pub gather_tool_needs: Vec<CompiledGatherToolNeed>,
    pub tools: Vec<BankItem>,
    pub loadout_carry: HashMap<Arc<str>, Arc<[CompiledCarry]>>,
    pub coin_float: i32,
    pub coin: Option<CompiledCarry>,
    pub keep_ids: Arc<[i32]>,
    pub base_spillover_keep: Arc<[i32]>,
    pub eligibility: CompiledEligibility,
}

/// Step-compilation outputs plus the document data the final assembly reads
/// directly. Bundling keeps `compile_uncached` and the assembler within their
/// argument and local-variable budgets.
pub(super) struct CompileTail<'a> {
    pub document: &'a PathDocument,
    pub role: &'a PathRoleDocument,
    pub progress: &'a ProgressDocument,
    pub progress_reader: Option<Box<CompiledStep>>,
    pub warnings: Vec<Arc<str>>,
    pub prelude: Vec<CompiledStep>,
    pub sequences: Vec<CompiledSequence>,
    pub modal_close: crate::interact::ModalCloseCapability,
}

/// The recipe-and-step compilation outputs, bundled so `compile_uncached`
/// stays within its local-variable budget.
pub(super) struct StepPhase {
    pub recipes: HashMap<String, Arc<[families::CompiledAcquireStep]>>,
    pub progress_reader: Option<Box<CompiledStep>>,
    pub warnings: Vec<Arc<str>>,
    pub prelude: Vec<CompiledStep>,
    pub sequences: Vec<CompiledSequence>,
    pub modal_roots: Vec<i32>,
}

/// Compile every recipe, then the prelude and role sequences against them,
/// collecting the modal roots and plan warnings the final tail needs.
fn compile_steps_phase(
    document: &PathDocument,
    header: &crate::quester::path::QuestHeaderDocument,
    role: &PathRoleDocument,
    parts: &CompiledParts<'_>,
    digest: [u8; 32],
) -> Result<StepPhase, CompileError> {
    let empty_recipes = HashMap::new();
    let mut recipe_ctx = CompileContext {
        path: &document.id,
        kind: document.kind,
        progress: &parts.compiled_progress,
        pair: document.partner.as_ref().zip(role.role.as_ref()).map(
            |(declaration, selected_role)| PairCompileContext {
                declaration,
                role: selected_role,
                digest,
            },
        ),
        selected: parts.selected,
        quests: parts.quests,
        gathering: parts.gathering,
        areas: &parts.areas,
        recipes: &empty_recipes,
        bank: parts.bank,
        bank_required: parts.bank_required,
        loadouts: &parts.loadouts,
        loadout_carry: &parts.loadout_carry,
        keep_ids: &parts.keep_ids,
    };
    let recipes = pipeline::compile_all_recipes(document, header, &recipe_ctx)?;
    recipe_ctx.recipes = &recipes;
    let progress_reader = role
        .progress_reader
        .as_ref()
        .map(|reader| pipeline::compile_progress_reader(reader, &recipe_ctx, document))
        .transpose()?;
    let mut warnings: Vec<Arc<str>> = Vec::new();
    if role.prelude.len() > 4 {
        warnings.push(Arc::from("prelude-size"));
    }
    let prelude = compile_steps(&role.prelude, &recipe_ctx, document, true)?;
    pipeline::collect_global_step_ids(document, header, role)?;
    let sequences = pipeline::compile_role_sequences(document, role, header, &recipe_ctx)?;
    let modal_roots =
        pipeline::collect_modal_roots(&recipes, &prelude, &sequences, progress_reader.as_deref());
    pipeline::collect_plan_warnings(&recipes, &prelude, &sequences, &mut warnings);
    Ok(StepPhase {
        recipes,
        progress_reader,
        warnings,
        prelude,
        sequences,
        modal_roots,
    })
}

/// Run the schema, header, nav and cross-id gates, then select the role the
/// rest of the compile works against.
fn validate_and_select<'a>(
    document: &'a PathDocument,
    gang: Option<crate::quester::pair::Gang>,
    zones: Option<ZoneTableView<'_>>,
    selected: &'a SelectedGameData,
) -> Result<
    (
        &'a crate::quester::path::QuestHeaderDocument,
        &'a PathRoleDocument,
    ),
    CompileError,
> {
    if document.schema != crate::quester::path::PATH_SCHEMA {
        return Err(CompileError::code("unsupported-schema").with_path(document.id.clone()));
    }
    let header = document
        .quest
        .as_ref()
        .ok_or_else(|| CompileError::code("missing-quest-header").with_path(document.id.clone()))?;
    validate_header(header, selected).map_err(|err| err.with_path(document.id.clone()))?;
    validate_nav_coverage(document).map_err(|err| err.with_path(document.id.clone()))?;
    let role = pipeline::select_role(document, gang)?;
    validate_cross_ids(document, header, role, zones)?;
    if document.kind == crate::quester::path::PathKind::Miniquest && role.progress_reader.is_none()
    {
        return Err(CompileError::code("missing-miniquest-reader").with_path(document.id.clone()));
    }
    Ok((header, role))
}

pub(in crate::quester) fn compile_uncached(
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
    let (header, role) = validate_and_select(document, gang, zones, selected)?;
    let (parts, progress) = pipeline::build_header_parts(
        document,
        role,
        selected,
        quests,
        gathering.as_ref(),
        operator,
    )?;
    let phase = compile_steps_phase(document, header, role, &parts, digest)?;
    let tail = CompileTail {
        document,
        role,
        progress,
        progress_reader: phase.progress_reader,
        warnings: phase.warnings,
        prelude: phase.prelude,
        sequences: phase.sequences,
        modal_close: crate::interact::ModalCloseCapability::from_path_roots(phase.modal_roots),
    };
    pipeline::assemble_compiled_path(parts, tail, phase.recipes, zones, digest)
}
