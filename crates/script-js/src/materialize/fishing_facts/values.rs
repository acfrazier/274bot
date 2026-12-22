//! JS value builders the fishing facts share: arrays and the vendor object over
//! the `Tile` class the caller's module registered.

use super::*;

pub(super) fn array<'js>(scope: &Scope<'js>, items: &[Val<'js>]) -> JsResult<'js, Val<'js>> {
    Ok(scope.new_array_from(items)?.into_val())
}

/// `{ keeper, stand, bankStand }` in that key order, the two stands as instances of
/// the `Tile` class the caller's module passes.
pub(super) fn vendor_object<'js>(
    scope: &Scope<'js>,
    tile_class: &Val<'js>,
    vendor: &fishing_gear::FishingVendor,
) -> JsResult<'js, Val<'js>> {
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
pub(super) fn tile<'js>(
    scope: &Scope<'js>,
    tile_class: &Val<'js>,
    at: api::snapshot::WorldTile,
) -> JsResult<'js, Val<'js>> {
    let args = [scope.int(at.x), scope.int(at.z), scope.int(at.level)];
    cb::construct(scope, tile_class, &args, "Tile")
}
