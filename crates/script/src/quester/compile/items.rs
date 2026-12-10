//! Item and requirement compilation: bank item resolution, quest items,
//! eligibility requirements, and the protected-item roster.

use super::types::{
    CompileError, CompiledCarry, CompiledItemKind, CompiledQuestItem, CompiledRequirement,
};
use crate::native_bank::BankItem;
use crate::quester::path::{
    PathRoleDocument, PredicateDocument, QuestHeaderDocument, QuestItemDocument,
    QuestRequirementDocument, QuestRequirementKindDocument, StepDocument,
};
use api::game_data::SelectedGameData;
use api::selected::{FactKey, ItemAmount, QuestGate, RequirementKind, SkillMinimum};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

pub(in crate::quester) fn food_reserves(
    header: &QuestHeaderDocument,
    role: &PathRoleDocument,
    items: &[CompiledQuestItem],
    selected: &SelectedGameData,
) -> Option<Arc<[crate::combat::FoodReserve]>> {
    let mut reserved: BTreeMap<i32, u32> = BTreeMap::new();
    for item in items {
        if item.kind == CompiledItemKind::MustHave && item.qty > 0 {
            bump_reserve(&mut reserved, item.id, item.qty);
        }
    }
    let consumables: HashSet<i32> = selected
        .consumption_facts()
        .iter()
        .map(|fact| fact.item.id)
        .collect();
    for item in items {
        if item.kind == CompiledItemKind::Acquirable
            && item.qty > 0
            && consumables.contains(&item.id)
        {
            bump_reserve(&mut reserved, item.id, item.qty);
        }
    }
    let mut add_consumable_alias = |alias: &str, qty: u32| {
        if let Some(row) = selected.item_by_alias(alias) {
            if consumables.contains(&row.id) {
                bump_reserve(&mut reserved, row.id, qty);
            }
        }
    };
    for step in header
        .acquire
        .values()
        .flat_map(|steps| steps.iter())
        .chain(role.prelude.iter())
        .chain(role.sequences.iter().flat_map(|seq| seq.steps.iter()))
    {
        scan_step_quest_consumables(step, &mut add_consumable_alias);
    }
    let reserves: Vec<_> = reserved
        .into_iter()
        .map(|(id, qty)| crate::combat::FoodReserve { id, qty })
        .collect();
    (!reserves.is_empty()).then(|| Arc::from(reserves))
}

fn bump_reserve(reserved: &mut BTreeMap<i32, u32>, id: i32, qty: u32) {
    let entry = reserved.entry(id).or_insert(0);
    *entry = (*entry).max(qty.max(1));
}

/// Collects consumable quest items referenced by step targets, ingredients, or
/// `has_item` predicates while excluding combat-food provisioning steps
/// (`buy` / `interact(loc)` with `item_count_at_least` and `bank.keep`).
fn scan_step_quest_consumables(step: &StepDocument, add: &mut impl FnMut(&str, u32)) {
    match step.kind.as_str() {
        "interact" => {
            if let Some(ground) = step
                .args
                .get("target")
                .and_then(|target| target.get("ground"))
                .and_then(serde_json::Value::as_str)
            {
                add(ground, 1);
            }
        }
        "use_on" => {
            if let Some(item) = step.args.get("item").and_then(serde_json::Value::as_str) {
                add(item, 1);
            }
            if let Some(item) = step
                .args
                .get("target")
                .and_then(|target| target.get("item"))
                .and_then(serde_json::Value::as_str)
            {
                add(item, 1);
            }
            if let Some(product) = step.args.get("product").and_then(serde_json::Value::as_str) {
                add(product, 1);
            }
        }
        "make" => {
            if let Some(product) = step.args.get("product").and_then(serde_json::Value::as_str) {
                add(product, 1);
            }
            if let Some(inputs) = step
                .args
                .get("inputs")
                .and_then(serde_json::Value::as_array)
            {
                for input in inputs {
                    if let Some(obj) = input.get("obj").and_then(serde_json::Value::as_str) {
                        let qty = input
                            .get("qty")
                            .and_then(serde_json::Value::as_u64)
                            .and_then(|value| u32::try_from(value).ok())
                            .unwrap_or(1);
                        add(obj, qty);
                    }
                }
            }
        }
        _ => {}
    }
    scan_predicate_has_item(&step.skip_if, add);
    scan_predicate_has_item(&step.settle, add);
}

fn scan_predicate_has_item(predicate: &PredicateDocument, add: &mut impl FnMut(&str, u32)) {
    match predicate {
        PredicateDocument::Fact { kind, args, .. } if kind == "has_item" => {
            if let Some(obj) = args.get("obj").and_then(serde_json::Value::as_str) {
                add(obj, 1);
            }
        }
        PredicateDocument::All(items) | PredicateDocument::Any(items) => {
            for item in items {
                scan_predicate_has_item(item, add);
            }
        }
        PredicateDocument::Not(inner) => scan_predicate_has_item(inner, add),
        PredicateDocument::Fact { .. } => {}
    }
}

pub(super) fn compile_requirement(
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

pub(super) fn push_unique_id(ids: &mut Vec<i32>, id: i32) {
    if !ids.contains(&id) {
        ids.push(id);
    }
}

pub(crate) fn protected_item_ids(
    selected: &SelectedGameData,
    path_tools: &[BankItem],
    loadouts: &crate::quester::loadouts::LoadoutOverlay,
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

pub(super) fn compile_quest_item(
    selected: &SelectedGameData,
    item: &QuestItemDocument,
) -> Result<CompiledQuestItem, CompileError> {
    let kind = match item.kind {
        crate::quester::path::QuestItemKindDocument::MustHave => CompiledItemKind::MustHave,
        crate::quester::path::QuestItemKindDocument::Acquirable => CompiledItemKind::Acquirable,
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

pub(super) fn resolve_bank_item(
    selected: &SelectedGameData,
    name: &str,
) -> Result<BankItem, CompileError> {
    resolve_bank_item_with_stackable(selected, name).map(|(item, _)| item)
}

pub(super) fn resolve_bank_item_with_stackable(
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
