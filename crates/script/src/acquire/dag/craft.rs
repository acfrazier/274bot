//! Recipe candidates: transformations of held ingredients.

use super::model::{DagNodeOp, Process, SkillGate};
use super::search::{
    members_gate, process_cost, quest_gate, skill_gate, Fail, Found, Path, RawStep, Search, State,
};
use crate::acquire::SourceSet;
use api::recipes::{Recipe, RecipeKind};

const KIND_CRAFT: u8 = 5;
/// A failure roll that depends on stats gets one extra attempt per this many
/// needed, and at least one.
const STAT_ROLL_MARGIN_DIVISOR: u32 = 3;
/// A fixed failure chance gets this many attempts beyond its expected count.
const CHANCE_MARGIN: u32 = 2;

/// Runs needed for `qty` units and the attempts to start with, so a chance
/// step has the inputs to finish on one trip.
fn runs(recipe: &Recipe, item: i32, qty: i32) -> (u32, u32) {
    let per = recipe.yield_of(item).max(1);
    let need = u32::try_from(qty).unwrap_or(0);
    let processes = need.div_ceil(per);
    let attempts = match recipe.chance {
        Some((num, den)) => {
            let expected = (processes * u32::from(den)).div_ceil(u32::from(num));
            expected + if den > num { CHANCE_MARGIN } else { 0 }
        }
        None if recipe.stat_roll => processes + processes.div_ceil(STAT_ROLL_MARGIN_DIVISOR).max(1),
        None => processes,
    };
    (processes, attempts)
}

fn process_op(recipe: &Recipe, processes: u32, attempts: u32) -> DagNodeOp {
    let process = Process {
        recipe: std::sync::Arc::clone(&recipe.id),
        processes,
        attempts,
    };
    match recipe.kind {
        RecipeKind::Smelt => DagNodeOp::Smelt(process),
        RecipeKind::Smith => DagNodeOp::Smith(process),
        RecipeKind::Spin => DagNodeOp::SpinWheel(process),
        RecipeKind::Cook => DagNodeOp::Cook(process),
        RecipeKind::Fletch | RecipeKind::Craft | RecipeKind::Combine | RecipeKind::Mill => {
            DagNodeOp::CraftUseOn(process)
        }
    }
}

fn scaled(count: u32, times: u32) -> i32 {
    i32::try_from(count.saturating_mul(times)).unwrap_or(i32::MAX)
}

impl Search<'_> {
    pub(super) fn craft(&self, base: &State, item: i32, qty: i32, path: Path, found: &mut Found) {
        if !self.sources.contains(SourceSet::CRAFT) {
            return;
        }
        for recipe in self.world.recipes.by_output_id(item) {
            let outcome = self.craft_one(base, item, qty, path, recipe);
            found.settle(outcome, base, KIND_CRAFT);
        }
    }

    fn craft_one(
        &self,
        base: &State,
        item: i32,
        qty: i32,
        path: Path,
        recipe: &Recipe,
    ) -> Result<State, Fail> {
        members_gate(self.world, recipe.members, item)?;
        if let Some(quest) = &recipe.quest {
            quest_gate(self.world, quest, item)?;
        }
        if let Some(skill) = recipe.skill.filter(|_| recipe.level > 0) {
            let gate = SkillGate {
                skill: skill.name(),
                level: recipe.level,
            };
            skill_gate(self.world, gate, item)?;
        }
        let (processes, attempts) = runs(recipe, item, qty);
        let mut trial = base.clone();
        for input in recipe.inputs.iter() {
            self.acquire(&mut trial, input.item, scaled(input.count, attempts), path)?;
        }
        for up in recipe.upkeep.iter() {
            let units = i32::try_from(up.units_for(attempts)).unwrap_or(i32::MAX);
            self.acquire(&mut trial, up.item, units, path)?;
        }
        for tool in recipe.tools.iter() {
            self.acquire_tool(&mut trial, *tool, path)?;
        }
        self.finish_recipe(&mut trial, recipe, (item, qty), (processes, attempts));
        Ok(trial)
    }

    /// Record the step and hand the surplus, extra outputs and returned
    /// containers back to the ledger for later branches.
    fn finish_recipe(
        &self,
        trial: &mut State,
        recipe: &Recipe,
        want: (i32, i32),
        (processes, attempts): (u32, u32),
    ) {
        let (item, qty) = want;
        let mut step = RawStep::new(item, qty, process_op(recipe, processes, attempts));
        step.consumes = recipe
            .inputs
            .iter()
            .map(|input| (input.item, scaled(input.count, attempts)))
            .collect();
        for up in recipe.upkeep.iter() {
            let used = attempts.div_ceil(up.runs.max(1));
            step.consumes.push((up.item, scaled(used, 1)));
            self.add(trial, up.item, scaled(up.units_for(attempts) - used, 1));
        }
        step.produces = recipe
            .outputs
            .iter()
            .chain(recipe.returns.iter())
            .map(|out| (out.item, scaled(out.count, processes)))
            .collect();
        step.junk = if recipe.may_fail() {
            scaled(attempts - processes, 1)
        } else {
            0
        };
        step.needs_free_slot = recipe.needs_free_slot;
        for (made, count) in step.produces.clone() {
            let kept = if made == item { count - qty } else { count };
            self.add(trial, made, kept);
        }
        trial.push(step, process_cost(recipe, attempts));
    }
}
