//! Stage helpers for `compile_uncached`: each helper compiles one document
//! part into the value the final assembly consumes, in the order the compiler
//! reads them.

use super::items::{
    compile_quest_item, push_unique_id, resolve_bank_item, resolve_bank_item_with_stackable,
};
use super::recipes::{recipe_inventory_peak, RecipeInventoryPeak};
use super::types::{CompileError, CompiledCarry, CompiledQuestItem};
use crate::quester::families;
use crate::quester::loadouts::LoadoutOverlay;
use crate::quester::path::{
    PathDocument, PathRoleDocument, ProgressDocument, QuestHeaderDocument, SequenceDocument,
};
use api::game_data::SelectedGameData;
use api::gather_methods::GatherCatalog;
use api::named_banks::NamedBank;
use api::quest_facts::QuestCatalog;
use std::collections::HashMap;
use std::sync::Arc;

/// Select the one role this compile binds: the partner declaration's role for
/// `gang`, or the solo role.
pub(super) fn select_role(
    document: &PathDocument,
    gang: Option<crate::quester::pair::Gang>,
) -> Result<&PathRoleDocument, CompileError> {
    if let Some(declaration) = &document.partner {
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
            .ok_or_else(|| CompileError::code("missing-partner-role"))
    } else {
        if document.roles.len() != 1 {
            return Err(CompileError::code("invalid-solo-roles").with_path(document.id.clone()));
        }
        Ok(&document.roles[0])
    }
}

/// The authored progress program and its one-time compilation.
pub(super) fn compile_progress_program<'a>(
    document: &PathDocument,
    role: &'a PathRoleDocument,
    quests: &QuestCatalog,
) -> Result<
    (
        &'a ProgressDocument,
        crate::quester::progress::CompiledProgress,
    ),
    CompileError,
> {
    let progress = role
        .progress
        .as_ref()
        .ok_or_else(|| CompileError::code("missing-progress").with_path(document.id.clone()))?;
    let compiled = crate::quester::progress::compile_progress(document, role, progress, quests)
        .map_err(|err| err.with_path(document.id.clone()))?;
    Ok((progress, compiled))
}

pub(super) fn compile_areas(header: &QuestHeaderDocument) -> HashMap<String, Vec<[i32; 5]>> {
    let mut areas = HashMap::new();
    for (name, area) in &header.areas {
        areas.insert(name.clone(), area.boxes.clone());
    }
    areas
}

pub(super) fn compile_bank(header: &QuestHeaderDocument) -> (Option<NamedBank>, bool) {
    match &header.bank {
        crate::quester::path::QuestBankDocument::Nearest(_) => (None, false),
        crate::quester::path::QuestBankDocument::Tile { tile, required, .. } => (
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
    }
}

// Path headers use config aliases; the shared Loadouts consumer uses
// display names. Resolve each kit row once, without an intermediate copy.
fn loadout_item_name<'a>(
    selected: &'a SelectedGameData,
    alias: &str,
) -> Result<&'a str, CompileError> {
    let item = selected
        .item_by_alias(alias)
        .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))?;
    if item.is_certificate() {
        return Err(CompileError::code("certificate-loadout-item"));
    }
    item.name
        .as_deref()
        .ok_or_else(|| CompileError::code("unresolved-obj-name"))
}

fn compile_loadout_row(
    document: &PathDocument,
    selected: &SelectedGameData,
    name: &str,
    row: &crate::quester::path::QuestLoadoutDocument,
) -> Result<api::loadout::Loadout, CompileError> {
    let mut out = api::loadout::Loadout::new(format!("{}/{name}", document.id.0));
    for (slot, item) in &row.worn {
        if !api::loadout::is_worn_slot(slot) {
            return Err(CompileError::code("invalid-worn-slot"));
        }
        out = out.with_slot(slot, loadout_item_name(selected, item)?);
    }
    for carry in &row.carry {
        let item = loadout_item_name(selected, &carry.item)?;
        if carry.qty == 0 {
            return Err(CompileError::code("invalid-quantity"));
        }
        out = out.with_carry(item, carry.qty);
    }
    Ok(out)
}

