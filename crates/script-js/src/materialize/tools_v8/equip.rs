//! Wield and equip checks: `canWieldTool`, `toolAttackLevel`, `exactTool`, and
//! `toolsNeedingEquip` over the caller's tool names.

use super::*;

/// Frozen `canWieldTool(name, attack)`: compare against the case-insensitive
/// native `toolAttackLevel` table, including its level-1 unknown default.
pub(super) fn can_wield<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
    attack: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let name = cb::to_string(scope, name)?;
    let need = cb::num(scope, f64::from(gather_tools::tool_attack_level(&name)));
    let can_wield = cb::ge(scope, attack, need)?;
    Ok(v8::Boolean::new(scope, can_wield).into())
}

/// Frozen `toolAttackLevel(name)` from the native gather-tool table.
pub(super) fn tool_attack_level<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let name = cb::to_string(scope, name)?;
    let level = gather_tools::tool_attack_level(&name);
    Ok(cb::num(scope, f64::from(level)))
}

/// Frozen `exactTool(name, opts)`; the shim performs only string coercion.
pub(super) fn exact_tool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
    opts: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let min = get(scope, opts, "min")?;
    let min_value = if min.is_null_or_undefined() {
        cb::num(scope, 1.0)
    } else {
        min
    };
    let restock = get(scope, opts, "restock")?;
    let restock_value = if restock.is_null_or_undefined() {
        let min = get(scope, opts, "min")?;
        if min.is_null_or_undefined() {
            cb::num(scope, 1.0)
        } else {
            min
        }
    } else {
        restock
    };
    let equip = get(scope, opts, "equip")?;
    let kind = cb::string(scope, "exact");
    cb::object(
        scope,
        &[
            ("kind", kind),
            ("name", name),
            ("min", min_value),
            ("restock", restock_value),
            ("equip", equip),
        ],
    )
}

/// The loop state `toolsNeedingEquip` threads through each requirement row.
#[derive(Clone, Copy)]
pub(super) struct EquipCtx<'s> {
    out: v8::Local<'s, v8::Array>,
    attack: v8::Local<'s, v8::Value>,
    skill_level: Callback<'s>,
    count: Callback<'s>,
    worn: Callback<'s>,
}

/// Frozen `toolsNeedingEquip`; Rust keeps the callback order and exits early.
pub(super) fn tools_needing_equip<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: v8::Local<'s, v8::Value>,
    skill_level: v8::Local<'s, v8::Value>,
    count: v8::Local<'s, v8::Value>,
    worn: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let skill_level = Callback::plain(scope, skill_level, "skillLevel");
    let count = Callback::plain(scope, count, "count");
    let worn = Callback::plain(scope, worn, "worn");
    let attack_skill = cb::string(scope, "attack");
    let attack = skill_level.call(scope, &[attack_skill])?;
    let out = v8::Array::new(scope, 0);
    let reqs = ForOf::open(scope, reqs, "reqs")?;
    let ctx = EquipCtx {
        out,
        attack,
        skill_level,
        count,
        worn,
    };
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = tools_needing_equip_iteration(scope, &reqs, ctx);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            break;
        }
    }
    Ok(out.into())
}

pub(super) fn tools_needing_equip_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: &ForOf<'s>,
    ctx: EquipCtx<'s>,
) -> JsResult<'s, Flow<'s>> {
    let Some(req) = reqs.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let body = tools_needing_equip_row(scope, req, ctx);
    reqs.body(scope, body)?;
    Ok(Flow::Continue(None))
}

pub(super) fn tools_needing_equip_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: v8::Local<'s, v8::Value>,
    ctx: EquipCtx<'s>,
) -> JsResult<'s, ()> {
    let EquipCtx {
        out,
        attack,
        skill_level,
        count,
        worn,
    } = ctx;
    if !get(scope, req, "equip")?.is_true() {
        return Ok(());
    }
    let kind = get(scope, req, "kind")?;
    if is_tiered(scope, kind) {
        let skill = get(scope, req, "skill")?;
        let level = skill_level.call(scope, &[skill])?;
        let tiers = get(scope, req, "tiers")?;
        let Some(best) =
            best_from_tiers_with(scope, level, tiers, TierAvailability::Positive(count))?
        else {
            return Ok(());
        };
        if worn.truthy(scope, &[best])? || !can_wield_value(scope, best, attack)? {
            return Ok(());
        }
        let index = out.length();
        cb::catching(scope, |s| out.set_index(s, index, best))?;
        return Ok(());
    }
    let name = get(scope, req, "name")?;
    let have = count.call(scope, &[name])?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, have, zero)? || worn.truthy(scope, &[name])? {
        return Ok(());
    }
    if can_wield_value(scope, name, attack)? {
        let index = out.length();
        cb::catching(scope, |s| out.set_index(s, index, name))?;
    }
    Ok(())
}

pub(super) fn can_wield_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
    attack: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    let name = cb::to_string(scope, name)?;
    let need = cb::num(scope, f64::from(gather_tools::tool_attack_level(&name)));
    cb::ge(scope, attack, need)
}
