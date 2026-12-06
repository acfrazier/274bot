use super::*;
pub(super) fn settings_bag<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    meta: v8::Local<'s, v8::Value>,
    overrides: v8::Local<'s, v8::Value>,
    constructor: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let schema = cb::get(scope, meta, "settingsSchema")?;
    let schema = if schema.is_null_or_undefined() {
        v8::Object::new(scope).into()
    } else {
        schema
    };
    let global = scope.get_current_context().global(scope);
    let object_ctor = cb::get(scope, global.into(), "Object")?;
    let entries_fn = cb::get(scope, object_ctor, "entries")?;
    let entries = cb::call(scope, entries_fn, object_ctor, &[schema], "Object.entries")?;
    let mapper = v8::Function::builder(settings_default_entry)
        .build(scope)
        .ok_or_else(|| cb::type_error(scope, "could not create settings default mapper"))?;
    let mapped = cb::call_method(scope, entries, "map", &[mapper.into()], "entries.map")?;
    let from_entries = cb::get(scope, object_ctor, "fromEntries")?;
    let defaults = cb::call(
        scope,
        from_entries,
        object_ctor,
        &[mapped],
        "Object.fromEntries",
    )?;
    let values = v8::Object::new(scope);
    spread_copy(scope, values, defaults)?;
    spread_copy(scope, values, overrides)?;
    cb::construct(scope, constructor, &[values.into()], "SettingsBag")
}

pub(super) fn settings_default_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let pair = args.get(0);
        let key = cb::get_index(scope, pair, 0)?;
        let setting = cb::get_index(scope, pair, 1)?;
        let default = cb::get(scope, setting, "default")?;
        let row = v8::Array::new(scope, 2);
        if !row.set_index(scope, 0, key).unwrap_or(false)
            || !row.set_index(scope, 1, default).unwrap_or(false)
        {
            return Err(cb::type_error(
                scope,
                "could not create settings default entry",
            ));
        }
        Ok(row.into())
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn spread_copy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    source: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    if source.is_null_or_undefined() {
        return Ok(());
    }
    let source = cb::catching(scope, |scope| source.to_object(scope))?;
    let keys = own_keys(scope, source)?;
    let global = scope.get_current_context().global(scope);
    let object_ctor = cb::get(scope, global.into(), "Object")?;
    let descriptor_fn = cb::get(scope, object_ctor, "getOwnPropertyDescriptor")?;
    for index in 0..keys.length() {
        let key = cb::get_index(scope, keys.into(), index)?;
        copy_property(
            scope,
            target,
            source,
            key,
            (object_ctor, descriptor_fn),
        )?;
    }
    Ok(())
}

/// `Reflect.ownKeys` of `source`.
fn own_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
) -> JsResult<'s, v8::Local<'s, v8::Array>> {
    let global = scope.get_current_context().global(scope);
    let reflect = cb::get(scope, global.into(), "Reflect")?;
    let own_keys = cb::get(scope, reflect, "ownKeys")?;
    let keys = cb::call(
        scope,
        own_keys,
        reflect,
        &[source.into()],
        "Reflect.ownKeys",
    )?;
    v8::Local::<v8::Array>::try_from(keys)
        .map_err(|_| cb::type_error(scope, "Reflect.ownKeys did not return an array"))
}

/// Copies `key` from `source` onto `target` when `source` owns it as an enumerable property.
fn copy_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    source: v8::Local<'s, v8::Object>,
    key: v8::Local<'s, v8::Value>,
    (object_ctor, descriptor_fn): (v8::Local<'s, v8::Value>, v8::Local<'s, v8::Value>),
) -> JsResult<'s, ()> {
    let key_name = v8::Local::<v8::Name>::try_from(key)
        .map_err(|_| cb::type_error(scope, "settings spread key is not a property name"))?;
    let descriptor = cb::call(
        scope,
        descriptor_fn,
        object_ctor,
        &[source.into(), key],
        "Object.getOwnPropertyDescriptor",
    )?;
    if descriptor.is_null_or_undefined() {
        return Ok(());
    }
    let enumerable = cb::get(scope, descriptor, "enumerable")?;
    if !cb::truthy(scope, enumerable) {
        return Ok(());
    }
    let value = cb::catching(scope, |scope| source.get(scope, key))?;
    let created = cb::catching(scope, |scope| {
        target.create_data_property(scope, key_name, value)
    })?;
    if !created {
        return Err(cb::type_error(scope, "could not copy settings property"));
    }
    Ok(())
}