pub(super) fn compile_header_loadouts(
    document: &PathDocument,
    header: &QuestHeaderDocument,
    selected: &SelectedGameData,
    operator: &crate::local_state::OperatorLoadouts,
) -> Result<LoadoutOverlay, CompileError> {
    let compiled_loadouts: Vec<_> = header
        .loadouts
        .iter()
        .map(|(name, row)| compile_loadout_row(document, selected, name, row))
        .collect::<Result<Vec<_>, CompileError>>()
        .map_err(|error| error.with_path(document.id.clone()))?;
    Ok(LoadoutOverlay::new(
        operator.shared(),
        Arc::from(compiled_loadouts),
    ))
}

pub(super) fn compile_items(
    document: &PathDocument,
    header: &QuestHeaderDocument,
    role: &PathRoleDocument,
    selected: &SelectedGameData,
) -> Result<Vec<CompiledQuestItem>, CompileError> {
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
    Ok(compiled_items)
}

pub(super) fn compile_recipe_peaks(
    document: &PathDocument,
    header: &QuestHeaderDocument,
    selected: &SelectedGameData,
    compiled_items: &[CompiledQuestItem],
) -> Result<HashMap<String, RecipeInventoryPeak>, CompileError> {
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
    Ok(recipe_peaks)
}

pub(super) fn compile_gather_tool_needs(
    header: &QuestHeaderDocument,
    role: &PathRoleDocument,
    gathering: Option<&Arc<GatherCatalog>>,
    selected: &SelectedGameData,
) -> Result<Vec<super::types::CompiledGatherToolNeed>, CompileError> {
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
            let catalog = gathering.ok_or_else(|| CompileError::code("gathering-unavailable"))?;
            gather_tool_needs.push(families::gather::provisioning_tool_need(
                &step.args,
                Arc::clone(catalog),
                selected,
            )?);
        }
    }
    Ok(gather_tool_needs)
}

pub(super) fn compile_tools(
    header: &QuestHeaderDocument,
    selected: &SelectedGameData,
    gather_tool_needs: &[super::types::CompiledGatherToolNeed],
) -> Result<Vec<crate::native_bank::BankItem>, CompileError> {
    let mut tools = Vec::with_capacity(header.tools.len());
    for tool in &header.tools {
        let alias = tool
            .strip_prefix("obj:")
            .ok_or_else(|| CompileError::code("invalid-tool"))?;
        tools.push(resolve_bank_item(selected, alias)?);
    }
    for need in gather_tool_needs {
        for item in need.tools.iter() {
            if !tools
                .iter()
                .any(|known: &crate::native_bank::BankItem| known.id == item.id)
            {
                tools.push(item.clone());
            }
        }
    }
    Ok(tools)
}

struct CarrySink<'a> {
    selected: &'a SelectedGameData,
    carry: &'a mut Vec<CompiledCarry>,
    carry_row_count: &'a mut usize,
}

impl CarrySink<'_> {
    fn add(&mut self, key: &str, qty: u32) -> Result<(), CompileError> {
        let (item, stackable) = resolve_bank_item_with_stackable(self.selected, key)?;
        let qty = i32::try_from(qty).map_err(|_| CompileError::code("invalid-quantity"))?;
        if *self.carry_row_count >= u64::BITS as usize {
            return Err(CompileError::code("too-many-carry-rows"));
        }
        let latch_index = *self.carry_row_count as u8;
        *self.carry_row_count += 1;
        self.carry.push(CompiledCarry {
            item,
            qty,
            stackable,
            latch_index,
        });
        Ok(())
    }
}

