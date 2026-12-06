//! The V8 property writers the snapshot materializers share: the key and value
//! helpers every field uses, and the one rule for a field a post omits.

use flatbuffers::{ForwardsUOffset, Vector};

pub(super) type TableVector<'a, T> = Option<Vector<'a, ForwardsUOffset<T>>>;

/// What a post writes into: the object, whether it already held a post, and the values a
/// keyframe's omitted fields take. The shared values are created once per post, so the absent
/// fields of one kind share one value, as they always have.
#[derive(Clone, Copy)]
pub(super) struct Fill<'s> {
    pub(super) obj: v8::Local<'s, v8::Object>,
    pub(super) had: bool,
    pub(super) falsy: v8::Local<'s, v8::Value>,
    pub(super) none: v8::Local<'s, v8::Value>,
    pub(super) empty_rows: v8::Local<'s, v8::Value>,
}

/// The value a keyframe writes for a field the post omits.
#[derive(Clone, Copy)]
pub(super) enum Absent {
    Falsy,
    Null,
    EmptyRows,
    Num(f64),
    Text(&'static str),
}

/// Writes one post field. A carried field writes `value`; an omitted field writes `absent` on a
/// keyframe and keeps its last value on a delta.
pub(super) fn put<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    key: &str,
    present: bool,
    absent: Absent,
    value: impl FnOnce(&mut v8::PinScope<'s, '_>) -> Result<v8::Local<'s, v8::Value>, String>,
) -> Result<(), String> {
    let value = if present {
        value(scope)?
    } else if fill.had {
        return Ok(());
    } else {
        match absent {
            Absent::Falsy => fill.falsy,
            Absent::Null => fill.none,
            Absent::EmptyRows => fill.empty_rows,
            Absent::Num(n) => num(scope, n),
            Absent::Text(text) => js_string(scope, text)?,
        }
    };
    set(scope, fill.obj, key, value)
}

pub(super) fn js_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    s: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    v8::String::new(scope, s)
        .map(|v| v.into())
        .ok_or_else(|| "v8 string alloc failed".to_string())
}

pub(super) fn num<'s>(scope: &mut v8::PinScope<'s, '_>, n: f64) -> v8::Local<'s, v8::Value> {
    v8::Number::new(scope, n).into()
}

/// A property key as an internalized V8 string. Every key the materializers
/// write is a fixed name; V8 internalizes a property key before the store
/// anyway, so asking for the internalized string up front finds the one in
/// the string table instead of allocating a fresh heap string per write.
pub(in crate::runtime) fn key_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key: &str,
) -> Result<v8::Local<'s, v8::String>, String> {
    v8::String::new_from_utf8(scope, key.as_bytes(), v8::NewStringType::Internalized)
        .ok_or_else(|| "v8 string alloc failed".to_string())
}

pub(super) fn set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: &str,
    value: v8::Local<'s, v8::Value>,
) -> Result<(), String> {
    let name = key_string(scope, key)?;
    obj.set(scope, name.into(), value)
        .ok_or_else(|| format!("v8 object set failed for {key:?}"))?;
    Ok(())
}

pub(super) fn set_i32<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: &str,
    value: i32,
) -> Result<(), String> {
    let value = num(scope, value as f64);
    set(scope, object, key, value)
}

/// Writes a number field: `set` over `num`.
pub(super) fn set_num<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: &str,
    value: f64,
) -> Result<(), String> {
    let value = num(scope, value);
    set(scope, obj, key, value)
}

/// Writes a boolean field.
pub(super) fn set_bool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: &str,
    value: bool,
) -> Result<(), String> {
    let value: v8::Local<v8::Value> = v8::Boolean::new(scope, value).into();
    set(scope, obj, key, value)
}

/// Writes a string field.
pub(super) fn set_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: &str,
    value: &str,
) -> Result<(), String> {
    let value = js_string(scope, value)?;
    set(scope, obj, key, value)
}

/// Writes a null field.
pub(super) fn set_null<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: &str,
) -> Result<(), String> {
    let value: v8::Local<v8::Value> = v8::null(scope).into();
    set(scope, obj, key, value)
}

/// Stores one element of a V8 array; a refused store is an error.
pub(super) fn push_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    arr: v8::Local<'s, v8::Array>,
    index: usize,
    value: v8::Local<'s, v8::Value>,
) -> Result<(), String> {
    arr.set_index(scope, index as u32, value)
        .ok_or_else(|| "v8 array set failed".to_string())?;
    Ok(())
}

pub(super) fn set_readonly<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: &str,
    value: v8::Local<'s, v8::Value>,
) -> Result<(), String> {
    let name = key_string(scope, key)?;
    obj.define_own_property(scope, name.into(), value, v8::PropertyAttribute::READ_ONLY)
        .ok_or_else(|| format!("v8 define_own_property failed for {key}"))?;
    Ok(())
}

pub(super) fn delete_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: &str,
) -> Result<(), String> {
    let name = key_string(scope, key)?;
    obj.delete(scope, name.into())
        .ok_or_else(|| format!("v8 object delete failed for {key}"))?;
    Ok(())
}
