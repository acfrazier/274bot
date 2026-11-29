//! Capacity at the selected operation, not at a later quest or recipe boundary.
//!
//! Positive pack predicates are held targets: All merges targets by item, Any
//! chooses the least demanding branch, and negative facts reserve no incoming
//! items. Non-item alternatives can settle without an inventory gain. Bank and
//! loadout families own their inventory mutations; observations do not receive
//! items. Gather/combat goals reserve their finite held targets before starting.
//! Shop purchases own their refusal receipts: exact payment can free the coin
//! stack before the bought item arrives (shop/scripts/shop.rs2:105-116).
use super::{CompileContext, CompileError, StepContext};
use crate::bank::ops;
use crate::quester::families::item_arg::ItemArg;
use crate::quester::families::s2::{compile_quantity, QuantityDocument, QuantityPlan};
use crate::quester::path::{PredicateDocument, StepDocument};
use api::snapshot::ItemView;
use api::stock::Stock;
use std::sync::Arc;
#[path = "incoming/effects.rs"]
mod effects;
#[cfg(test)]
#[path = "incoming/tests.rs"]
mod tests;

#[derive(Clone)]
struct Target {
    id: i32,
    stackable: bool,
    qty: QuantityPlan,
    added: bool,
    early: bool,
}

struct Consumption {
    id: i32,
    stackable: bool,
    qty: i32,
    precheck_excess: bool,
    late: bool,
}

pub struct StepIncoming {
    alternatives: Vec<Vec<Target>>,
    consumed: Vec<Consumption>,
    repeated_output: Option<(i32, i32)>,
    minimum_free: i32,
    free_after: i32,
    partial_inputs: bool,
    ordered: bool,
}

fn resolve_repeated_output(
    output: Option<(&str, i32)>,
    selected: &api::game_data::SelectedGameData,
) -> Result<Option<(i32, i32)>, CompileError> {
    output
        .map(|(alias, batch)| {
            selected
                .item_by_alias(alias)
                .map(|item| (item.id, batch))
                .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))
        })
        .transpose()
}