pub(super) fn compile_loadout_carry(
    document: &PathDocument,
    header: &QuestHeaderDocument,
    selected: &SelectedGameData,
    loadouts: &LoadoutOverlay,
) -> Result<HashMap<Arc<str>, Arc<[CompiledCarry]>>, CompileError> {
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
        {
            let mut sink = CarrySink {
                selected,
                carry: &mut carry,
                carry_row_count: &mut carry_row_count,
            };
            if operator_override {
                for entry in &row.carry {
                    sink.add(&entry.item, entry.qty)?;
                }
            } else {
                // Shared Loadouts rows use display names, but native consumers
                // retain authored aliases: different objects can share a name.
                for entry in &authored.carry {
                    sink.add(&entry.item, entry.qty)?;
                }
            }
        }
        loadout_carry.insert(Arc::from(qualified), Arc::from(carry));
    }
    Ok(loadout_carry)
}

pub(super) fn compile_coin(
    header: &QuestHeaderDocument,
    selected: &SelectedGameData,
) -> Result<(i32, Option<CompiledCarry>), CompileError> {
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
    Ok((coin_float, coin))
}

pub(super) fn base_spillover_keep(
    keep_ids: &[i32],
    compiled_items: &[CompiledQuestItem],
    recipe_peaks: &HashMap<String, RecipeInventoryPeak>,
    coin: Option<&CompiledCarry>,
) -> Vec<i32> {
    let mut ids = keep_ids.to_vec();
    for item in compiled_items.iter() {
        push_unique_id(&mut ids, item.id);
    }
    for (peak_items, consumed_ids) in recipe_peaks.values() {
        for item in peak_items.iter() {
            push_unique_id(&mut ids, item.item.id);
        }
        for id in consumed_ids.iter().copied() {
            push_unique_id(&mut ids, id);
        }
    }
    if let Some(coin) = coin {
        push_unique_id(&mut ids, coin.item.id);
    }
    ids
}

pub(super) fn duplicate_step_error(
    document: &PathDocument,
    step: &crate::quester::path::StepDocument,
) -> CompileError {
    CompileError {
        path: document.id.clone(),
        role: None,
        step: Some(step.id.clone()),
        code: Arc::from("duplicate-step"),
        detail: None,
        source: None,
    }
}

pub(super) fn collect_global_step_ids(
    document: &PathDocument,
    header: &QuestHeaderDocument,
    role: &PathRoleDocument,
) -> Result<(), CompileError> {
    let mut global_ids = std::collections::HashSet::new();
    for step in header.acquire.values().flatten() {
        if !global_ids.insert(step.id.0.clone()) {
            return Err(duplicate_step_error(document, step));
        }
    }
    for step in role
        .prelude
        .iter()
        .chain(role.sequences.iter().flat_map(|s| s.steps.iter()))
        .chain(role.progress_reader.iter())
    {
        if !global_ids.insert(step.id.0.clone()) {
            return Err(duplicate_step_error(document, step));
        }
    }
    Ok(())
}

pub(super) fn compile_eligibility(
    document: &PathDocument,
    header: &QuestHeaderDocument,
    selected: &SelectedGameData,
    compiled_items: &[CompiledQuestItem],
) -> Result<super::types::CompiledEligibility, CompileError> {
    let requirements = header
        .requirements
        .iter()
        .map(|requirement| super::items::compile_requirement(selected, requirement))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.with_path(document.id.clone()))?;
    Ok(super::types::CompiledEligibility {
        members: header.members,
        requirements: Arc::from(requirements),
        items: Arc::from(compiled_items.to_vec()),
    })
}

