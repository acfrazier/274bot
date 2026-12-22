//! Strict post-parse semantic validation for Quester documents.
//!
//! Catches typos in item aliases/names, loc/NPC names and ops, tile levels,
//! worn-slot IDs, and skill names at load and test time.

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

const VALID_CUSTOM_HANDLERS: &[&str] = &[
    "upass_grid",
    "combination_lock",
    "mm_puzzle",
    "mm_jail_escape",
    "mm_temple_trapdoor",
    "mm_temple_exit",
    "mm_wait_aunt",
    "mortton_temple_repair",
    "death_harold_dice",
    "digsite_pan",
    "digsite_dig",
    "ikov_ice_arrows",
    "misc_approval",
    "ball_garden_stealth",
    "sheep_herd",
    "viking_draugen",
    "hauntedmine_points",
    "hauntedmine_cart_wait",
    "hauntedmine_boss",
    "horror_mother",
    "regicide_still",
];

impl QuestDoc {
    /// Validate every item, loc, NPC, action, tile level, worn slot, and skill against `data`.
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
        for (name, steps) in &self.macros {
            for (ti, step) in steps.iter().enumerate() {
                let ctx = format!("{}.macros[{name}].step[{ti}]", self.id);
                validate_step(data, step, &self.macros, &ctx, &mut errs);
            }
        }
        for (si, seq) in self.sequences.iter().enumerate() {
            for (ti, step) in seq.steps.iter().enumerate() {
                let ctx = format!("{}.seq[{si}].step[{ti}]", self.id);
                validate_step(data, step, &self.macros, &ctx, &mut errs);
            }
        }
        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs)
        }
    }
}

fn validate_step(
    data: &SelectedGameData,
    step: &QuestStep,
    macros: &BTreeMap<String, Vec<QuestStep>>,
    ctx: &str,
    errs: &mut Vec<String>,
) {
    if let Some(skip) = step.skip_if() {
        validate_skip(data, skip, ctx, errs);
    }
    match step {
        QuestStep::Acquire { item, comment, .. } => {
            check_acquire_step(data, item, comment.as_deref(), ctx, errs);
        }
        QuestStep::Interact {
            target_kind,
            name,
            id,
            action,
            tile,
            until_item,
            ..
        } => {
            check_opt_tile(*tile, ctx, errs);
            check_interact_step(
                data,
                InteractCheck {
                    target_kind: *target_kind,
                    name: name.as_deref(),
                    id: *id,
                    action,
                    until_item: until_item.as_deref(),
                },
                ctx,
                errs,
            );
        }
        QuestStep::Use {
            item,
            target_kind,
            target,
            target_id,
            tile,
            ..
        } => {
            check_opt_tile(*tile, ctx, errs);
            check_item(data, item, ctx, errs);
            check_use_target(data, *target_kind, target.as_deref(), *target_id, ctx, errs);
        }
        QuestStep::Equip {
            locked_slots,
            forbid_slots,
            ..
        } => check_slots(data, locked_slots, forbid_slots, ctx, errs),
        QuestStep::Repeat { until, steps, .. } => {
            if let Some(cond) = until {
                validate_skip(data, cond, ctx, errs);
            }
            for (i, inner) in steps.iter().enumerate() {
                validate_step(data, inner, macros, &format!("{ctx}.repeat[{i}]"), errs);
            }
        }
        QuestStep::Call { name, .. } => {
            if !macros.contains_key(name) {
                errs.push(format!("{ctx}: unknown macro `{name}`"));
            }
        }
        QuestStep::Combat { .. }
        | QuestStep::Talk { .. }
        | QuestStep::Walk { .. }
        | QuestStep::Widget { .. }
        | QuestStep::Custom { .. }
        | QuestStep::Wait { .. } => validate_other_step(data, step, ctx, errs),
    }
}

