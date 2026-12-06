//! Own-data reads and the bounded deep copy an interact row is queued with.
//! Neither a descriptor read nor a property write calls user code, and a
//! Proxy, accessor, or oversized graph refuses the entire row.

use crate::materialize::callback_v8::{self, Throw};

// An interact row has a bounded wire shape (walk avoids are the deepest
// valid value). Refuse unexpected deep or broad object graphs, including
// cycles, instead of keeping a mutable reference in the queued row.
const MAX_INTERACT_SNAPSHOT_DEPTH: usize = 8;
const MAX_INTERACT_SNAPSHOT_ITEMS: u32 = 1024;

/// The `value` and `enumerable` descriptor keys a snapshot reads properties by.
#[derive(Clone, Copy)]
pub(super) struct SnapshotKeys<'s> {
    value: v8::Local<'s, v8::String>,
    enumerable: v8::Local<'s, v8::String>,
}

pub(super) fn interaction_data_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    key: &v8::Global<v8::String>,
    descriptor_value_key: &v8::Global<v8::String>,
) -> Result<v8::Local<'s, v8::Value>, Throw<'s>> {
    let undefined = v8::undefined(scope);
    if (!value.is_object() && !value.is_function()) || value.is_proxy() {
        return Ok(undefined.into());
    }
    let Some(object) = value.to_object(scope) else {
        return Ok(undefined.into());
    };
    let key = v8::Local::new(scope, key);
    let descriptor_value_key = v8::Local::new(scope, descriptor_value_key);
    let descriptor_value = callback_v8::catching(scope, |scope| {
        let descriptor = object.get_own_property_descriptor(scope, key.into())?;
        if descriptor.is_undefined() {
            return Some(undefined.into());
        }
        let descriptor = descriptor.to_object(scope)?;
        if !descriptor.has_own_property(scope, descriptor_value_key.into())? {
            return Some(undefined.into());
        }
        descriptor.get(scope, descriptor_value_key.into())
    });
    match descriptor_value {
        Ok(value) => Ok(value),
        Err(Throw::Value(_)) => Ok(undefined.into()),
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

/// Read an array slot from its own data descriptor, never via `Get`.
pub(super) fn array_data_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    index: u32,
    descriptor_value_key: &v8::Global<v8::String>,
) -> Result<Option<v8::Local<'s, v8::Value>>, Throw<'s>> {
    let Some(key) = v8::String::new(scope, &index.to_string()) else {
        return Ok(None);
    };
    let value_key = v8::Local::new(scope, descriptor_value_key);
    let result = callback_v8::catching(scope, |scope| {
        let descriptor = array.get_own_property_descriptor(scope, key.into())?;
        if descriptor.is_undefined() {
            return None;
        }
        let descriptor = descriptor.to_object(scope)?;
        if !descriptor.has_own_property(scope, value_key.into())? {
            return None;
        }
        descriptor.get(scope, value_key.into())
    });
    match result {
        Ok(value) => Ok(Some(value)),
        Err(Throw::Value(_)) => Ok(None),
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

/// Copy an own-data-only value graph. A Proxy, accessor, or oversized graph
/// refuses the entire row; neither a descriptor read nor a property write
/// calls user code.
pub(super) fn snapshot_interact_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    keys: SnapshotKeys<'s>,
    depth: usize,
    objects: &mut usize,
) -> Result<Option<v8::Local<'s, v8::Value>>, Throw<'s>> {
    let (object, array) = match snapshot_entry(scope, value, depth, objects) {
        SnapshotEntry::Leaf(leaf) => return Ok(Some(leaf)),
        SnapshotEntry::Refuse => return Ok(None),
        SnapshotEntry::Object(object, array) => (object, array),
    };
    let Some(names) = own_names(scope, object)? else {
        return Ok(None);
    };
    let Some(copy) = copy_shell(scope, array)? else {
        return Ok(None);
    };
    let job = CopyJob {
        source: object,
        names,
        copy,
    };
    if !copy_properties(scope, &job, keys, depth, objects)? {
        return Ok(None);
    }
    Ok(Some(job.copy.into()))
}

pub(super) fn snapshot_interact_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    descriptor_value_key: &v8::Global<v8::String>,
    descriptor_enumerable_key: &v8::Global<v8::String>,
) -> Result<Option<v8::Local<'s, v8::Object>>, Throw<'s>> {
    if !value.is_object() || value.is_proxy() {
        return Ok(None);
    }
    let keys = SnapshotKeys {
        value: v8::Local::new(scope, descriptor_value_key),
        enumerable: v8::Local::new(scope, descriptor_enumerable_key),
    };
    let mut objects = 0;
    let Some(copy) = snapshot_interact_value(scope, value, keys, 0, &mut objects)? else {
        return Ok(None);
    };
    Ok(v8::Local::<v8::Object>::try_from(copy).ok())
}

/// What one value becomes before any of its properties are copied.
enum SnapshotEntry<'s> {
    Leaf(v8::Local<'s, v8::Value>),
    Refuse,
    Object(v8::Local<'s, v8::Object>, Option<v8::Local<'s, v8::Array>>),
}

/// Classify one value: primitives pass through, and a symbol, function, Proxy,
/// or a value past the depth or item limit refuses the row.
fn snapshot_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    depth: usize,
    objects: &mut usize,
) -> SnapshotEntry<'s> {
    if value.is_symbol() || value.is_function() || value.is_proxy() {
        return SnapshotEntry::Refuse;
    }
    if !value.is_object() {
        return SnapshotEntry::Leaf(value);
    }
    if depth >= MAX_INTERACT_SNAPSHOT_DEPTH || *objects >= MAX_INTERACT_SNAPSHOT_ITEMS as usize {
        return SnapshotEntry::Refuse;
    }
    *objects += 1;
    let Some(object) = value.to_object(scope) else {
        return SnapshotEntry::Refuse;
    };
    let array = v8::Local::<v8::Array>::try_from(value).ok();
    if array.is_some_and(|array| array.length() > MAX_INTERACT_SNAPSHOT_ITEMS) {
        return SnapshotEntry::Refuse;
    }
    SnapshotEntry::Object(object, array)
}

