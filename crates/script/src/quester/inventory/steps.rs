//! Per-kind step reads: each authored step kind names the items it holds or reserves.
use super::loadout::{collect_loadout_reference, LoadoutMarks};
use super::predicate::{add_item_arg, scan_embedded_predicates, scan_until_goal, value_quantity};
use super::scan::scan_recipe;
use super::{Collector, Mark, Recipes, Source};
use crate::quester::compile::CompileError;
use crate::quester::path::StepDocument;

pub(super) fn scan_bank(
    collector: &mut Collector<'_>,
    args: &serde_json::Value,
) -> Result<(), CompileError> {
    let op = args.get("op").and_then(serde_json::Value::as_str);
    if let Some(items) = args.get("items").and_then(serde_json::Value::as_array) {
        for row in items {
            if let Some(alias) = row.get("obj").and_then(serde_json::Value::as_str) {
                let qty = value_quantity(row.get("qty"), collector, false)?;
                let reserve = op == Some("withdraw");
                collector.add_alias(
                    alias,
                    qty,
                    Mark {
                        carried: false,
                        reserve,
                    },
                )?;
            }
        }
    }
    if let Some(keep) = args.get("keep").and_then(serde_json::Value::as_array) {
        for alias in keep.iter().filter_map(serde_json::Value::as_str) {
            collector.add_alias(alias, 1, Mark::PLAIN)?;
        }
    }
    if let Some(ids) = args.get("keep_ids").and_then(serde_json::Value::as_array) {
        for id in ids.iter().filter_map(serde_json::Value::as_i64) {
            if let Ok(id) = i32::try_from(id) {
                collector.add_raw_managed_id(id)?;
            }
        }
    }
    Ok(())
}

pub(super) fn scan_buy(
    collector: &mut Collector<'_>,
    args: &serde_json::Value,
) -> Result<(), CompileError> {
    if let Some(alias) = args.get("obj").and_then(serde_json::Value::as_str) {
        let qty = value_quantity(args.get("qty"), collector, false)?;
        collector.add_alias(alias, qty, Mark::RESERVE)?;
    }
    Ok(())
}

pub(super) fn scan_make(
    collector: &mut Collector<'_>,
    args: &serde_json::Value,
) -> Result<(), CompileError> {
    let qty = value_quantity(args.get("qty"), collector, true)?;
    if let Some(alias) = args.get("product").and_then(serde_json::Value::as_str) {
        collector.add_alias(alias, qty, Mark::RESERVE)?;
    }
    if let Some(alias) = args
        .get("menu")
        .and_then(|menu| menu.get("obj"))
        .and_then(serde_json::Value::as_str)
    {
        collector.add_alias(alias, 1, Mark::CARRIED_RESERVE)?;
    }
    Ok(())
}

pub(super) fn scan_equip(
    collector: &mut Collector<'_>,
    step: &StepDocument,
) -> Result<(), CompileError> {
    let args = &step.args;
    if let Some(alias) = args.get("obj").and_then(serde_json::Value::as_str) {
        let item = collector.add_alias(alias, 1, Mark::PLAIN)?;
        collector.claim_item_positions(&item.wear_positions);
    } else if step.kind == "unequip"
        && args.get("all").and_then(serde_json::Value::as_bool) == Some(true)
    {
        collector.claim_all_loadout_slots();
    }
    Ok(())
}

pub(super) fn scan_loadout(
    collector: &mut Collector<'_>,
    args: &serde_json::Value,
    source: &Source<'_, '_>,
) -> Result<(), CompileError> {
    if let Some(name) = args.get("loadout").and_then(serde_json::Value::as_str) {
        let marks = LoadoutMarks {
            required: true,
            reserve_worn: true,
            allow_lower_tier: args
                .get("allow_lower_tier")
                .and_then(serde_json::Value::as_bool)
                == Some(true),
        };
        collect_loadout_reference(collector, name, source, marks)?;
    }
    if args.get("strip").and_then(serde_json::Value::as_bool) == Some(true)
        || args.get("exclusive").and_then(serde_json::Value::as_bool) == Some(true)
    {
        collector.claim_all_loadout_slots();
    }
    Ok(())
}

pub(super) fn scan_interact(
    collector: &mut Collector<'_>,
    args: &serde_json::Value,
    source: &Source<'_, '_>,
) -> Result<(), CompileError> {
    let target = args.get("target");
    if let Some(alias) = target
        .and_then(|target| target.get("ground"))
        .and_then(serde_json::Value::as_str)
    {
        let take = args
            .get("op")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|op| op.eq_ignore_ascii_case("Take"));
        collector.add_alias(
            alias,
            1,
            Mark {
                carried: false,
                reserve: take,
            },
        )?;
    }
    if let Some(alias) = target
        .and_then(|target| target.get("held"))
        .and_then(serde_json::Value::as_str)
    {
        collector.add_alias(alias, 1, Mark::CARRIED_RESERVE)?;
    }
    if let Some(until) = args.get("until") {
        scan_until_goal(collector, until, Mark::CARRIED_RESERVE)?;
    }
    if let Some(predicate) = args.get("wait_until") {
        scan_embedded_predicates(collector, predicate, source)?;
    }
    Ok(())
}

