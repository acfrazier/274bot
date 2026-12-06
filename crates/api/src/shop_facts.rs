//! Selected shop facts decoded from the local game-data core.
//!
//! Shop records and their item rows use the same layout posted to scripts.
//! Each selected revision owns its join cache; missing local shop facts are
//! unavailable rather than borrowed from another revision.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::game_data::SelectedGameData;
use crate::selected::{FactError, LOCAL_GAME_DATA_FAMILY};

/// One stock row after joining inv content with selected item facts.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ShopItemFact {
    pub obj: String,
    pub name: String,
    pub baseline: i32,
    /// Inv stock rate. `World.ts:1173-1198` moves one item toward baseline
    /// when the engine tick is a multiple of this rate.
    #[serde(rename = "restockTicks")]
    pub restock_ticks: i32,
    pub cost: i32,
    pub stackable: bool,
    pub members: bool,
}

/// Posted shop record. Field names match the frozen `ShopRecord` shape.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ShopRecord {
    pub inv: String,
    pub title: String,
    pub keepers: Vec<String>,
    /// Content keeper configs used for NPC joins, not a posted JavaScript field.
    #[serde(skip_serializing)]
    keeper_configs: Vec<String>,
    pub sell: i32,
    pub buy: i32,
    pub delta: i32,
    pub scope: String,
    pub allstock: bool,
    pub items: Vec<ShopItemFact>,
}
/// One `stockN=<obj>,<baseline>,<rate>` row of a keeper's shop inv.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ShopStockItem {
    pub obj: String,
    pub baseline: i32,
    /// The row's restock rate in engine ticks (`World.ts:1173-1198`).
    #[serde(rename = "restockTicks")]
    pub restock_ticks: i32,
}

/// One shop inv an NPC owns (`param=owned_shop`, `shop.rs2:14`), with the
/// inv's `restock` flag. Generated for every owned shop, unlike [`ShopRecord`]
/// which covers a curated catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ShopStockRow {
    pub inv: String,
    pub restock: bool,
    /// NPC config aliases that own this inv.
    pub keepers: Vec<String>,
    pub items: Vec<ShopStockItem>,
}

/// The generated `shop_stock` family.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ShopStockFacts {
    pub rows: Vec<ShopStockRow>,
}

/// What the content says about restocking one item at one shop keeper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestockFact {
    /// The engine adds one unit whenever the stock is under its baseline and the
    /// engine tick is a multiple of `ticks` (`World.ts:1183-1187`).
    Every { ticks: u32 },
    /// The stock never comes back, for the stated reason.
    Never(RestockRefusal),
}

/// Why the content gives no restock for an item at a keeper.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RestockRefusal {
    /// The local game data has no shop stock for this keeper.
    #[error("the game data holds no shop stock for this keeper")]
    UnknownKeeper,
    /// The game data has no config name for the item id.
    #[error("the game data has no config name for item {id}")]
    UnknownItem { id: i32 },
    /// The inv has no `restock=yes` (`World.ts:1173`).
    #[error("shop inv {inv} has no restock=yes")]
    InvDoesNotRestock { inv: String },
    /// The inv has no stock row for the item.
    #[error("shop inv {inv} has no stock row for {obj}")]
    ItemNotStocked { inv: String, obj: String },
    /// A restock rate under 1 never matches an engine tick (`World.ts:1183`).
    #[error("stock row of {obj} in shop inv {inv} has restock rate {ticks}")]
    NoRate {
        inv: String,
        obj: String,
        ticks: i32,
    },
    /// A stock is restored only while it is under its baseline (`World.ts:1183`).
    #[error("stock row of {obj} in shop inv {inv} has baseline 0")]
    NoBaseline { inv: String, obj: String },
}

/// The first stock row whose keepers list `keeper_config`, if any.
fn keeper_stock_row<'a>(rows: &'a ShopStockFacts, keeper_config: &str) -> Option<&'a ShopStockRow> {
    rows.rows
        .iter()
        .find(|row| row_lists_keeper(row, keeper_config))
}