impl StepIncoming {
    pub(super) fn compile(
        step: &StepDocument,
        cx: &CompileContext<'_>,
    ) -> Result<Option<Arc<Self>>, CompileError> {
        if matches!(
            step.kind.as_str(),
            "bank" | "loadout" | "equip" | "walk" | "wait" | "setting" | "acquire" | "buy"
        ) {
            return Ok(None);
        }
        let mut alternatives = targets(&step.settle, true, cx)?;
        let args = &step.args;
        // Ground Take has an incoming item even when settle only observes a
        // stage/message. Finite family goals can be more precise than settle.
        let goal = args.get("until").filter(|value| value.get("obj").is_some());
        if let Some(goal) = goal {
            merge_all(&mut alternatives, vec![vec![target(goal, cx)?]]);
        }
        if step.kind == "interact"
            && args
                .get("op")
                .and_then(|op| op.as_str())
                .is_some_and(|op| op.eq_ignore_ascii_case("Take"))
        {
            if let Some(ground) = args
                .get("target")
                .and_then(|target| target.get("ground"))
                .and_then(|ground| ground.as_str())
            {
                merge_all(
                    &mut alternatives,
                    vec![vec![target(&serde_json::json!({"obj":ground}), cx)?]],
                );
            }
        }
        if matches!(step.kind.as_str(), "use_on" | "make") {
            if let Some(product) = args.get("product").and_then(|value| value.as_str()) {
                let qty = args
                    .get("qty")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!(1));
                merge_all(
                    &mut alternatives,
                    vec![vec![target(
                        &serde_json::json!({"obj":product,"qty":qty}),
                        cx,
                    )?]],
                );
            }
        }
        if step.kind == "combat" {
            if let Some(loot) = args.get("loot").and_then(|loot| loot.as_array()) {
                for item in loot {
                    let value = if let Some(alias) = item.as_str() {
                        serde_json::json!({"obj":alias})
                    } else {
                        item.clone()
                    };
                    merge_all(&mut alternatives, vec![vec![target(&value, cx)?]]);
                }
            }
        }
        let effects = effects::for_step(step);
        // Explicit engine receipts include stage-only rewards and multi-item
        // receipts. Generic predicates retain their authored Any alternatives.
        for &(alias, qty) in effects.outputs {
            merge_all(
                &mut alternatives,
                vec![vec![target(
                    &serde_json::json!({"obj":alias,"qty":qty}),
                    cx,
                )?]],
            );
        }
        for &(alias, qty) in effects.early_outputs {
            let mut item = target(&serde_json::json!({"obj":alias,"qty":qty}), cx)?;
            item.early = true;
            merge_all(&mut alternatives, vec![vec![item]]);
        }
        for &(alias, qty) in effects.additional {
            let mut item = target(&serde_json::json!({"obj":alias,"qty":qty}), cx)?;
            item.added = true;
            merge_all(&mut alternatives, vec![vec![item]]);
        }
        let consumed = effects
            .inputs
            .iter()
            .map(|&(alias, qty)| {
                let item = cx
                    .selected
                    .item_by_alias(alias)
                    .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))?;
                Ok(Consumption {
                    id: item.id,
                    stackable: item.stackable,
                    qty,
                    precheck_excess: effects.precheck_excess.contains(&alias),
                    late: effects.late_inputs.contains(&alias),
                })
            })
            .collect::<Result<Vec<_>, CompileError>>()?;
        let repeated_output = resolve_repeated_output(effects.repeated_output, cx.selected)?;
        if alternatives.iter().all(Vec::is_empty)
            && effects.minimum_free == 0
            && effects.free_after == 0
        {
            return Ok(None);
        }
        Ok(Some(Arc::new(Self {
            alternatives,
            consumed,
            repeated_output,
            minimum_free: effects.minimum_free,
            free_after: effects.free_after,
            partial_inputs: effects.partial_inputs,
            ordered: !effects.early_outputs.is_empty(),
        })))
    }

    /// Peak pack occupancy after pending withdrawals and this step's known
    /// consume-before-add effects. Runtime evaluation allocates nothing.
    pub(crate) fn required_slots(
        &self,
        cx: &StepContext<'_, '_>,
        inventory: &[ItemView],
        occupied: i32,
        planned: impl Fn(i32) -> i32,
    ) -> i32 {
        self.alternatives
            .iter()
            .map(|branch| {
                let repetitions = self.repeated_output.map_or(1, |(id, batch)| {
                    let target = branch
                        .iter()
                        .filter(|item| item.id == id && !item.added)
                        .filter_map(|item| item.qty.evaluate_step(cx))
                        .max()
                        .unwrap_or_else(|| planned(id).saturating_add(batch));
                    target
                        .saturating_sub(planned(id))
                        .max(0)
                        .saturating_add(batch - 1)
                        / batch
                });
                // Reissues do not consume partial ingredient sets. Traiborn is
                // different: every offered bone is consumed, including partial
                // deliveries remembered across dialogues.
                let consumes = self.partial_inputs
                    || self.consumed.iter().all(|item| {
                        if item.qty == i32::MAX {
                            planned(item.id) > 0
                        } else {
                            planned(item.id) >= item.qty
                        }
                    });
                let used = |id, early| {
                    if !consumes {
                        return 0;
                    }
                    self.consumed
                        .iter()
                        .filter(|item| item.id == id && !(early && item.late))
                        .fold(0i32, |total, item| {
                            total.saturating_add(
                                item.qty.saturating_mul(repetitions).min(planned(id)),
                            )
                        })
                };
                let freed = |early| {
                    self.consumed
                        .iter()
                        .map(|item| {
                            let held = planned(item.id);
                            Stock::slots_for(held, item.stackable)
                                - Stock::slots_for(
                                    held.saturating_sub(used(item.id, early)).max(0),
                                    item.stackable,
                                )
                        })
                        .sum::<i32>()
                };
                let incoming = |early| {
                    let mut incoming = 0i32;
                    for (index, item) in branch.iter().enumerate() {
                        if (early && !item.early)
                            || branch[..index]
                                .iter()
                                .any(|other| other.id == item.id && (!early || other.early))
                        {
                            continue;
                        }
                        let remaining =
                            planned(item.id).saturating_sub(used(item.id, early)).max(0);
                        let mut target = remaining;
                        let mut added = 0i32;
                        for other in branch
                            .iter()
                            .filter(|other| other.id == item.id && (!early || other.early))
                        {
                            let qty = other.qty.evaluate_step(cx).unwrap_or(0);
                            if other.added {
                                added = added.saturating_add(qty.saturating_mul(repetitions));
                            } else {
                                target = target.max(qty);
                            }
                        }
                        target = target.max(remaining.saturating_add(added));
                        incoming = incoming.saturating_add(
                            (Stock::slots_for(target, item.stackable)
                                - Stock::slots_for(remaining, item.stackable))
                            .max(0),
                        );
                    }
                    incoming
                };
                // Shabim grants darts before removing the key/prototype. The
                // earlier receipt cannot borrow the slots those later deletes free.
                let early_peak = if self.ordered {
                    occupied
                        .saturating_sub(freed(true))
                        .saturating_add(incoming(true))
                } else {
                    occupied
                };
                let incoming = incoming(false);
                let checked_before_delete = if self
                    .consumed
                    .iter()
                    .any(|item| item.precheck_excess && planned(item.id) > item.qty)
                {
                    occupied.saturating_add(incoming)
                } else {
                    occupied
                };
                occupied
                    .saturating_sub(freed(false))
                    .saturating_add(incoming)
                    .saturating_add(self.free_after)
                    .max(occupied.saturating_add(self.minimum_free))
                    .max(checked_before_delete)
                    .max(early_peak)
                    .max(ops::occupied(inventory))
            })
            .min()
            .unwrap_or(occupied)
    }
}

