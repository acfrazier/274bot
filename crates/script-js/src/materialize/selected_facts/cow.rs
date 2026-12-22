//! Cow locations: the bank tiles, toll checks and the nearest location the
//! cow exports resolve to.

use super::*;

pub(super) fn cow_locations<'js>(
    scope: &Scope<'js>,
    tile_constructor: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let banks = cow_banks(scope, tile_constructor)?;
    let array = cow_location_array(scope, tile_constructor, &banks)?;
    let options = cow_options(scope)?;
    let facts = scope.new_object()?;
    set_key(scope, &facts, "locations", array)?;
    set_key(scope, &facts, "options", options)?;
    set_key(scope, &facts, "alKharidBank", banks.al_kharid)?;
    set_key(scope, &facts, "draynorBank", banks.draynor)?;
    set_key(scope, &facts, "faladorEastBank", banks.falador_east)?;
    set_key(scope, &facts, "ardougneWestBank", banks.ardougne_west)?;
    set_i32(
        scope,
        &facts,
        "tollCoinTarget",
        crate::content::COW_TOLL_COIN_TARGET,
    )?;
    Ok(facts.into_val())
}

/// The four bank tiles the cow locations read their destinations from.
fn cow_banks<'js>(
    scope: &Scope<'js>,
    tile_constructor: &Val<'js>,
) -> JsResult<'js, CowBankTiles<'js>> {
    Ok(CowBankTiles {
        al_kharid: tile_instance(scope, tile_constructor, crate::content::AL_KHARID_BANK)?,
        draynor: cow_bank_tile_value(
            scope,
            tile_constructor,
            "Draynor",
            crate::content::DRAYNOR_BANK,
        )?,
        falador_east: cow_bank_tile_value(
            scope,
            tile_constructor,
            "Falador East",
            crate::content::FALADOR_EAST_BANK,
        )?,
        ardougne_west: cow_bank_tile_value(
            scope,
            tile_constructor,
            "Ardougne West",
            crate::content::ARDOUGNE_WEST_BANK,
        )?,
    })
}

fn cow_location_array<'js>(
    scope: &Scope<'js>,
    tile_constructor: &Val<'js>,
    banks: &CowBankTiles<'js>,
) -> JsResult<'js, Val<'js>> {
    let array = scope.new_array()?;
    for (index, field) in crate::content::COW_FIELDS.iter().enumerate() {
        let row = cow_field(scope, field, tile_constructor, banks)?;
        array.set(scope, index, row)?;
    }
    Ok(array.into_val())
}

fn cow_options<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let options = scope.new_array()?;
    for (index, option) in std::iter::once("Auto")
        .chain(crate::content::COW_FIELDS.iter().map(|field| field.name))
        .chain(std::iter::once("Start tile"))
        .enumerate()
    {
        options.set(scope, index, scope.string(option)?)?;
    }
    Ok(options.into_val())
}

pub(super) fn cow_resolve<'js>(
    scope: &Scope<'js>,
    setting: &Val<'js>,
    start: &Val<'js>,
    locations: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let setting = js_to_string(scope, setting)?;
    let start = if setting.trim().eq_ignore_ascii_case("auto") {
        js_tile(scope, start)?
    } else {
        None
    };
    match crate::content::resolve_cow_field(&setting, start) {
        Some(field) => cow_location_value(scope, locations, field),
        None => Ok(scope.null()),
    }
}

pub(super) fn cow_nearest<'js>(
    scope: &Scope<'js>,
    tile: &Val<'js>,
    locations: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(from) = js_tile(scope, tile)? else {
        return Ok(scope.null());
    };
    match crate::content::nearest_cow_field(from) {
        Some(field) => cow_location_value(scope, locations, field),
        None => Ok(scope.null()),
    }
}

pub(super) fn cow_loot_tile<'js>(
    scope: &Scope<'js>,
    anchor: &Val<'js>,
    leash_radius: &Val<'js>,
    tile: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(anchor) = js_tile(scope, anchor)? else {
        return Ok(scope.bool(false));
    };
    let leash_radius = cb::number(scope, leash_radius)?;
    let Some(tile) = js_tile(scope, tile)? else {
        return Ok(scope.bool(false));
    };
    let allowed = crate::content::is_cow_field_loot_tile(anchor, leash_radius, tile);
    Ok(scope.bool(allowed))
}

fn cow_toll(uses_al_kharid_toll: bool) -> crate::content::CowToll {
    crate::content::CowToll {
        uses_al_kharid_toll,
        toll_enabled: true,
    }
}

pub(super) fn cow_needs_toll<'js>(
    scope: &Scope<'js>,
    location: &Val<'js>,
    enabled: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if !cb::truthy(enabled) {
        return Ok(enabled.clone());
    }
    let uses_toll = cow_location_uses_al_kharid_toll(scope, location)?;
    let needs = crate::content::needs_cow_toll_coins(cow_toll(uses_toll));
    Ok(scope.bool(needs))
}

