//! Item-production facts decoded from the checked `recipes.json` family.
//!
//! Every row is read from content scripts by the generator, keyed by numeric
//! item id (never a display name: two objs can share one). The catalog is
//! immutable and process-shared; lookups borrow from it and never allocate.

use crate::game_data::SelectedGameData;
use crate::selected::{FactError, SourceSpan};
use serde::Deserialize;
use std::sync::Arc;

mod cache;
mod wire;

pub use cache::{cached, prepare};

/// A stat the content gates a production step on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeSkill {
    Smithing,
    Fletching,
    Crafting,
    Cooking,
}

impl RecipeSkill {
    /// The skill's lowercase content name, as the stat table spells it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Smithing => "smithing",
            Self::Fletching => "fletching",
            Self::Crafting => "crafting",
            Self::Cooking => "cooking",
        }
    }
}

/// How a recipe is carried out, which fixes the native machine that runs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeKind {
    Smelt,
    Smith,
    Fletch,
    Craft,
    Spin,
    Cook,
    /// Items used on each other with no stat and no station.
    Combine,
    Mill,
}

/// A placed world object a recipe is performed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Station {
    Anvil,
    /// A fire only.
    CookingFire,
    /// A range only: the raw item has a refusal message at fires.
    CookingRange,
    /// Either a range or a fire.
    CookingSurface,
    Furnace,
    PottersWheel,
    PotteryOven,
    SpinningWheel,
    Windmill,
}

/// Post-trigger production interface decoded from the recipe's content script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeUi {
    /// One process (or bounded stack batch) runs immediately with no modal.
    #[default]
    Direct,
    /// Chat Make-X modal (`smelting`, `skill_multi2`, `skill_multi3`).
    MakeX,
    /// Main-modal `TYPE_INV` make panel (`smithing`, `crafting_jewelry`).
    MainMake,
    /// Chat option or main-modal button choice (`dough`, `leather_crafting`, karambwan).
    Choice,
}

/// A world tile placement `[x, z, plane]` read from `.jm2` map data or loc params.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(from = "(i32, i32, i32)")]
pub struct SiteTile {
    pub x: i32,
    pub z: i32,
    pub plane: i32,
}

impl From<(i32, i32, i32)> for SiteTile {
    fn from((x, z, plane): (i32, i32, i32)) -> Self {
        Self { x, z, plane }
    }
}

impl SiteTile {
    pub const fn to_world_tile(self) -> crate::snapshot::WorldTile {
        crate::snapshot::WorldTile::new(self.x, self.z, self.plane)
    }
}

/// An item id with a per-process count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(from = "(i32, u32)")]
pub struct ItemQty {
    pub item: i32,
    pub count: u32,
}

impl From<(i32, u32)> for ItemQty {
    fn from((item, count): (i32, u32)) -> Self {
        Self { item, count }
    }
}

/// An item the engine uses up one unit of every `runs` runs of a recipe, from
/// a counter that outlives the run (leather thread: `%thread_used > 4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(from = "(i32, u32)")]
pub struct Upkeep {
    pub item: i32,
    pub runs: u32,
}

impl From<(i32, u32)> for Upkeep {
    fn from((item, runs): (i32, u32)) -> Self {
        Self { item, runs }
    }
}

impl Upkeep {
    /// Units to hold for `attempts` runs. The counter persists between
    /// sessions and the script wants a unit in hand before every run, so the
    /// division gets one spare.
    pub fn units_for(&self, attempts: u32) -> u32 {
        attempts.div_ceil(self.runs.max(1)).saturating_add(1)
    }
}