fn target(value: &serde_json::Value, cx: &CompileContext<'_>) -> Result<Target, CompileError> {
    let selector = serde_json::from_value::<ItemArg>(
        value
            .get("obj")
            .cloned()
            .ok_or_else(|| CompileError::code("invalid-args"))?,
    )
    .map_err(|_| CompileError::code("invalid-args"))?;
    let item = selector.resolve(cx.selected)?;
    let qty = value
        .get("qty")
        .map(|qty| serde_json::from_value::<QuantityDocument>(qty.clone()))
        .transpose()
        .map_err(|_| CompileError::code("invalid-quantity"))?
        .unwrap_or(QuantityDocument::Fixed(1));
    Ok(Target {
        id: item.id,
        stackable: item.stackable,
        qty: compile_quantity(qty, cx)?,
        added: false,
        early: false,
    })
}

fn targets(
    predicate: &PredicateDocument,
    positive: bool,
    cx: &CompileContext<'_>,
) -> Result<Vec<Vec<Target>>, CompileError> {
    match predicate {
        PredicateDocument::Not(inner) => targets(inner, !positive, cx),
        PredicateDocument::All(items) | PredicateDocument::Any(items) => {
            let all = matches!(predicate, PredicateDocument::All(_)) == positive;
            let mut out = if all { vec![vec![]] } else { vec![] };
            for item in items {
                let branch = targets(item, positive, cx)?;
                if all {
                    merge_all(&mut out, branch);
                } else {
                    out.extend(branch);
                }
            }
            // An impossible/empty predicate does not promise an incoming item.
            if out.is_empty() {
                out.push(vec![]);
            }
            Ok(out)
        }
        PredicateDocument::Fact { kind, args, .. }
            if positive && matches!(kind.as_str(), "has_item" | "item_count_at_least") =>
        {
            Ok(vec![vec![target(args, cx)?]])
        }
        PredicateDocument::Fact { .. } => Ok(vec![vec![]]),
    }
}

fn merge_all(left: &mut Vec<Vec<Target>>, right: Vec<Vec<Target>>) {
    let previous = std::mem::take(left);
    for a in previous {
        for b in &right {
            let mut branch = a.clone();
            branch.extend_from_slice(b);
            left.push(branch);
        }
    }
}