fn compile_one_sequence(
    document: &PathDocument,
    sequence: &SequenceDocument,
    header: &QuestHeaderDocument,
    recipe_ctx: &super::types::CompileContext<'_>,
) -> Result<super::types::CompiledSequence, CompileError> {
    if sequence.steps.is_empty() && !sequence.terminal {
        return Err(CompileError::code("empty-nonterminal").with_path(document.id.clone()));
    }
    let steps = super::steps::compile_steps(&sequence.steps, recipe_ctx, document, true)?;
    if sequence.order == crate::quester::path::SequenceOrder::Nearest
        && steps.iter().any(|step| step.plan.anchor().is_none())
    {
        return Err(
            CompileError::code("nearest-step-missing-anchor").with_path(document.id.clone())
        );
    }
    Ok(super::types::CompiledSequence {
        stage: sequence.stage.clone(),
        terminal: sequence.terminal,
        order: sequence.order,
        cross: sequence
            .cross
            .iter()
            .map(|zone| Arc::<str>::from(zone.id.as_str()))
            .collect::<Vec<_>>()
            .into(),
        trace_units: super::recipes::sequence_trace_units(&sequence.steps, &header.acquire),
        steps,
    })
}

pub(super) fn compile_role_sequences(
    document: &PathDocument,
    role: &PathRoleDocument,
    header: &QuestHeaderDocument,
    recipe_ctx: &super::types::CompileContext<'_>,
) -> Result<Vec<super::types::CompiledSequence>, CompileError> {
    let mut sequences = Vec::new();
    let mut seen_stages = std::collections::HashSet::new();
    for sequence in &role.sequences {
        if !seen_stages.insert(sequence.stage.0.clone()) {
            return Err(CompileError::code("duplicate-stage").with_path(document.id.clone()));
        }
        sequences.push(compile_one_sequence(
            document, sequence, header, recipe_ctx,
        )?);
    }
    Ok(sequences)
}

pub(super) fn collect_modal_roots(
    recipes: &HashMap<String, Arc<[families::CompiledAcquireStep]>>,
    prelude: &[super::types::CompiledStep],
    sequences: &[super::types::CompiledSequence],
    progress_reader: Option<&super::types::CompiledStep>,
) -> Vec<i32> {
    let mut modal_roots = Vec::new();
    for plan in recipes
        .values()
        .flat_map(|steps| steps.iter())
        .map(|step| &step.plan)
        .chain(prelude.iter().map(|step| &step.plan))
        .chain(
            sequences
                .iter()
                .flat_map(|sequence| sequence.steps.iter())
                .map(|step| &step.plan),
        )
        .chain(progress_reader.iter().map(|step| &step.plan))
    {
        plan.append_modal_roots(&mut modal_roots);
    }
    modal_roots.sort_unstable();
    modal_roots.dedup();
    modal_roots
}

pub(super) fn collect_plan_warnings(
    recipes: &HashMap<String, Arc<[families::CompiledAcquireStep]>>,
    prelude: &[super::types::CompiledStep],
    sequences: &[super::types::CompiledSequence],
    warnings: &mut Vec<Arc<str>>,
) {
    for plan in recipes
        .values()
        .flat_map(|steps| steps.iter())
        .map(|step| &step.plan)
        .chain(prelude.iter().map(|step| &step.plan))
        .chain(
            sequences
                .iter()
                .flat_map(|seq| seq.steps.iter())
                .map(|step| &step.plan),
        )
    {
        if let Some(warning) = plan.compile_warning() {
            if !warnings.iter().any(|existing| existing.as_ref() == warning) {
                warnings.push(Arc::from(warning));
            }
        }
    }
}

pub(super) fn compile_provisioning_recipes(
    recipes: HashMap<String, Arc<[families::CompiledAcquireStep]>>,
    recipe_peaks: &mut HashMap<String, RecipeInventoryPeak>,
) -> Result<HashMap<Arc<str>, super::types::CompiledAcquireRecipe>, CompileError> {
    recipes
        .into_iter()
        .map(|(name, steps)| {
            let (peak_items, consumed_ids) = recipe_peaks
                .remove(&name)
                .expect("compiled recipe peak came from the validated header");
            Ok((
                Arc::from(name.as_str()),
                super::types::CompiledAcquireRecipe {
                    steps,
                    peak_items,
                    consumed_ids,
                },
            ))
        })
        .collect::<Result<_, CompileError>>()
}

