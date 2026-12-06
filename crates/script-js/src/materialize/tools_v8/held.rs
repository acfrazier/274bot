//! Frozen keep-name and surplus lists over the held tools: the names the
//! bank must keep, and the held tools above the requirement.

use super::*;

pub(super) fn tool_keep_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let names = v8::Array::new(scope, 0);
    let reqs = ForOf::open(scope, reqs, "reqs")?;
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = keep_names_iteration(scope, &reqs, names);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            break;
        }
    }
    Ok(names.into())
}

pub(super) fn keep_names_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: &ForOf<'s>,
    names: v8::Local<'s, v8::Array>,
) -> JsResult<'s, Flow<'s>> {
    let Some(req) = reqs.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let body = keep_names_row(scope, req, names);
    reqs.body(scope, body)?;
    Ok(Flow::Continue(None))
}

pub(super) fn keep_names_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: v8::Local<'s, v8::Value>,
    names: v8::Local<'s, v8::Array>,
) -> JsResult<'s, ()> {
    let kind = get(scope, req, "kind")?;
    if !is_tiered(scope, kind) {
        let name = get(scope, req, "name")?;
        return push_unique(scope, names, name);
    }
    let iterable = get(scope, req, "tiers")?;
    let tiers = ForOf::open(scope, iterable, "tiers")?;
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = keep_names_tier_iteration(scope, &tiers, names);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            break;
        }
    }
    Ok(())
}

pub(super) fn keep_names_tier_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tiers: &ForOf<'s>,
    names: v8::Local<'s, v8::Array>,
) -> JsResult<'s, Flow<'s>> {
    let Some(tier) = tiers.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let body = (|| {
        let name = get(scope, tier, "name")?;
        push_unique(scope, names, name)
    })();
    tiers.body(scope, body)?;
    Ok(Flow::Continue(None))
}

pub(super) fn push_unique<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    names: v8::Local<'s, v8::Array>,
    name: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    for index in 0..names.length() {
        let present = cb::catching(scope, |s| names.has_index(s, index))?;
        if present && cb::get_index(scope, names.into(), index)?.strict_equals(name) {
            return Ok(());
        }
    }
    let index = names.length();
    cb::catching(scope, |s| names.set_index(s, index, name))?;
    Ok(())
}

#[derive(Clone, Copy)]
enum HeldMode {
    Best,
    Surplus,
}

pub(super) fn best_held_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: v8::Local<'s, v8::Value>,
    skill_level: v8::Local<'s, v8::Value>,
    count: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    held_names(scope, reqs, skill_level, count, HeldMode::Best)
}

pub(super) fn surplus_held_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: v8::Local<'s, v8::Value>,
    skill_level: v8::Local<'s, v8::Value>,
    count: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    held_names(scope, reqs, skill_level, count, HeldMode::Surplus)
}

fn held_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: v8::Local<'s, v8::Value>,
    skill_level: v8::Local<'s, v8::Value>,
    count: v8::Local<'s, v8::Value>,
    mode: HeldMode,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let skill_level = Callback::plain(scope, skill_level, "skillLevel");
    let count = Callback::plain(scope, count, "count");
    let names = v8::Array::new(scope, 0);
    let reqs = ForOf::open(scope, reqs, "reqs")?;
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = held_iteration(scope, &reqs, names, skill_level, count, mode);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            break;
        }
    }
    Ok(names.into())
}

fn held_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: &ForOf<'s>,
    names: v8::Local<'s, v8::Array>,
    skill_level: Callback<'s>,
    count: Callback<'s>,
    mode: HeldMode,
) -> JsResult<'s, Flow<'s>> {
    let Some(req) = reqs.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let body = match mode {
        HeldMode::Best => best_held_row(scope, req, names, skill_level, count),
        HeldMode::Surplus => surplus_held_row(scope, req, names, skill_level, count),
    };
    reqs.body(scope, body)?;
    Ok(Flow::Continue(None))
}

fn best_held_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: v8::Local<'s, v8::Value>,
    names: v8::Local<'s, v8::Array>,
    skill_level: Callback<'s>,
    count: Callback<'s>,
) -> JsResult<'s, ()> {
    let kind = get(scope, req, "kind")?;
    if is_tiered(scope, kind) {
        let skill = get(scope, req, "skill")?;
        let level = skill_level.call(scope, &[skill])?;
        let tiers = get(scope, req, "tiers")?;
        if let Some(best) =
            best_from_tiers_with(scope, level, tiers, TierAvailability::Positive(count))?
        {
            let index = names.length();
            cb::catching(scope, |s| names.set_index(s, index, best))?;
        }
    } else {
        let name = get(scope, req, "name")?;
        let have = count.call(scope, &[name])?;
        let zero = cb::num(scope, 0.0);
        if cb::gt(scope, have, zero)? {
            let index = names.length();
            cb::catching(scope, |s| names.set_index(s, index, name))?;
        }
    }
    Ok(())
}

fn surplus_held_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: v8::Local<'s, v8::Value>,
    names: v8::Local<'s, v8::Array>,
    skill_level: Callback<'s>,
    count: Callback<'s>,
) -> JsResult<'s, ()> {
    let kind = get(scope, req, "kind")?;
    if !is_tiered(scope, kind) {
        return Ok(());
    }
    let skill = get(scope, req, "skill")?;
    let level = skill_level.call(scope, &[skill])?;
    let tiers = get(scope, req, "tiers")?;
    let Some(best) = best_from_tiers_with(scope, level, tiers, TierAvailability::Positive(count))?
    else {
        return Ok(());
    };
    let best_key = best.to_rust_string_lossy(scope).to_lowercase();
    let tiers = ForOf::open(scope, tiers, "tiers")?;
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = surplus_tier_iteration(scope, &tiers, names, count, &best_key);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            break;
        }
    }
    Ok(())
}

pub(super) fn surplus_tier_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tiers: &ForOf<'s>,
    names: v8::Local<'s, v8::Array>,
    count: Callback<'s>,
    best_key: &str,
) -> JsResult<'s, Flow<'s>> {
    let Some(tier) = tiers.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let body = (|| {
        let name = get(scope, tier, "name")?;
        let name_key = name.to_rust_string_lossy(scope).to_lowercase();
        if name_key == best_key {
            return Ok(());
        }
        let have = count.call(scope, &[name])?;
        let zero = cb::num(scope, 0.0);
        if cb::gt(scope, have, zero)? {
            push_unique(scope, names, name)?;
        }
        Ok(())
    })();
    tiers.body(scope, body)?;
    Ok(Flow::Continue(None))
}
