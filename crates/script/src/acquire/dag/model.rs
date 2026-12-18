//! The plan the search compiles and the facts it reads.
//!
//! Facts sit behind traits so the search stays pure: the planner reads
//! stock, stats, quests, shops, ground spawns and gather methods only through
//! [`DagWorld`].

use crate::acquire::plan::Counts;
use crate::acquire::SourceSet;
use crate::native_bank::Withdrawal;
use api::recipes::{HarvestKind, RecipeCatalog};
use std::sync::Arc;

/// What to acquire: a final held count, never an amount to add.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagNeed {
    pub item: i32,
    pub target: i32,
    pub sources: SourceSet,
    /// Pack slots held by items the plan must not touch (unbankables and the
    /// caller's keep list). The plan works in the remaining slots.
    pub protected_slots: u8,
}

/// One recipe run: the recipe row plus how many times to run it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub recipe: Arc<str>,
    /// Runs needed for the target, before any over-provisioning for chance.
    pub processes: u32,
    /// Runs to start with: `processes` plus the margin a failure roll needs.
    pub attempts: u32,
}

/// How a skill-free harvest is carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarvestOp {
    /// A woodcutting, mining or fishing method of the gather catalog.
    Catalog { method: Arc<str> },
    /// A fill, shear, milking or pick row of the recipe catalog.
    World {
        harvest: Arc<str>,
        kind: HarvestKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DagNodeOp {
    /// Already carried. The executor skips it.
    InPack,
    /// Covered by `DagPlan::initial_withdrawals`.
    InBank,
    /// Bought from the nearest eligible shop.
    ShopBuy {
        est_cost_gp: i64,
    },
    /// Taken from a static map spawn.
    GroundTake,
    GatherNode {
        harvest: HarvestOp,
    },
    Smelt(Process),
    Smith(Process),
    /// Items used on each other or on a station: fletching, crafting, dough.
    CraftUseOn(Process),
    Cook(Process),
    SpinWheel(Process),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagStep {
    pub item_id: i32,
    /// Units of `item_id` this action adds across every trip.
    pub target_qty: i32,
    /// Units added on the fullest single trip: `target_qty` when the pack
    /// fits the whole plan.
    pub batch_qty: i32,
    /// True when `batch_qty < target_qty`, so each trip's output moves to the
    /// bank before the next trip starts.
    pub bank_between_batches: bool,
    /// The action, with the run counts of that fullest trip. An action only a
    /// later trip needs is still a step: the plan lists every action of every
    /// trip, each once.
    pub op: DagNodeOp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagPlan {
    /// Leaves first, the requested item last.
    pub steps: Box<[DagStep]>,
    /// Banked ingredients, tools and coins to take out for the first trip. A
    /// later trip draws the rest of the bank's stock when it reopens the bank.
    pub initial_withdrawals: Box<[Withdrawal]>,
    /// Coins every shop step needs, across all trips.
    pub coin_reserve: i64,
    /// The most working slots one trip holds at once.
    pub peak_working_slots: u8,
    /// Trips needed to reach the target: more than one means the pack cannot
    /// hold the whole plan.
    pub trips: u32,
    /// An estimate of the ticks the whole plan takes, for ranking.
    pub est_ticks: u32,
}

/// What planning decided before any world work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DagVerdict {
    /// The pack and worn items already cover the target.
    Satisfied,
    /// The bank has not been seen this session. Open it first: every
    /// ingredient, tool and coin count is then known exactly.
    NeedsBankScan,
    Plan(DagPlan),
}

/// One item's identity and the facts slot arithmetic needs.
#[derive(Debug, Clone, Copy)]
pub struct ItemFact<'a> {
    pub alias: &'a str,
    pub name: &'a str,
    pub members: bool,
    pub stackable: bool,
}

/// A shop's opening terms for one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShopQuote {
    pub cost: i32,
    pub sell: i32,
    pub delta: i32,
    pub baseline: i32,
    pub restock_ticks: i32,
}

impl ShopQuote {
    /// Whole stock refills needed to buy `units`: one when the shelf holds them.
    pub fn waves(&self, units: i32) -> i32 {
        let per_wave = self.baseline.max(1);
        (units.max(1) + per_wave - 1) / per_wave
    }

    /// Gp for `units`, pricing each unit at the stock left by those before it.
    pub fn total_gp(&self, units: i32) -> i64 {
        let mut left = units.max(0);
        let mut total = 0i64;
        while left > 0 {
            let wave = left.min(self.baseline.max(1));
            for bought in 0..wave {
                total = total.saturating_add(api::shop_facts::unit_price_values(
                    self.cost,
                    self.baseline,
                    self.sell,
                    self.delta,
                    self.baseline - bought,
                ));
            }
            left -= wave;
        }
        total
    }
}

/// A stat level a gather method or tool asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillGate {
    /// The lowercase stat name, as the client's skill table spells it.
    pub skill: &'static str,
    pub level: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOption {
    pub item: i32,
    pub gate: Option<SkillGate>,
}

/// One way to gather an item: a method of the gather catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatherOption {
    pub method: Arc<str>,
    pub gates: Vec<SkillGate>,
    /// Quests that must be complete, by quest key.
    pub quests: Vec<Arc<str>>,
    pub members: bool,
    /// Any one of these tools does the job.
    pub tools: Vec<ToolOption>,
    /// Items one action uses up: bait and feathers.
    pub consumes: Vec<(i32, i32)>,
}

/// Ground spawn availability for one item under the active world & wilderness rules.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GroundSpawns {
    pub allowed: u32,
    pub wilderness_only: bool,
}

/// Item, shop, ground and gather facts of the selected revision.
pub trait Supply {
    fn item(&self, id: i32) -> Option<ItemFact<'_>>;
    /// The cheapest shop stocking `id` for this world, if any.
    fn shop_offer(&self, id: i32, members_world: bool) -> Option<ShopQuote>;
    /// Ground spawns of `id` this world loads.
    fn ground_spawns(&self, id: i32, members_world: bool) -> GroundSpawns;
    fn gather_options(&self, id: i32) -> Vec<GatherOption>;
}

/// The player's stat levels by lowercase stat name. `None` is unobserved, and
/// an unobserved level never satisfies a gate.
pub trait SkillLevels {
    fn level(&self, skill: &str) -> Option<u8>;
}

/// Whether a quest is complete, by quest key. `None` is unobserved, and an
/// unobserved quest never satisfies a gate.
pub trait QuestProgress {
    fn complete(&self, quest: &str) -> Option<bool>;
}

/// Everything immutable one planning call reads.
#[derive(Clone, Copy)]
pub struct DagWorld<'a> {
    pub counts: &'a dyn Counts,
    pub skills: &'a dyn SkillLevels,
    pub quests: &'a dyn QuestProgress,
    pub supply: &'a dyn Supply,
    pub recipes: &'a RecipeCatalog,
    pub members: bool,
}
