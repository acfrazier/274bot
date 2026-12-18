//! Fixture world: counts, stats, quests, supply and a synthetic recipe catalog.

use crate::acquire::dag::{
    DagNeed, DagPlan, DagVerdict, DagWorld, GatherOption, GroundSpawns, ItemFact, QuestProgress,
    ShopQuote, SkillGate, SkillLevels, Supply, ToolOption,
};
use crate::acquire::plan::Counts;
use crate::acquire::{BankSeen, BlockReason, SourceSet};
use api::bank_memory::Origin;
use api::recipes::{decode_fixture, RecipeCatalog};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) const COINS: i32 = crate::acquire::plan::COINS_ITEM_ID;
pub(super) const HAMMER: i32 = 7001;
pub(super) const PICKAXE: i32 = 7002;
pub(super) const AXE: i32 = 7003;
pub(super) const KNIFE: i32 = 7004;
pub(super) const IRON_ORE: i32 = 7010;
pub(super) const COAL: i32 = 7011;
pub(super) const IRON_BAR: i32 = 7012;
pub(super) const STEEL_BAR: i32 = 7013;
pub(super) const NAILS: i32 = 7014;
pub(super) const YEW_LOGS: i32 = 7020;
pub(super) const UNSTRUNG_YEW: i32 = 7021;
pub(super) const YEW_SHORTBOW: i32 = 7022;
pub(super) const BOW_STRING: i32 = 7023;
pub(super) const FLAX: i32 = 7024;
pub(super) const RING_MOULD: i32 = 7030;

#[derive(Default)]
pub(super) struct Stock {
    pub held: HashMap<i32, i32>,
    pub worn: HashMap<i32, i32>,
    pub banked: HashMap<i32, i32>,
    pub origin: Option<Origin>,
}

impl Counts for Stock {
    fn held(&self, id: i32) -> Option<i32> {
        Some(self.held.get(&id).copied().unwrap_or(0))
    }
    fn worn(&self, id: i32) -> Option<i32> {
        Some(self.worn.get(&id).copied().unwrap_or(0))
    }
    fn banked(&self, id: i32) -> Option<i32> {
        Some(self.banked.get(&id).copied().unwrap_or(0))
    }
    fn banked_origin(&self) -> Origin {
        self.origin.unwrap_or(Origin::Session)
    }
    fn bank_seen(&self) -> Option<BankSeen> {
        None
    }
    fn free_slots(&self) -> Option<i32> {
        None
    }
}