/// The source object, its own property names, and the copy being filled.
struct CopyJob<'s> {
    source: v8::Local<'s, v8::Object>,
    names: v8::Local<'s, v8::Array>,
    copy: v8::Local<'s, v8::Object>,
}

/// The source's own property names, or None when they cannot be read or
/// there are too many to copy.
fn own_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Result<Option<v8::Local<'s, v8::Array>>, Throw<'s>> {
    match callback_v8::catching(scope, |scope| {
        object.get_own_property_names(
            scope,
            v8::GetPropertyNamesArgs {
                mode: v8::KeyCollectionMode::OwnOnly,
                property_filter: v8::PropertyFilter::ALL_PROPERTIES
                    | v8::PropertyFilter::SKIP_SYMBOLS,
                index_filter: v8::IndexFilter::IncludeIndices,
                key_conversion: v8::KeyConversionMode::ConvertToString,
            },
        )
    }) {
        Ok(names) if names.length() <= MAX_INTERACT_SNAPSHOT_ITEMS => Ok(Some(names)),
        Ok(_) | Err(Throw::Value(_)) => Ok(None),
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

/// The empty copy: an array of the source's length, or an object with a null
/// prototype. None when the prototype cannot be set.
fn copy_shell<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: Option<v8::Local<'s, v8::Array>>,
) -> Result<Option<v8::Local<'s, v8::Object>>, Throw<'s>> {
    match array {
        Some(array) => {
            let copy: v8::Local<'s, v8::Object> =
                v8::Array::new(scope, array.length() as i32).into();
            Ok(Some(copy))
        }
        None => {
            let copy = v8::Object::new(scope);
            let null = v8::null(scope);
            match callback_v8::catching(scope, |scope| copy.set_prototype(scope, null.into())) {
                Ok(true) => Ok(Some(copy)),
                Ok(false) | Err(Throw::Value(_)) => Ok(None),
                Err(Throw::Terminated) => Err(Throw::Terminated),
            }
        }
    }
}

/// Copies each enumerable own data property, snapshotting its value in turn.
/// Returns false when the row must be refused.
fn copy_properties<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    job: &CopyJob<'s>,
    keys: SnapshotKeys<'s>,
    depth: usize,
    objects: &mut usize,
) -> Result<bool, Throw<'s>> {
    for index in 0..job.names.length() {
        let Some((name, value, enumerable)) = read_own_data(scope, job, index, keys)? else {
            return Ok(false);
        };
        if !enumerable {
            continue;
        }
        let Some(value) = snapshot_interact_value(scope, value, keys, depth + 1, objects)? else {
            return Ok(false);
        };
        if !define_copy_property(scope, job.copy, name, value)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// One own data property: its name, its value, and its enumerability.
type OwnDataProperty<'s> = (v8::Local<'s, v8::Name>, v8::Local<'s, v8::Value>, bool);

/// The name, data value and enumerability of the property at `index`, or None
/// when its descriptor is not an own data descriptor.
fn read_own_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    job: &CopyJob<'s>,
    index: u32,
    keys: SnapshotKeys<'s>,
) -> Result<Option<OwnDataProperty<'s>>, Throw<'s>> {
    let descriptor = callback_v8::catching(scope, |scope| {
        let name = job.names.get_index(scope, index)?;
        let name = v8::Local::<v8::Name>::try_from(name).ok()?;
        let descriptor = job.source.get_own_property_descriptor(scope, name)?;
        if descriptor.is_undefined() {
            return None;
        }
        let descriptor = descriptor.to_object(scope)?;
        if !descriptor.has_own_property(scope, keys.value.into())?
            || !descriptor.has_own_property(scope, keys.enumerable.into())?
        {
            return None;
        }
        let property_value = descriptor.get(scope, keys.value.into())?;
        let enumerable = descriptor.get(scope, keys.enumerable.into())?;
        Some((name, property_value, enumerable.boolean_value(scope)))
    });
    match descriptor {
        Ok(descriptor) => Ok(Some(descriptor)),
        Err(Throw::Value(_)) => Ok(None),
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

/// Defines a data property on the copy. False when the define is refused.
fn define_copy_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    copy: v8::Local<'s, v8::Object>,
    name: v8::Local<'s, v8::Name>,
    value: v8::Local<'s, v8::Value>,
) -> Result<bool, Throw<'s>> {
    match callback_v8::catching(scope, |scope| copy.create_data_property(scope, name, value)) {
        Ok(true) => Ok(true),
        Ok(false) | Err(Throw::Value(_)) => Ok(false),
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}