/// One production process. `inputs` and `outputs` are per process.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    /// A stable key unique within the catalog, never an item name.
    pub id: Arc<str>,
    pub kind: RecipeKind,
    pub skill: Option<RecipeSkill>,
    /// The base level the engine tests with `stat(skill) < level`; 0 for none.
    pub level: u8,
    /// A script gate or a members item anywhere in the row: free worlds refuse it.
    pub members: bool,
    pub station: Option<Station>,
    /// Loc click op when triggered by `oploc1`/`oploc2` (`Smelt`, `Spin`, `Fire`).
    #[serde(default)]
    pub station_op: Option<Arc<str>>,
    /// Consumed. A held count below the amount refuses the process.
    pub inputs: Box<[ItemQty]>,
    /// Held and kept.
    pub tools: Box<[i32]>,
    /// The first output is the product.
    pub outputs: Box<[ItemQty]>,
    /// Handed back on success: the empty container of a mixed one.
    pub returns: Box<[ItemQty]>,
    /// Item added when a `stat_roll` fails (burnt food or `crushed_gemstone`).
    #[serde(default)]
    pub burnt_output: Option<i32>,
    /// A fixed success chance `(numerator, denominator)`, independent of stats.
    pub chance: Option<(u8, u8)>,
    /// A `stat_random` roll against the player's level: a run can fail.
    pub stat_roll: bool,
    /// A quest that must be complete before the engine runs this recipe.
    pub quest: Option<Arc<str>>,
    /// Held items the engine uses up slowly, over many runs.
    #[serde(default)]
    pub upkeep: Box<[Upkeep]>,
    /// The script refuses to start with a full pack, before it deletes inputs.
    #[serde(default)]
    pub needs_free_slot: bool,
    /// Post-trigger production interface.
    #[serde(default)]
    pub ui: RecipeUi,
    /// Object id displayed on the `MakeX` or `MainMake` menu row.
    #[serde(default)]
    pub menu_item: Option<i32>,
    /// Exact option or button label selected on a `Choice` modal.
    #[serde(default)]
    pub choice_label: Option<Arc<str>>,
    pub source: Arc<str>,
}

impl Recipe {
    /// Whether one process can fail, so inputs must be over-provisioned.
    pub fn may_fail(&self) -> bool {
        self.chance.is_some() || self.stat_roll
    }

    /// The units of `item` one process yields, 0 when it is not an output.
    pub fn yield_of(&self, item: i32) -> u32 {
        self.outputs
            .iter()
            .filter(|out| out.item == item)
            .map(|out| out.count)
            .sum()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarvestKind {
    /// An empty container used on a world loc: water, sand.
    ContainerFill,
    /// An item used on an NPC: shears on a sheep, a bucket on a cow.
    NpcUse,
    /// A loc operated with no item: flax, wheat, onion.
    LocPick,
}

/// One world interaction yielding an item with no skill script.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Harvest {
    pub id: Arc<str>,
    pub kind: HarvestKind,
    pub locs: Box<[i32]>,
    pub npcs: Box<[i32]>,
    /// Loc interaction op for `LocPick` rows (`Pick`), read from the loc config.
    #[serde(default)]
    pub op: Option<Arc<str>>,
    /// Zone-representative world placements of `locs` outside Tutorial Island.
    #[serde(default)]
    pub sites: Box<[SiteTile]>,
    /// The item held for the action: a consumed container or a kept tool.
    pub held: Option<i32>,
    pub consumes_held: bool,
    pub outputs: Box<[ItemQty]>,
    pub members: bool,
    /// A placement of the locs or npcs lies in a free-to-play zone.
    pub free: bool,
    pub chance: Option<(u8, u8)>,
    pub source: Arc<str>,
}

impl Harvest {
    /// Whether a free world cannot do this: a members row, or one whose locs
    /// and npcs all stand outside the free-to-play zones.
    pub fn members_only(&self) -> bool {
        self.members || !self.free
    }
}

/// Selling terms of one NPC-owned shop inv. Stock is the `shop_stock` family.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShopTerms {
    pub inv: Arc<str>,
    /// NPC config aliases that own the inv.
    pub keepers: Box<[Arc<str>]>,
    pub sell: i32,
    pub buy: i32,
    pub delta: i32,
    pub scope: Arc<str>,
    pub allstock: bool,
    /// A keeper stands in a free-to-play zone: free worlds can reach the shop.
    pub free: bool,
    pub source: Arc<str>,
}

/// Placed loc ids and zone-representative world tiles of one production station kind.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StationFacts {
    pub station: Station,
    pub locs: Box<[i32]>,
    pub sites: Box<[SiteTile]>,
}