/// True when `row`'s keepers list contains `keeper_config`.
fn row_lists_keeper(row: &ShopStockRow, keeper_config: &str) -> bool {
    row.keepers.iter().any(|keeper| keeper == keeper_config)
}

/// The restock fact for `item_id` in the already-matched stock `row`.
fn restock_item(data: &SelectedGameData, row: &ShopStockRow, item_id: i32) -> RestockFact {
    let Some(obj) = data
        .item_by_id(item_id)
        .and_then(|item| item.alias.as_deref())
    else {
        return RestockFact::Never(RestockRefusal::UnknownItem { id: item_id });
    };
    let Some(item) = row.items.iter().find(|item| item.obj == obj) else {
        return RestockFact::Never(RestockRefusal::ItemNotStocked {
            inv: row.inv.clone(),
            obj: obj.to_owned(),
        });
    };
    let (inv, obj) = (row.inv.clone(), obj.to_owned());
    if item.baseline < 1 {
        return RestockFact::Never(RestockRefusal::NoBaseline { inv, obj });
    }
    let Some(ticks) = u32::try_from(item.restock_ticks)
        .ok()
        .filter(|ticks| *ticks > 0)
    else {
        return RestockFact::Never(RestockRefusal::NoRate {
            inv,
            obj,
            ticks: item.restock_ticks,
        });
    };
    RestockFact::Every { ticks }
}

/// The restock the content gives `item_id` at the shop owned by NPC config
/// `keeper_config`. The first keeper row that lists the keeper decides, and
/// every fact comes from the selected revision only.
pub fn restock_for(data: &SelectedGameData, keeper_config: &str, item_id: i32) -> RestockFact {
    let Some(rows) = data.shop_stock() else {
        return RestockFact::Never(RestockRefusal::UnknownKeeper);
    };
    let Some(row) = keeper_stock_row(rows, keeper_config) else {
        return RestockFact::Never(RestockRefusal::UnknownKeeper);
    };
    if !row.restock {
        return RestockFact::Never(RestockRefusal::InvDoesNotRestock {
            inv: row.inv.clone(),
        });
    }
    restock_item(data, row, item_id)
}

/// A borrowed shop, keeper identity, and stocked item.
#[derive(Debug)]
pub struct VendorFact<'a> {
    /// The posted shop record.
    pub record: &'a ShopRecord,
    /// The keeper's content config alias.
    pub keeper_config: &'a str,
    /// The keeper's display name.
    pub keeper_name: &'a str,
    /// The selected game's numeric NPC id for `keeper_config`.
    pub keeper_id: i32,
    /// The stocked item row from `record`.
    pub item: &'a ShopItemFact,
}

/// A joined pinned shop keeper, without a stock selection.
///
/// Identity comes from the generated shop record's keeper config (the NPC's
/// `owned_shop` parameter), joined to the selected `npc.pack`; display names
/// never join rows.
#[derive(Debug, Clone, Copy)]
pub struct KeeperFact<'a> {
    /// The posted inventory selected by the keeper's `owned_shop` parameter.
    pub record: &'a ShopRecord,
    /// The NPC config alias that owns the shop.
    pub keeper_config: &'a str,
    /// The NPC display name, not an identity key.
    pub keeper_name: &'a str,
    /// The selected `npc.pack` type id for `keeper_config`, not a live index.
    pub keeper_id: i32,
}

#[derive(Debug)]
struct JoinedKeeper {
    shop_index: usize,
    config: String,
    name: String,
    id: i32,
}

/// One planned purchase. `estCost` is the stock-sensitive sum, not units×base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BuyoutItem {
    pub obj: String,
    pub name: String,
    pub units: i32,
    #[serde(rename = "estCost")]
    pub est_cost: i64,
}

static JOINED_274: OnceLock<JoinedShops> = OnceLock::new();
static JOINED_289: OnceLock<JoinedShops> = OnceLock::new();
static JOINED_377: OnceLock<JoinedShops> = OnceLock::new();

