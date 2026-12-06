//! JavaScript value, private-data and callback-state helpers shared by the entity modules.

use crate::materialize::callback_v8::{self as cb, JsResult};

pub(super) const QUERY_CATEGORY: &str = "rs2b0t.entity-query.category";

pub(super) const FILTER_DATA: &str = "rs2b0t.entity-query.filter";

pub(super) const RANK_DISTANCE: &str = "rs2b0t.entity-query.distance";

pub(super) fn boolean<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: bool,
) -> v8::Local<'s, v8::Value> {
    v8::Boolean::new(scope, value).into()
}

pub(super) fn null<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    v8::null(scope).into()
}

pub(super) fn undefined<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    v8::undefined(scope).into()
}

pub(super) fn global<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    scope.get_current_context().global(scope)
}

pub(super) fn string_call<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = global(scope);
    let constructor = cb::get(scope, global.into(), "String")?;
    let receiver = undefined(scope);
    cb::call(scope, constructor, receiver, &[value], "String")
}

pub(super) fn lower_case<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    cb::call_method(scope, value, "toLowerCase", &[], "toLowerCase")
}

/// A JavaScript string built from a Rust literal, with the same fallback the callers always used.
pub(super) fn js_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    text: &str,
) -> v8::Local<'s, v8::String> {
    v8::String::new(scope, text).unwrap_or_else(|| v8::String::empty(scope))
}

pub(super) fn own_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: &str,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let key = v8::String::new(scope, key).unwrap_or_else(|| v8::String::empty(scope));
    let set = cb::catching(scope, |s| object.create_data_property(s, key.into(), value))?;
    if set {
        Ok(())
    } else {
        Err(cb::type_error(scope, "could not create entity property"))
    }
}

pub(super) fn data_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key: &str,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    cb::object(scope, &[(key, value)])
}

pub(super) fn build_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
    data: v8::Local<'s, v8::Value>,
    message: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(callback) = v8::Function::builder(callback).data(data).build(scope) else {
        return Err(cb::type_error(scope, message));
    };
    Ok(callback.into())
}

pub(super) fn private_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
) -> v8::Local<'s, v8::Private> {
    let name = v8::String::new(scope, name).unwrap_or_else(|| v8::String::empty(scope));
    v8::Private::for_api(scope, Some(name))
}

pub(super) fn private_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    name: &str,
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return Ok(None);
    };
    let key = private_key(scope, name);
    let value = cb::catching(scope, |s| object.get_private(s, key))?;
    Ok((!value.is_undefined()).then_some(value))
}

pub(super) fn set_private_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    name: &str,
    data: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return Ok(());
    };
    let key = private_key(scope, name);
    if cb::catching(scope, |s| object.set_private(s, key, data))? {
        Ok(())
    } else {
        Err(cb::type_error(
            scope,
            "could not retain entity query metadata",
        ))
    }
}

pub(super) fn set_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
    key: &str,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let object = data
        .to_object(scope)
        .ok_or_else(|| cb::type_error(scope, "invalid query callback state"))?;
    let key = cb::string(scope, key);
    if cb::catching(scope, |s| object.set(s, key, value))? {
        Ok(())
    } else {
        Err(cb::type_error(
            scope,
            "could not update query callback state",
        ))
    }
}

pub(super) fn build_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
    kind: i32,
    data: v8::Local<'s, v8::Value>,
    message: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let kind = cb::num(scope, f64::from(kind));
    set_data(scope, data, "kind", kind)?;
    let predicate = build_callback(scope, callback, data, message)?;
    set_private_data(scope, predicate, FILTER_DATA, data)?;
    Ok(predicate)
}

pub(super) fn number_is_integer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = global(scope);
    let number = cb::get(scope, global.into(), "Number")?;
    let is_integer = cb::get(scope, number, "isInteger")?;
    cb::call(scope, is_integer, number, &[value], "Number.isInteger")
}

pub(super) fn snap_number_is_integer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    key: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = global(scope);
    let number = cb::get(scope, global.into(), "Number")?;
    let is_integer = cb::get(scope, number, "isInteger")?;
    let row = entity_instance_snap(scope, instance)?;
    let value = cb::get(scope, row, key)?;
    cb::call(scope, is_integer, number, &[value], "Number.isInteger")
}

pub(super) fn queue_interaction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    queue: v8::Local<'s, v8::Value>,
    request: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let receiver = undefined(scope);
    cb::call(scope, queue, receiver, &[request], "queue")
}

pub(super) fn entity_instance_snap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    cb::get(scope, instance, "snap")
}

pub(super) fn entity_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let name = cb::get(scope, row, "name")?;
    if name.is_null_or_undefined() {
        Ok(null(scope))
    } else {
        Ok(name)
    }
}

pub(super) fn entity_snap_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    key: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    cb::get(scope, row, key)
}

pub(super) fn entity_boolean_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    key: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let value = entity_snap_field(scope, instance, key)?;
    Ok(boolean(scope, value.is_true()))
}

/// The entity snapshot's `level`, or 0 when the snapshot does not carry one.
pub(super) fn level_or_zero<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, row, "level")?;
    if level.is_null_or_undefined() {
        Ok(cb::num(scope, 0.0))
    } else {
        Ok(level)
    }
}