/// Three-stage windmill geometry read from `hopper.loc` and `.jm2` placements.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Windmill {
    pub hopper: SiteTile,
    pub controls: SiteTile,
    pub bin: SiteTile,
    pub hopper_locs: Box<[i32]>,
    pub control_locs: Box<[i32]>,
    pub bin_locs: Box<[i32]>,
    pub control_op: Arc<str>,
    pub bin_op: Arc<str>,
    pub free: bool,
    pub source: Arc<str>,
}

/// The immutable recipe catalog of one revision.
#[derive(Debug)]
pub struct RecipeCatalog {
    recipes: Box<[Recipe]>,
    harvests: Box<[Harvest]>,
    stations: Box<[StationFacts]>,
    windmills: Box<[Windmill]>,
    shops: Box<[ShopTerms]>,
    /// Level-0 free-to-play zone keys, ascending.
    free_zones: Box<[u32]>,
    /// `(output item, recipe index)` sorted, so a lookup is a binary search.
    recipe_outputs: Box<[(i32, u32)]>,
    harvest_outputs: Box<[(i32, u32)]>,
}

fn output_index<'a, T: 'a>(
    rows: &'a [T],
    outputs: impl Fn(&'a T) -> &'a [ItemQty],
) -> Result<Box<[(i32, u32)]>, &'static str> {
    let mut index = Vec::new();
    for (row, value) in rows.iter().enumerate() {
        let row = u32::try_from(row).map_err(|_| "more rows than a u32 index holds")?;
        for out in outputs(value) {
            index.push((out.item, row));
        }
    }
    index.sort_unstable();
    index.dedup();
    Ok(index.into_boxed_slice())
}

fn rows_of<'a, T>(
    rows: &'a [T],
    index: &'a [(i32, u32)],
    item: i32,
) -> impl Iterator<Item = &'a T> + 'a {
    let start = index.partition_point(|(id, _)| *id < item);
    index[start..]
        .iter()
        .take_while(move |(id, _)| *id == item)
        .map(|(_, row)| &rows[*row as usize])
}

impl RecipeCatalog {
    pub(crate) fn from_rows(
        recipes: Vec<Recipe>,
        harvests: Vec<Harvest>,
        stations: Vec<StationFacts>,
        windmills: Vec<Windmill>,
        shops: Vec<ShopTerms>,
        free_zones: Vec<u32>,
    ) -> Result<Self, &'static str> {
        let recipe_outputs = output_index(&recipes, |recipe| &recipe.outputs)?;
        let harvest_outputs = output_index(&harvests, |harvest| &harvest.outputs)?;
        Ok(Self {
            recipes: recipes.into_boxed_slice(),
            harvests: harvests.into_boxed_slice(),
            stations: stations.into_boxed_slice(),
            windmills: windmills.into_boxed_slice(),
            shops: shops.into_boxed_slice(),
            free_zones: free_zones.into_boxed_slice(),
            recipe_outputs,
            harvest_outputs,
        })
    }

    /// Whether a placement on tile `(x, z)` loads on a free world: its
    /// level-0 zone is a free-to-play zone (`GameMap.ts` `isFreeToPlay` looks
    /// the zone up at level 0 whatever the placement's level).
    pub fn free_tile(&self, x: i32, z: i32) -> bool {
        let key = ((x >> 3) & 0x7ff) | (((z >> 3) & 0x7ff) << 11);
        u32::try_from(key).is_ok_and(|key| self.free_zones.binary_search(&key).is_ok())
    }

    /// Every recipe, ordered by id.
    pub fn recipes(&self) -> &[Recipe] {
        &self.recipes
    }

    /// Every harvest, ordered by id.
    pub fn harvests(&self) -> &[Harvest] {
        &self.harvests
    }

    /// Every placeable station's loc ids and world sites, ordered by station.
    pub fn stations(&self) -> &[StationFacts] {
        &self.stations
    }

    /// The loc ids and world sites of one placeable station kind.
    pub fn station_facts(&self, station: Station) -> Option<&StationFacts> {
        self.stations
            .binary_search_by(|row| row.station.cmp(&station))
            .ok()
            .map(|idx| &self.stations[idx])
    }

    /// Every windmill's hopper, control and flour-bin geometry.
    pub fn windmills(&self) -> &[Windmill] {
        &self.windmills
    }

    /// Every NPC-owned shop's selling terms, ordered by inv.
    pub fn shops(&self) -> &[ShopTerms] {
        &self.shops
    }

    /// Recipes that yield `item`, in id order. Allocation-free.
    pub fn by_output_id(&self, item: i32) -> impl Iterator<Item = &Recipe> + '_ {
        rows_of(&self.recipes, &self.recipe_outputs, item)
    }

    /// Harvests that yield `item`, in id order. Allocation-free.
    pub fn harvests_by_output_id(&self, item: i32) -> impl Iterator<Item = &Harvest> + '_ {
        rows_of(&self.harvests, &self.harvest_outputs, item)
    }

    /// The selling terms of the shop inv `inv`.
    pub fn shop_terms(&self, inv: &str) -> Option<&ShopTerms> {
        self.shops
            .binary_search_by(|terms| (*terms.inv).cmp(inv))
            .ok()
            .map(|index| &self.shops[index])
    }
}