pub(super) fn scan_use_on(
    collector: &mut Collector<'_>,
    args: &serde_json::Value,
    source: &Source<'_, '_>,
) -> Result<(), CompileError> {
    if let Some(alias) = args.get("item").and_then(serde_json::Value::as_str) {
        collector.add_alias(alias, 1, Mark::CARRIED_RESERVE)?;
    }
    if let Some(target) = args.get("target") {
        if let Some(alias) = target.get("item").and_then(serde_json::Value::as_str) {
            collector.add_alias(alias, 1, Mark::CARRIED_RESERVE)?;
        }
        if let Some(alias) = target.get("ground").and_then(serde_json::Value::as_str) {
            collector.add_alias(alias, 1, Mark::PLAIN)?;
        }
    }
    if let Some(alias) = args.get("product").and_then(serde_json::Value::as_str) {
        collector.add_alias(alias, 1, Mark::RESERVE)?;
    }
    if let Some(until) = args.get("until") {
        scan_until_goal(collector, until, Mark::CARRIED_RESERVE)?;
    }
    if let Some(predicate) = args.get("no_product") {
        scan_embedded_predicates(collector, predicate, source)?;
    }
    Ok(())
}

pub(super) fn scan_combat(
    collector: &mut Collector<'_>,
    args: &serde_json::Value,
    source: &Source<'_, '_>,
) -> Result<(), CompileError> {
    if let Some(loot) = args.get("loot").and_then(serde_json::Value::as_array) {
        for row in loot {
            scan_loot_row(collector, row)?;
        }
    }
    if let Some(drop) = args.get("until_drop") {
        if let Some(alias) = drop.get("obj").and_then(serde_json::Value::as_str) {
            collector.add_alias(alias, 1, Mark::RESERVE)?;
        }
    }
    if let Some(predicate) = args.get("until") {
        scan_embedded_predicates(collector, predicate, source)?;
    }
    if let Some(predicate) = args.get("win") {
        scan_embedded_predicates(collector, predicate, source)?;
    }
    let marks = LoadoutMarks {
        required: true,
        reserve_worn: true,
        allow_lower_tier: false,
    };
    for name in combat_loadout_names(args) {
        collect_loadout_reference(collector, name, source, marks)?;
    }
    Ok(())
}

/// One loot row: a bare alias string, or an object with an `obj` and `qty`.
fn scan_loot_row(
    collector: &mut Collector<'_>,
    row: &serde_json::Value,
) -> Result<(), CompileError> {
    match row {
        serde_json::Value::String(alias) => {
            collector.add_alias(alias, 1, Mark::RESERVE)?;
        }
        serde_json::Value::Object(_) => {
            if let Some(alias) = row.get("obj").and_then(serde_json::Value::as_str) {
                let qty = value_quantity(row.get("qty"), collector, false)?;
                collector.add_alias(alias, qty, Mark::RESERVE)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn combat_loadout_names(args: &serde_json::Value) -> impl Iterator<Item = &str> {
    args.get("loadout")
        .and_then(serde_json::Value::as_str)
        .into_iter()
        .chain(
            ["melee", "ranged", "mage"]
                .into_iter()
                .filter_map(|style| args.get("loadouts")?.get(style)?.as_str()),
        )
}

pub(super) fn scan_gather(
    collector: &mut Collector<'_>,
    args: &serde_json::Value,
) -> Result<(), CompileError> {
    if let Some(until) = args.get("until") {
        if let Some(obj) = until.get("obj") {
            let qty = value_quantity(until.get("qty"), collector, true)?;
            add_item_arg(collector, obj, qty, Mark::CARRIED_RESERVE)?;
        }
    }
    Ok(())
}

pub(super) fn scan_partner(
    collector: &mut Collector<'_>,
    args: &serde_json::Value,
) -> Result<(), CompileError> {
    for (field, carried) in [("give", true), ("take", false)] {
        if let Some(rows) = args.get(field).and_then(serde_json::Value::as_array) {
            for row in rows {
                if let Some(alias) = row.get("obj").and_then(serde_json::Value::as_str) {
                    let alias = alias.strip_prefix("obj:").unwrap_or(alias);
                    let qty = value_quantity(row.get("qty"), collector, false)?;
                    collector.add_alias(
                        alias,
                        qty,
                        Mark {
                            carried,
                            reserve: true,
                        },
                    )?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn scan_acquire(
    collector: &mut Collector<'_>,
    args: &serde_json::Value,
    source: &Source<'_, '_>,
    recipes: &mut Recipes,
    depth: usize,
) -> Result<(), CompileError> {
    let recipe = args
        .get("recipe")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| CompileError::code("invalid-args"))?;
    for item in source
        .header
        .items
        .iter()
        .filter(|item| item.acquire.as_deref() == Some(recipe))
    {
        let qty = i32::try_from(item.qty).map_err(|_| CompileError::code("invalid-quantity"))?;
        collector.add_alias(&item.obj, qty, Mark::RESERVE)?;
    }
    scan_recipe(collector, recipe, source, recipes, depth)
}