pub(super) fn cow_bank_destination<'js>(
    scope: &Scope<'js>,
    location: &Val<'js>,
    toll_enabled: &Val<'js>,
    al_kharid_bank: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if cb::truthy(toll_enabled) {
        let uses_toll = cow_location_uses_al_kharid_toll(scope, location)?;
        if let Some(destination) = crate::content::cow_bank_destination(cow_toll(uses_toll), None) {
            let row = scope.new_object()?;
            set_key(scope, &row, "name", scope.string(destination.name)?)?;
            set_key(scope, &row, "tile", al_kharid_bank.clone())?;
            return Ok(row.into_val());
        }
    }
    if location.is_null_or_undefined() {
        return Ok(scope.null());
    }
    let destination = cow_object_property(scope, location, "bankDestination")?;
    if destination.is_null_or_undefined() {
        Ok(scope.null())
    } else {
        Ok(destination)
    }
}

pub(super) fn cow_bootstrap_toll<'js>(
    scope: &Scope<'js>,
    location: &Val<'js>,
    start: &Val<'js>,
    coins: &Val<'js>,
    enabled: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if !cb::truthy(enabled) {
        return Ok(enabled.clone());
    }
    let uses_toll = cow_location_uses_al_kharid_toll(scope, location)?;
    if !crate::content::needs_cow_toll_coins(cow_toll(uses_toll)) {
        return Ok(scope.bool(false));
    }
    let coins = cb::number(scope, coins)?;
    if coins.partial_cmp(&f64::from(crate::content::COW_TOLL_COIN_TARGET))
        != Some(std::cmp::Ordering::Less)
    {
        return Ok(scope.bool(false));
    }
    let Some(start) = js_tile(scope, start)? else {
        return Ok(scope.bool(false));
    };
    let bootstrap =
        crate::content::should_bootstrap_cow_toll_coins(cow_toll(uses_toll), start, coins);
    Ok(scope.bool(bootstrap))
}

pub(super) fn cow_location_uses_al_kharid_toll<'js>(
    scope: &Scope<'js>,
    location: &Val<'js>,
) -> JsResult<'js, bool> {
    if location.is_null_or_undefined() {
        return Ok(false);
    }
    Ok(cow_object_property(scope, location, "usesAlKharidToll")?.is_true())
}

pub(super) fn cow_object_property<'js>(
    scope: &Scope<'js>,
    target: &Val<'js>,
    key: &str,
) -> JsResult<'js, Val<'js>> {
    scope.to_object(target)?.get(scope, key)
}

pub(super) fn cow_location_value<'js>(
    scope: &Scope<'js>,
    locations: &Val<'js>,
    field: &crate::content::CowField,
) -> JsResult<'js, Val<'js>> {
    let locations = locations
        .as_arr()
        .ok_or_else(|| fail(scope, "selected facts cow locations"))?;
    let index = crate::content::COW_FIELDS
        .iter()
        .position(|candidate| candidate.name == field.name)
        .ok_or_else(|| fail(scope, "selected facts cow location index"))?;
    locations.get(scope, index)
}

pub(super) struct CowBankTiles<'js> {
    al_kharid: Val<'js>,
    draynor: Val<'js>,
    falador_east: Val<'js>,
    ardougne_west: Val<'js>,
}

impl<'js> CowBankTiles<'js> {
    fn get(&self, name: &str) -> Option<&Val<'js>> {
        match name {
            "Al Kharid" => Some(&self.al_kharid),
            "Draynor" => Some(&self.draynor),
            "Falador East" => Some(&self.falador_east),
            "Ardougne West" => Some(&self.ardougne_west),
            _ => None,
        }
    }
}

pub(super) fn cow_bank_tile_value<'js>(
    scope: &Scope<'js>,
    tile_constructor: &Val<'js>,
    name: &str,
    fallback: WorldTile,
) -> JsResult<'js, Val<'js>> {
    let tile = crate::scene::bank_select::bank_tile(name).unwrap_or(fallback);
    tile_instance(scope, tile_constructor, tile)
}

pub(super) fn cow_bank_destination_value<'js>(
    scope: &Scope<'js>,
    destination: crate::content::CowBankDestination,
    banks: &CowBankTiles<'js>,
) -> JsResult<'js, Val<'js>> {
    let row = scope.new_object()?;
    set_key(scope, &row, "name", scope.string(destination.name)?)?;
    let tile = banks
        .get(destination.name)
        .ok_or_else(|| fail(scope, "selected facts cow bank destination"))?;
    set_key(scope, &row, "tile", tile.clone())?;
    Ok(row.into_val())
}

pub(super) fn cow_field<'js>(
    scope: &Scope<'js>,
    field: &crate::content::CowField,
    tile_constructor: &Val<'js>,
    banks: &CowBankTiles<'js>,
) -> JsResult<'js, Val<'js>> {
    let row = scope.new_object()?;
    set_key(scope, &row, "name", scope.string(field.name)?)?;
    let anchor = tile_instance(
        scope,
        tile_constructor,
        WorldTile {
            x: field.x,
            z: field.z,
            level: field.level,
        },
    )?;
    set_key(scope, &row, "anchor", anchor)?;
    set_bool(
        scope,
        &row,
        "usesAlKharidToll",
        crate::content::cow_uses_al_kharid_toll(field),
    )?;
    if let Some(destination) = field.bank_destination {
        let destination = cow_bank_destination_value(scope, destination, banks)?;
        set_key(scope, &row, "bankDestination", destination)?;
    }
    Ok(row.into_val())
}
