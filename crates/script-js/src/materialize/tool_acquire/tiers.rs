//! Frozen tier and shop-offer selection over caller arrays.
use super::*;

pub(super) fn parse_mode<'js>(
    scope: &mut Scope<'js>,
    raw: Value<'js>,
) -> JsResult<'js, Value<'js>> {
    let on = if raw.is_true() {
        true
    } else if raw.is_false() || raw.is_null_or_undefined() {
        false
    } else {
        let global = scope.global().into_val();
        let string = cb::get(scope, &global, "String")?;
        let text = cb::call(scope, &string, scope.undefined(), &[raw], "String")?;
        let trimmed = cb::call_method(scope, &text, "trim", &[], "String(raw).trim")?;
        acquire::tool_acquire_text_is_on(&lowercase(
            scope,
            &trimmed,
            "String(raw).trim.toLowerCase",
        )?)
    };
    Ok(cb::string(scope, if on { "on" } else { "off" }))
}

pub(super) fn best_owned_tier<'js>(
    scope: &mut Scope<'js>,
    level: Value<'js>,
    tiers: Value<'js>,
    count: Value<'js>,
) -> JsResult<'js, Value<'js>> {
    let count = Callback::plain(scope, count, "count");
    let hit = best_from_tiers_with(scope, level, tiers, TierAvailability::Positive(count))?;
    Ok(hit.unwrap_or_else(|| null(scope)))
}

pub(super) fn shop_offers<'js>(
    scope: &mut Scope<'js>,
    keeper: Shopkeeper,
) -> JsResult<'js, Value<'js>> {
    let shared = shared(scope)?;
    let rows: &[acquire::Offer] = match keeper {
        Shopkeeper::Nurmof => &acquire::PICKAXE_SHOP_COSTS,
        Shopkeeper::Bob => &acquire::AXE_SHOP_COSTS,
    };
    let offers = scope.new_array()?;
    for (index, (name, cost)) in rows.iter().enumerate() {
        let vendor = vendor_value(scope, &shared, keeper)?;
        offers.set(
            scope,
            index,
            cb::object(
                scope,
                &[
                    ("name", cb::string(scope, name)),
                    ("cost", int(scope, *cost)),
                    ("vendor", vendor),
                ],
            )?,
        )?;
    }
    Ok(offers.into_val())
}

#[derive(Clone)]
pub(super) struct Offering<'js> {
    pub(super) level: Value<'js>,
    pub(super) tiers: Value<'js>,
    pub(super) offers: Value<'js>,
    pub(super) coins: Value<'js>,
    pub(super) owned: Value<'js>,
}

pub(super) fn array_method<'js>(
    scope: &Scope<'js>,
    array: &Value<'js>,
    method: &str,
    label: &str,
) -> JsResult<'js, ()> {
    let function = cb::get(scope, array, method)?;
    if function.is_function() {
        Ok(())
    } else {
        Err(cb::type_error(scope, &format!("{label} is not a function")))
    }
}

pub(super) fn tier_rank<'js>(
    scope: &mut Scope<'js>,
    tiers: &Value<'js>,
    name: &Value<'js>,
) -> JsResult<'js, f64> {
    array_method(scope, tiers, "findIndex", "tiers.findIndex")?;
    let length = cb::array_length(scope, tiers)?;
    let poll = Poll::default();
    for index in 0..length {
        poll.check(scope)?;
        let tier = cb::get_index(scope, tiers, index)?;
        let tier_name = cb::get(scope, &tier, "name")?;
        let have = lowercase(scope, &tier_name, "t.name.toLowerCase")?;
        let want = lowercase(scope, name, "name.toLowerCase")?;
        if have == want {
            return Ok(f64::from(index));
        }
    }
    Ok(f64::INFINITY)
}

pub(super) fn find_offer<'js>(
    scope: &mut Scope<'js>,
    offers: &Value<'js>,
    tier: &Value<'js>,
) -> JsResult<'js, Option<Value<'js>>> {
    array_method(scope, offers, "find", "offers.find")?;
    let length = cb::array_length(scope, offers)?;
    let poll = Poll::default();
    for index in 0..length {
        poll.check(scope)?;
        let offer = cb::get_index(scope, offers, index)?;
        let offer_name = cb::get(scope, &offer, "name")?;
        let have = lowercase(scope, &offer_name, "o.name.toLowerCase")?;
        let tier_name = cb::get(scope, tier, "name")?;
        let want = lowercase(scope, &tier_name, "t.name.toLowerCase")?;
        if have == want {
            return Ok(Some(offer));
        }
    }
    Ok(None)
}

pub(super) fn best_affordable_shop_tier<'js>(
    scope: &mut Scope<'js>,
    call: Offering<'js>,
) -> JsResult<'js, Value<'js>> {
    let owned_rank = if cb::truthy(&call.owned) {
        tier_rank(scope, &call.tiers, &call.owned)?
    } else {
        f64::INFINITY
    };
    let tiers = ForOf::open(scope, call.tiers.clone(), "tiers")?;
    let mut best: Option<Value<'js>> = None;
    let mut best_rank = f64::INFINITY;
    while let Some(tier) = tiers.step(scope)? {
        if let Some((offer, rank)) = affordable_tier(scope, tier, &call, owned_rank, best_rank)? {
            best = Some(offer);
            best_rank = rank;
        }
    }
    Ok(best.unwrap_or_else(|| null(scope)))
}

fn affordable_tier<'js>(
    scope: &mut Scope<'js>,
    tier: Value<'js>,
    call: &Offering<'js>,
    owned_rank: f64,
    best_rank: f64,
) -> JsResult<'js, Option<(Value<'js>, f64)>> {
    let need = cb::get(scope, &tier, "level")?;
    if cb::lt(scope, call.level.clone(), need)? {
        return Ok(None);
    }
    let name = cb::get(scope, &tier, "name")?;
    let rank = tier_rank(scope, &call.tiers, &name)?;
    if rank >= owned_rank {
        return Ok(None);
    }
    let Some(offer) = find_offer(scope, &call.offers, &tier)? else {
        return Ok(None);
    };
    if !cb::truthy(&offer) {
        return Ok(None);
    }
    let cost = cb::get(scope, &offer, "cost")?;
    if cb::gt(scope, cost, call.coins.clone())? {
        return Ok(None);
    }
    Ok((rank < best_rank).then_some((offer, rank)))
}