struct JoinedShops {
    shops: Vec<ShopRecord>,
    by_inv: HashMap<String, usize>,
    by_keeper: HashMap<String, usize>,
    vendor_keepers: Vec<JoinedKeeper>,
}

fn local_data_unavailable() -> FactError {
    FactError::FamilyUnavailable((*LOCAL_GAME_DATA_FAMILY).clone())
}

fn joined_shops(data: &SelectedGameData) -> Result<&'static JoinedShops, FactError> {
    let source = data.shop_records()?;
    let npc_names = data.npc_names().ok_or_else(local_data_unavailable)?;
    let revision = data
        .selected_revision()
        .ok_or_else(local_data_unavailable)?;
    let cell = match revision {
        crate::selected::ClientRevision::R274 => &JOINED_274,
        crate::selected::ClientRevision::R289 => &JOINED_289,
        crate::selected::ClientRevision::R377 => &JOINED_377,
    };
    Ok(cell.get_or_init(|| {
        let shops = source.to_vec();
        let mut by_inv = HashMap::with_capacity(shops.len());
        let mut by_keeper = HashMap::new();
        for (index, shop) in shops.iter().enumerate() {
            by_inv.insert(shop.inv.to_ascii_lowercase(), index);
            for keeper in &shop.keepers {
                by_keeper
                    .entry(keeper.to_ascii_lowercase())
                    .or_insert(index);
            }
        }
        let vendor_keepers = join_vendor_keepers(npc_names, &shops);
        JoinedShops {
            shops,
            by_inv,
            by_keeper,
            vendor_keepers,
        }
    }))
}

fn join_vendor_keepers(
    npc_names: &crate::game_data::NpcNameFacts,
    shops: &[ShopRecord],
) -> Vec<JoinedKeeper> {
    let mut joined = Vec::new();
    for (shop_index, shop) in shops.iter().enumerate() {
        for config in &shop.keeper_configs {
            let Some(npc) = npc_names.rows.iter().find(|npc| &npc.config == config) else {
                continue;
            };
            let Some(name) = npc.display.as_ref() else {
                continue;
            };
            if !shop.keepers.contains(name) {
                continue;
            }
            joined.push(JoinedKeeper {
                shop_index,
                config: config.clone(),
                name: name.clone(),
                id: npc.id,
            });
        }
    }
    joined
}
/// Posted shops for this selected revision.
pub fn shops_for(data: &SelectedGameData) -> Result<&'static [ShopRecord], FactError> {
    Ok(&joined_shops(data)?.shops)
}

/// Posted shops object borrowed directly from the selected core, keyed by inventory alias.
///
/// Publication needs no NPC keeper join or prepared-family cache.
/// Serialization keeps the product's insertion order in every configuration.
/// Shops follow the generated order, and each record keeps its declared field
/// order. `serde_json::Map` cannot hold that order without the
/// `preserve_order` feature, so this type writes the object directly.
/// Default serializes an empty object when a host has no selected revision.
#[derive(Debug, Default)]
pub struct ContentShops<'a> {
    shops: &'a [ShopRecord],
}

impl Serialize for ContentShops<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        let mut map = serializer.serialize_map(Some(self.shops.len()))?;
        for shop in self.shops {
            map.serialize_entry(&shop.inv, shop)?;
        }
        map.end()
    }
}

/// `__rs2b0t_host.content.shops` object keyed by inv, in generated order.
pub fn content_json_value(data: &SelectedGameData) -> Result<ContentShops<'_>, FactError> {
    Ok(ContentShops {
        shops: data.shop_records()?,
    })
}

pub fn shop_by_inv(data: &SelectedGameData, inv: &str) -> Result<Option<ShopRecord>, FactError> {
    let joined = joined_shops(data)?;
    let shop = joined
        .by_inv
        .get(&inv.trim().to_ascii_lowercase())
        .and_then(|index| joined.shops.get(*index))
        .cloned();
    Ok(shop)
}

