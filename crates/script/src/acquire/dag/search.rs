//! Bounded, cycle-free search for the cheapest way to hold an item.
//!
//! A node asks the ledger first. A shortfall is produced by the best of
//! every allowed source: a shop, a ground spawn, a gather method or world
//! harvest, or a recipe whose inputs are acquired the same way one level
//! deeper. Gates refuse a branch before it expands.
//!
//! Tick costs are planning estimates in game ticks, grounded in the timings of
//! the native machines: they order candidates and report progress, never gate
//! a decision. Gates refuse a branch before it expands, and the most
//! actionable refusal survives when every branch fails.

use super::ledger::{seed_counts, Ledger, Taken, COINS};
use super::model::{DagNodeOp, DagWorld, ShopQuote, SkillGate};
use super::{MAX_DAG_DEPTH, MAX_DAG_NODES};
use crate::acquire::{BlockReason, SourceSet};
use api::recipes::Recipe;
use std::sync::Arc;

/// One planned action with the item flow slot arithmetic needs.
#[derive(Debug, Clone)]
pub(super) struct RawStep {
    pub item: i32,
    /// Units the step adds toward its consumers.
    pub qty: i32,
    pub op: DagNodeOp,
    pub consumes: Vec<(i32, i32)>,
    pub produces: Vec<(i32, i32)>,
    /// Failed runs leave a burnt or spoilt item each, which holds a slot
    /// until it is dropped; a lucky run of a chance step holds one as well.
    pub junk: i32,
    /// The script refuses to start with a full pack (`inv_freespace < 1`
    /// before it deletes inputs), so a slot must be free first.
    pub needs_free_slot: bool,
}

impl RawStep {
    /// A step that adds `qty` units of `item` and consumes nothing.
    pub(super) fn leaf(item: i32, qty: i32, op: DagNodeOp) -> Self {
        Self::new(item, qty, op)
    }

    pub(super) fn new(item: i32, qty: i32, op: DagNodeOp) -> Self {
        Self {
            item,
            qty,
            op,
            consumes: Vec::new(),
            produces: vec![(item, qty)],
            junk: 0,
            needs_free_slot: false,
        }
    }

    /// Whether a second request for the same item can raise this step's count.
    fn merges(&self, other: &Self) -> bool {
        self.item == other.item
            && self.consumes.is_empty()
            && other.consumes.is_empty()
            && match (&self.op, &other.op) {
                (DagNodeOp::InPack, DagNodeOp::InPack)
                | (DagNodeOp::InBank, DagNodeOp::InBank)
                | (DagNodeOp::GroundTake, DagNodeOp::GroundTake)
                | (DagNodeOp::ShopBuy { .. }, DagNodeOp::ShopBuy { .. }) => true,
                (
                    DagNodeOp::GatherNode { harvest: left },
                    DagNodeOp::GatherNode { harvest: right },
                ) => left == right,
                _ => false,
            }
    }

    fn absorb(&mut self, other: Self) {
        self.qty += other.qty;
        for (item, count) in other.produces {
            match self.produces.iter_mut().find(|(have, _)| *have == item) {
                Some((_, total)) => *total += count,
                None => self.produces.push((item, count)),
            }
        }
        if let (DagNodeOp::ShopBuy { est_cost_gp }, DagNodeOp::ShopBuy { est_cost_gp: more }) =
            (&mut self.op, other.op)
        {
            *est_cost_gp += more;
        }
    }
}

/// A partial plan: what the search has decided so far.
#[derive(Debug, Clone, Default)]
pub(super) struct State {
    pub ledger: Ledger,
    pub steps: Vec<RawStep>,
    pub cost: Cost,
    /// Steps that do world work; pack and bank leaves are free.
    pub nodes: usize,
    pub coin_reserve: i64,
    /// Coins sit in the pack at some point of the plan: carried, or withdrawn
    /// to spend. They take one slot.
    pub coins_carried: bool,
}

impl State {
    pub(super) fn push(&mut self, step: RawStep, cost: Cost) {
        self.cost = self.cost.plus(cost);
        if let Some(existing) = self.steps.iter_mut().find(|have| have.merges(&step)) {
            existing.absorb(step);
            return;
        }
        if !matches!(step.op, DagNodeOp::InPack | DagNodeOp::InBank) {
            self.nodes += 1;
        }
        self.steps.push(step);
    }
}

