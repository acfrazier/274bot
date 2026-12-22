//! Tool tiers: the native best-tool scan and the frozen `bestFromTiers`
//! loop, with the JS tier arrays projected from native facts.

use super::*;

pub(super) fn tool_tiers<'js>(scope: &mut Scope<'js>, kind: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let kind = cb::to_string(scope, kind)?;
    let kind = match kind.as_str() {
        "axes" => ToolKind::Axe,
        "pickaxes" => ToolKind::Pickaxe,
        _ => return Ok(scope.new_array()?.into_val()),
    };
    let rows = kind.candidates();
    let tiers = scope.new_array()?;
    let poll = Poll::default();
    for (index, tool) in rows.iter().enumerate() {
        poll.check(scope)?;
        let name = cb::string(scope, tool.name);
        let level = cb::num(scope, f64::from(tool.use_level.unwrap_or(1)));
        let mut fields = vec![("name", name), ("level", level)];
        if let Some(wield_attack) = tool.wield_attack {
            fields.push(("attackLevel", cb::num(scope, f64::from(wield_attack))));
        }
        let tier = cb::object(scope, &fields)?;
        tiers.set(scope, index, tier)?;
    }
    Ok(tiers.into_val())
}

/// `bestAxe` / `bestPickaxe` use the native selected-revision table. The
/// caller's level is converted at each gated candidate and `available(name)`
/// is truthy-tested.
pub(super) fn best<'js>(
    scope: &mut Scope<'js>,
    kind: ToolKind,
    level: Val<'js>,
    available: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let available = Callback::plain(scope, available, "available");
    let hit = native_best_tool(scope, kind, &level, &TierAvailability::Truthy(available))?;
    Ok(nullable(scope, hit))
}

/// Frozen `bestFromTiers(level, tiers, available)`:
/// `for (const t of tiers) if (level >= t.level && available(t.name)) return t.name;`
pub(super) fn best_from_tiers<'js>(
    scope: &mut Scope<'js>,
    level: Val<'js>,
    tiers: Val<'js>,
    available: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let available = Callback::plain(scope, available, "available");
    let hit = best_from_tiers_with(scope, level, tiers, TierAvailability::Truthy(available))?;
    Ok(hit.unwrap_or_else(|| scope.null()))
}

#[derive(Clone)]
pub(crate) enum TierAvailability<'js> {
    Truthy(Callback<'js>),
    Positive(Callback<'js>),
    InventoryOrBank {
        inventory: Callback<'js>,
        bank: Callback<'js>,
    },
}

pub(super) fn tier_available<'js>(
    scope: &mut Scope<'js>,
    name: &Val<'js>,
    availability: &TierAvailability<'js>,
) -> JsResult<'js, bool> {
    match availability {
        TierAvailability::Truthy(available) => available.truthy(scope, std::slice::from_ref(name)),
        TierAvailability::Positive(count) => {
            let zero = cb::num(scope, 0.0);
            let have = count.call(scope, std::slice::from_ref(name))?;
            cb::gt(scope, have, zero)
        }
        TierAvailability::InventoryOrBank { inventory, bank } => {
            let zero = cb::num(scope, 0.0);
            let in_inventory = inventory.call(scope, std::slice::from_ref(name))?;
            if cb::gt(scope, in_inventory, zero.clone())? {
                return Ok(true);
            }
            let in_bank = bank.call(scope, std::slice::from_ref(name))?;
            cb::gt(scope, in_bank, zero)
        }
    }
}

pub(super) fn native_best_tool<'js>(
    scope: &mut Scope<'js>,
    kind: ToolKind,
    level: &Val<'js>,
    availability: &TierAvailability<'js>,
) -> JsResult<'js, Option<&'static str>> {
    gather_tools::best_tool(
        scope,
        kind,
        |scope, need| {
            let need = cb::num(scope, f64::from(need));
            cb::ge(scope, level.clone(), need)
        },
        |scope, name| {
            let name = cb::string(scope, name);
            tier_available(scope, &name, availability)
        },
    )
}

pub(crate) fn best_from_tiers_with<'js>(
    scope: &mut Scope<'js>,
    level: Val<'js>,
    tiers: Val<'js>,
    availability: TierAvailability<'js>,
) -> JsResult<'js, Option<Val<'js>>> {
    let tiers = ForOf::open(scope, tiers, "tiers")?;
    loop {
        let Some(tier) = tiers.step(scope)? else {
            return Ok(None);
        };
        let hit = tier_hit(scope, &level, &tier, &availability);
        if let Some(name) = tiers.body(scope, hit)? {
            tiers.close(scope)?;
            return Ok(Some(name));
        }
    }
}

fn tier_hit<'js>(
    scope: &mut Scope<'js>,
    level: &Val<'js>,
    tier: &Val<'js>,
    availability: &TierAvailability<'js>,
) -> JsResult<'js, Option<Val<'js>>> {
    let need = get(scope, tier, "level")?;
    if !cb::ge(scope, level.clone(), need)? {
        return Ok(None);
    }
    let name = get(scope, tier, "name")?;
    if !tier_available(scope, &name, availability)? {
        return Ok(None);
    }
    Ok(Some(get(scope, tier, "name")?))
}
