//! Fishing gear calculations over caller-owned pieces: which gear is held or missing, the restock top-up, and
//! the shop buy plan with its single-vendor cart (`data/fishingMethods.ts:98-135`,
//! `api/acquisition/ToolAcquire.ts:449-561,624-629`).
//!
//! The method's gear and the caller's count functions stay with the caller. [`GearHost`] is how a
//! calculation reads them, so the V8 adapter calls the script's own functions exactly where the frozen loops
//! would reach them (and a getter or a callback that throws ends the calculation unchanged), while the loops,
//! comparisons and arithmetic run here. The tables are `api::fishing_gear`. Every calculation is pure: it waits
//! for nothing and sends nothing.

use crate::gather_locations::{js_max, js_min};
use api::fishing_gear::{self, FishingShop, FishingTables, FishingVendor};
use api::selected::FactError;

/// Which caller count function a read goes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Count {
    /// The lone `count(name)` callback of `hasFishingGear` and friends.
    Plain,
    /// `w.heldCount(name)`: inventory plus worn.
    Held,
    /// `w.invCount(name)` / `invCount(name)`.
    Inv,
    /// `w.bankCount(name)` / `bankCount(name)`.
    Bank,
}

/// What a count is asked about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    /// The gear piece at this index; the host passes the piece's own `name` value to the callback.
    Piece(usize),
    /// The `Coins` item (`COINS`, `ToolAcquire.ts:13`).
    Coins,
}

/// The caller's gear and world as one calculation sees them. Reads happen in the frozen order.
pub trait GearHost {
    /// A callback or getter that threw, or the refusal of a build without the fishing tables.
    type Error;

    /// Number of gear pieces.
    fn pieces(&self) -> usize;
    /// `g.min`.
    fn min(&mut self, piece: usize) -> Result<f64, Self::Error>;
    /// `g.restock`.
    fn restock(&mut self, piece: usize) -> Result<f64, Self::Error>;
    /// `g.name.toLowerCase()`, which throws for a name that is not a string.
    fn lowered(&mut self, piece: usize) -> Result<String, Self::Error>;
    /// One count callback for an item.
    fn count(&mut self, which: Count, item: Item) -> Result<f64, Self::Error>;
    /// The error for a build without the fishing tables.
    fn facts(&mut self, error: FactError) -> Self::Error;
    /// The distances from `opts.near` to Harry's and Gerrant's stands, or `None` when there is no position.
    fn near(
        &mut self,
        harry: &FishingVendor,
        gerrant: &FishingVendor,
    ) -> Result<Option<(f64, f64)>, Self::Error>;
}

/// JavaScript `a >= b`: false when either side is NaN.
fn at_least(a: f64, b: f64) -> bool {
    matches!(
        a.partial_cmp(&b),
        Some(std::cmp::Ordering::Equal | std::cmp::Ordering::Greater)
    )
}