/// Compile every acquisition recipe against `recipe_ctx`, returning the recipe
/// table the step phase and provisioning assembly both consume.
pub(super) fn compile_all_recipes(
    document: &PathDocument,
    header: &QuestHeaderDocument,
    recipe_ctx: &super::types::CompileContext<'_>,
) -> Result<HashMap<String, Arc<[families::CompiledAcquireStep]>>, CompileError> {
    let mut recipes: HashMap<String, Arc<[families::CompiledAcquireStep]>> =
        HashMap::with_capacity(header.acquire.len());
    let mut bindings: HashMap<&str, super::recipes::RecipeBinding> =
        HashMap::with_capacity(header.acquire.len());
    let mut active: Vec<&str> = Vec::with_capacity(
        header
            .acquire
            .len()
            .min(super::recipes::MAX_RECIPE_NESTING_DEPTH),
    );
    for name in header.acquire.keys() {
        super::recipes::compile_recipe(
            name,
            document,
            recipe_ctx,
            &mut recipes,
            &mut bindings,
            &mut active,
        )?;
    }
    Ok(recipes)
}

/// Compile the role's single authored progress reader into its boxed step.
pub(super) fn compile_progress_reader(
    reader: &crate::quester::path::StepDocument,
    recipe_ctx: &super::types::CompileContext<'_>,
    document: &PathDocument,
) -> Result<Box<super::types::CompiledStep>, CompileError> {
    let mut steps =
        super::steps::compile_steps(std::slice::from_ref(reader), recipe_ctx, document, false)?;
    Ok(Box::new(steps.remove(0)))
}

/// Build the long-lived header parts: compile the progress program and every
/// header-derived set, bundling them for recipe compilation and final assembly.
pub(super) fn build_header_parts<'a>(
    document: &'a PathDocument,
    role: &'a PathRoleDocument,
    selected: &'a SelectedGameData,
    quests: &'a QuestCatalog,
    gathering: Option<&'a Arc<GatherCatalog>>,
    operator: &crate::local_state::OperatorLoadouts,
) -> Result<(super::entry::CompiledParts<'a>, &'a ProgressDocument), CompileError> {
    let header = document
        .quest
        .as_ref()
        .expect("quest header validated before parts construction");
    let (progress, compiled_progress) = compile_progress_program(document, role, quests)?;
    let (bank, bank_required) = compile_bank(header);
    let loadouts = compile_header_loadouts(document, header, selected, operator)?;
    let items = compile_items(document, header, role, selected)?;
    let recipe_peaks = compile_recipe_peaks(document, header, selected, &items)?;
    let gather_tool_needs = compile_gather_tool_needs(header, role, gathering, selected)?;
    let tools = compile_tools(header, selected, &gather_tool_needs)?;
    let loadout_carry = compile_loadout_carry(document, header, selected, &loadouts)?;
    let (coin_float, coin) = compile_coin(header, selected)?;
    let keep_ids = super::items::protected_item_ids(selected, &tools, &loadouts, &loadout_carry);
    let base_spillover_keep = Arc::from(base_spillover_keep(
        &keep_ids,
        &items,
        &recipe_peaks,
        coin.as_ref(),
    ));
    let eligibility = compile_eligibility(document, header, selected, &items)?;
    Ok((
        super::entry::CompiledParts {
            selected,
            quests,
            gathering,
            compiled_progress,
            areas: compile_areas(header),
            bank,
            bank_required,
            loadouts,
            items,
            recipe_peaks,
            gather_tool_needs,
            tools,
            loadout_carry,
            coin_float,
            coin,
            keep_ids: Arc::from(keep_ids),
            base_spillover_keep,
            eligibility,
        },
        progress,
    ))
}

