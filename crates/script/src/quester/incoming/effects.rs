//! Engine effects of shipped 289/377 actions, including branch-specific
//! stage-only receipts. Unlisted actions receive no consumption credit.
use crate::quester::path::{PredicateDocument, StepDocument};

#[derive(Default)]
pub(super) struct Effects {
    pub inputs: &'static [(&'static str, i32)],
    pub outputs: &'static [(&'static str, i32)],
    pub additional: &'static [(&'static str, i32)],
    pub early_outputs: &'static [(&'static str, i32)],
    pub late_inputs: &'static [&'static str],
    pub repeated_output: Option<(&'static str, i32)>,
    pub minimum_free: i32,
    pub free_after: i32,
    pub partial_inputs: bool,
    pub precheck_excess: &'static [&'static str],
}

fn exchange(inputs: &'static [(&'static str, i32)], output: &'static str) -> Effects {
    Effects {
        inputs,
        repeated_output: Some((output, 1)),
        ..Effects::default()
    }
}

fn expects(predicate: &PredicateDocument, alias: &str) -> bool {
    match predicate {
        PredicateDocument::Fact { kind, args, .. } => {
            matches!(kind.as_str(), "has_item" | "item_count_at_least")
                && args.get("obj").and_then(|v| v.as_str()) == Some(alias)
        }
        PredicateDocument::All(items) | PredicateDocument::Any(items) => {
            items.iter().any(|item| expects(item, alias))
        }
        PredicateDocument::Not(_) => false,
    }
}

#[path = "effects/interact.rs"]
mod interact;
#[path = "effects/talk.rs"]
mod talk;
#[path = "effects/use_on.rs"]
mod use_on;

/// A per-NPC or per-item receipt: the effects it admits, or `None` to pass.
pub(super) type Receipt = fn(&Facts<'_>) -> Option<Effects>;

/// The first receipt in table order whose key matches decides the effects.
pub(super) fn lookup(
    tables: &[&[(&str, Receipt)]],
    key: &str,
    facts: &Facts<'_>,
) -> Option<Effects> {
    tables
        .iter()
        .flat_map(|table| table.iter())
        .filter(|(admitted, _)| *admitted == key)
        .find_map(|(_, receipt)| receipt(facts))
}

/// The authored facts an action's engine receipt depends on.
pub(super) struct Facts<'a> {
    step: &'a StepDocument,
    target: Option<&'a serde_json::Value>,
    item_target: &'a str,
    held: &'a str,
}

impl<'a> Facts<'a> {
    fn new(step: &'a StepDocument) -> Self {
        let target = step.args.get("target");
        Self {
            step,
            target,
            item_target: target
                .and_then(|v| v.get("item"))
                .and_then(|v| v.as_str())
                .unwrap_or(""),
            held: target
                .and_then(|v| v.get("held"))
                .and_then(|v| v.as_str())
                .unwrap_or(""),
        }
    }

    fn text(&self, key: &str) -> &'a str {
        self.step
            .args
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
    }

    fn wants(&self, alias: &str) -> bool {
        expects(&self.step.settle, alias)
    }
}

pub(super) fn for_step(step: &StepDocument) -> Effects {
    let facts = Facts::new(step);
    if step.kind == "talk" {
        return talk::effects(&facts);
    }
    if step.kind == "make" && facts.text("product") == "bronze_bar" {
        // skill_smithing/scripts/smelting/smelting.rs2:191-197,221-224.
        return exchange(&[("copper_ore", 1), ("tin_ore", 1)], "bronze_bar");
    }
    if step.kind == "make" && facts.text("product") == "ball_of_wool" {
        // 289 skill_crafting/scripts/spinning/spinning.rs2:74-79.
        return exchange(&[("wool", 1)], "ball_of_wool");
    }
    if step.kind == "use_on" {
        return use_on::effects(&facts);
    }
    if step.kind == "interact" {
        return interact::effects(&facts);
    }
    Effects::default()
}