fn validate_other_step(
    data: &SelectedGameData,
    step: &QuestStep,
    ctx: &str,
    errs: &mut Vec<String>,
) {
    match step {
        QuestStep::Combat {
            npc,
            npc_id,
            tile,
            loot,
            ..
        } => {
            check_opt_tile(*tile, ctx, errs);
            check_npc_ref(data, npc.as_deref(), *npc_id, None, ctx, errs);
            check_opt_item(data, loot.as_deref(), ctx, errs);
        }
        QuestStep::Talk {
            npc,
            npc_id,
            action,
            tile,
            ..
        } => {
            check_opt_tile(*tile, ctx, errs);
            check_npc_ref(
                data,
                npc.as_deref(),
                *npc_id,
                Some(action.as_deref().unwrap_or("Talk-to")),
                ctx,
                errs,
            );
        }
        QuestStep::Walk { tile, .. } => check_opt_tile(Some(*tile), ctx, errs),
        QuestStep::Widget {
            target_kind,
            target,
            target_id,
            tile,
            ..
        } => {
            check_opt_tile(*tile, ctx, errs);
            if let Some(kind) = target_kind {
                check_use_target(data, *kind, target.as_deref(), *target_id, ctx, errs);
            }
        }
        QuestStep::Custom { handler, .. } if !VALID_CUSTOM_HANDLERS.contains(&handler.as_str()) => {
            errs.push(format!("{ctx}: unknown custom handler `{handler}`"));
        }
        _ => {}
    }
}

fn check_acquire_step(
    data: &SelectedGameData,
    item: &str,
    comment: Option<&str>,
    ctx: &str,
    errs: &mut Vec<String>,
) {
    check_item(data, item, ctx, errs);
    if comment.is_some_and(|c| c.to_ascii_lowercase().contains("placeholder")) {
        errs.push(format!("{ctx}: placeholder acquire step for `{item}`"));
    }
}

fn check_opt_tile(tile: Option<[i32; 3]>, ctx: &str, errs: &mut Vec<String>) {
    if let Some([x, z, level]) = tile {
        if !(1800..=4000).contains(&x) || !(2500..=12_000).contains(&z) || !(0..=3).contains(&level)
        {
            errs.push(format!(
                "{ctx}: tile [{x}, {z}, {level}] has invalid world coord or plane"
            ));
        }
    }
}

struct InteractCheck<'a> {
    target_kind: TargetKind,
    name: Option<&'a str>,
    id: Option<i32>,
    action: &'a str,
    until_item: Option<&'a str>,
}

fn check_interact_step(
    data: &SelectedGameData,
    check: InteractCheck<'_>,
    ctx: &str,
    errs: &mut Vec<String>,
) {
    match check.target_kind {
        TargetKind::Npc => check_npc_ref(data, check.name, check.id, Some(check.action), ctx, errs),
        TargetKind::Loc => check_loc_ref(data, check.name, check.id, Some(check.action), ctx, errs),
        TargetKind::Ground | TargetKind::Item => {
            if check.id.is_none() {
                if let Some(raw) = check.name {
                    check_item(data, raw, ctx, errs);
                }
            }
        }
    }
    check_opt_item(data, check.until_item, ctx, errs);
}

