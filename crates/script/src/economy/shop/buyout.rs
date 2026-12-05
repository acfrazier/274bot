//! The buyout helper: selection, ranking, stock price and budget over the
//! selected shop facts. JavaScript only marshals primitives into this
//! in-isolate helper.

use api::game_data::SelectedGameData;
use api::selected::FactError;
use std::collections::{HashMap, HashSet};

/// In-isolate buyout helper request. Built from V8 args; never a host wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuyoutPlanRequest {
    pub inv: String,
    pub keeper: String,
    pub coins: i64,
    pub stock: Vec<(String, i32)>,
    pub chosen: Vec<String>,
}

/// One planned purchase row returned to JS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuyoutPlanItem {
    pub obj: String,
    pub name: String,
    pub units: i32,
    pub est_cost: i64,
}

/// In-isolate buyout helper result. Materialized into a V8 object; never a host wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuyoutPlanResult {
    pub ok: bool,
    pub reason: String,
    pub items: Vec<BuyoutPlanItem>,
}

impl BuyoutPlanResult {
    fn refused(reason: impl Into<String>) -> Self {
        Self {
            ok: false,
            reason: reason.into(),
            items: Vec::new(),
        }
    }
}

/// The shop the request names: by its inv, else by its keeper.
fn shop_of(
    data: &SelectedGameData,
    req: &BuyoutPlanRequest,
) -> Result<Result<api::shop_facts::ShopRecord, BuyoutPlanResult>, FactError> {
    if !req.inv.is_empty() {
        let shop = api::shop_facts::shop_by_inv(data, &req.inv)?;
        return Ok(
            shop.ok_or_else(|| BuyoutPlanResult::refused(format!("unsupported shop {}", req.inv)))
        );
    }
    if !req.keeper.is_empty() {
        let shop = api::shop_facts::shop_by_keeper(data, &req.keeper)?;
        return Ok(shop.ok_or_else(|| BuyoutPlanResult::refused("unknown shopkeeper")));
    }
    Ok(Err(BuyoutPlanResult::refused("missing shop identity")))
}

/// Rust-owned buyout selection/ranking/stock-price/budget over the selected
/// content (`data`).
pub fn run_buyout_plan(
    data: Option<&SelectedGameData>,
    req: &BuyoutPlanRequest,
) -> Result<BuyoutPlanResult, FactError> {
    let Some(data) = data else {
        return Ok(BuyoutPlanResult::refused("missing shop facts"));
    };
    let shop = match shop_of(data, req)? {
        Ok(shop) => shop,
        Err(refused) => return Ok(refused),
    };
    let stock: HashMap<String, i32> = req.stock.iter().cloned().collect();
    let chosen: HashSet<String> = req.chosen.iter().cloned().collect();
    let items = api::shop_facts::buyout_plan(&shop, &stock, req.coins, &chosen)
        .into_iter()
        .map(|row| BuyoutPlanItem {
            obj: row.obj,
            name: row.name,
            units: row.units,
            est_cost: row.est_cost,
        })
        .collect();
    Ok(BuyoutPlanResult {
        ok: true,
        reason: String::new(),
        items,
    })
}
