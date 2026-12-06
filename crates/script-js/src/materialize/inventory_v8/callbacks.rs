//! Reads of the caller's JS globals, callbacks and object properties that the
//! inventory exports share: the `Array` and `String` globals, property lookups
//! and the nullish-or helpers.

use super::*;

pub(super) fn global_call<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    args: &[v8::Local<'s, v8::Value>],
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let function = cb::get(scope, global.into(), name)?;
    let receiver = v8::undefined(scope).into();
    cb::call(scope, function, receiver, args, name)
}

pub(super) fn global_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    global_call(scope, "String", &[value])
}

pub(super) fn lower_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let string = global_string(scope, value)?;
    cb::call_method(scope, string, "toLowerCase", &[], "toLowerCase")
}

pub(super) fn callback_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
    data: v8::Local<'s, v8::Value>,
    length: i32,
    label: &str,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(function) = v8::Function::builder(callback)
        .data(data)
        .length(length)
        .build(scope)
    else {
        return Err(cb::type_error(scope, label));
    };
    Ok(function.into())
}

pub(super) fn callback_without_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
    length: i32,
    label: &str,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let data = v8::undefined(scope).into();
    callback_function(scope, callback, data, length, label)
}

pub(super) fn create_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    index: u32,
    value: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, ()> {
    let integer = v8::Integer::new(scope, index as i32);
    let key = integer
        .to_string(scope)
        .unwrap_or_else(|| v8::String::empty(scope));
    if cb::catching(scope, |s| array.create_data_property(s, key.into(), value))? {
        Ok(())
    } else {
        Err(cb::type_error(
            scope,
            "inventory array materialization failed",
        ))
    }
}

pub(super) fn array_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: v8::Local<'s, v8::Value>,
    callback: v8::Local<'s, v8::Value>,
    label: &str,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let filter = cb::get(scope, items, "filter")?;
    cb::call(scope, filter, items, &[callback], label)
}

pub(super) fn array_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: v8::Local<'s, v8::Value>,
    callback: v8::Local<'s, v8::Value>,
    label: &str,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let map = cb::get(scope, items, "map")?;
    cb::call(scope, map, items, &[callback], label)
}

pub(super) fn nullish_or<'s>(
    value: v8::Local<'s, v8::Value>,
    fallback: v8::Local<'s, v8::Value>,
) -> v8::Local<'s, v8::Value> {
    if value.is_null_or_undefined() {
        fallback
    } else {
        value
    }
}

pub(super) fn symbol_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    key: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    if target.is_null_or_undefined() {
        return Err(cb::type_error(
            scope,
            "Cannot read properties of nullish value",
        ));
    }
    let object = cb::catching(scope, |s| target.to_object(s))?;
    cb::catching(scope, |s| object.get(s, key))
}

pub(super) fn optional_identity_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    identity: v8::Local<'s, v8::Value>,
    field: &str,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    if identity.is_null_or_undefined() {
        return Ok(v8::null(scope).into());
    }
    let value = cb::get(scope, identity, field)?;
    Ok(nullish_or(value, v8::null(scope).into()))
}

pub(super) fn optional_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    key: &str,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    if target.is_null_or_undefined() {
        return Ok(v8::undefined(scope).into());
    }
    cb::get(scope, target, key)
}

pub(super) fn or_empty_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> v8::Local<'s, v8::Value> {
    if cb::truthy(scope, value) {
        value
    } else {
        v8::Array::new(scope, 0).into()
    }
}