fn check_opt_item(data: &SelectedGameData, raw: Option<&str>, ctx: &str, errs: &mut Vec<String>) {
    if let Some(item) = raw {
        check_item(data, item, ctx, errs);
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
    match target_kind {
        TargetKind::Item | TargetKind::Ground => {
            if target_id.is_none() {
                if let Some(t) = target {
                    check_item(data, t, ctx, errs);
                }
            }
        }
        TargetKind::Npc => check_npc_ref(data, target, target_id, None, ctx, errs),
        TargetKind::Loc => check_loc_ref(data, target, target_id, None, ctx, errs),
    }
}

fn row_name_matches(config: &str, display: Option<&str>, name: &str) -> bool {
    config.eq_ignore_ascii_case(name) || display.is_some_and(|d| d.eq_ignore_ascii_case(name))
}

fn ops_contain(ops: &[String], want: &str) -> bool {
    ops.iter().any(|o| super::exec_lookup::op_matches(o, want))
}

fn loc_row_has_op(ops: &[String], want: &str) -> bool {
    let openable = super::exec_lookup::op_matches(want, "Search")
        || super::exec_lookup::op_matches(want, "Climb-down");
    ops_contain(ops, want) || (openable && ops_contain(ops, "Open"))
}

fn npc_row_has_op(ops: &[String], want: &str) -> bool {
    ops_contain(ops, want)
        || (super::exec_lookup::op_matches(want, "Talk-to") && ops_contain(ops, "Talk"))
}

fn check_loc_ref(
    data: &SelectedGameData,
    raw: Option<&str>,
    id: Option<i32>,
    want_op: Option<&str>,
    ctx: &str,
    errs: &mut Vec<String>,
) {
    let Some(facts) = data.loc_names() else {
        return;
    };
    let trimmed = raw.map(str::trim).filter(|s| !s.is_empty());
    let matched: Vec<_> = facts
        .rows
        .iter()
        .filter(|row| match (id, trimmed) {
            (Some(want_id), _) => row.id == want_id,
            (None, Some(name)) => row_name_matches(&row.config, row.display.as_deref(), name),
            (None, None) => false,
        })
        .collect();
    if matched.is_empty() {
        errs.push(format!(
            "{ctx}: unknown rev-289 loc (name={raw:?}, id={id:?})"
        ));
        return;
    }
    if let (Some(want_id), Some(name)) = (id, trimmed) {
        if !matched
            .iter()
            .any(|r| row_name_matches(&r.config, r.display.as_deref(), name))
        {
            errs.push(format!(
                "{ctx}: loc id={want_id} does not match name `{name}` (actual: {:?}/{:?})",
                matched[0].config, matched[0].display
            ));
        }
    }
    if let Some(op) = want_op.filter(|s| !s.is_empty()) {
        if !matched.iter().any(|r| loc_row_has_op(&r.ops, op)) {
            let sample: Vec<&str> = matched
                .iter()
                .flat_map(|r| r.ops.iter().map(String::as_str))
                .take(8)
                .collect();
            errs.push(format!(
                "{ctx}: loc {raw:?} (id={id:?}) has no op `{op}` (known ops: {sample:?})"
            ));
        }
    }
}

fn check_npc_ref(
    data: &SelectedGameData,
    raw: Option<&str>,
    id: Option<i32>,
    want_op: Option<&str>,
    ctx: &str,
    errs: &mut Vec<String>,
) {
    let Some(facts) = data.npc_names() else {
        return;
    };
    let trimmed = raw.map(str::trim).filter(|s| !s.is_empty());
    if id.is_none() && trimmed.is_none() {
        return;
    }
    let matched: Vec<_> = facts
        .rows
        .iter()
        .filter(|row| match (id, trimmed) {
            (Some(want_id), _) => row.id == want_id,
            (None, Some(name)) => row_name_matches(&row.config, row.display.as_deref(), name),
            (None, None) => false,
        })
        .collect();
    if matched.is_empty() {
        errs.push(format!(
            "{ctx}: unknown rev-289 NPC (name={raw:?}, id={id:?})"
        ));
        return;
    }
    if let (Some(want_id), Some(name)) = (id, trimmed) {
        if !matched
            .iter()
            .any(|r| row_name_matches(&r.config, r.display.as_deref(), name))
        {
            errs.push(format!(
                "{ctx}: NPC id={want_id} does not match name `{name}` (actual: {:?}/{:?})",
                matched[0].config, matched[0].display
            ));
        }
    }
    if let Some(op) = want_op.filter(|s| !s.is_empty()) {
        if !matched.iter().any(|r| npc_row_has_op(&r.ops, op)) {
            let sample: Vec<&str> = matched
                .iter()
                .flat_map(|r| r.ops.iter().map(String::as_str))
                .take(6)
                .collect();
            errs.push(format!(
                "{ctx}: NPC {raw:?} (id={id:?}) has no op `{op}` (known ops: {sample:?})"
            ));
        }
    }
}

fn validate_skip(data: &SelectedGameData, skip: &SkipCondition, ctx: &str, errs: &mut Vec<String>) {
    if let Some(level) = skip.on_level {
        if !(0..=3).contains(&level) {
            errs.push(format!(
                "{ctx}.skip_if.on_level: invalid plane level {level}"
            ));
        }
    }
    if let Some([x1, z1, x2, z2, level]) = skip.in_area {
        if !(0..=3).contains(&level) || x1 > x2 || z1 > z2 {
            errs.push(format!(
                "{ctx}.skip_if.in_area: invalid bounds [{x1}, {z1}, {x2}, {z2}, {level}]"
            ));
        }
    }
    if let Some([x1, z1, x2, z2, level]) = skip.not_in_area {
        if !(0..=3).contains(&level) || x1 > x2 || z1 > z2 {
            errs.push(format!(
                "{ctx}.skip_if.not_in_area: invalid bounds [{x1}, {z1}, {x2}, {z2}, {level}]"
            ));
        }
    }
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
    for sub in &skip.all {
        validate_skip(data, sub, &format!("{ctx}.skip_if.all"), errs);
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
