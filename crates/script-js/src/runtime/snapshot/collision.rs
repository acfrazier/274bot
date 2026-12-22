//! The collision and reach planes: their fields and the byte view of the flag grid the page
//! reads through its flags factory.

use super::fields::*;
use crate::js_engine::{Scope, Val};
use flatbuffers::Vector;

pub(super) fn unavailable_collision<'js>(scope: &Scope<'js>) -> Result<Val<'js>, String> {
    collision_from_parts(
        scope,
        CollisionParts {
            available: false,
            base_x: 0,
            base_z: 0,
            level: 0,
            width: 0,
            height: 0,
            flags: None,
        },
    )
}

pub(super) fn collision_object<'js>(
    scope: &Scope<'js>,
    collision: Option<crate::wire::Collision<'_>>,
) -> Result<Val<'js>, String> {
    let Some(c) = collision else {
        return unavailable_collision(scope);
    };
    collision_from_parts(
        scope,
        CollisionParts {
            available: c.available(),
            base_x: c.base_x(),
            base_z: c.base_z(),
            level: c.level(),
            width: c.width(),
            height: c.height(),
            flags: c.flags(),
        },
    )
}

/// One collision plane's fields, mirrored into a JS object.
pub(super) struct CollisionParts<'a> {
    pub(super) available: bool,
    pub(super) base_x: i32,
    pub(super) base_z: i32,
    pub(super) level: i32,
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) flags: Option<Vector<'a, i32>>,
}

fn collision_from_parts<'js>(
    scope: &Scope<'js>,
    parts: CollisionParts<'_>,
) -> Result<Val<'js>, String> {
    let CollisionParts {
        available,
        base_x,
        base_z,
        level,
        width,
        height,
        flags,
    } = parts;
    let o = scope
        .new_object()
        .map_err(|_| "js object allocation failed".to_string())?;
    set_bool(scope, &o, "available", available)?;
    set_num(scope, &o, "base_x", base_x as f64)?;
    set_num(scope, &o, "base_z", base_z as f64)?;
    set_num(scope, &o, "level", level as f64)?;
    set_num(scope, &o, "width", width as f64)?;
    set_num(scope, &o, "height", height as f64)?;
    let view_flags = if available { flags } else { None };
    let flags_v = collision_flags_view(scope, view_flags)?;
    set(scope, &o, "flags", flags_v)?;
    Ok(o.into_val())
}

/// The collision flags as the page reads them: the grid's bytes, through the flags factory.
fn collision_flags_view<'js>(
    scope: &Scope<'js>,
    flags: Option<Vector<'_, i32>>,
) -> Result<Val<'js>, String> {
    let u8a = flags_bytes(scope, flags)?;
    flags_factory_view(scope, u8a)
}

/// The flag grid's little-endian bytes, four per flag, in a Uint8Array.
fn flags_bytes<'js>(
    scope: &Scope<'js>,
    flags: Option<Vector<'_, i32>>,
) -> Result<Val<'js>, String> {
    let nbytes = flags
        .as_ref()
        .map_or(0, |flags| flags.len())
        .saturating_mul(4);
    let mut bytes = Vec::with_capacity(nbytes);
    for flag in flags.into_iter().flat_map(|flags| flags.iter()) {
        bytes.extend_from_slice(&flag.to_le_bytes());
    }
    scope
        .new_uint8_array(&bytes)
        .map_err(|_| "uint8 collision flags".to_string())
}

/// The page's flags factory applied to the byte view.
fn flags_factory_view<'js>(scope: &Scope<'js>, u8a: Val<'js>) -> Result<Val<'js>, String> {
    let global = scope.global();
    let factory = global
        .get(scope, "__rs2b0t_flags_view")
        .map_err(|_| "missing flags view".to_string())?;
    let factory = factory
        .as_fn()
        .ok_or_else(|| "flags view is not a function".to_string())?;
    factory
        .call(scope, scope.undefined(), &[u8a])
        .map_err(|_| "flags view call".to_string())
}

pub(super) fn unavailable_reach<'js>(scope: &Scope<'js>) -> Result<Val<'js>, String> {
    let o = scope
        .new_object()
        .map_err(|_| "js object allocation failed".to_string())?;
    set_bool(scope, &o, "available", false)?;
    set_num(scope, &o, "base_x", 0.0)?;
    set_num(scope, &o, "base_z", 0.0)?;
    set_num(scope, &o, "level", 0.0)?;
    set_num(scope, &o, "width", 0.0)?;
    set_num(scope, &o, "height", 0.0)?;
    Ok(o.into_val())
}

pub(super) fn reach_object<'js>(
    scope: &Scope<'js>,
    reach: Option<crate::wire::Reach<'_>>,
) -> Result<Val<'js>, String> {
    let Some(r) = reach else {
        return unavailable_reach(scope);
    };
    let o = scope
        .new_object()
        .map_err(|_| "js object allocation failed".to_string())?;
    set_bool(scope, &o, "available", r.available())?;
    set_num(scope, &o, "base_x", r.base_x() as f64)?;
    set_num(scope, &o, "base_z", r.base_z() as f64)?;
    set_num(scope, &o, "level", r.level() as f64)?;
    set_num(scope, &o, "width", r.width() as f64)?;
    set_num(scope, &o, "height", r.height() as f64)?;
    Ok(o.into_val())
}
