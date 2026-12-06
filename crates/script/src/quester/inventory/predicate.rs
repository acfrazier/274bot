//! Predicate and quantity reads: the items a predicate or goal names.
use super::loadout::{collect_loadout_reference, LoadoutMarks};
use super::{Collector, Mark, Source, DYNAMIC_HELD_TARGET};
use crate::quester::compile::CompileError;
use crate::quester::path::PredicateDocument;

pub(super) fn scan_predicate(
    collector: &mut Collector<'_>,
    predicate: &PredicateDocument,
    positive: bool,
    source: &Source<'_, '_>,
) -> Result<(), CompileError> {
    match predicate {
        PredicateDocument::All(items) | PredicateDocument::Any(items) => {
            for item in items {
                scan_predicate(collector, item, positive, source)?;
            }
        }
        PredicateDocument::Not(inner) => scan_predicate(collector, inner, !positive, source)?,
        PredicateDocument::Fact { kind, args, .. } => {
            scan_item_fact(collector, kind, args, positive)?;
            scan_location_fact(collector, kind, args, positive)?;
            scan_slot_fact(collector, kind, args, positive, source)?;
        }
    }
    Ok(())
}

/// Facts that name items the Path needs in the pack, the bank, or the ground.
fn scan_item_fact(
    collector: &mut Collector<'_>,
    kind: &str,
    args: &serde_json::Value,
    positive: bool,
) -> Result<(), CompileError> {
    match kind {
        "has_item" => {
            if let Some(alias) = args.get("obj").and_then(serde_json::Value::as_str) {
                collector.add_alias(
                    alias,
                    1,
                    Mark {
                        carried: positive,
                        reserve: positive,
                    },
                )?;
            }
        }
        "item_count_at_least" => {
            if let Some(alias) = args.get("obj").and_then(serde_json::Value::as_str) {
                let qty = value_quantity(args.get("qty"), collector, true)?;
                collector.add_alias(
                    alias,
                    qty,
                    Mark {
                        carried: positive,
                        reserve: positive,
                    },
                )?;
            }
        }
        "partner_item_count_at_least" => {
            if let Some(alias) = args.get("obj").and_then(serde_json::Value::as_str) {
                let alias = alias.strip_prefix("obj:").unwrap_or(alias);
                let qty = value_quantity(args.get("qty"), collector, false)?;
                collector.add_alias(
                    alias,
                    qty,
                    Mark {
                        carried: positive,
                        reserve: positive,
                    },
                )?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Facts that name where an item is: on the ground near the Path, in the bank,
/// or in the pack alone.
fn scan_location_fact(
    collector: &mut Collector<'_>,
    kind: &str,
    args: &serde_json::Value,
    positive: bool,
) -> Result<(), CompileError> {
    match kind {
        "ground_item_near" | "bank_has" => {
            if let Some(alias) = args.get("obj").and_then(serde_json::Value::as_str) {
                let reserve = kind == "ground_item_near" && positive;
                collector.add_alias(
                    alias,
                    1,
                    Mark {
                        carried: false,
                        reserve,
                    },
                )?;
            }
        }
        "pack_only" => {
            if let Some(items) = args.get("objs").and_then(serde_json::Value::as_array) {
                for alias in items.iter().filter_map(serde_json::Value::as_str) {
                    collector.add_alias(alias, 1, Mark::PLAIN)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Facts that name worn equipment and loadout slots the Path claims.
fn scan_slot_fact(
    collector: &mut Collector<'_>,
    kind: &str,
    args: &serde_json::Value,
    positive: bool,
    source: &Source<'_, '_>,
) -> Result<(), CompileError> {
    match kind {
        "worn" => {
            if let Some(alias) = args.get("obj").and_then(serde_json::Value::as_str) {
                let item = collector.add_alias(alias, 1, Mark::PLAIN)?;
                collector.claim_item_positions(&item.wear_positions);
            }
        }
        "equipment_only" => {
            if let Some(items) = args.get("objs").and_then(serde_json::Value::as_array) {
                for alias in items.iter().filter_map(serde_json::Value::as_str) {
                    let item = collector.add_alias(alias, 1, Mark::PLAIN)?;
                    collector.claim_item_positions(&item.wear_positions);
                }
            }
            if positive {
                collector.claim_all_loadout_slots();
            }
        }
        "loadout_ready" => {
            if let Some(name) = args.get("loadout").and_then(serde_json::Value::as_str) {
                let marks = LoadoutMarks {
                    required: positive,
                    reserve_worn: false,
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
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn scan_until_goal(
    collector: &mut Collector<'_>,
    value: &serde_json::Value,
    mark: Mark,
) -> Result<(), CompileError> {
    let alias = value
        .get("obj")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| CompileError::code("invalid-args"))?;
    let qty = value_quantity(value.get("qty"), collector, true)?;
    collector.add_alias(alias, qty, mark)?;
    Ok(())
}

pub(super) fn add_item_arg(
    collector: &mut Collector<'_>,
    value: &serde_json::Value,
    qty: i32,
    mark: Mark,
) -> Result<(), CompileError> {
    match value {
        serde_json::Value::String(alias) => {
            collector.add_alias(alias, qty, mark)?;
        }
        serde_json::Value::Object(object) => {
            if let Some(id) = object.get("id").and_then(serde_json::Value::as_i64) {
                let id = i32::try_from(id).map_err(|_| CompileError::code("unresolved-obj"))?;
                collector.add_exact_id(id, qty, mark)?;
            } else if let Some(alias) = object.get("alias").and_then(serde_json::Value::as_str) {
                collector.add_alias(alias, qty, mark)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn value_quantity(
    value: Option<&serde_json::Value>,
    collector: &mut Collector<'_>,
    include_minus_item: bool,
) -> Result<i32, CompileError> {
    match value {
        None => Ok(1),
        Some(value) if value.as_i64().is_some() || value.as_u64().is_some() => value
            .as_i64()
            .or_else(|| i64::try_from(value.as_u64()?).ok())
            .and_then(|qty| i32::try_from(qty).ok())
            .ok_or_else(|| CompileError::code("invalid-quantity")),
        Some(serde_json::Value::Object(object)) if object.contains_key("progress") => {
            if include_minus_item {
                if let Some(alias) = object.get("minus_item").and_then(serde_json::Value::as_str) {
                    collector.add_alias(
                        alias,
                        1,
                        Mark {
                            carried: true,
                            reserve: false,
                        },
                    )?;
                }
            }
            Ok(DYNAMIC_HELD_TARGET)
        }
        Some(_) => Err(CompileError::code("invalid-quantity")),
    }
}

pub(super) fn scan_embedded_predicates(
    collector: &mut Collector<'_>,
    value: &serde_json::Value,
    source: &Source<'_, '_>,
) -> Result<(), CompileError> {
    if is_predicate_value(value) {
        let predicate: PredicateDocument = serde_json::from_value(value.clone())
            .map_err(|_| CompileError::code("invalid-args"))?;
        return scan_predicate(collector, &predicate, true, source);
    }
    match value {
        serde_json::Value::Object(object) => {
            for child in object.values() {
                scan_embedded_predicates(collector, child, source)?;
            }
        }
        serde_json::Value::Array(items) => {
            for child in items {
                scan_embedded_predicates(collector, child, source)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn is_predicate_value(value: &serde_json::Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.len() == 1
        && (object.get("All").is_some_and(serde_json::Value::is_array)
            || object.get("Any").is_some_and(serde_json::Value::is_array)
            || object.get("Not").is_some_and(serde_json::Value::is_object)
            || object.get("Fact").is_some_and(serde_json::Value::is_object))
}