#[derive(Default)]
pub(super) struct Skills(pub HashMap<&'static str, u8>);

impl SkillLevels for Skills {
    fn level(&self, skill: &str) -> Option<u8> {
        self.0.get(skill).copied()
    }
}

#[derive(Default)]
pub(super) struct Quests(pub HashMap<&'static str, bool>);

impl QuestProgress for Quests {
    fn complete(&self, quest: &str) -> Option<bool> {
        self.0.get(quest).copied()
    }
}

/// An item's membership and stacking, named so a row reads at a glance.
#[derive(Clone, Copy)]
pub(super) enum Kind {
    Plain,
    Members,
    Stack,
}

impl Kind {
    fn flags(self) -> (bool, bool) {
        (matches!(self, Self::Members), matches!(self, Self::Stack))
    }
}

#[derive(Default)]
pub(super) struct Shelf {
    items: HashMap<i32, (String, bool, bool)>,
    shops: HashMap<i32, ShopQuote>,
    ground: HashMap<i32, u32>,
    gather: HashMap<i32, Vec<GatherOption>>,
}

impl Shelf {
    pub(super) fn item(mut self, id: i32, alias: &str, kind: Kind) -> Self {
        let (members, stackable) = kind.flags();
        self.items
            .insert(id, (alias.to_owned(), members, stackable));
        self
    }

    pub(super) fn shop(mut self, id: i32, gp: i32, baseline: i32) -> Self {
        let quote = ShopQuote {
            cost: gp,
            sell: 1000,
            delta: 0,
            baseline,
            restock_ticks: 100,
        };
        self.shops.insert(id, quote);
        self
    }

    pub(super) fn ground(mut self, id: i32, spawns: u32) -> Self {
        self.ground.insert(id, spawns);
        self
    }

    pub(super) fn gather(mut self, id: i32, option: GatherOption) -> Self {
        self.gather.entry(id).or_default().push(option);
        self
    }
}

impl Supply for Shelf {
    fn item(&self, id: i32) -> Option<ItemFact<'_>> {
        let (alias, members, stackable) = self.items.get(&id)?;
        Some(ItemFact {
            alias,
            name: alias,
            members: *members,
            stackable: *stackable,
        })
    }
    fn shop_offer(&self, id: i32, _members_world: bool) -> Option<ShopQuote> {
        self.shops.get(&id).copied()
    }
    fn ground_spawns(&self, id: i32, _members_world: bool) -> GroundSpawns {
        GroundSpawns {
            allowed: self.ground.get(&id).copied().unwrap_or(0),
            wilderness_only: false,
        }
    }
    fn gather_options(&self, id: i32) -> Vec<GatherOption> {
        self.gather.get(&id).cloned().unwrap_or_default()
    }
}

pub(super) fn mining(method: &str, level: u8) -> GatherOption {
    GatherOption {
        method: Arc::from(method),
        gates: vec![SkillGate {
            skill: "mining",
            level,
        }],
        quests: Vec::new(),
        members: false,
        tools: vec![ToolOption {
            item: PICKAXE,
            gate: None,
        }],
        consumes: Vec::new(),
    }
}

/// The nails chain's items and the ways to get them.
pub(super) fn smithy_shelf() -> Shelf {
    Shelf::default()
        .item(COINS, "coins", Kind::Stack)
        .item(HAMMER, "hammer", Kind::Plain)
        .item(PICKAXE, "bronze_pickaxe", Kind::Plain)
        .item(AXE, "bronze_axe", Kind::Plain)
        .item(KNIFE, "knife", Kind::Plain)
        .item(IRON_ORE, "iron_ore", Kind::Plain)
        .item(COAL, "coal", Kind::Plain)
        .item(IRON_BAR, "iron_bar", Kind::Plain)
        .item(STEEL_BAR, "steel_bar", Kind::Plain)
        .item(NAILS, "steel_nails", Kind::Stack)
        .item(YEW_LOGS, "yew_logs", Kind::Members)
        .item(UNSTRUNG_YEW, "unstrung_yew_shortbow", Kind::Members)
        .item(YEW_SHORTBOW, "yew_shortbow", Kind::Members)
        .item(BOW_STRING, "bow_string", Kind::Members)
        .item(FLAX, "flax", Kind::Members)
        .item(RING_MOULD, "ring_mould", Kind::Plain)
        .shop(HAMMER, 1, 5)
        .shop(PICKAXE, 1, 5)
        .shop(AXE, 16, 5)
        .shop(KNIFE, 6, 5)
        .shop(RING_MOULD, 5, 4)
        .gather(IRON_ORE, mining("mining.iron", 15))
        .gather(COAL, mining("mining.coal", 30))
        .gather(
            YEW_LOGS,
            GatherOption {
                method: Arc::from("woodcutting.yew"),
                gates: vec![SkillGate {
                    skill: "woodcutting",
                    level: 60,
                }],
                quests: Vec::new(),
                members: true,
                tools: vec![ToolOption {
                    item: AXE,
                    gate: None,
                }],
                consumes: Vec::new(),
            },
        )
}

/// A fixture recipe row under construction.
pub(super) struct Row(Value);

impl Row {
    pub(super) fn new(id: &str, kind: &str) -> Self {
        Self(json!({
            "id": id, "kind": kind, "skill": null, "level": 0, "members": false,
            "station": null, "inputs": [], "tools": [], "outputs": [], "returns": [],
            "chance": null, "stat_roll": false, "quest": null, "source": "fixture"
        }))
    }

    pub(super) fn skill(mut self, name: &str, level: u8) -> Self {
        self.0["skill"] = json!(name);
        self.0["level"] = json!(level);
        self
    }

    pub(super) fn members(mut self) -> Self {
        self.0["members"] = json!(true);
        self
    }

    pub(super) fn inputs(mut self, inputs: Value) -> Self {
        self.0["inputs"] = inputs;
        self
    }

    pub(super) fn tools(mut self, tools: Value) -> Self {
        self.0["tools"] = tools;
        self
    }

    pub(super) fn outputs(mut self, outputs: Value) -> Self {
        self.0["outputs"] = outputs;
        self
    }

    pub(super) fn returns(mut self, returns: Value) -> Self {
        self.0["returns"] = returns;
        self
    }

    pub(super) fn chance(mut self, num: u8, den: u8) -> Self {
        self.0["chance"] = json!([num, den]);
        self
    }

    pub(super) fn stat_roll(mut self) -> Self {
        self.0["stat_roll"] = json!(true);
        self
    }

    pub(super) fn quest(mut self, quest: &str) -> Self {
        self.0["quest"] = json!(quest);
        self
    }

    /// One unit of `item` is used up every `runs` runs.
    pub(super) fn upkeep(mut self, item: i32, runs: u32) -> Self {
        self.0["upkeep"] = json!([[item, runs]]);
        self
    }

    /// The script wants a free slot before it deletes anything.
    pub(super) fn needs_free_slot(mut self) -> Self {
        self.0["needs_free_slot"] = json!(true);
        self
    }

    pub(super) fn build(self) -> Value {
        self.0
    }
}

/// Recipes for the nails chain and the yew bow chain.
pub(super) fn smithy_recipes() -> Vec<Value> {
    vec![
        Row::new("smelt:steel_bar", "smelt")
            .skill("smithing", 30)
            .inputs(json!([[IRON_ORE, 1], [COAL, 2]]))
            .outputs(json!([[STEEL_BAR, 1]]))
            .build(),
        Row::new("smelt:iron_bar", "smelt")
            .skill("smithing", 15)
            .inputs(json!([[IRON_ORE, 1]]))
            .outputs(json!([[IRON_BAR, 1]]))
            .chance(1, 2)
            .build(),
        Row::new("smith:nails", "smith")
            .skill("smithing", 34)
            .inputs(json!([[STEEL_BAR, 1]]))
            .tools(json!([HAMMER]))
            .outputs(json!([[NAILS, 2]]))
            .build(),
        Row::new("fletch:unstrung_yew", "fletch")
            .skill("fletching", 65)
            .members()
            .inputs(json!([[YEW_LOGS, 1]]))
            .tools(json!([KNIFE]))
            .outputs(json!([[UNSTRUNG_YEW, 1]]))
            .build(),
        Row::new("fletch:yew_shortbow:string", "fletch")
            .skill("fletching", 65)
            .members()
            .inputs(json!([[UNSTRUNG_YEW, 1], [BOW_STRING, 1]]))
            .outputs(json!([[YEW_SHORTBOW, 1]]))
            .build(),
        Row::new("spin:bow_string", "spin")
            .skill("crafting", 10)
            .members()
            .inputs(json!([[FLAX, 1]]))
            .outputs(json!([[BOW_STRING, 1]]))
            .build(),
    ]
}

/// Filling an empty container at a free-world loc: the empty is used up.
pub(super) fn harvest_fill(id: &str, empty: i32, full: i32) -> Value {
    json!({
        "id": id, "kind": "container_fill", "locs": [7200], "npcs": [], "held": empty,
        "consumes_held": true, "outputs": [[full, 1]], "members": false, "free": true, "chance": null, "source": "fixture"
    })
}

pub(super) fn harvest_flax() -> Value {
    json!({
        "id": "pick:flax", "kind": "loc_pick", "locs": [7100], "npcs": [], "held": null,
        "consumes_held": false, "outputs": [[FLAX, 1]], "members": true, "free": false, "chance": null, "source": "fixture"
    })
}

/// Build a catalog from fixture rows, sorted as the family requires.
pub(super) fn catalog(mut recipes: Vec<Value>, mut harvests: Vec<Value>) -> RecipeCatalog {
    let key = |row: &Value| row["id"].as_str().unwrap_or_default().to_owned();
    recipes.sort_by_key(key);
    harvests.sort_by_key(key);
    let family = json!({
        "schema": 1,
        "facts": { "recipes": recipes, "harvests": harvests, "shops": [], "free_zones": [] }
    });
    decode_fixture(family.to_string().as_bytes()).expect("fixture catalog decodes")
}

/// Everything one test needs to ask for a plan.
pub(super) struct Scene {
    pub stock: Stock,
    pub skills: Skills,
    pub quests: Quests,
    pub shelf: Shelf,
    pub recipes: RecipeCatalog,
    pub members: bool,
}

impl Scene {
    pub(super) fn new(shelf: Shelf, recipes: RecipeCatalog) -> Self {
        Self {
            stock: Stock::default(),
            skills: Skills::default(),
            quests: Quests::default(),
            shelf,
            recipes,
            members: true,
        }
    }

    pub(super) fn skill(mut self, name: &'static str, level: u8) -> Self {
        self.skills.0.insert(name, level);
        self
    }

    pub(super) fn coins(mut self, gp: i32) -> Self {
        self.stock.held.insert(COINS, gp);
        self
    }

    pub(super) fn plan_with(
        &self,
        item: i32,
        target: i32,
        sources: SourceSet,
        protected_slots: u8,
    ) -> Result<DagVerdict, BlockReason> {
        let world = DagWorld {
            counts: &self.stock,
            skills: &self.skills,
            quests: &self.quests,
            supply: &self.shelf,
            recipes: &self.recipes,
            members: self.members,
        };
        let need = DagNeed {
            item,
            target,
            sources,
            protected_slots,
        };
        crate::acquire::dag::plan_dag(&need, &world)
    }

    /// Plan with every source open.
    pub(super) fn plan(&self, item: i32, target: i32) -> Result<DagPlan, BlockReason> {
        match self.plan_with(item, target, all_sources(), 0)? {
            DagVerdict::Plan(plan) => Ok(plan),
            other => panic!("expected a plan, got {other:?}"),
        }
    }
}

pub(super) fn all_sources() -> SourceSet {
    SourceSet::PACK
        | SourceSet::WORN
        | SourceSet::BANK
        | SourceSet::SHOP
        | SourceSet::GROUND
        | SourceSet::GATHER
        | SourceSet::CRAFT
}
