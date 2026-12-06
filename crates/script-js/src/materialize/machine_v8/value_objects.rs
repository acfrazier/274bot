//! Machine result values as V8 objects: the same data `value_v8::to_v8`
//! builds, with objects that carry fast properties through cached shapes.

use crate::materialize::value_v8;
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;

/// Most distinct object shapes one isolate caches for machine values.
const MAX_VALUE_SHAPES: usize = 64;
/// Most keys an object may have to get a cached shape.
const MAX_SHAPE_KEYS: usize = 32;
/// Deepest nesting built natively; a deeper value goes through `value_v8`.
const MAX_VALUE_DEPTH: usize = 8;

/// Per-isolate templates that give a machine's `Done` value objects fast
/// properties.
///
/// `value_v8` builds every JSON object with a null prototype, which V8 keeps in
/// dictionary mode. A template installs the object's complete key list once;
/// V8 migrates the cached instantiation to fast properties and copies that
/// layout into every instance, so writing the values afterwards updates
/// existing fields and never adds one (the same layout rule as the entity
/// rows). The cache holds the templates only: no materialized value, bounded
/// by [`MAX_VALUE_SHAPES`], dropped with the isolate.
#[derive(Default)]
pub(super) struct ValueShapes {
    shapes: Vec<ValueShape>,
}

struct ValueShape {
    keys: Box<[Box<str>]>,
    template: v8::Global<v8::ObjectTemplate>,
}

impl ValueShapes {
    fn find(&self, map: &serde_json::Map<String, Value>) -> Option<&ValueShape> {
        self.shapes.iter().find(|shape| same_keys(shape, map))
    }
}

/// Whether `shape` has exactly `map`'s keys, in the same order.
fn same_keys(shape: &ValueShape, map: &serde_json::Map<String, Value>) -> bool {
    shape.keys.len() == map.len() && shape.keys.iter().zip(map.keys()).all(|(a, b)| **a == **b)
}

/// The template for `map`'s ordered key list, built on first use. `None` when
/// the object has no shape worth caching (empty, too many keys) or the cache
/// is full: the caller then builds the object from `v8::Object::new`, which
/// still has fast properties and `Object.prototype`.
fn shape_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: &serde_json::Map<String, Value>,
) -> Option<v8::Local<'s, v8::ObjectTemplate>> {
    if map.is_empty() || map.len() > MAX_SHAPE_KEYS {
        return None;
    }
    let shapes = scope.get_slot::<Rc<RefCell<ValueShapes>>>()?.clone();
    if let Some(shape) = shapes.borrow().find(map) {
        return Some(v8::Local::new(scope, &shape.template));
    }
    if shapes.borrow().shapes.len() >= MAX_VALUE_SHAPES {
        return None;
    }
    let template = v8::ObjectTemplate::new(scope);
    let placeholder: v8::Local<v8::Data> = v8::undefined(scope).into();
    for key in map.keys() {
        let name =
            v8::String::new_from_utf8(scope, key.as_bytes(), v8::NewStringType::Internalized)?;
        template.set(name.into(), placeholder);
    }
    shapes.borrow_mut().shapes.push(ValueShape {
        keys: map.keys().map(|key| key.as_str().into()).collect(),
        template: v8::Global::new(scope, template),
    });
    Some(template)
}

/// `value` as a V8 value, the same data `value_v8::to_v8` builds but with
/// objects that carry fast properties (see [`ValueShapes`]) and
/// `Object.prototype`, also when the shape cache is full or the object is
/// wide. Numbers outside `i32`, and values nested deeper than
/// [`MAX_VALUE_DEPTH`], go through `value_v8`.
pub(super) fn value_to_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &Value,
    depth: usize,
) -> Result<v8::Local<'s, v8::Value>, String> {
    Ok(match value {
        Value::Null => v8::null(scope).into(),
        Value::Bool(on) => v8::Boolean::new(scope, *on).into(),
        Value::Number(_) | Value::String(_) => match primitive_to_v8(scope, value) {
            Some(primitive) => primitive,
            None => return fallback_v8(scope, value),
        },
        _ if depth >= MAX_VALUE_DEPTH => return fallback_v8(scope, value),
        Value::Array(items) => array_to_v8(scope, items, depth)?,
        Value::Object(map) if map.is_empty() => v8::Object::new(scope).into(),
        Value::Object(map) => object_to_v8(scope, map, depth)?,
    })
}

/// A number that fits `i32`, or a string, as a V8 primitive; `None` for any
/// other value or one V8 cannot allocate.
fn primitive_to_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &Value,
) -> Option<v8::Local<'s, v8::Value>> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .map(|n| v8::Integer::new(scope, n).into()),
        Value::String(text) => v8::String::new(scope, text).map(Into::into),
        _ => None,
    }
}

/// The `value_v8` conversion, for the values this path does not build itself.
fn fallback_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &Value,
) -> Result<v8::Local<'s, v8::Value>, String> {
    value_v8::to_v8(scope, value).map_err(|e| e.to_string())
}

fn array_to_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: &[Value],
    depth: usize,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let mut elements = Vec::with_capacity(items.len());
    for item in items {
        elements.push(value_to_v8(scope, item, depth + 1)?);
    }
    Ok(v8::Array::new_with_elements(scope, &elements).into())
}

fn object_to_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: &serde_json::Map<String, Value>,
    depth: usize,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let object = match shape_template(scope, map) {
        Some(template) => template
            .new_instance(scope)
            .ok_or_else(|| "object instantiation failed".to_string())?,
        None => v8::Object::new(scope),
    };
    for (key, item) in map {
        let name =
            v8::String::new_from_utf8(scope, key.as_bytes(), v8::NewStringType::Internalized)
                .ok_or_else(|| "key allocation failed".to_string())?;
        let item = value_to_v8(scope, item, depth + 1)?;
        object.create_data_property(scope, name.into(), item);
    }
    Ok(object.into())
}