/// The items on the path from the request to the node being produced.
#[derive(Debug, Clone, Copy)]
pub(super) struct Path {
    ids: [i32; MAX_DAG_DEPTH as usize + 2],
    pub depth: u8,
}

impl Path {
    pub(super) fn root() -> Self {
        Self {
            ids: [0; MAX_DAG_DEPTH as usize + 2],
            depth: 0,
        }
    }

    fn contains(&self, item: i32) -> bool {
        self.ids[..usize::from(self.depth)].contains(&item)
    }

    pub(super) fn child(self, item: i32) -> Self {
        let mut next = self;
        if let Some(slot) = next.ids.get_mut(usize::from(self.depth)) {
            *slot = item;
        }
        next.depth = self.depth.saturating_add(1);
        next
    }
}

/// The best candidate so far and the most actionable refusal.
#[derive(Default)]
pub(super) struct Found {
    best: Option<(RankKey, State)>,
    fail: Option<Fail>,
    seq: u32,
}

impl Found {
    /// Offer a finished candidate. `kind` and the call order fix its place
    /// among equals, so the choice never depends on hashing or timing.
    pub(super) fn offer(&mut self, base: &State, trial: State, kind: u8) {
        self.seq += 1;
        if trial.nodes > MAX_DAG_NODES {
            self.refuse(Fail::supply());
            return;
        }
        let canonical = (u32::from(kind) << 16) | self.seq;
        let key = RankKey::new(trial.cost.since(base.cost), canonical);
        if self.best.as_ref().is_none_or(|(held, _)| key < *held) {
            self.best = Some((key, trial));
        }
    }

    pub(super) fn refuse(&mut self, fail: Fail) {
        self.fail = Some(fail.best(self.fail.take()));
    }

    pub(super) fn settle(&mut self, outcome: Result<State, Fail>, base: &State, kind: u8) {
        match outcome {
            Ok(trial) => self.offer(base, trial, kind),
            Err(fail) => self.refuse(fail),
        }
    }

    pub(super) fn into_result(self) -> Result<State, Fail> {
        match self.best {
            Some((_, state)) => Ok(state),
            None => Err(self.fail.unwrap_or_else(Fail::supply)),
        }
    }
}

pub(super) struct Search<'a> {
    pub world: &'a DagWorld<'a>,
    pub sources: SourceSet,
    pub bank_ok: bool,
}

impl Search<'_> {
    pub(super) fn seed(&self, id: i32) -> (i32, i32) {
        seed_counts(self.world.counts, self.sources, self.bank_ok, id)
    }

    pub(super) fn take(&self, st: &mut State, id: i32, want: i32) -> Taken {
        st.ledger.take(id, want, &|row| self.seed(row))
    }

    pub(super) fn add(&self, st: &mut State, id: i32, count: i32) {
        st.ledger.add(id, count, &|row| self.seed(row));
    }

    /// Coins left in the pack and the bank.
    pub(super) fn coins(&self, st: &mut State) -> (i32, i32) {
        st.ledger.remaining(COINS, &|row| self.seed(row))
    }

    /// Cover `qty` units of `item` from the ledger, or produce the rest.
    pub(super) fn acquire(
        &self,
        st: &mut State,
        item: i32,
        qty: i32,
        path: Path,
    ) -> Result<(), Fail> {
        let missing = qty - self.take_stock(st, item, qty);
        if missing <= 0 {
            return Ok(());
        }
        self.produce(st, item, missing, path)
    }

    /// A tool is acquired once and then reused by every later step.
    pub(super) fn acquire_tool(&self, st: &mut State, item: i32, path: Path) -> Result<(), Fail> {
        if st.ledger.tool_ready(item) {
            return Ok(());
        }
        self.acquire(st, item, 1, path)?;
        st.ledger.ready_tool(item);
        Ok(())
    }

    /// Claim ledger stock and record the pack and bank leaves. Returns the
    /// units covered.
    fn take_stock(&self, st: &mut State, item: i32, qty: i32) -> i32 {
        let taken = self.take(st, item, qty);
        if taken.pack > 0 {
            st.push(
                RawStep::leaf(item, taken.pack, DagNodeOp::InPack),
                Cost::default(),
            );
        }
        if taken.bank > 0 {
            st.push(
                RawStep::leaf(item, taken.bank, DagNodeOp::InBank),
                Cost::default(),
            );
        }
        taken.total()
    }

    fn produce(&self, st: &mut State, item: i32, qty: i32, path: Path) -> Result<(), Fail> {
        let blocked =
            path.depth > MAX_DAG_DEPTH || st.nodes >= MAX_DAG_NODES || path.contains(item);
        if blocked {
            return Err(generic_refusal(self.world, item, None));
        }
        let child = path.child(item);
        let mut found = Found::default();
        self.shop(st, item, qty, &mut found);
        self.ground(st, item, qty, &mut found);
        self.gather(st, item, qty, child, &mut found);
        self.harvest(st, item, qty, child, &mut found);
        self.craft(st, item, qty, child, &mut found);
        match found.into_result() {
            Ok(state) => {
                *st = state;
                Ok(())
            }
            Err(fail) => Err(generic_refusal(self.world, item, Some(fail))),
        }
    }
}

