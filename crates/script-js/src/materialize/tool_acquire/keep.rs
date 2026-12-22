//! The insertion-ordered, deduplicated keep-list from frozen `acquireKeepNames`.
use super::*;

/// JS `SameValueZero`, the equality `Set` dedupes by.
pub(super) fn same_value_zero<'js>(a: &Value<'js>, b: &Value<'js>) -> bool {
    a.strict_equals(b)
        || (a.as_f64().is_some_and(f64::is_nan) && b.as_f64().is_some_and(f64::is_nan))
}

/// `keep.add(value)` on an insertion-ordered list.
pub(super) fn keep_add<'js>(keep: &mut Vec<Value<'js>>, value: Value<'js>) {
    if !keep.iter().any(|have| same_value_zero(have, &value)) {
        keep.push(value);
    }
}

/// Frozen `acquireKeepNames(plan, extra = [])`: `[...new Set([COINS, ...extra, ...plan materials])]`.
pub(super) fn acquire_keep_names<'js>(
    scope: &mut Scope<'js>,
    plan: Value<'js>,
    extra: Value<'js>,
) -> JsResult<'js, Value<'js>> {
    let mut keep = vec![cb::string(scope, acquire::COINS)];
    let rows = ForOf::open(scope, extra, "extra")?;
    while let Some(name) = rows.step(scope)? {
        keep_add(&mut keep, name);
    }
    let kind = cb::get(scope, &plan, "kind")?;
    if is_string(scope, &kind, "repair") {
        keep_add(&mut keep, cb::get(scope, &plan, "brokenName")?);
    }
    let kind = cb::get(scope, &plan, "kind")?;
    if is_string(scope, &kind, "smith") {
        keep_add(&mut keep, cb::get(scope, &plan, "bar")?);
        keep_add(&mut keep, cb::string(scope, acquire::HAMMER));
    }
    array(scope, &keep)
}
