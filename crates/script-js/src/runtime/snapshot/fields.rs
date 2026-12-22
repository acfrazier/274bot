//! The property writers the snapshot materializers share: the key and value
//! helpers every field uses, and the one rule for a field a post omits.

use crate::js_engine::{Arr, Obj, Scope, Val};
use crate::materialize::js_values::js_string;
use flatbuffers::{ForwardsUOffset, Vector};

pub(super) type TableVector<'a, T> = Option<Vector<'a, ForwardsUOffset<T>>>;

/// What a post writes into: the object, whether it already held a post, and the values a
/// keyframe's omitted fields take. The shared values are created once per post, so the absent
/// fields of one kind share one value, as they always have.
#[derive(Clone)]
pub(super) struct Fill<'js> {
    pub(super) obj: Obj<'js>,
    pub(super) had: bool,
    pub(super) falsy: Val<'js>,
    pub(super) none: Val<'js>,
    pub(super) empty_rows: Val<'js>,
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
pub(super) fn put<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    key: &str,
    present: bool,
    absent: Absent,
    value: impl FnOnce(&Scope<'js>) -> Result<Val<'js>, String>,
) -> Result<(), String> {
    let value = if present {
        value(scope)?
    } else if fill.had {
        return Ok(());
    } else {
        match absent {
            Absent::Falsy => fill.falsy.clone(),
            Absent::Null => fill.none.clone(),
            Absent::EmptyRows => fill.empty_rows.clone(),
            Absent::Num(n) => num(scope, n),
            Absent::Text(text) => js_string(scope, text)?,
        }
    };
    set(scope, &fill.obj, key, value)
}

pub(super) fn num<'js>(scope: &Scope<'js>, n: f64) -> Val<'js> {
    scope.num(n)
}

pub(super) fn set<'js>(
    scope: &Scope<'js>,
    obj: &Obj<'js>,
    key: &str,
    value: Val<'js>,
) -> Result<(), String> {
    obj.set(scope, key, value)
        .map_err(|_| format!("js object set failed for {key:?}"))
}

pub(super) fn set_i32<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    key: &str,
    value: i32,
) -> Result<(), String> {
    set(scope, object, key, num(scope, value as f64))
}

/// Writes a number field: `set` over `num`.
pub(super) fn set_num<'js>(
    scope: &Scope<'js>,
    obj: &Obj<'js>,
    key: &str,
    value: f64,
) -> Result<(), String> {
    set(scope, obj, key, num(scope, value))
}

/// Writes a boolean field.
pub(super) fn set_bool<'js>(
    scope: &Scope<'js>,
    obj: &Obj<'js>,
    key: &str,
    value: bool,
) -> Result<(), String> {
    set(scope, obj, key, scope.bool(value))
}

/// Writes a string field.
pub(super) fn set_str<'js>(
    scope: &Scope<'js>,
    obj: &Obj<'js>,
    key: &str,
    value: &str,
) -> Result<(), String> {
    set(scope, obj, key, js_string(scope, value)?)
}

/// Writes a null field.
pub(super) fn set_null<'js>(scope: &Scope<'js>, obj: &Obj<'js>, key: &str) -> Result<(), String> {
    set(scope, obj, key, scope.null())
}

/// Stores one element of a JS array; a refused store is an error.
pub(super) fn push_index<'js>(
    scope: &Scope<'js>,
    arr: &Arr<'js>,
    index: usize,
    value: Val<'js>,
) -> Result<(), String> {
    arr.set(scope, index, value)
        .map_err(|_| "js array set failed".to_string())
}

pub(super) fn set_readonly<'js>(
    scope: &Scope<'js>,
    obj: &Obj<'js>,
    key: &str,
    value: Val<'js>,
) -> Result<(), String> {
    let object_ctor = scope
        .global()
        .get(scope, "Object")
        .map_err(|_| "Object constructor missing".to_string())?;
    let object_obj = object_ctor
        .as_obj()
        .ok_or_else(|| "Object constructor missing".to_string())?;
    let define = object_obj
        .get(scope, "defineProperty")
        .map_err(|_| "Object.defineProperty missing".to_string())?;
    let define = define
        .as_fn()
        .ok_or_else(|| "Object.defineProperty missing".to_string())?;
    let descriptor = scope
        .new_object()
        .map_err(|_| "property descriptor object alloc failed".to_string())?;
    descriptor
        .set(scope, "value", value)
        .map_err(|_| "property descriptor set failed".to_string())?;
    descriptor
        .set(scope, "writable", scope.bool(false))
        .map_err(|_| "property descriptor set failed".to_string())?;
    descriptor
        .set(scope, "enumerable", scope.bool(true))
        .map_err(|_| "property descriptor set failed".to_string())?;
    descriptor
        .set(scope, "configurable", scope.bool(true))
        .map_err(|_| "property descriptor set failed".to_string())?;
    let name = js_string(scope, key)?;
    define
        .call(
            scope,
            object_ctor,
            &[obj.as_val(), name, descriptor.into_val()],
        )
        .map_err(|_| format!("js define_own_property failed for {key}"))?;
    Ok(())
}

pub(super) fn delete_key<'js>(scope: &Scope<'js>, obj: &Obj<'js>, key: &str) -> Result<(), String> {
    obj.delete(scope, key)
        .map_err(|_| format!("js object delete failed for {key}"))
}
