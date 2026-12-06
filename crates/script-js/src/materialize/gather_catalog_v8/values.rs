//! JS value builders and readers the gather catalog shares: primitives, objects,
//! the cached per-isolate tile values and the shape projections.

use super::*;

pub(super) type Value<'s> = v8::Local<'s, v8::Value>;

pub(super) fn undefined<'s>(scope: &mut v8::PinScope<'s, '_>) -> Value<'s> {
    v8::undefined(scope).into()
}

pub(super) fn int<'s>(scope: &mut v8::PinScope<'s, '_>, value: i32) -> Value<'s> {
    v8::Integer::new(scope, value).into()
}

pub(super) fn boolean<'s>(scope: &mut v8::PinScope<'s, '_>, value: bool) -> Value<'s> {
    v8::Boolean::new(scope, value).into()
}

pub(super) fn array<'s>(scope: &mut v8::PinScope<'s, '_>, items: &[Value<'s>]) -> Value<'s> {
    v8::Array::new_with_elements(scope, items).into()
}

pub(super) fn strings<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    items: impl IntoIterator<Item = &'a str>,
) -> Value<'s> {
    let items: Vec<Value<'s>> = items
        .into_iter()
        .map(|item| cb::string(scope, item))
        .collect();
    array(scope, &items)
}

pub(super) fn optional<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    value: Option<T>,
    build: impl FnOnce(&mut v8::PinScope<'s, '_>, T) -> Value<'s>,
) -> Value<'s> {
    match value {
        Some(value) => build(scope, value),
        None => undefined(scope),
    }
}

pub(super) fn key<'s>(scope: &mut v8::PinScope<'s, '_>, name: &str) -> v8::Local<'s, v8::String> {
    v8::String::new_from_utf8(scope, name.as_bytes(), v8::NewStringType::Internalized)
        .unwrap_or_else(|| v8::String::empty(scope))
}

/// A plain object with these own keys in this order, built from the cached template for the key list.
pub(super) fn object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    keys: &[&'static str],
    values: &[Value<'s>],
) -> JsResult<'s, Value<'s>> {
    debug_assert_eq!(keys.len(), values.len());
    let shared = shared(scope)?;
    let cached = shared
        .borrow()
        .shapes
        .get(keys)
        .map(|template| v8::Local::new(scope, template));
    let template = match cached {
        Some(template) => template,
        None => {
            let template = shape(scope, keys);
            let global = v8::Global::new(scope, template);
            shared.borrow_mut().shapes.insert(keys.into(), global);
            template
        }
    };
    populate(scope, template, keys, values)
}

/// An object template whose own keys are these names, in this order.
pub(super) fn shape<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    keys: &[&str],
) -> v8::Local<'s, v8::ObjectTemplate> {
    let template = v8::ObjectTemplate::new(scope);
    let placeholder: v8::Local<v8::Data> = v8::undefined(scope).into();
    for name in keys {
        let name = key(scope, name);
        template.set(name.into(), placeholder);
    }
    template
}

/// One instance of `template`, each own key defined as a data property (the way a spread defines them).
pub(super) fn populate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    template: v8::Local<'s, v8::ObjectTemplate>,
    keys: &[&str],
    values: &[Value<'s>],
) -> JsResult<'s, Value<'s>> {
    let Some(row) = template.new_instance(scope) else {
        return Err(cb::type_error(
            scope,
            "gather catalog: object allocation failed",
        ));
    };
    for (name, value) in keys.iter().zip(values) {
        let name = key(scope, name);
        if !cb::catching(scope, |s| row.create_data_property(s, name.into(), *value))? {
            return Err(cb::type_error(
                scope,
                "gather catalog: could not set a property",
            ));
        }
    }
    Ok(row.into())
}

pub(super) fn remember_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctor: Value<'s>,
) -> JsResult<'s, ()> {
    if v8::Local::<v8::Function>::try_from(ctor).is_err() {
        return Ok(());
    }
    let global = v8::Global::new(scope, ctor);
    shared(scope)?.borrow_mut().tile = Some(global);
    Ok(())
}

pub(super) fn tile<'s>(scope: &mut v8::PinScope<'s, '_>, at: WorldTile) -> JsResult<'s, Value<'s>> {
    let ctor = {
        let shared = shared(scope)?;
        let held = shared
            .borrow()
            .tile
            .as_ref()
            .map(|ctor| v8::Local::new(scope, ctor));
        held
    };
    let Some(ctor) = ctor else {
        return Err(cb::type_error(
            scope,
            "gather catalog: Tile class not registered",
        ));
    };
    let args = [int(scope, at.x), int(scope, at.z), int(scope, at.level)];
    cb::construct(scope, ctor, &args, "Tile")
}

pub(super) fn tiles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &[WorldTile],
) -> JsResult<'s, Value<'s>> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(tile(scope, *row)?);
    }
    Ok(array(scope, &out))
}

/// One materialized value per slot and isolate, returned by identity afterwards.
pub(super) fn cached<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    slot: usize,
    build: impl FnOnce(&mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>>,
) -> JsResult<'s, Value<'s>> {
    let shared = shared(scope)?;
    let held = shared.borrow().values[slot]
        .as_ref()
        .map(|global| v8::Local::new(scope, global));
    if let Some(value) = held {
        return Ok(value);
    }
    let value = build(scope)?;
    let global = v8::Global::new(scope, value);
    shared.borrow_mut().values[slot] = Some(global);
    Ok(value)
}
