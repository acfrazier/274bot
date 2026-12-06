//! Vendor selection and price quotes for shop-fed needs.

use super::*;
use api::shop_facts::{self, VendorFact};

/// Generated shop rows for one item. Rows the selected game data does not
/// carry yield no vendor, so an incomplete table fails closed.
fn vendors_for<'a>(
    data: &'a api::game_data::SelectedGameData,
    item_id: i32,
) -> impl Iterator<Item = VendorFact<'a>> + 'a {
    shop_facts::vendors_for(data, item_id).into_iter().flatten()
}

fn vendor_by_keeper_config<'a>(
    data: &'a api::game_data::SelectedGameData,
    keeper_config: &str,
    item_id: i32,
) -> Option<VendorFact<'a>> {
    shop_facts::vendor_by_keeper_config(data, keeper_config, item_id)
        .ok()
        .flatten()
}

fn minimum_fact_quote(fact: &VendorFact<'_>, units: i32) -> Option<i64> {
    (fact.item.baseline > 0)
        .then(|| shop_facts::quote(fact.record, fact.item, units, fact.item.baseline))
}

pub(crate) fn minimum_shop_quote(
    data: Option<&api::game_data::SelectedGameData>,
    choice: &VendorChoice,
    item_id: i32,
    members: bool,
    units: i32,
) -> Option<i64> {
    let data = data?;
    match choice {
        VendorChoice::None => None,
        VendorChoice::Explicit { keeper_config, .. } => {
            let fact = vendor_by_keeper_config(data, keeper_config, item_id)?;
            vendor_eligible(&fact, members)
                .then(|| minimum_fact_quote(&fact, units))
                .flatten()
        }
        VendorChoice::Nearest => vendors_for(data, item_id)
            .filter(|fact| vendor_eligible(fact, members))
            .filter_map(|fact| minimum_fact_quote(&fact, units))
            .min(),
    }
}

pub(crate) fn keeper_minimum_shop_quote(
    data: &api::game_data::SelectedGameData,
    keeper_config: &str,
    item_id: i32,
    members: bool,
    units: i32,
) -> Option<i64> {
    let fact = vendor_by_keeper_config(data, keeper_config, item_id)?;
    vendor_eligible(&fact, members)
        .then(|| minimum_fact_quote(&fact, units))
        .flatten()
}

pub(super) fn eligible_shop_stock(
    data: Option<&api::game_data::SelectedGameData>,
    choice: &VendorChoice,
    item_id: i32,
    members: bool,
) -> bool {
    let Some(data) = data else {
        return false;
    };
    match choice {
        VendorChoice::None => false,
        VendorChoice::Explicit { keeper_config, .. } => {
            vendor_by_keeper_config(data, keeper_config, item_id)
                .is_some_and(|fact| vendor_eligible(&fact, members))
        }
        VendorChoice::Nearest => {
            vendors_for(data, item_id).any(|fact| vendor_eligible(&fact, members))
        }
    }
}

fn vendor_eligible(fact: &VendorFact<'_>, members: bool) -> bool {
    members || !fact.item.members
}

fn two_chunk_quote(fact: &VendorFact<'_>, units: i32) -> i64 {
    shop_facts::quote(fact.record, fact.item, units, fact.item.baseline).saturating_add(
        shop_facts::quote(
            fact.record,
            fact.item,
            units,
            fact.item.baseline.saturating_sub(units),
        ),
    )
}

pub(super) fn shop_quote<'a>(
    data: Option<&'a api::game_data::SelectedGameData>,
    choice: &VendorChoice,
    item_id: i32,
    members: bool,
    units: i32,
) -> Option<(VendorFact<'a>, i64)> {
    let data = data?;
    match choice {
        VendorChoice::None => None,
        VendorChoice::Explicit { keeper_config, .. } => {
            let fact = vendor_by_keeper_config(data, keeper_config, item_id)?;
            if !vendor_eligible(&fact, members) {
                return None;
            }
            let reserve = two_chunk_quote(&fact, units);
            Some((fact, reserve))
        }
        VendorChoice::Nearest => {
            let mut best: Option<(VendorFact<'a>, i64)> = None;
            for fact in vendors_for(data, item_id) {
                if !vendor_eligible(&fact, members) {
                    continue;
                }
                let quote = two_chunk_quote(&fact, units);
                if match best.as_ref() {
                    None => true,
                    Some((_, current)) => quote > *current,
                } {
                    best = Some((fact, quote));
                }
            }
            best
        }
    }
}

/// The one-unit reserve a nearest-vendor tool trip holds for its most
/// expensive eligible vendor.
pub(super) fn one_unit_reserve(
    data: Option<&api::game_data::SelectedGameData>,
    id: i32,
    members: bool,
) -> Option<i64> {
    let data = data?;
    vendors_for(data, id)
        .filter(|fact| vendor_eligible(fact, members))
        .map(|fact| shop_facts::quote(fact.record, fact.item, 1, 1))
        .max()
}

pub(super) fn vendor_line_for_purchase(
    data: Option<&api::game_data::SelectedGameData>,
    choice: &VendorChoice,
    item_id: i32,
    members: bool,
    held: i32,
    banked: i32,
) -> String {
    let Some(data) = data else {
        return "vendor price unavailable".to_string();
    };
    match choice {
        VendorChoice::None => "nobody sells it".to_string(),
        VendorChoice::Explicit { keeper_config, .. } => {
            let Some(fact) = vendor_by_keeper_config(data, keeper_config, item_id)
                .filter(|fact| vendor_eligible(fact, members))
            else {
                return "nobody sells it".to_string();
            };
            let price = shop_facts::quote(fact.record, fact.item, 1, fact.item.baseline);
            format!(
                "{} sells one for {price} gp at baseline stock; you hold {held} gp and the bank holds {banked} gp",
                fact.keeper_name
            )
        }
        VendorChoice::Nearest => nearest_vendor_line(data, item_id, members, held, banked),
    }
}

/// The nearest-vendor clause: every eligible keeper with the price range of
/// one unit at baseline stock.
fn nearest_vendor_line(
    data: &api::game_data::SelectedGameData,
    item_id: i32,
    members: bool,
    held: i32,
    banked: i32,
) -> String {
    let mut names = String::with_capacity(128);
    let mut count = 0usize;
    let mut low = i64::MAX;
    let mut high = 0i64;
    for fact in vendors_for(data, item_id) {
        if !vendor_eligible(&fact, members) {
            continue;
        }
        if count > 0 {
            names.push_str(" and ");
        }
        names.push_str(fact.keeper_name);
        count += 1;
        let price = shop_facts::quote(fact.record, fact.item, 1, fact.item.baseline);
        low = low.min(price);
        high = high.max(price);
    }
    if count == 0 {
        return "nobody sells it".to_string();
    }
    let price_range = if low == high {
        low.to_string()
    } else {
        format!("{low}-{high}")
    };
    let (vendor_noun, verb) = if count == 1 {
        ("eligible vendor", "sells")
    } else {
        ("eligible vendors", "sell")
    };
    format!(
        "{vendor_noun} {names} {verb} one for {price_range} gp at baseline stock; you hold {held} gp and the bank holds {banked} gp"
    )
}
