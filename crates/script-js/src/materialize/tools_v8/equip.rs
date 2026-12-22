//! Wield and equip checks: `canWieldTool`, `toolAttackLevel`, `exactTool`, and
//! `toolsNeedingEquip` over the caller's tool names.

use super::*;

/// Frozen `canWieldTool(name, attack)`: compare against the case-insensitive
/// native `toolAttackLevel` table, including its level-1 unknown default.
pub(super) fn can_wield<'js>(
    scope: &mut Scope<'js>,
    name: &Val<'js>,
    attack: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let can_wield = can_wield_value(scope, name, attack)?;
    Ok(scope.bool(can_wield))
}

/// Frozen `toolAttackLevel(name)` from the native gather-tool table.
pub(super) fn tool_attack_level<'js>(
    scope: &mut Scope<'js>,
    name: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let name = cb::to_string(scope, name)?;
    let level = gather_tools::tool_attack_level(&name);
    Ok(cb::num(scope, f64::from(level)))
}

/// Frozen `exactTool(name, opts)`; the shim performs only string coercion.
pub(super) fn exact_tool<'js>(
    scope: &mut Scope<'js>,
    name: Val<'js>,
    opts: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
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
struct EquipCtx<'js> {
    out: Arr<'js>,
    attack: Val<'js>,
    skill_level: Callback<'js>,
    count: Callback<'js>,
    worn: Callback<'js>,
}

/// Frozen `toolsNeedingEquip`; Rust keeps the callback order and exits early.
pub(super) fn tools_needing_equip<'js>(
    scope: &mut Scope<'js>,
    reqs: Val<'js>,
    skill_level: Val<'js>,
    count: Val<'js>,
    worn: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let skill_level = Callback::plain(scope, skill_level, "skillLevel");
    let count = Callback::plain(scope, count, "count");
    let worn = Callback::plain(scope, worn, "worn");
    let attack_skill = cb::string(scope, "attack");
    let attack = skill_level.call(scope, &[attack_skill])?;
    let out = scope.new_array()?;
    let reqs = ForOf::open(scope, reqs, "reqs")?;
    let ctx = EquipCtx {
        out,
        attack,
        skill_level,
        count,
        worn,
    };
    while let Some(req) = reqs.step(scope)? {
        let body = tools_needing_equip_row(scope, &req, &ctx);
        reqs.body(scope, body)?;
    }
    Ok(ctx.out.into_val())
}

fn tools_needing_equip_row<'js>(
    scope: &mut Scope<'js>,
    req: &Val<'js>,
    ctx: &EquipCtx<'js>,
) -> JsResult<'js, ()> {
    if !get(scope, req, "equip")?.is_true() {
        return Ok(());
    }
    let kind = get(scope, req, "kind")?;
    if is_tiered(&kind) {
        let skill = get(scope, req, "skill")?;
        let level = ctx.skill_level.call(scope, &[skill])?;
        let tiers = get(scope, req, "tiers")?;
        let Some(best) = best_from_tiers_with(
            scope,
            level,
            tiers,
            TierAvailability::Positive(ctx.count.clone()),
        )?
        else {
            return Ok(());
        };
        if ctx.worn.truthy(scope, std::slice::from_ref(&best))?
            || !can_wield_value(scope, &best, ctx.attack.clone())?
        {
            return Ok(());
        }
        return push(scope, &ctx.out, best);
    }
    let name = get(scope, req, "name")?;
    let have = ctx.count.call(scope, std::slice::from_ref(&name))?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, have, zero)? || ctx.worn.truthy(scope, std::slice::from_ref(&name))? {
        return Ok(());
    }
    if can_wield_value(scope, &name, ctx.attack.clone())? {
        push(scope, &ctx.out, name)?;
    }
    Ok(())
}

fn can_wield_value<'js>(
    scope: &mut Scope<'js>,
    name: &Val<'js>,
    attack: Val<'js>,
) -> JsResult<'js, bool> {
    let name = cb::to_string(scope, name)?;
    let need = cb::num(scope, f64::from(gather_tools::tool_attack_level(&name)));
    cb::ge(scope, attack, need)
}
