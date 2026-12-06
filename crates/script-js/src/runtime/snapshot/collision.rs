//! The collision and reach planes: their fields and the byte view of the flag grid the page
//! reads through its flags factory.

use super::fields::*;
use flatbuffers::Vector;

pub(super) fn unavailable_collision<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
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

pub(super) fn collision_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    collision: Option<crate::wire::Collision<'_>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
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

/// One collision plane's fields, mirrored into a V8 object.
pub(super) struct CollisionParts<'a> {
    pub(super) available: bool,
    pub(super) base_x: i32,
    pub(super) base_z: i32,
    pub(super) level: i32,
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) flags: Option<Vector<'a, i32>>,
}

fn collision_from_parts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parts: CollisionParts<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let CollisionParts {
        available,
        base_x,
        base_z,
        level,
        width,
        height,
        flags,
    } = parts;
    let o = v8::Object::new(scope);
    set_bool(scope, o, "available", available)?;
    set_num(scope, o, "base_x", base_x as f64)?;
    set_num(scope, o, "base_z", base_z as f64)?;
    set_num(scope, o, "level", level as f64)?;
    set_num(scope, o, "width", width as f64)?;
    set_num(scope, o, "height", height as f64)?;
    let view_flags = if available { flags } else { None };
    let flags_v = collision_flags_view(scope, view_flags)?;
    set(scope, o, "flags", flags_v)?;
    Ok(o.into())
}

/// The collision flags as the page reads them: the grid's bytes, through the flags factory.
fn collision_flags_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    flags: Option<Vector<'_, i32>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let u8a = flags_bytes(scope, flags)?;
    flags_factory_view(scope, u8a)
}

/// The flag grid's little-endian bytes, four per flag, in a Uint8Array.
fn flags_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    flags: Option<Vector<'_, i32>>,
) -> Result<v8::Local<'s, v8::Uint8Array>, String> {
    let nbytes = flags
        .as_ref()
        .map_or(0, |flags| flags.len())
        .saturating_mul(4);
    let ab = v8::ArrayBuffer::new(scope, nbytes);
    if nbytes > 0 {
        let backing = ab.get_backing_store();
        if let Some(ptr) = backing.data() {
            let dest = ptr.as_ptr() as *mut u8;
            for (i, flag) in flags.into_iter().flat_map(|flags| flags.iter()).enumerate() {
                let bytes = flag.to_le_bytes();
                // SAFETY: `nbytes` allocates four bytes per backing-store flag, and
                // each loop iteration writes exactly four bytes for one flag.
                // The destination range is therefore within the V8 backing store.
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dest.add(i * 4), 4);
                }
            }
        }
    }
    v8::Uint8Array::new(scope, ab, 0, nbytes).ok_or_else(|| "uint8 collision flags".to_string())
}

/// The page's flags factory applied to the byte view.
fn flags_factory_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    u8a: v8::Local<'s, v8::Uint8Array>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let global = scope.get_current_context().global(scope);
    let key = v8::String::new(scope, "__rs2b0t_flags_view")
        .ok_or_else(|| "flags view name".to_string())?;
    let factory = global
        .get(scope, key.into())
        .ok_or_else(|| "missing flags view".to_string())?;
    let factory = v8::Local::<v8::Function>::try_from(factory)
        .map_err(|_| "flags view is not a function".to_string())?;
    let recv = v8::undefined(scope).into();
    factory
        .call(scope, recv, &[u8a.into()])
        .ok_or_else(|| "flags view call".to_string())
}

pub(super) fn unavailable_reach<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let o = v8::Object::new(scope);
    let falsy: v8::Local<v8::Value> = v8::Boolean::new(scope, false).into();
    set(scope, o, "available", falsy)?;
    let zero = num(scope, 0.0);
    set(scope, o, "base_x", zero)?;
    set(scope, o, "base_z", zero)?;
    set(scope, o, "level", zero)?;
    set(scope, o, "width", zero)?;
    set(scope, o, "height", zero)?;
    Ok(o.into())
}

pub(super) fn reach_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reach: Option<crate::wire::Reach<'_>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(r) = reach else {
        return unavailable_reach(scope);
    };
    let o = v8::Object::new(scope);
    set_bool(scope, o, "available", r.available())?;
    set_num(scope, o, "base_x", r.base_x() as f64)?;
    set_num(scope, o, "base_z", r.base_z() as f64)?;
    set_num(scope, o, "level", r.level() as f64)?;
    set_num(scope, o, "width", r.width() as f64)?;
    set_num(scope, o, "height", r.height() as f64)?;
    Ok(o.into())
}