/// Rebuild the compile context the managed-item and survival passes read from.
fn step_assembly_context<'a>(
    document: &'a PathDocument,
    role: &'a PathRoleDocument,
    parts: &'a super::entry::CompiledParts<'_>,
    recipes: &'a HashMap<String, Arc<[families::CompiledAcquireStep]>>,
    digest: [u8; 32],
) -> super::types::CompileContext<'a> {
    super::types::CompileContext {
        path: &document.id,
        kind: document.kind,
        progress: &parts.compiled_progress,
        pair: document.partner.as_ref().zip(role.role.as_ref()).map(
            |(declaration, selected_role)| super::types::PairCompileContext {
                declaration,
                role: selected_role,
                digest,
            },
        ),
        selected: parts.selected,
        quests: parts.quests,
        gathering: parts.gathering,
        areas: &parts.areas,
        recipes,
        bank: parts.bank,
        bank_required: parts.bank_required,
        loadouts: &parts.loadouts,
        loadout_carry: &parts.loadout_carry,
        keep_ids: &parts.keep_ids,
    }
}

/// Assemble the managed-item and survival sets, then build the final
/// [`CompiledProvisioning`] and [`CompiledPath`] from the compiled parts, the
/// step tail, and the recipe table.
pub(super) fn assemble_compiled_path(
    mut parts: super::entry::CompiledParts<'_>,
    tail: super::entry::CompileTail<'_>,
    recipes: HashMap<String, Arc<[families::CompiledAcquireStep]>>,
    zones: Option<nav_planner::contract::ZoneTableView<'_>>,
    digest: [u8; 32],
) -> Result<super::types::CompiledPath, CompileError> {
    let document = tail.document;
    let role = tail.role;
    let header = document
        .quest
        .as_ref()
        .expect("quest header validated before assembly");
    let context = step_assembly_context(document, role, &parts, &recipes, digest);
    let (managed_items, carried_items) =
        super::inventory::compile_managed_items(header, role, &context)
            .map_err(|error| error.with_path(document.id.clone()))?;
    let survival = crate::quester::survival::CompiledSurvival::compile(
        &tail.sequences,
        role,
        header,
        &context,
        zones,
        &tail.prelude,
    )?;
    let provisioning_recipes = compile_provisioning_recipes(recipes, &mut parts.recipe_peaks)?;
    let food_reserves = super::items::food_reserves(&parts.items);
    let provisioning = super::types::CompiledProvisioning {
        path: document.id.clone(),
        owns_inventory: header.owns_inventory,
        bank: parts.bank,
        bank_required: parts.bank_required,
        items: Arc::from(parts.items),
        stages: tail
            .sequences
            .iter()
            .map(|sequence| sequence.stage.clone())
            .collect(),
        tools: Arc::from(parts.tools),
        gather_tool_needs: Arc::from(parts.gather_tool_needs),
        managed_items,
        carried_items,
        food_reserves,
        keep_ids: parts.keep_ids,
        coin_float: parts.coin_float,
        coin: parts.coin,
        loadout_carry: parts.loadout_carry,
        base_spillover_keep: parts.base_spillover_keep,
        recipes: provisioning_recipes,
        survival,
    };
    Ok(super::types::CompiledPath {
        id: document.id.clone(),
        role: role.role.clone(),
        kind: document.kind,
        partner: document.partner.clone(),
        prereq: document.prereq.options(),
        modal_close: tail.modal_close,
        display_name: Arc::from(document.display_name.as_str()),
        tested_stats: document.tested_stats.as_deref().map(Arc::from),
        digest,
        colour_not_started: tail.progress.colour.not_started.clone(),
        colour_complete: tail.progress.colour.complete.clone(),
        colour_in_progress: tail.progress.colour.in_progress.clone(),
        progress: parts.compiled_progress,
        progress_reader: tail.progress_reader,
        eligibility: parts.eligibility,
        provisioning,
        prelude: tail.prelude,
        sequences: tail.sequences,
        warnings: tail.warnings,
    })
}