pub fn shop_by_keeper(
    data: &SelectedGameData,
    keeper: &str,
) -> Result<Option<ShopRecord>, FactError> {
    let joined = joined_shops(data)?;
    let shop = joined
        .by_keeper
        .get(&keeper.trim().to_ascii_lowercase())
        .and_then(|index| joined.shops.get(*index))
        .cloned();
    Ok(shop)
}

/// The vendor fact for `keeper` stocking `item_alias`, if the joined shop
/// lists that item.
fn vendor_fact_for<'a>(
    joined: &'a JoinedShops,
    keeper: &'a JoinedKeeper,
    item_alias: Option<&str>,
) -> Option<VendorFact<'a>> {
    let item_alias = item_alias?;
    let record = &joined.shops[keeper.shop_index];
    let item = record.items.iter().find(|item| item.obj == item_alias)?;
    Some(VendorFact {
        record,
        keeper_config: &keeper.config,
        keeper_name: &keeper.name,
        keeper_id: keeper.id,
        item,
    })
}

/// Borrowed vendor rows for one numeric item id across the selected shops.
pub fn vendors_for<'a>(
    data: &'a SelectedGameData,
    item_id: i32,
) -> Result<impl Iterator<Item = VendorFact<'a>> + 'a, FactError> {
    let item_alias = data
        .item_by_id(item_id)
        .and_then(|item| item.alias.as_deref());
    let joined = joined_shops(data)?;
    Ok(joined
        .vendor_keepers
        .iter()
        .filter_map(move |keeper| vendor_fact_for(joined, keeper, item_alias)))
}

/// Borrow the selected shop and item row for an explicit keeper config alias.
pub fn vendor_by_keeper_config<'a>(
    data: &'a SelectedGameData,
    config: &str,
    item_id: i32,
) -> Result<Option<VendorFact<'a>>, FactError> {
    let Some(item_alias) = data
        .item_by_id(item_id)
        .and_then(|item| item.alias.as_deref())
    else {
        return Ok(None);
    };
    let joined = joined_shops(data)?;
    let Some(keeper) = joined
        .vendor_keepers
        .iter()
        .find(|keeper| keeper.config == config)
    else {
        return Ok(None);
    };
    let record = &joined.shops[keeper.shop_index];
    let Some(item) = record.items.iter().find(|item| item.obj == item_alias) else {
        return Ok(None);
    };
    Ok(Some(VendorFact {
        record,
        keeper_config: &keeper.config,
        keeper_name: &keeper.name,
        keeper_id: keeper.id,
        item,
    }))
}

/// Borrow every keeper joined to a pinned posted shop, in content order.
///
/// These are the same `owned_shop` → selected-`npc.pack` rows used by
/// [`vendors_for`], without an item filter.
/// The process-wide per-revision join owns the returned rows. Once bound,
/// constructing or advancing this iterator does not allocate.
pub fn keepers(
    data: &SelectedGameData,
) -> Result<impl Iterator<Item = KeeperFact<'static>>, FactError> {
    let joined = joined_shops(data)?;
    Ok(joined.vendor_keepers.iter().map(move |row| KeeperFact {
        record: &joined.shops[row.shop_index],
        keeper_config: &row.config,
        keeper_name: &row.name,
        keeper_id: row.id,
    }))
}

/// Content per-unit buying price, never below 1 gp.
///
/// Formula: `shop.rs2:131-147` and `shop.rs2:183-192`.
/// Integer scaling: `NumberOps.ts:124-126`.
pub fn unit_price(item: &ShopItemFact, sell: i32, delta: i32, stock: i32) -> i64 {
    unit_price_values(item.cost, item.baseline, sell, delta, stock)
}

