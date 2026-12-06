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
    let Some((alias, batch)) = output else {
        return Ok(None);
    };
    let item = selected
        .item_by_alias(alias)
        .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))?;
    Ok(Some((item.id, batch)))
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
        add_step_goals(&mut alternatives, step, cx)?;
        let fx = effects::for_step(step);
        // Explicit engine receipts include stage-only rewards and multi-item
        // receipts. Generic predicates retain their authored Any alternatives.
        add_effect_targets(&mut alternatives, &fx, cx)?;
        let consumed = consumed_items(&fx, cx)?;
        let repeated_output = resolve_repeated_output(fx.repeated_output, cx.selected)?;
        if alternatives.iter().all(Vec::is_empty) && fx.minimum_free == 0 && fx.free_after == 0 {
            return Ok(None);
        }
        Ok(Some(Arc::new(Self {
            alternatives,
            consumed,
            repeated_output,
            minimum_free: fx.minimum_free,
            free_after: fx.free_after,
            partial_inputs: fx.partial_inputs,
            ordered: !fx.early_outputs.is_empty(),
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
            .map(|branch| BranchPeak::new(self, branch, cx, &planned).peak(inventory, occupied))
            .min()
            .unwrap_or(occupied)
    }

    /// How many times this branch repeats the output batch.
    fn repetitions(
        &self,
        branch: &[Target],
        planned: &impl Fn(i32) -> i32,
        cx: &StepContext<'_, '_>,
    ) -> i32 {
        let Some((id, batch)) = self.repeated_output else {
            return 1;
        };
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
    }
}

/// One alternative branch priced against the planned stock: the pack occupancy
/// it reaches once its consume-before-add effects settle.
struct BranchPeak<'a, 'c, 'd, P> {
    step: &'a StepIncoming,
    branch: &'a [Target],
    cx: &'a StepContext<'c, 'd>,
    planned: P,
    repetitions: i32,
    consumes: bool,
}

impl<'a, 'c, 'd, P: Fn(i32) -> i32> BranchPeak<'a, 'c, 'd, P> {
    fn new(
        step: &'a StepIncoming,
        branch: &'a [Target],
        cx: &'a StepContext<'c, 'd>,
        planned: P,
    ) -> Self {
        // Reissues do not consume partial ingredient sets. Traiborn is
        // different: every offered bone is consumed, including partial
        // deliveries remembered across dialogues.
        let repetitions = step.repetitions(branch, &planned, cx);
        let consumes = step.partial_inputs
            || step.consumed.iter().all(|item| {
                if item.qty == i32::MAX {
                    planned(item.id) > 0
                } else {
                    planned(item.id) >= item.qty
                }
            });
        Self {
            step,
            branch,
            cx,
            planned,
            repetitions,
            consumes,
        }
    }

    /// Pack occupancy after this branch's deletes and adds.
    fn peak(&self, inventory: &[ItemView], occupied: i32) -> i32 {
        // Shabim grants darts before removing the key/prototype. The
        // earlier receipt cannot borrow the slots those later deletes free.
        let early_peak = if self.step.ordered {
            occupied
                .saturating_sub(self.freed(true))
                .saturating_add(self.incoming_slots(true))
        } else {
            occupied
        };
        let incoming = self.incoming_slots(false);
        let checked_before_delete = if self
            .step
            .consumed
            .iter()
            .any(|item| item.precheck_excess && (self.planned)(item.id) > item.qty)
        {
            occupied.saturating_add(incoming)
        } else {
            occupied
        };
        occupied
            .saturating_sub(self.freed(false))
            .saturating_add(incoming)
            .saturating_add(self.step.free_after)
            .max(occupied.saturating_add(self.step.minimum_free))
            .max(checked_before_delete)
            .max(early_peak)
            .max(ops::occupied(inventory))
    }

    /// Units of `id` this branch consumes before its adds, capped at what is held.
    fn used(&self, id: i32, early: bool) -> i32 {
        if !self.consumes {
            return 0;
        }
        self.step
            .consumed
            .iter()
            .filter(|item| item.id == id && !(early && item.late))
            .fold(0i32, |total, item| {
                total.saturating_add(
                    item.qty
                        .saturating_mul(self.repetitions)
                        .min((self.planned)(id)),
                )
            })
    }

    fn freed(&self, early: bool) -> i32 {
        self.step
            .consumed
            .iter()
            .map(|item| {
                let held = (self.planned)(item.id);
                Stock::slots_for(held, item.stackable)
                    - Stock::slots_for(
                        held.saturating_sub(self.used(item.id, early)).max(0),
                        item.stackable,
                    )
            })
            .sum::<i32>()
    }

    fn incoming_slots(&self, early: bool) -> i32 {
        let mut incoming = 0i32;
        for (index, item) in self.branch.iter().enumerate() {
            if (early && !item.early)
                || self.branch[..index]
                    .iter()
                    .any(|other| other.id == item.id && (!early || other.early))
            {
                continue;
            }
            let remaining = (self.planned)(item.id)
                .saturating_sub(self.used(item.id, early))
                .max(0);
            let mut target = remaining;
            let mut added = 0i32;
            for other in self
                .branch
                .iter()
                .filter(|other| other.id == item.id && (!early || other.early))
            {
                let qty = other.qty.evaluate_step(self.cx).unwrap_or(0);
                if other.added {
                    added = added.saturating_add(qty.saturating_mul(self.repetitions));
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
    }
}

/// Targets a step's goal: its `until` item, then the ground item it takes,
/// the product it makes and the loot it drops.
fn add_step_goals(
    alternatives: &mut Vec<Vec<Target>>,
    step: &StepDocument,
    cx: &CompileContext<'_>,
) -> Result<(), CompileError> {
    // Ground Take has an incoming item even when settle only observes a
    // stage/message. Finite family goals can be more precise than settle.
    let goal = step
        .args
        .get("until")
        .filter(|value| value.get("obj").is_some());
    if let Some(goal) = goal {
        merge_all(alternatives, vec![vec![target(goal, cx)?]]);
    }
    add_ground_take(alternatives, step, cx)?;
    add_crafted_product(alternatives, step, cx)?;
    add_combat_loot(alternatives, step, cx)
}

fn add_ground_take(
    alternatives: &mut Vec<Vec<Target>>,
    step: &StepDocument,
    cx: &CompileContext<'_>,
) -> Result<(), CompileError> {
    let take = step
        .args
        .get("op")
        .and_then(|op| op.as_str())
        .is_some_and(|op| op.eq_ignore_ascii_case("Take"));
    if step.kind != "interact" || !take {
        return Ok(());
    }
    if let Some(ground) = step
        .args
        .get("target")
        .and_then(|target| target.get("ground"))
        .and_then(|ground| ground.as_str())
    {
        merge_all(
            alternatives,
            vec![vec![target(&serde_json::json!({"obj":ground}), cx)?]],
        );
    }
    Ok(())
}

fn add_crafted_product(
    alternatives: &mut Vec<Vec<Target>>,
    step: &StepDocument,
    cx: &CompileContext<'_>,
) -> Result<(), CompileError> {
    if !matches!(step.kind.as_str(), "use_on" | "make") {
        return Ok(());
    }
    if let Some(product) = step.args.get("product").and_then(|value| value.as_str()) {
        let qty = step
            .args
            .get("qty")
            .cloned()
            .unwrap_or_else(|| serde_json::json!(1));
        merge_all(
            alternatives,
            vec![vec![target(
                &serde_json::json!({"obj":product,"qty":qty}),
                cx,
            )?]],
        );
    }
    Ok(())
}

fn add_combat_loot(
    alternatives: &mut Vec<Vec<Target>>,
    step: &StepDocument,
    cx: &CompileContext<'_>,
) -> Result<(), CompileError> {
    if step.kind != "combat" {
        return Ok(());
    }
    if let Some(loot) = step.args.get("loot").and_then(|loot| loot.as_array()) {
        for item in loot {
            let value = if let Some(alias) = item.as_str() {
                serde_json::json!({"obj":alias})
            } else {
                item.clone()
            };
            merge_all(alternatives, vec![vec![target(&value, cx)?]]);
        }
    }
    Ok(())
}

/// Targets of the engine receipt: explicit outputs, early outputs, then the
/// added rewards, in that order.
fn add_effect_targets(
    alternatives: &mut Vec<Vec<Target>>,
    fx: &effects::Effects,
    cx: &CompileContext<'_>,
) -> Result<(), CompileError> {
    for &(alias, qty) in fx.outputs {
        merge_all(
            alternatives,
            vec![vec![target(
                &serde_json::json!({"obj":alias,"qty":qty}),
                cx,
            )?]],
        );
    }
    for &(alias, qty) in fx.early_outputs {
        let mut item = target(&serde_json::json!({"obj":alias,"qty":qty}), cx)?;
        item.early = true;
        merge_all(alternatives, vec![vec![item]]);
    }
    for &(alias, qty) in fx.additional {
        let mut item = target(&serde_json::json!({"obj":alias,"qty":qty}), cx)?;
        item.added = true;
        merge_all(alternatives, vec![vec![item]]);
    }
    Ok(())
}

fn consumed_items(
    fx: &effects::Effects,
    cx: &CompileContext<'_>,
) -> Result<Vec<Consumption>, CompileError> {
    let mut consumed = Vec::with_capacity(fx.inputs.len());
    for &(alias, qty) in fx.inputs {
        let item = cx
            .selected
            .item_by_alias(alias)
            .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))?;
        consumed.push(Consumption {
            id: item.id,
            stackable: item.stackable,
            qty,
            precheck_excess: fx.precheck_excess.contains(&alias),
            late: fx.late_inputs.contains(&alias),
        });
    }
    Ok(consumed)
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
