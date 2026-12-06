//! Tier walk over a need's acceptable items: buy the first affordable tier, or
//! explain why none can be bought.

use super::counts::purchase_coins;
use super::ids::{fetch_ids, item_name, note_deferred_marked_tier};
use super::planner::Planner;
use super::quote::{eligible_shop_stock, minimum_shop_quote, one_unit_reserve, shop_quote};
use super::wield::wieldable;
use super::*;

/// What the tier walk decided for one shop-fed need.
pub(super) enum TierDecision {
    Selected {
        id: i32,
        reserve: i64,
    },
    Scan {
        id: i32,
    },
    TooFewCoins {
        id: i32,
        needed: i64,
        held: i32,
        banked: i32,
    },
    NoVendor {
        id: i32,
        reason: Arc<str>,
    },
}

/// What the walk saw across every tier of one need.
#[derive(Default)]
struct TierScan {
    wearable: bool,
    stocked: bool,
    first_unaffordable: Option<(i32, i64)>,
}

impl Planner<'_> {
    pub(super) fn select_shop_tier(
        &self,
        need: &Need,
        vendor: &VendorChoice,
        world: WorldFacts<'_>,
        coins: CoinPolicy,
        units: i32,
        minimum_units: i32,
    ) -> TierDecision {
        let (held_coins, banked_coins, unknown_bank) = purchase_coins(self.counts, coins);
        let budget = i64::from(held_coins).saturating_add(i64::from(banked_coins));
        let best = fetch_ids(need)
            .find(|&id| wieldable(world.data, need, id))
            .unwrap_or(need.item);
        let mut scan = TierScan::default();
        for id in fetch_ids(need) {
            if !wieldable(world.data, need, id) {
                continue;
            }
            scan.wearable = true;
            let Some(price) =
                minimum_shop_quote(world.data, vendor, id, world.members, minimum_units)
            else {
                scan.stocked |= eligible_shop_stock(world.data, vendor, id, world.members);
                continue;
            };
            scan.stocked = true;
            if budget < price {
                if unknown_bank && i64::from(held_coins) < price {
                    return TierDecision::Scan { id };
                }
                scan.first_unaffordable.get_or_insert((id, price));
                continue;
            }
            // A one-unit tool trip cannot buy a second chunk. Hold enough for
            // the most expensive in-stock unit, without scanning an unknown
            // bank or withdrawing extra coins for a purchase we cannot make.
            let reserve = if units == 1 && matches!(vendor, VendorChoice::Nearest) {
                one_unit_reserve(world.data, id, world.members)
            } else {
                shop_quote(world.data, vendor, id, world.members, units).map(|(_, reserve)| reserve)
            };
            if let Some(reserve) = reserve {
                note_deferred_marked_tier(need, world.data, id);
                return TierDecision::Selected { id, reserve };
            }
        }
        if let Some((id, needed)) = scan.first_unaffordable {
            return TierDecision::TooFewCoins {
                id,
                needed,
                held: held_coins,
                banked: banked_coins,
            };
        }
        TierDecision::NoVendor {
            id: best,
            reason: Arc::from(tier_refusal(world.data, need, best, &scan)),
        }
    }
}

/// Why no tier of the need could be bought, in the order the checks fail.
fn tier_refusal(
    data: Option<&api::game_data::SelectedGameData>,
    need: &Need,
    best: i32,
    scan: &TierScan,
) -> String {
    let name = item_name(data, need, best);
    if data.is_none() {
        format!("best tier {name} fails condition: pinned vendor price facts are unavailable")
    } else if !scan.wearable {
        format!("best tier {name} fails condition: no tier meets the selected wield requirement")
    } else if !scan.stocked {
        format!("best tier {name} fails condition: no eligible vendor stocks it")
    } else {
        format!("best tier {name} fails condition: no pinned purchase quote is available")
    }
}