/// Integer buying price for one unit at this stock, never below 1 gp.
pub fn unit_price_values(base_cost: i32, baseline: i32, sell: i32, delta: i32, stock: i32) -> i64 {
    let d = i64::from(stock) - i64::from(baseline);
    let haggle = d.saturating_mul(i64::from(delta)).clamp(-5000, 1000);
    let pct = (i64::from(sell) - haggle).max(100);
    (pct.saturating_mul(i64::from(base_cost)) / 1000).max(1)
}

/// Frozen `shopBuyPrice`: the unit price after `bought` units left the shelf.
pub fn shop_buy_price(base_cost: i32, bought: i32, sell_multiplier: i32, delta: i32) -> i64 {
    let swing = (-i64::from(bought))
        .saturating_mul(i64::from(delta))
        .clamp(-5000, 1000);
    let pct = (i64::from(sell_multiplier) - swing).max(100);
    (pct.saturating_mul(i64::from(base_cost)) / 1000).max(1)
}

/// Frozen `buyoutCost`, summed one unit at a time with bounded work.
pub fn buyout_cost(base_cost: i32, stock: i32, sell_multiplier: i32, delta: i32) -> i64 {
    let stock = stock.max(0);
    let delta = i64::from(delta);
    let variable_limit = match delta.cmp(&0) {
        std::cmp::Ordering::Greater => (5000 + delta - 1) / delta,
        std::cmp::Ordering::Less => {
            let magnitude = delta.saturating_abs();
            (1000 + magnitude - 1) / magnitude
        }
        std::cmp::Ordering::Equal => 0,
    };
    let variable_units = i64::from(stock).min(variable_limit);
    let mut total = 0i64;
    for bought in 0..variable_units {
        total = total.saturating_add(shop_buy_price(
            base_cost,
            bought as i32,
            sell_multiplier,
            delta as i32,
        ));
    }
    let remaining = i64::from(stock) - variable_units;
    total.saturating_add(
        shop_buy_price(
            base_cost,
            variable_units as i32,
            sell_multiplier,
            delta as i32,
        )
        .saturating_mul(remaining),
    )
}
/// Total price from `stock`, pricing each unit at the stock left by earlier units.
///
/// `units` is the unit count to price, not a held target.
/// Content: `shop.rs2:66-67`, `shop.rs2:131-147` and `shop.rs2:183-192`.
/// Integer scaling: `NumberOps.ts:124-126`.
pub fn quote(rec: &ShopRecord, item: &ShopItemFact, units: i32, stock: i32) -> i64 {
    (0..units.max(0)).fold(0i64, |total, unit| {
        total.saturating_add(unit_price(
            item,
            rec.sell,
            rec.delta,
            stock.saturating_sub(unit),
        ))
    })
}

/// Frozen `buyoutPlan`: casefold name filter, stock>0, descending base cost
/// with stable original order on ties, greedy stock-sensitive units under coins.
pub fn buyout_plan(
    rec: &ShopRecord,
    stock: &HashMap<String, i32>,
    coins: i64,
    chosen: &HashSet<String>,
) -> Vec<BuyoutItem> {
    if coins <= 0 {
        return Vec::new();
    }
    let mut wants: Vec<&ShopItemFact> = rec
        .items
        .iter()
        .filter(|item| {
            chosen.contains(&item.name.to_lowercase())
                && stock.get(&item.obj).copied().unwrap_or(0) > 0
        })
        .collect();
    wants.sort_by_key(|a| std::cmp::Reverse(a.cost));

    let mut left = coins;
    let mut plan = Vec::new();
    for item in wants {
        let have = stock.get(&item.obj).copied().unwrap_or(0).max(0);
        let mut units = 0i32;
        let mut est_cost = 0i64;
        while units < have {
            let next = quote(rec, item, 1, have - units);
            let next_cost = est_cost.saturating_add(next);
            if next_cost > left {
                break;
            }
            est_cost = next_cost;
            units += 1;
        }
        left -= est_cost;
        if units > 0 {
            plan.push(BuyoutItem {
                obj: item.obj.clone(),
                name: item.name.clone(),
                units,
                est_cost,
            });
        }
    }
    plan
}
