//! Strict post-parse semantic validation for Quester v2 documents.
//!
//! Catches typos in item aliases/names, worn-slot IDs, and skill names at load
//! and test time instead of silently dropping locked gear or skip checks.

use super::schema::{
    resolve_item_id, slot_from_id, QuestDoc, QuestStep, SkipCondition, TargetKind,
};
use api::game_data::SelectedGameData;
use std::collections::BTreeMap;

const VALID_SKILLS: &[&str] = &[
    "attack",
    "defence",
    "defense",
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
    "runecrafting",
];

const VALID_CUSTOM_HANDLERS: &[&str] = &["upass_grid", "combination_lock", "mm_puzzle"];

impl QuestDoc {
    /// Validate every item alias/name, worn slot ID, and skill name against `data`.
    pub fn validate(&self, data: &SelectedGameData) -> Result<(), Vec<String>> {
        let mut errs = Vec::new();
        for skill in &self.skills {
            let norm = skill.skill.trim().to_ascii_lowercase();
            if !VALID_SKILLS.contains(&norm.as_str()) {
                errs.push(format!("{}: unknown skill `{}`", self.id, skill.skill));
            }
        }
        for item in &self.items {
            check_item(data, &item.item, &format!("{}.items", self.id), &mut errs);
        }
        for item in &self.must_keep {
            check_item(data, item, &format!("{}.must_keep", self.id), &mut errs);
        }
        if let Some(gear) = self.gear.as_ref() {
            check_slots(
                data,
                &gear.locked_slots,
                &gear.forbid_slots,
                &format!("{}.gear", self.id),
                &mut errs,
            );
        }
        for (si, seq) in self.sequences.iter().enumerate() {
            for (ti, step) in seq.steps.iter().enumerate() {
                let ctx = format!("{}.seq[{si}].step[{ti}]", self.id);
                validate_step(data, step, &ctx, &mut errs);
            }
        }
        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs)
        }
    }
}

fn validate_step(data: &SelectedGameData, step: &QuestStep, ctx: &str, errs: &mut Vec<String>) {
    if let Some(skip) = step.skip_if() {
        validate_skip(data, skip, ctx, errs);
    }
    match step {
        QuestStep::Acquire { item, .. } => check_item(data, item, ctx, errs),
        QuestStep::Interact {
            target_kind,
            name,
            until_item,
            ..
        } => check_interact_step(
            data,
            *target_kind,
            name.as_deref(),
            until_item.as_deref(),
            ctx,
            errs,
        ),
        QuestStep::Use {
            item,
            target_kind,
            target,
            target_id,
            ..
        } => {
            check_item(data, item, ctx, errs);
            check_use_target(data, *target_kind, target.as_deref(), *target_id, ctx, errs);
        }
        QuestStep::Equip {
            locked_slots,
            forbid_slots,
            ..
        } => check_slots(data, locked_slots, forbid_slots, ctx, errs),
        QuestStep::Combat { npc, loot, .. } => {
            check_opt_npc(data, npc.as_deref(), ctx, errs);
            check_opt_item(data, loot.as_deref(), ctx, errs);
        }
        QuestStep::Talk { npc, .. } => check_opt_npc(data, npc.as_deref(), ctx, errs),
        QuestStep::Custom { handler, .. } => {
            if !VALID_CUSTOM_HANDLERS.contains(&handler.as_str()) {
                errs.push(format!("{ctx}: unknown custom handler `{handler}`"));
            }
        }
        QuestStep::Walk { .. } | QuestStep::Widget { .. } | QuestStep::Wait { .. } => {}
    }
}

fn check_interact_step(
    data: &SelectedGameData,
    target_kind: TargetKind,
    name: Option<&str>,
    until_item: Option<&str>,
    ctx: &str,
    errs: &mut Vec<String>,
) {
    if target_kind == TargetKind::Npc {
        check_opt_npc(data, name, ctx, errs);
    }
    check_opt_item(data, until_item, ctx, errs);
}

fn check_opt_item(data: &SelectedGameData, raw: Option<&str>, ctx: &str, errs: &mut Vec<String>) {
    if let Some(item) = raw {
        check_item(data, item, ctx, errs);
    }
}

fn check_opt_npc(data: &SelectedGameData, raw: Option<&str>, ctx: &str, errs: &mut Vec<String>) {
    if let Some(name) = raw {
        check_npc(data, name, ctx, errs);
    }
}

fn check_use_target(
    data: &SelectedGameData,
    target_kind: TargetKind,
    target: Option<&str>,
    target_id: Option<i32>,
    ctx: &str,
    errs: &mut Vec<String>,
) {
    if target_kind == TargetKind::Item && target_id.is_none() {
        if let Some(t) = target {
            check_item(data, t, ctx, errs);
        }
    } else if target_kind == TargetKind::Npc {
        if let Some(t) = target {
            check_npc(data, t, ctx, errs);
        }
    }
}

fn check_npc(data: &SelectedGameData, raw: &str, ctx: &str, errs: &mut Vec<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let Some(facts) = data.npc_names() else {
        return;
    };
    let mut found = false;
    for row in &facts.rows {
        if row
            .display
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(trimmed))
        {
            found = true;
            break;
        }
    }
    if !found {
        errs.push(format!("{ctx}: unknown rev-289 NPC display name `{raw}`"));
    }
}

fn validate_skip(data: &SelectedGameData, skip: &SkipCondition, ctx: &str, errs: &mut Vec<String>) {
    if let Some(item) = skip.has_item.as_deref() {
        check_item(data, item, &format!("{ctx}.skip_if.has_item"), errs);
    }
    if let Some(item) = skip.lacks_item.as_deref() {
        check_item(data, item, &format!("{ctx}.skip_if.lacks_item"), errs);
    }
    if let Some(item) = skip.worn_item.as_deref() {
        check_item(data, item, &format!("{ctx}.skip_if.worn_item"), errs);
    }
    for sub in &skip.any {
        validate_skip(data, sub, &format!("{ctx}.skip_if.any"), errs);
    }
}

fn check_item(data: &SelectedGameData, raw: &str, ctx: &str, errs: &mut Vec<String>) {
    if resolve_item_id(data, raw).is_none() {
        errs.push(format!("{ctx}: unknown item `{raw}`"));
    }
}

fn check_slots(
    data: &SelectedGameData,
    locked: &BTreeMap<String, String>,
    forbid: &[String],
    ctx: &str,
    errs: &mut Vec<String>,
) {
    for (slot, item) in locked {
        if slot_from_id(slot).is_none() {
            errs.push(format!("{ctx}: unknown worn slot `{slot}`"));
        }
        check_item(data, item, &format!("{ctx}.locked_slots[{slot}]"), errs);
    }
    for slot in forbid {
        if slot_from_id(slot).is_none() {
            errs.push(format!("{ctx}: unknown forbid slot `{slot}`"));
        }
    }
}
