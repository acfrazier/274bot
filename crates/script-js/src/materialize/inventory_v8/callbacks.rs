//! Reads of the caller's JS globals, callbacks and object properties that the
//! inventory exports share: the `Array` and `String` globals, property lookups
//! and the nullish-or helpers.

use super::*;

pub(super) fn global_call<'js>(
    scope: &Scope<'js>,
    name: &str,
    args: &[Val<'js>],
) -> cb::JsResult<'js, Val<'js>> {
    let function = scope.global().get(scope, name)?;
    cb::call(scope, &function, scope.undefined(), args, name)
}

pub(super) fn global_string<'js>(
    scope: &Scope<'js>,
    value: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    global_call(scope, "String", &[value])
}

pub(super) fn lower_string<'js>(
    scope: &Scope<'js>,
    value: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let string = global_string(scope, value)?;
    cb::call_method(scope, &string, "toLowerCase", &[], "toLowerCase")
}

/// A JS function that runs `callback(args, data)`; `data` stays alive with it.
pub(super) fn callback_function<'js, F>(
    scope: &Scope<'js>,
    callback: F,
    data: Val<'js>,
) -> cb::JsResult<'js, Val<'js>>
where
    F: for<'a> Fn(&Scope<'a>, &CallArgs<'a>, &Val<'a>) -> cb::JsResult<'a, Val<'a>> + 'static,
{
    let data = cb::RootVal::new(scope, data);
    Ok(scope
        .new_fn(move |scope, args| callback(scope, &args, &data.open(scope)))?
        .into_val())
}

/// A JS function that runs `callback(args)`.
pub(super) fn callback_without_data<'js, F>(
    scope: &Scope<'js>,
    callback: F,
) -> cb::JsResult<'js, Val<'js>>
where
    F: for<'a> Fn(&Scope<'a>, &CallArgs<'a>) -> cb::JsResult<'a, Val<'a>> + 'static,
{
    Ok(scope
        .new_fn(move |scope, args| callback(scope, &args))?
        .into_val())
}

pub(super) fn array_filter<'js>(
    scope: &Scope<'js>,
    items: &Val<'js>,
    callback: Val<'js>,
    label: &str,
) -> cb::JsResult<'js, Val<'js>> {
    let filter = cb::get(scope, items, "filter")?;
    cb::call(scope, &filter, items.clone(), &[callback], label)
}

pub(super) fn array_map<'js>(
    scope: &Scope<'js>,
    items: &Val<'js>,
    callback: Val<'js>,
    label: &str,
) -> cb::JsResult<'js, Val<'js>> {
    let map = cb::get(scope, items, "map")?;
    cb::call(scope, &map, items.clone(), &[callback], label)
}

pub(super) fn nullish_or<'js>(value: Val<'js>, fallback: Val<'js>) -> Val<'js> {
    if value.is_null_or_undefined() {
        fallback
    } else {
        value
    }
}

pub(super) fn symbol_property<'js>(
    scope: &Scope<'js>,
    target: &Val<'js>,
    key: &Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    if target.is_null_or_undefined() {
        return Err(cb::type_error(
            scope,
            "Cannot read properties of nullish value",
        ));
    }
    scope.to_object(target)?.get_val(scope, key)
}

pub(super) fn optional_identity_field<'js>(
    scope: &Scope<'js>,
    identity: &Val<'js>,
    field: &str,
) -> cb::JsResult<'js, Val<'js>> {
    if identity.is_null_or_undefined() {
        return Ok(scope.null());
    }
    let value = cb::get(scope, identity, field)?;
    Ok(nullish_or(value, scope.null()))
}

pub(super) fn optional_property<'js>(
    scope: &Scope<'js>,
    target: &Val<'js>,
    key: &str,
) -> cb::JsResult<'js, Val<'js>> {
    if target.is_null_or_undefined() {
        return Ok(scope.undefined());
    }
    cb::get(scope, target, key)
}

pub(super) fn or_empty_array<'js>(
    scope: &Scope<'js>,
    value: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    if cb::truthy(&value) {
        Ok(value)
    } else {
        Ok(scope.new_array()?.into_val())
    }
}
