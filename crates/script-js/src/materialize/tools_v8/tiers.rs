//! Tool tiers: the native best-tool scan and the frozen `bestFromTiers`
//! loop, with the JS tier arrays projected from native facts.

use super::*;

pub(super) fn tool_tiers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let kind = cb::to_string(scope, kind)?;
    let kind = match kind.as_str() {
        "axes" => ToolKind::Axe,
        "pickaxes" => ToolKind::Pickaxe,
        _ => return Ok(v8::Array::new(scope, 0).into()),
    };
    let rows = kind.candidates();
    let tiers = v8::Array::new(scope, rows.len() as i32);
    let poll = Poll::default();
    for (index, tool) in rows.iter().enumerate() {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = project_tool_tier_iteration(scope, &poll, tool, tiers, index as u32);
        cb::iteration(scope, flow)?;
    }
    Ok(tiers.into())
}

pub(super) fn project_tool_tier_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    poll: &Poll,
    tool: &api::gather_tools::GatherTool,
    tiers: v8::Local<'s, v8::Array>,
    index: u32,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    let name = cb::string(scope, tool.name);
    let level = cb::num(scope, f64::from(tool.use_level.unwrap_or(1)));
    let tier = cb::object(scope, &[("name", name), ("level", level)])?;
    if let Some(wield_attack) = tool.wield_attack {
        let key = cb::string(scope, "attackLevel");
        let attack_level = cb::num(scope, f64::from(wield_attack));
        cb::catching(scope, |s| {
            tier.to_object(s)?
                .create_data_property(s, key.cast(), attack_level)
        })?;
    }
    cb::catching(scope, |s| tiers.set_index(s, index, tier))?;
    Ok(Flow::Continue(None))
}

/// `bestAxe` / `bestPickaxe` use the native selected-revision table. The
/// caller's level is converted at each gated candidate and `available(name)`
/// is truthy-tested.
pub(super) fn best<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: ToolKind,
    level: v8::Local<'s, v8::Value>,
    available: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let available = Callback::plain(scope, available, "available");
    let hit = native_best_tool(scope, kind, level, TierAvailability::Truthy(available))?;
    Ok(nullable(scope, hit))
}

/// Frozen `bestFromTiers(level, tiers, available)`:
/// `for (const t of tiers) if (level >= t.level && available(t.name)) return t.name;`
pub(super) fn best_from_tiers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    level: v8::Local<'s, v8::Value>,
    tiers: v8::Local<'s, v8::Value>,
    available: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let available = Callback::plain(scope, available, "available");
    let hit = best_from_tiers_with(scope, level, tiers, TierAvailability::Truthy(available))?;
    Ok(hit.unwrap_or_else(|| v8::null(scope).into()))
}

#[derive(Clone, Copy)]
pub(crate) enum TierAvailability<'s> {
    Truthy(Callback<'s>),
    Positive(Callback<'s>),
    InventoryOrBank {
        inventory: Callback<'s>,
        bank: Callback<'s>,
    },
}

pub(super) fn tier_available<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
    availability: TierAvailability<'s>,
) -> JsResult<'s, bool> {
    match availability {
        TierAvailability::Truthy(available) => available.truthy(scope, &[name]),
        TierAvailability::Positive(count) => {
            let zero = cb::num(scope, 0.0);
            let have = count.call(scope, &[name])?;
            cb::gt(scope, have, zero)
        }
        TierAvailability::InventoryOrBank { inventory, bank } => {
            let zero = cb::num(scope, 0.0);
            let in_inventory = inventory.call(scope, &[name])?;
            if cb::gt(scope, in_inventory, zero)? {
                return Ok(true);
            }
            let in_bank = bank.call(scope, &[name])?;
            cb::gt(scope, in_bank, zero)
        }
    }
}

pub(super) fn native_best_tool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: ToolKind,
    level: v8::Local<'s, v8::Value>,
    availability: TierAvailability<'s>,
) -> JsResult<'s, Option<&'static str>> {
    gather_tools::best_tool(
        scope,
        kind,
        |scope, need| {
            let need = cb::num(scope, f64::from(need));
            cb::ge(scope, level, need)
        },
        |scope, name| {
            let name = cb::string(scope, name);
            tier_available(scope, name, availability)
        },
    )
}

pub(crate) fn best_from_tiers_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    level: v8::Local<'s, v8::Value>,
    tiers: v8::Local<'s, v8::Value>,
    availability: TierAvailability<'s>,
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    let tiers = ForOf::open(scope, tiers, "tiers")?;
    let hit = loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = tier_iteration(scope, &tiers, level, availability);
        if let Flow::Break(hit) = cb::iteration(scope, flow)? {
            break hit;
        }
    };
    Ok(hit)
}

pub(super) fn tier_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tiers: &ForOf<'s>,
    level: v8::Local<'s, v8::Value>,
    availability: TierAvailability<'s>,
) -> JsResult<'s, Flow<'s>> {
    let Some(tier) = tiers.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let hit = tier_hit(scope, level, tier, availability);
    match tiers.body(scope, hit)? {
        Some(name) => {
            tiers.close(scope)?;
            Ok(Flow::Break(Some(name)))
        }
        None => Ok(Flow::Continue(None)),
    }
}

pub(super) fn tier_hit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    level: v8::Local<'s, v8::Value>,
    tier: v8::Local<'s, v8::Value>,
    availability: TierAvailability<'s>,
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    let need = get(scope, tier, "level")?;
    if !cb::ge(scope, level, need)? {
        return Ok(None);
    }
    let name = get(scope, tier, "name")?;
    if !tier_available(scope, name, availability)? {
        return Ok(None);
    }
    Ok(Some(get(scope, tier, "name")?))
}
