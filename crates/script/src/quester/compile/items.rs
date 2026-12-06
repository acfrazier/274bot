//! Item and requirement compilation: bank item resolution, quest items,
//! eligibility requirements, and the protected-item roster.

use super::types::{
    CompileError, CompiledCarry, CompiledItemKind, CompiledQuestItem, CompiledRequirement,
};
use crate::native_bank::BankItem;
use crate::quester::path::{
    QuestItemDocument, QuestRequirementDocument, QuestRequirementKindDocument,
};
use api::game_data::SelectedGameData;
use api::selected::{FactKey, ItemAmount, QuestGate, RequirementKind, SkillMinimum};
use std::collections::HashMap;
use std::sync::Arc;

pub(in crate::quester) fn food_reserves(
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