const SHOP_APPROACH_TICKS: u32 = 45;
const GROUND_APPROACH_TICKS: u32 = 40;
const GROUND_STEP_TICKS: u32 = 4;
/// A taken spawn comes back after the engine's default 100-tick respawn.
const GROUND_RESPAWN_TICKS: u32 = 100;
const GATHER_APPROACH_TICKS: u32 = 45;
/// One catalog gather action: a chop, a swing or a cast, averaged.
pub(super) const CATALOG_ACTION_TICKS: u32 = 8;
/// One pick, fill, shear or milking.
pub(super) const WORLD_ACTION_TICKS: u32 = 4;
const STATION_APPROACH_TICKS: u32 = 35;
const PROCESS_TICKS: u32 = 4;

/// Additive cost of a partial plan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Cost {
    pub ticks: u32,
    pub legs: u8,
    pub chance: bool,
    pub coins: i64,
}

impl Cost {
    pub(super) fn plus(self, other: Self) -> Self {
        Self {
            ticks: self.ticks.saturating_add(other.ticks),
            legs: self.legs.saturating_add(other.legs),
            chance: self.chance || other.chance,
            coins: self.coins.saturating_add(other.coins),
        }
    }

    /// What `self` added over `base`.
    pub(super) fn since(self, base: Self) -> Self {
        Self {
            ticks: self.ticks.saturating_sub(base.ticks),
            legs: self.legs.saturating_sub(base.legs),
            chance: self.chance && !base.chance,
            coins: self.coins.saturating_sub(base.coins),
        }
    }
}

/// Orders candidates: fewer ticks, then fewer trips, then no chance step,
/// then fewer coins, then the candidate's fixed position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct RankKey {
    ticks: u32,
    legs: u8,
    chance: bool,
    coins: i64,
    canonical: u32,
}

impl RankKey {
    pub(super) fn new(cost: Cost, canonical: u32) -> Self {
        Self {
            ticks: cost.ticks,
            legs: cost.legs,
            chance: cost.chance,
            coins: cost.coins,
            canonical,
        }
    }
}

pub(super) fn shop_cost(quote: &ShopQuote, units: i32, gp: i64) -> Cost {
    let waits = u32::try_from(quote.waves(units) - 1).unwrap_or(0);
    let restock = u32::try_from(quote.restock_ticks).unwrap_or(0);
    Cost {
        ticks: SHOP_APPROACH_TICKS.saturating_add(waits.saturating_mul(restock)),
        legs: 1,
        chance: false,
        coins: gp,
    }
}

pub(super) fn ground_cost(units: i32, spawns: u32) -> Cost {
    let units = u32::try_from(units).unwrap_or(0);
    let near = units.min(spawns).saturating_sub(1);
    let waiting = units.saturating_sub(spawns.max(1));
    Cost {
        ticks: GROUND_APPROACH_TICKS
            .saturating_add(near.saturating_mul(GROUND_STEP_TICKS))
            .saturating_add(waiting.saturating_mul(GROUND_RESPAWN_TICKS)),
        legs: 1,
        ..Cost::default()
    }
}

