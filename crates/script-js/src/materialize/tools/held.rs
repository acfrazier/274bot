//! Frozen keep-name and surplus lists over the held tools: the names the
//! bank must keep, and the held tools above the requirement.

use super::*;

pub(super) fn tool_keep_names<'js>(
    scope: &mut Scope<'js>,
    reqs: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let names = scope.new_array()?;
    let reqs = ForOf::open(scope, reqs, "reqs")?;
    while let Some(req) = reqs.step(scope)? {
        let body = keep_names_row(scope, &req, &names);
        reqs.body(scope, body)?;
    }
    Ok(names.into_val())
}

fn keep_names_row<'js>(
    scope: &mut Scope<'js>,
    req: &Val<'js>,
    names: &Arr<'js>,
) -> JsResult<'js, ()> {
    let kind = get(scope, req, "kind")?;
    if !is_tiered(&kind) {
        let name = get(scope, req, "name")?;
        return push_unique(scope, names, name);
    }
    let iterable = get(scope, req, "tiers")?;
    let tiers = ForOf::open(scope, iterable, "tiers")?;
    while let Some(tier) = tiers.step(scope)? {
        let body = (|| {
            let name = get(scope, &tier, "name")?;
            push_unique(scope, names, name)
        })();
        tiers.body(scope, body)?;
    }
    Ok(())
}

fn push_unique<'js>(scope: &mut Scope<'js>, names: &Arr<'js>, name: Val<'js>) -> JsResult<'js, ()> {
    for index in 0..names.len() {
        if names.get(scope, index)?.strict_equals(&name) {
            return Ok(());
        }
    }
    push(scope, names, name)
}

#[derive(Clone, Copy)]
enum HeldMode {
    Best,
    Surplus,
}

pub(super) fn best_held_names<'js>(
    scope: &mut Scope<'js>,
    reqs: Val<'js>,
    skill_level: Val<'js>,
    count: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    held_names(scope, reqs, skill_level, count, HeldMode::Best)
}

pub(super) fn surplus_held_names<'js>(
    scope: &mut Scope<'js>,
    reqs: Val<'js>,
    skill_level: Val<'js>,
    count: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    held_names(scope, reqs, skill_level, count, HeldMode::Surplus)
}

fn held_names<'js>(
    scope: &mut Scope<'js>,
    reqs: Val<'js>,
    skill_level: Val<'js>,
    count: Val<'js>,
    mode: HeldMode,
) -> JsResult<'js, Val<'js>> {
    let skill_level = Callback::plain(scope, skill_level, "skillLevel");
    let count = Callback::plain(scope, count, "count");
    let names = scope.new_array()?;
    let reqs = ForOf::open(scope, reqs, "reqs")?;
    while let Some(req) = reqs.step(scope)? {
        let body = match mode {
            HeldMode::Best => best_held_row(scope, &req, &names, &skill_level, &count),
            HeldMode::Surplus => surplus_held_row(scope, &req, &names, &skill_level, &count),
        };
        reqs.body(scope, body)?;
    }
    Ok(names.into_val())
}

fn best_held_row<'js>(
    scope: &mut Scope<'js>,
    req: &Val<'js>,
    names: &Arr<'js>,
    skill_level: &Callback<'js>,
    count: &Callback<'js>,
) -> JsResult<'js, ()> {
    let kind = get(scope, req, "kind")?;
    if is_tiered(&kind) {
        let skill = get(scope, req, "skill")?;
        let level = skill_level.call(scope, &[skill])?;
        let tiers = get(scope, req, "tiers")?;
        if let Some(best) = best_from_tiers_with(
            scope,
            level,
            tiers,
            TierAvailability::Positive(count.clone()),
        )? {
            push(scope, names, best)?;
        }
    } else {
        let name = get(scope, req, "name")?;
        let have = count.call(scope, std::slice::from_ref(&name))?;
        let zero = cb::num(scope, 0.0);
        if cb::gt(scope, have, zero)? {
            push(scope, names, name)?;
        }
    }
    Ok(())
}

fn surplus_held_row<'js>(
    scope: &mut Scope<'js>,
    req: &Val<'js>,
    names: &Arr<'js>,
    skill_level: &Callback<'js>,
    count: &Callback<'js>,
) -> JsResult<'js, ()> {
    let kind = get(scope, req, "kind")?;
    if !is_tiered(&kind) {
        return Ok(());
    }
    let skill = get(scope, req, "skill")?;
    let level = skill_level.call(scope, &[skill])?;
    let tiers = get(scope, req, "tiers")?;
    let Some(best) = best_from_tiers_with(
        scope,
        level,
        tiers.clone(),
        TierAvailability::Positive(count.clone()),
    )?
    else {
        return Ok(());
    };
    let best_key = cb::to_string(scope, &best)?.to_lowercase();
    let tiers = ForOf::open(scope, tiers, "tiers")?;
    while let Some(tier) = tiers.step(scope)? {
        let body = surplus_tier_row(scope, &tier, names, count, &best_key);
        tiers.body(scope, body)?;
    }
    Ok(())
}

fn surplus_tier_row<'js>(
    scope: &mut Scope<'js>,
    tier: &Val<'js>,
    names: &Arr<'js>,
    count: &Callback<'js>,
    best_key: &str,
) -> JsResult<'js, ()> {
    let name = get(scope, tier, "name")?;
    let name_key = cb::to_string(scope, &name)?.to_lowercase();
    if name_key == best_key {
        return Ok(());
    }
    let have = count.call(scope, std::slice::from_ref(&name))?;
    let zero = cb::num(scope, 0.0);
    if cb::gt(scope, have, zero)? {
        push_unique(scope, names, name)?;
    }
    Ok(())
}
