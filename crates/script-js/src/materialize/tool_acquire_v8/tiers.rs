//! Frozen tier and shop-offer selection: the best owned tier, the affordable
//! shop tier and the `tierRank` / `findIndex` loops over the caller's arrays.

use super::*;

/// Frozen `parseToolAcquireMode(raw)` (`ToolAcquire.ts:20-32`): `true` is on, `false` / `null` / `undefined` are
/// off, anything else is `String(raw).trim().toLowerCase()` against the accepted words.
pub(super) fn parse_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    raw: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let on = if raw.is_true() {
        true
    } else if raw.is_false() || raw.is_null_or_undefined() {
        false
    } else {
        let global = scope.get_current_context().global(scope);
        let string = cb::get(scope, global.into(), "String")?;
        let nothing: Value<'s> = v8::undefined(scope).into();
        let text = cb::call(scope, string, nothing, &[raw], "String")?;
        let trimmed = cb::call_method(scope, text, "trim", &[], "String(raw).trim")?;
        let lowered = lowercase(scope, trimmed, "String(raw).trim().toLowerCase")?;
        acquire::tool_acquire_text_is_on(&lowered)
    };
    Ok(cb::string(scope, if on { "on" } else { "off" }))
}

/// Frozen `bestOwnedTier(level, tiers, count)`: `bestFromTiers`' loop with `count(t.name) > 0` as availability.
pub(super) fn best_owned_tier<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    level: Value<'s>,
    tiers: Value<'s>,
    count: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let count = Callback::plain(scope, count, "count");
    let hit = best_from_tiers_with(scope, level, tiers, TierAvailability::Positive(count))?;
    Ok(hit.unwrap_or_else(|| null(scope)))
}

/// Frozen `pickaxeShopOffers()` / `axeShopOffers()`: a fresh `{ name, cost, vendor }` per price row.
pub(super) fn shop_offers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    keeper: Shopkeeper,
) -> JsResult<'s, Value<'s>> {
    let shared = shared(scope)?;
    let rows: &[acquire::Offer] = match keeper {
        Shopkeeper::Nurmof => &acquire::PICKAXE_SHOP_COSTS,
        Shopkeeper::Bob => &acquire::AXE_SHOP_COSTS,
    };
    let mut offers = Vec::with_capacity(rows.len());
    for (name, cost) in rows {
        let name = cb::string(scope, name);
        let cost = int(scope, *cost);
        let vendor = vendor_value(scope, &shared, keeper)?;
        offers.push(cb::object(
            scope,
            &[("name", name), ("cost", cost), ("vendor", vendor)],
        )?);
    }
    Ok(array(scope, &offers))
}

/// The arguments of the frozen `bestAffordableShopTier(level, tiers, offers, coins, owned)`.
#[derive(Clone, Copy)]
pub(super) struct Offering<'s> {
    pub(super) level: Value<'s>,
    pub(super) tiers: Value<'s>,
    pub(super) offers: Value<'s>,
    pub(super) coins: Value<'s>,
    pub(super) owned: Value<'s>,
}

/// An array method the frozen code calls on the caller's array; anything without it earns the engine's `TypeError`.
pub(super) fn array_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: Value<'s>,
    method: &str,
    label: &str,
) -> JsResult<'s, ()> {
    let function = cb::get(scope, array, method)?;
    if function.is_function() {
        Ok(())
    } else {
        Err(cb::type_error(scope, &format!("{label} is not a function")))
    }
}

/// Frozen `tierRank(tiers, name)` (`ToolAcquire.ts:200-203`): the index `tiers.findIndex(t => t.name.toLowerCase()
/// === name.toLowerCase())` finds, else `Infinity`.
pub(super) fn tier_rank<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tiers: Value<'s>,
    name: Value<'s>,
) -> JsResult<'s, f64> {
    array_method(scope, tiers, "findIndex", "tiers.findIndex")?;
    let length = cb::array_length(scope, tiers)?;
    let poll = Poll::default();
    for index in 0..length {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = tier_rank_step(scope, &poll, tiers, index, name);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            return Ok(f64::from(index));
        }
    }
    Ok(f64::INFINITY)
}