/// One shop's opening price for an item, from any NPC-owned shop (not only
/// the 26 curated shops of the posted shop list).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShopOffer<'a> {
    pub inv: &'a str,
    /// The first keeper config that owns the inv.
    pub keeper: &'a str,
    pub baseline: i32,
    pub restock_ticks: i32,
    /// The item's base cost, the price scale.
    pub cost: i32,
    pub sell: i32,
    pub delta: i32,
    /// Gp for one unit at baseline stock.
    pub unit_price: i64,
    /// The stocked item is a members item, or every keeper stands outside the
    /// free-to-play zones: a free world cannot buy it.
    pub members: bool,
}

impl ShopOffer<'_> {
    /// Gp for one unit when `stock` units are on the shelf (`shop.rs2:131-147`).
    pub fn price_at(&self, stock: i32) -> i64 {
        crate::shop_facts::unit_price_values(self.cost, self.baseline, self.sell, self.delta, stock)
    }
}

/// The offer one shop row makes for `item`, priced at baseline stock.
fn offer_in<'a>(
    row: &'a crate::shop_facts::ShopStockRow,
    item: &'a crate::game_data::GameItem,
    catalog: &'a RecipeCatalog,
) -> Option<ShopOffer<'a>> {
    let alias = item.alias.as_deref()?;
    let stock = row.items.iter().find(|stock| stock.obj == alias)?;
    let terms = catalog.shop_terms(&row.inv)?;
    Some(ShopOffer {
        inv: &row.inv,
        keeper: row.keepers.first()?,
        baseline: stock.baseline,
        restock_ticks: stock.restock_ticks,
        cost: item.cost,
        sell: terms.sell,
        delta: terms.delta,
        unit_price: crate::shop_facts::unit_price_values(
            item.cost,
            stock.baseline,
            terms.sell,
            terms.delta,
            stock.baseline,
        ),
        members: item.members || !terms.free,
    })
}

/// Every shop that stocks `item_id`, priced at baseline stock. Items the game
/// data cannot name and shops without selling terms yield nothing.
pub fn shop_offers<'a>(
    data: &'a SelectedGameData,
    catalog: &'a RecipeCatalog,
    item_id: i32,
) -> impl Iterator<Item = ShopOffer<'a>> + 'a {
    let item = data.item_by_id(item_id);
    let rows = data.shop_stock().map_or(&[][..], |facts| &facts.rows[..]);
    rows.iter()
        .filter_map(move |row| offer_in(row, item?, catalog))
}

/// Decode a catalog from fixture bytes, for tests of consumers that need a
/// catalog the generated pack does not hold.
#[cfg(any(test, feature = "test-hooks"))]
pub fn decode_fixture(bytes: &[u8]) -> Result<RecipeCatalog, FactError> {
    wire::decode(bytes)
}

fn invalid(reason: impl Into<String>) -> FactError {
    FactError::Invalid {
        source: SourceSpan {
            file: Arc::from("recipes.json"),
            first: 0,
            last: 0,
        },
        reason: Arc::from(reason.into()),
    }
}

#[cfg(test)]
mod tests;
