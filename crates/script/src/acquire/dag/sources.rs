//! Candidate sources for one item: shop, ground spawn, gather method, world
//! harvest. Recipes are in `craft`.

use super::ledger::{worn_count, COINS};
use super::model::{DagNodeOp, GatherOption, HarvestOp, ToolOption};
use super::search::{
    gather_cost, ground_cost, members_gate, quest_gate, shop_cost, skill_gate, Fail, Found, Path,
    RawStep, Search, State, CATALOG_ACTION_TICKS, WORLD_ACTION_TICKS,
};
use crate::acquire::{BlockReason, SourceSet};
use api::recipes::Harvest;
use std::sync::Arc;

const KIND_SHOP: u8 = 1;
const KIND_GROUND: u8 = 2;
const KIND_GATHER: u8 = 3;
const KIND_HARVEST: u8 = 4;
const KIND_TOOL: u8 = 9;

fn ceil_div(count: i32, per: i32) -> i32 {
    (count.max(0) + per.max(1) - 1) / per.max(1)
}

impl Search<'_> {
    pub(super) fn shop(&self, base: &State, item: i32, qty: i32, found: &mut Found) {
        if !self.sources.contains(SourceSet::SHOP) {
            return;
        }
        let Some(quote) = self.world.supply.shop_offer(item, self.world.members) else {
            return;
        };
        let gp = quote.total_gp(qty);
        let mut trial = base.clone();
        let (pack, bank) = self.coins(&mut trial);
        if gp > i64::from(pack) + i64::from(bank) {
            found.refuse(Fail(BlockReason::TooFewCoins {
                needed: gp,
                held: i64::from(pack),
                banked: i64::from(bank),
            }));
            return;
        }
        self.take(&mut trial, COINS, i32::try_from(gp).unwrap_or(i32::MAX));
        trial.coin_reserve += gp;
        let step = RawStep::leaf(item, qty, DagNodeOp::ShopBuy { est_cost_gp: gp });
        trial.push(step, shop_cost(&quote, qty, gp));
        found.offer(base, trial, KIND_SHOP);
    }

    pub(super) fn ground(&self, base: &State, item: i32, qty: i32, found: &mut Found) {
        if !self.sources.contains(SourceSet::GROUND) {
            return;
        }
        let spawns = self.world.supply.ground_spawns(item, self.world.members);
        if spawns.allowed == 0 {
            if spawns.wilderness_only {
                found.refuse(Fail(BlockReason::WildernessDisabled {
                    step_item: super::search::alias(self.world, item),
                }));
            }
            return;
        }
        let mut trial = base.clone();
        let step = RawStep::leaf(item, qty, DagNodeOp::GroundTake);
        trial.push(step, ground_cost(qty, spawns.allowed));
        found.offer(base, trial, KIND_GROUND);
    }

    pub(super) fn gather(&self, base: &State, item: i32, qty: i32, path: Path, found: &mut Found) {
        if !self.sources.contains(SourceSet::GATHER) {
            return;
        }
        for option in self.world.supply.gather_options(item) {
            let outcome = self.gather_one(base, item, qty, path, &option);
            found.settle(outcome, base, KIND_GATHER);
        }
    }

    fn gather_one(
        &self,
        base: &State,
        item: i32,
        qty: i32,
        path: Path,
        option: &GatherOption,
    ) -> Result<State, Fail> {
        members_gate(self.world, option.members, item)?;
        for gate in &option.gates {
            skill_gate(self.world, *gate, item)?;
        }
        for quest in &option.quests {
            quest_gate(self.world, quest, item)?;
        }
        let mut trial = self.pick_tool(base, &option.tools, item, path)?;
        for (used, count) in &option.consumes {
            self.acquire(&mut trial, *used, count.saturating_mul(qty), path)?;
        }
        let mut step = RawStep::leaf(
            item,
            qty,
            DagNodeOp::GatherNode {
                harvest: HarvestOp::Catalog {
                    method: Arc::clone(&option.method),
                },
            },
        );
        step.consumes = option
            .consumes
            .iter()
            .map(|(used, count)| (*used, count.saturating_mul(qty)))
            .collect();
        trial.push(step, gather_cost(qty, CATALOG_ACTION_TICKS));
        Ok(trial)
    }

    /// The cheapest usable tool of a method. No tools means none is needed.
    fn pick_tool(
        &self,
        base: &State,
        tools: &[ToolOption],
        item: i32,
        path: Path,
    ) -> Result<State, Fail> {
        if tools.is_empty() {
            return Ok(base.clone());
        }
        let mut found = Found::default();
        for tool in tools {
            let outcome = self.one_tool(base, tool, item, path);
            found.settle(outcome, base, KIND_TOOL);
        }
        found.into_result()
    }

    fn one_tool(
        &self,
        base: &State,
        tool: &ToolOption,
        item: i32,
        path: Path,
    ) -> Result<State, Fail> {
        if let Some(gate) = tool.gate {
            skill_gate(self.world, gate, item)?;
        }
        let mut trial = base.clone();
        if worn_count(self.world.counts, self.sources, tool.item) > 0 {
            trial.ledger.ready_worn_tool(tool.item);
            return Ok(trial);
        }
        self.acquire_tool(&mut trial, tool.item, path)?;
        Ok(trial)
    }

    pub(super) fn harvest(&self, base: &State, item: i32, qty: i32, path: Path, found: &mut Found) {
        if !self.sources.contains(SourceSet::GATHER) {
            return;
        }
        for harvest in self.world.recipes.harvests_by_output_id(item) {
            let outcome = self.harvest_one(base, item, qty, path, harvest);
            found.settle(outcome, base, KIND_HARVEST);
        }
    }

    fn harvest_one(
        &self,
        base: &State,
        item: i32,
        qty: i32,
        path: Path,
        harvest: &Harvest,
    ) -> Result<State, Fail> {
        members_gate(self.world, harvest.members_only(), item)?;
        let per = harvest
            .outputs
            .iter()
            .find(|out| out.item == item)
            .map_or(1, |out| i32::try_from(out.count).unwrap_or(1));
        let actions = ceil_div(qty, per);
        let attempts = harvest.chance.map_or(actions, |(num, den)| {
            ceil_div(actions.saturating_mul(i32::from(den)), i32::from(num))
        });
        let mut trial = base.clone();
        let mut consumed = Vec::new();
        if let Some(held) = harvest.held {
            if harvest.consumes_held {
                self.acquire(&mut trial, held, actions, path)?;
                consumed.push((held, actions));
            } else {
                self.acquire_tool(&mut trial, held, path)?;
            }
        }
        let op = DagNodeOp::GatherNode {
            harvest: HarvestOp::World {
                harvest: Arc::clone(&harvest.id),
                kind: harvest.kind,
            },
        };
        let mut step = RawStep::leaf(item, qty, op);
        step.consumes = consumed;
        step.produces = harvest
            .outputs
            .iter()
            .map(|out| {
                (
                    out.item,
                    i32::try_from(out.count)
                        .unwrap_or(1)
                        .saturating_mul(actions),
                )
            })
            .collect();
        trial.push(step, gather_cost(attempts, WORLD_ACTION_TICKS));
        Ok(trial)
    }
}
