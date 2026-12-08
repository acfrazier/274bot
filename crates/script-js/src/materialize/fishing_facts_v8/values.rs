//! JS value builders the fishing facts share: primitives, arrays and the
//! vendor object over the `Tile` class the caller's module registered.

use super::*;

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

pub(super) fn key<'s>(scope: &mut v8::PinScope<'s, '_>, name: &str) -> v8::Local<'s, v8::String> {
    v8::String::new_from_utf8(scope, name.as_bytes(), v8::NewStringType::Internalized)
        .unwrap_or_else(|| v8::String::empty(scope))
}

/// `{ keeper, stand, bankStand }` in that key order, the two stands as instances of
/// the `Tile` class the caller's module passes.
pub(super) fn vendor_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_class: Value<'s>,
    vendor: &fishing_gear::FishingVendor,
) -> JsResult<'s, Value<'s>> {
    let stand = tile(scope, tile_class, vendor.stand)?;
    let bank_stand = tile(scope, tile_class, vendor.bank_stand)?;
    let keeper = cb::string(scope, vendor.keeper);
    cb::object(
        scope,
        &[
            ("keeper", keeper),
            ("stand", stand),
            ("bankStand", bank_stand),
        ],
    )
}

/// `new Tile(x, z, level)` of the class the caller's module registered.
pub(super) fn tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_class: Value<'s>,
    at: api::snapshot::WorldTile,
) -> JsResult<'s, Value<'s>> {
    let args = [int(scope, at.x), int(scope, at.z), int(scope, at.level)];
    cb::construct(scope, tile_class, &args, "Tile")
}