pub(super) fn gather_cost(units: i32, per_action: u32) -> Cost {
    let units = u32::try_from(units).unwrap_or(0);
    Cost {
        ticks: GATHER_APPROACH_TICKS.saturating_add(units.saturating_mul(per_action)),
        legs: 1,
        ..Cost::default()
    }
}

pub(super) fn process_cost(recipe: &Recipe, attempts: u32) -> Cost {
    let at_station = recipe.station.is_some();
    let approach = if at_station {
        STATION_APPROACH_TICKS
    } else {
        0
    };
    Cost {
        ticks: approach.saturating_add(attempts.saturating_mul(PROCESS_TICKS)),
        legs: u8::from(at_station),
        chance: recipe.may_fail(),
        coins: 0,
    }
}

/// A refused branch. Ranking keeps the most actionable refusal when every
/// branch fails.
#[derive(Debug, Clone)]
pub(super) struct Fail(pub BlockReason);

impl Fail {
    pub(super) fn supply() -> Self {
        Self(BlockReason::SupplyMissing)
    }

    /// Higher is more actionable: a stat gap the player can close beats a
    /// missing quest, which beats a world switch, which beats "nobody has it".
    fn class(&self) -> u8 {
        match self.0 {
            BlockReason::MissingSkill { .. } => 5,
            BlockReason::TooFewCoins { .. } => 4,
            BlockReason::MissingQuest { .. } => 3,
            BlockReason::MembersOnlyItem { .. } => 2,
            BlockReason::WildernessDisabled { .. } => 1,
            _ => 0,
        }
    }

    /// Smaller is closer to satisfiable within one class.
    fn gap(&self) -> i64 {
        match self.0 {
            BlockReason::MissingSkill { have, need, .. } => i64::from(need) - i64::from(have),
            BlockReason::TooFewCoins {
                needed,
                held,
                banked,
            } => needed.saturating_sub(held.saturating_add(banked)),
            _ => 0,
        }
    }

    /// The more actionable of two refusals; the first on a tie.
    pub(super) fn best(self, other: Option<Self>) -> Self {
        match other {
            Some(other) if (other.class(), -other.gap()) > (self.class(), -self.gap()) => other,
            _ => self,
        }
    }
}

pub(super) fn alias(world: &DagWorld<'_>, item: i32) -> Arc<str> {
    match world.supply.item(item) {
        Some(fact) => Arc::from(fact.alias),
        None => Arc::from(format!("item {item}")),
    }
}

/// Refuse when the world cannot run members content.
pub(super) fn members_gate(
    world: &DagWorld<'_>,
    members_only: bool,
    item: i32,
) -> Result<(), Fail> {
    if members_only && !world.members {
        return Err(Fail(BlockReason::MembersOnlyItem {
            step_item: alias(world, item),
        }));
    }
    Ok(())
}

/// Refuse when the stat is below the gate or unobserved.
pub(super) fn skill_gate(world: &DagWorld<'_>, gate: SkillGate, item: i32) -> Result<(), Fail> {
    let observed = world.skills.level(gate.skill);
    if observed.is_some_and(|have| have >= gate.level) {
        return Ok(());
    }
    let have = observed.unwrap_or(0);
    Err(Fail(BlockReason::MissingSkill {
        skill: gate.skill,
        have,
        need: gate.level,
        step_item: alias(world, item),
    }))
}

/// Refuse when the quest is not known to be complete.
pub(super) fn quest_gate(world: &DagWorld<'_>, quest: &Arc<str>, item: i32) -> Result<(), Fail> {
    if world.quests.complete(quest) == Some(true) {
        return Ok(());
    }
    Err(Fail(BlockReason::MissingQuest {
        quest: Arc::clone(quest),
        step_item: alias(world, item),
    }))
}

/// A members item on a free world is a world problem, not missing supply.
pub(super) fn generic_refusal(world: &DagWorld<'_>, item: i32, fail: Option<Fail>) -> Fail {
    let members_item = world.supply.item(item).is_some_and(|fact| fact.members);
    let fail = fail.unwrap_or_else(Fail::supply);
    if fail.class() == 0 && members_item && !world.members {
        return Fail(BlockReason::MembersOnlyItem {
            step_item: alias(world, item),
        });
    }
    fail
}