pub(super) fn tier_rank_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    poll: &Poll,
    tiers: Value<'s>,
    index: u32,
    name: Value<'s>,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    let tier = cb::get_index(scope, tiers, index)?;
    let tier_name = cb::get(scope, tier, "name")?;
    let have = lowercase(scope, tier_name, "t.name.toLowerCase")?;
    let want = lowercase(scope, name, "name.toLowerCase")?;
    Ok(if have == want {
        Flow::Break(None)
    } else {
        Flow::Continue(None)
    })
}

/// `offers.find(o => o.name.toLowerCase() === t.name.toLowerCase())`.
pub(super) fn find_offer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    offers: Value<'s>,
    tier: Value<'s>,
) -> JsResult<'s, Option<Value<'s>>> {
    array_method(scope, offers, "find", "offers.find")?;
    let length = cb::array_length(scope, offers)?;
    let poll = Poll::default();
    for index in 0..length {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = find_offer_step(scope, &poll, offers, index, tier);
        if let Flow::Break(found) = cb::iteration(scope, flow)? {
            return Ok(found);
        }
    }
    Ok(None)
}

pub(super) fn find_offer_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    poll: &Poll,
    offers: Value<'s>,
    index: u32,
    tier: Value<'s>,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    let offer = cb::get_index(scope, offers, index)?;
    let offer_name = cb::get(scope, offer, "name")?;
    let have = lowercase(scope, offer_name, "o.name.toLowerCase")?;
    let tier_name = cb::get(scope, tier, "name")?;
    let want = lowercase(scope, tier_name, "t.name.toLowerCase")?;
    Ok(if have == want {
        Flow::Break(Some(offer))
    } else {
        Flow::Continue(None)
    })
}

/// Frozen `bestAffordableShopTier` (`ToolAcquire.ts:235-265`) over the caller's tier and offer arrays.
pub(super) fn best_affordable_shop_tier<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    call: Offering<'s>,
) -> JsResult<'s, Value<'s>> {
    let owned_rank = if cb::truthy(scope, call.owned) {
        tier_rank(scope, call.tiers, call.owned)?
    } else {
        f64::INFINITY
    };
    let tiers = ForOf::open(scope, call.tiers, "tiers")?;
    let mut best: Option<Value<'s>> = None;
    let mut best_rank = f64::INFINITY;
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let mut rank = f64::INFINITY;
        let flow = affordable_iteration(scope, &tiers, call, owned_rank, best_rank, &mut rank);
        match cb::iteration(scope, flow)? {
            Flow::Break(_) => break,
            Flow::Continue(Some(offer)) => {
                best = Some(offer);
                best_rank = rank;
            }
            Flow::Continue(None) => {}
        }
    }
    Ok(best.unwrap_or_else(|| null(scope)))
}

pub(super) fn affordable_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tiers: &ForOf<'s>,
    call: Offering<'s>,
    owned_rank: f64,
    best_rank: f64,
    rank_out: &mut f64,
) -> JsResult<'s, Flow<'s>> {
    let Some(tier) = tiers.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let body = affordable_tier(scope, tier, call, owned_rank, best_rank);
    match tiers.body(scope, body)? {
        Some((offer, rank)) => {
            *rank_out = rank;
            Ok(Flow::Continue(Some(offer)))
        }
        None => Ok(Flow::Continue(None)),
    }
}

/// One tier of the frozen loop: the offer and its rank when it beats the best so far.
pub(super) fn affordable_tier<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tier: Value<'s>,
    call: Offering<'s>,
    owned_rank: f64,
    best_rank: f64,
) -> JsResult<'s, Option<(Value<'s>, f64)>> {
    let need = cb::get(scope, tier, "level")?;
    if cb::lt(scope, call.level, need)? {
        return Ok(None);
    }
    let name = cb::get(scope, tier, "name")?;
    let rank = tier_rank(scope, call.tiers, name)?;
    if rank >= owned_rank {
        return Ok(None);
    }
    let Some(offer) = find_offer(scope, call.offers, tier)? else {
        return Ok(None);
    };
    if !cb::truthy(scope, offer) {
        return Ok(None);
    }
    let cost = cb::get(scope, offer, "cost")?;
    if cb::gt(scope, cost, call.coins)? {
        return Ok(None);
    }
    Ok((rank < best_rank).then_some((offer, rank)))
}
