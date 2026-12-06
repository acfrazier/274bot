//! The keep-list the frozen `acquireKeepNames` builds: insertion-ordered,
//! deduplicated by JS `SameValueZero`.

use super::*;

/// JS `SameValueZero`, the equality `Set` dedupes by.
pub(super) fn same_value_zero(a: Value, b: Value) -> bool {
    a.strict_equals(b) || (is_nan_number(a) && is_nan_number(b))
}

fn is_nan_number(value: Value) -> bool {
    v8::Local::<v8::Number>::try_from(value).is_ok_and(|number| number.value().is_nan())
}

/// `keep.add(value)` on an insertion-ordered list.
pub(super) fn keep_add<'s>(keep: &mut Vec<Value<'s>>, value: Value<'s>) {
    if !keep.iter().any(|have| same_value_zero(*have, value)) {
        keep.push(value);
    }
}

/// Frozen `acquireKeepNames(plan, extra = [])`: `[...new Set([COINS, ...extra, ...plan materials])]`.
pub(super) fn acquire_keep_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    plan: Value<'s>,
    extra: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let mut keep = vec![cb::string(scope, acquire::COINS)];
    let rows = ForOf::open(scope, extra, "extra")?;
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = keep_extra_iteration(scope, &rows);
        match cb::iteration(scope, flow)? {
            Flow::Break(_) => break,
            Flow::Continue(Some(name)) => keep_add(&mut keep, name),
            Flow::Continue(None) => {}
        }
    }
    let kind = cb::get(scope, plan, "kind")?;
    if is_string(scope, kind, "repair") {
        let broken = cb::get(scope, plan, "brokenName")?;
        keep_add(&mut keep, broken);
    }
    let kind = cb::get(scope, plan, "kind")?;
    if is_string(scope, kind, "smith") {
        let bar = cb::get(scope, plan, "bar")?;
        keep_add(&mut keep, bar);
        keep_add(&mut keep, cb::string(scope, acquire::HAMMER));
    }
    Ok(array(scope, &keep))
}

pub(super) fn keep_extra_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &ForOf<'s>,
) -> JsResult<'s, Flow<'s>> {
    Ok(match rows.step(scope)? {
        Some(name) => Flow::Continue(Some(name)),
        None => Flow::Break(None),
    })
}