/// Frozen `hasFishingGear` (`fishingMethods.ts:98-103`): every piece meets its minimum. Stops at the first
/// piece that does not, so later pieces' counts are never asked.
pub fn has_gear<H: GearHost>(host: &mut H) -> Result<bool, H::Error> {
    for piece in 0..host.pieces() {
        let held = host.count(Count::Plain, Item::Piece(piece))?;
        if !at_least(held, host.min(piece)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Frozen `missingFishingGear` (`fishingMethods.ts:105-110`): the pieces below their minimum, in method order.
pub fn missing_gear<H: GearHost>(host: &mut H) -> Result<Vec<usize>, H::Error> {
    let mut missing = Vec::new();
    for piece in 0..host.pieces() {
        let held = host.count(Count::Plain, Item::Piece(piece))?;
        if held < host.min(piece)? {
            missing.push(piece);
        }
    }
    Ok(missing)
}

/// Frozen `shopableMissingFishingGear` (`ToolAcquire.ts:624-629`): the missing pieces that have a shop price.
pub fn shopable_missing_gear<H: GearHost>(host: &mut H) -> Result<Vec<usize>, H::Error> {
    let mut missing = Vec::new();
    for piece in 0..host.pieces() {
        let held = host.count(Count::Plain, Item::Piece(piece))?;
        if held < host.min(piece)?
            && fishing_gear::shop_cost(&host.lowered(piece)?)
                .map_err(|error| host.facts(error))?
                .is_some()
        {
            missing.push(piece);
        }
    }
    Ok(missing)
}

/// Frozen `fishingRestockPlan` (`fishingMethods.ts:116-135`): per piece in order, top up from the bank by
/// `min(restock - inventory, bank)`, skipping a nonpositive need and an empty bank. Returns `(piece, quantity)`.
pub fn restock_plan<H: GearHost>(host: &mut H) -> Result<Vec<(usize, f64)>, H::Error> {
    let mut plan = Vec::new();
    for piece in 0..host.pieces() {
        let have = host.count(Count::Inv, Item::Piece(piece))?;
        let need = host.restock(piece)? - have;
        if need <= 0.0 {
            continue;
        }
        let available = host.count(Count::Bank, Item::Piece(piece))?;
        if available <= 0.0 {
            continue;
        }
        plan.push((piece, js_min(need, available)));
    }
    Ok(plan)
}

/// Frozen `withBaitTarget` (`ToolAcquire.ts:458-466`): the target `max(1, floor(baitQty))` and, per piece,
/// whether it is a bait piece that takes the target as its restock.
pub fn bait_target<H: GearHost>(host: &mut H, bait_qty: f64) -> Result<(f64, Vec<bool>), H::Error> {
    let target = js_max(1.0, bait_qty.floor());
    let mut flags = Vec::with_capacity(host.pieces());
    for piece in 0..host.pieces() {
        let restock = host.restock(piece)?;
        flags.push(fishing_gear::is_bait_piece(restock, || {
            host.lowered(piece)
        })?);
    }
    Ok((target, flags))
}

/// One planned shop purchase (`FishingGearBuyPlan`, `ToolAcquire.ts:475`); the rest of the plan object is fixed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BuyPlan {
    /// The gear piece bought.
    pub piece: usize,
    /// Total list price.
    pub cost: f64,
    /// Quantity.
    pub qty: f64,
    /// The shop that sells it.
    pub shop: FishingShop,
}

/// Frozen `planFishingGearBuys` (`ToolAcquire.ts:482-527`): a buy for every missing piece that has a shop
/// price and that the coins left after the earlier lines can afford, with a partial bait stack when only some
/// can be paid. `bait_qty` is the already-resolved `opts.baitQty ?? 1000`.
pub fn buy_plans<H: GearHost>(host: &mut H, bait_qty: f64) -> Result<Vec<BuyPlan>, H::Error> {
    let tables = fishing_gear::fishing_tables().map_err(|error| host.facts(error))?;
    let (target, bait_flags) = bait_target(host, bait_qty)?;
    let mut out = Vec::new();
    let mut coins_left =
        host.count(Count::Inv, Item::Coins)? + host.count(Count::Bank, Item::Coins)?;
    for (piece, &flagged) in bait_flags.iter().enumerate() {
        let Some(plan) = buy_plan_for_piece(host, &tables, target, piece, flagged, coins_left)?
        else {
            continue;
        };
        coins_left -= plan.cost;
        out.push(plan);
    }
    Ok(out)
}

/// One piece's buy line from `planFishingGearBuys`, or `None` when the piece is
/// already stocked, has no shop price, or the coins left cannot pay for it.
fn buy_plan_for_piece<H: GearHost>(
    host: &mut H,
    tables: &FishingTables,
    target: f64,
    piece: usize,
    flagged: bool,
    coins_left: f64,
) -> Result<Option<BuyPlan>, H::Error> {
    let have = host.count(Count::Held, Item::Piece(piece))?
        + host.count(Count::Bank, Item::Piece(piece))?;
    // The frozen loop reads the copied piece: a bait piece carries the target as its restock, and
    // `isFishingBaitPiece` is asked again on that copy.
    let restock = if flagged {
        target
    } else {
        host.restock(piece)?
    };
    let is_bait = fishing_gear::is_bait_piece(restock, || host.lowered(piece))?;
    let need_at_least = if is_bait { restock } else { host.min(piece)? };
    if at_least(have, need_at_least) {
        return Ok(None);
    }
    let lowered = host.lowered(piece)?;
    let Some(unit) = fishing_gear::shop_cost(&lowered).map_err(|error| host.facts(error))? else {
        return Ok(None);
    };
    let unit = f64::from(unit);
    let need_qty = js_max(
        1.0,
        need_at_least - host.count(Count::Held, Item::Piece(piece))?,
    );
    let mut qty = if is_bait {
        js_max(host.min(piece)?, need_qty)
    } else {
        1.0
    };
    let mut cost = unit * qty;
    if coins_left < cost {
        if qty > 1.0 && coins_left >= unit {
            qty = (coins_left / unit).floor();
            cost = unit * qty;
        } else {
            return Ok(None);
        }
    }
    let lowered = host.lowered(piece)?;
    let shop = tables.vendor_for(&lowered, |harry, gerrant| host.near(harry, gerrant))?;
    Ok(Some(BuyPlan {
        piece,
        cost,
        qty,
        shop,
    }))
}

/// Frozen `fishingGearShopCart` filter (`ToolAcquire.ts:550-561`): keep only the plans for the first plan's
/// shop, in method-gear order, so one vendor trip serves the cart.
pub fn shop_cart(plans: Vec<BuyPlan>) -> Vec<BuyPlan> {
    let Some(first) = plans.first().map(|plan| plan.shop) else {
        return plans;
    };
    plans
        .into_iter()
        .filter(|plan| plan.shop == first)
        .collect()
}
