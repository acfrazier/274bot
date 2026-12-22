use super::*;

pub(super) fn settings_bag<'js>(
    scope: &mut Scope<'js>,
    meta: Val<'js>,
    overrides: Val<'js>,
    constructor: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let schema = cb::get(scope, &meta, "settingsSchema")?;
    let schema = if schema.is_null_or_undefined() {
        scope.new_object()?.into_val()
    } else {
        schema
    };
    let global = scope.global();
    let object_ctor = global.get(scope, "Object")?;
    let entries = cb::call_method(scope, &object_ctor, "entries", &[schema], "Object.entries")?;
    let mapper = scope
        .new_fn(settings_default_entry)
        .map_err(|error| match error {
            Throw::Terminated => Throw::Terminated,
            Throw::Value(_) => cb::type_error(scope, "could not create settings default mapper"),
        })?;
    let mapped = cb::call_method(scope, &entries, "map", &[mapper.into_val()], "entries.map")?;
    let defaults = cb::call_method(
        scope,
        &object_ctor,
        "fromEntries",
        &[mapped],
        "Object.fromEntries",
    )?;
    let values = scope.new_object()?;
    spread_copy(scope, &values, defaults)?;
    spread_copy(scope, &values, overrides)?;
    cb::construct(scope, &constructor, &[values.into_val()], "SettingsBag")
}

pub(super) fn settings_default_entry<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let pair = args.get(scope, 0);
    let key = cb::get_index(scope, &pair, 0)?;
    let setting = cb::get_index(scope, &pair, 1)?;
    let default = cb::get(scope, &setting, "default")?;
    scope
        .new_array_from(&[key, default])
        .map(|row| row.into_val())
        .map_err(|error| match error {
            Throw::Terminated => Throw::Terminated,
            Throw::Value(_) => cb::type_error(scope, "could not create settings default entry"),
        })
}

fn spread_copy<'js>(scope: &Scope<'js>, target: &Obj<'js>, source: Val<'js>) -> JsResult<'js, ()> {
    if source.is_null_or_undefined() {
        return Ok(());
    }
    let source = scope.to_object(&source)?;
    let reflect = scope.global().get(scope, "Reflect")?;
    let keys = cb::call_method(
        scope,
        &reflect,
        "ownKeys",
        &[source.as_val()],
        "Reflect.ownKeys",
    )?
    .as_arr()
    .ok_or_else(|| cb::type_error(scope, "Reflect.ownKeys did not return an array"))?;
    let object_ctor = scope.global().get(scope, "Object")?;
    let descriptor_fn = cb::get(scope, &object_ctor, "getOwnPropertyDescriptor")?;
    for index in 0..keys.len() {
        let key = keys.get(scope, index)?;
        if !key.is_string() && !key.is_symbol() {
            return Err(cb::type_error(
                scope,
                "settings spread key is not a property name",
            ));
        }
        let descriptor = cb::call(
            scope,
            &descriptor_fn,
            object_ctor.clone(),
            &[source.as_val(), key.clone()],
            "Object.getOwnPropertyDescriptor",
        )?;
        if descriptor.is_null_or_undefined()
            || !cb::truthy(&cb::get(scope, &descriptor, "enumerable")?)
        {
            continue;
        }
        let value = source.get_val(scope, &key)?;
        copy_property(scope, target, key, value)?;
    }
    Ok(())
}

/// Copy an own enumerable data property, including symbols and `__proto__`.
fn copy_property<'js>(
    scope: &Scope<'js>,
    target: &Obj<'js>,
    key: Val<'js>,
    value: Val<'js>,
) -> JsResult<'js, ()> {
    if let Some(name) = key.as_rust_string() {
        return target.create_data_property(scope, &name, value);
    }
    let descriptor = scope.new_null_proto_object()?;
    descriptor.set(scope, "value", value)?;
    for flag in ["writable", "configurable", "enumerable"] {
        descriptor.set(scope, flag, scope.bool(true))?;
    }
    crate::runtime::lifecycle_v8::define_property(
        scope,
        target,
        key,
        descriptor,
        "could not copy settings property",
    )
}
