//! Cow locations: the bank tiles, toll checks and the nearest location the
//! cow exports resolve to.

use super::*;

pub(super) fn cow_locations<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_constructor: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let banks = cow_banks(scope, tile_constructor)?;
    let array = cow_location_array(scope, tile_constructor, &banks)?;
    let options = cow_options(scope)?;
    let facts = v8::Object::new(scope);
    set_key(scope, facts, "locations", array.into());
    set_key(scope, facts, "options", options.into());
    set_key(scope, facts, "alKharidBank", banks.al_kharid);
    set_key(scope, facts, "draynorBank", banks.draynor);
    set_key(scope, facts, "faladorEastBank", banks.falador_east);
    set_key(scope, facts, "ardougneWestBank", banks.ardougne_west);
    let target = v8::Integer::new(scope, script::content::COW_TOLL_COIN_TARGET);
    set_key(scope, facts, "tollCoinTarget", target.into());
    Ok(facts.into())
}

/// The four bank tiles the cow locations read their destinations from.
fn cow_banks<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_constructor: v8::Local<'s, v8::Value>,
) -> Result<CowBankTiles<'s>, String> {
    Ok(CowBankTiles {
        al_kharid: tile_instance(scope, tile_constructor, script::content::AL_KHARID_BANK)?,
        draynor: cow_bank_tile_value(
            scope,
            tile_constructor,
            "Draynor",
            script::content::DRAYNOR_BANK,
        )?,
        falador_east: cow_bank_tile_value(
            scope,
            tile_constructor,
            "Falador East",
            script::content::FALADOR_EAST_BANK,
        )?,
        ardougne_west: cow_bank_tile_value(
            scope,
            tile_constructor,
            "Ardougne West",
            script::content::ARDOUGNE_WEST_BANK,
        )?,
    })
}

fn cow_location_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_constructor: v8::Local<'s, v8::Value>,
    banks: &CowBankTiles<'s>,
) -> Result<v8::Local<'s, v8::Array>, String> {
    let array = v8::Array::new(
        scope,
        i32::try_from(script::content::COW_FIELDS.len()).unwrap_or(i32::MAX),
    );
    for (index, field) in script::content::COW_FIELDS.iter().enumerate() {
        let row = cow_field(scope, field, tile_constructor, banks)?;
        array
            .set_index(scope, index as u32, row)
            .ok_or_else(|| "selected facts cow array".to_string())?;
    }
    Ok(array)
}

fn cow_options<'s>(scope: &mut v8::PinScope<'s, '_>) -> Result<v8::Local<'s, v8::Array>, String> {
    let options = v8::Array::new(
        scope,
        i32::try_from(script::content::COW_FIELDS.len() + 2).unwrap_or(i32::MAX),
    );
    for (index, option) in std::iter::once("Auto")
        .chain(script::content::COW_FIELDS.iter().map(|field| field.name))
        .chain(std::iter::once("Start tile"))
        .enumerate()
    {
        let option = v8_str(scope, option)?;
        options
            .set_index(scope, index as u32, option)
            .ok_or_else(|| "selected facts cow options".to_string())?;
    }
    Ok(options)
}

pub(super) fn cow_resolve<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    setting: v8::Local<'s, v8::Value>,
    start: v8::Local<'s, v8::Value>,
    locations: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let setting = js_to_string(scope, setting)?;
    let start = if setting.trim().eq_ignore_ascii_case("auto") {
        js_tile(scope, start)?
    } else {
        None
    };
    match script::content::resolve_cow_field(&setting, start) {
        Some(field) => cow_location_value(scope, locations, field),
        None => Ok(v8::null(scope).into()),
    }
}

pub(super) fn cow_nearest<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile: v8::Local<'s, v8::Value>,
    locations: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(from) = js_tile(scope, tile)? else {
        return Ok(v8::null(scope).into());
    };
    match script::content::nearest_cow_field(from) {
        Some(field) => cow_location_value(scope, locations, field),
        None => Ok(v8::null(scope).into()),
    }
}

pub(super) fn cow_loot_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    anchor: v8::Local<'s, v8::Value>,
    leash_radius: v8::Local<'s, v8::Value>,
    tile: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(anchor) = js_tile(scope, anchor)? else {
        return Ok(v8::Boolean::new(scope, false).into());
    };
    let leash_radius = leash_radius
        .number_value(scope)
        .ok_or_else(|| PENDING.to_string())?;
    let Some(tile) = js_tile(scope, tile)? else {
        return Ok(v8::Boolean::new(scope, false).into());
    };
    let allowed = script::content::is_cow_field_loot_tile(anchor, leash_radius, tile);
    Ok(v8::Boolean::new(scope, allowed).into())
}

fn cow_toll(uses_al_kharid_toll: bool) -> script::content::CowToll {
    script::content::CowToll {
        uses_al_kharid_toll,
        toll_enabled: true,
    }
}

pub(super) fn cow_needs_toll<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    location: v8::Local<'s, v8::Value>,
    enabled: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if !crate::materialize::callback_v8::truthy(scope, enabled) {
        return Ok(enabled);
    }
    let uses_toll = cow_location_uses_al_kharid_toll(scope, location)?;
    let needs = script::content::needs_cow_toll_coins(cow_toll(uses_toll));
    Ok(v8::Boolean::new(scope, needs).into())
}

pub(super) fn cow_bank_destination<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    location: v8::Local<'s, v8::Value>,
    toll_enabled: v8::Local<'s, v8::Value>,
    al_kharid_bank: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if crate::materialize::callback_v8::truthy(scope, toll_enabled) {
        let uses_toll = cow_location_uses_al_kharid_toll(scope, location)?;
        if let Some(destination) = script::content::cow_bank_destination(cow_toll(uses_toll), None)
        {
            let row = v8::Object::new(scope);
            let name = v8_str(scope, destination.name)?;
            set_key(scope, row, "name", name);
            set_key(scope, row, "tile", al_kharid_bank);
            return Ok(row.into());
        }
    }
    if location.is_null() || location.is_undefined() {
        return Ok(v8::null(scope).into());
    }
    let destination = cow_object_property(scope, location, "bankDestination")?;
    if destination.is_null() || destination.is_undefined() {
        Ok(v8::null(scope).into())
    } else {
        Ok(destination)
    }
}

pub(super) fn cow_bootstrap_toll<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    location: v8::Local<'s, v8::Value>,
    start: v8::Local<'s, v8::Value>,
    coins: v8::Local<'s, v8::Value>,
    enabled: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if !crate::materialize::callback_v8::truthy(scope, enabled) {
        return Ok(enabled);
    }
    let uses_toll = cow_location_uses_al_kharid_toll(scope, location)?;
    if !script::content::needs_cow_toll_coins(cow_toll(uses_toll)) {
        return Ok(v8::Boolean::new(scope, false).into());
    }
    let coins = coins
        .number_value(scope)
        .ok_or_else(|| PENDING.to_string())?;
    if coins.partial_cmp(&f64::from(script::content::COW_TOLL_COIN_TARGET))
        != Some(std::cmp::Ordering::Less)
    {
        return Ok(v8::Boolean::new(scope, false).into());
    }
    let Some(start) = js_tile(scope, start)? else {
        return Ok(v8::Boolean::new(scope, false).into());
    };
    let bootstrap =
        script::content::should_bootstrap_cow_toll_coins(cow_toll(uses_toll), start, coins);
    Ok(v8::Boolean::new(scope, bootstrap).into())
}

pub(super) fn cow_location_uses_al_kharid_toll<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    location: v8::Local<'s, v8::Value>,
) -> Result<bool, String> {
    if location.is_null() || location.is_undefined() {
        return Ok(false);
    }
    Ok(cow_object_property(scope, location, "usesAlKharidToll")?.is_true())
}

pub(super) fn cow_object_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    key: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let object = target.to_object(scope).ok_or_else(|| PENDING.to_string())?;
    let key = v8::String::new(scope, key).ok_or_else(|| "selected facts string".to_string())?;
    object
        .get(scope, key.into())
        .ok_or_else(|| PENDING.to_string())
}

pub(super) fn cow_location_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    locations: v8::Local<'s, v8::Value>,
    field: &script::content::CowField,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let locations = v8::Local::<v8::Array>::try_from(locations)
        .map_err(|_| "selected facts cow locations".to_string())?;
    let index = script::content::COW_FIELDS
        .iter()
        .position(|candidate| candidate.name == field.name)
        .ok_or_else(|| "selected facts cow location index".to_string())?;
    locations
        .get_index(scope, index as u32)
        .ok_or_else(|| PENDING.to_string())
}

pub(super) struct CowBankTiles<'s> {
    al_kharid: v8::Local<'s, v8::Value>,
    draynor: v8::Local<'s, v8::Value>,
    falador_east: v8::Local<'s, v8::Value>,
    ardougne_west: v8::Local<'s, v8::Value>,
}

impl<'s> CowBankTiles<'s> {
    fn get(&self, name: &str) -> Option<v8::Local<'s, v8::Value>> {
        match name {
            "Al Kharid" => Some(self.al_kharid),
            "Draynor" => Some(self.draynor),
            "Falador East" => Some(self.falador_east),
            "Ardougne West" => Some(self.ardougne_west),
            _ => None,
        }
    }
}

pub(super) fn cow_bank_tile_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_constructor: v8::Local<'s, v8::Value>,
    name: &str,
    fallback: WorldTile,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let tile = crate::scene::bank_select::bank_tile(name).unwrap_or(fallback);
    tile_instance(scope, tile_constructor, tile)
}

pub(super) fn cow_bank_destination_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    destination: script::content::CowBankDestination,
    banks: &CowBankTiles<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let row = v8::Object::new(scope);
    let name = v8_str(scope, destination.name)?;
    set_key(scope, row, "name", name);
    let tile = banks
        .get(destination.name)
        .ok_or_else(|| "selected facts cow bank destination".to_string())?;
    set_key(scope, row, "tile", tile);
    Ok(row.into())
}

pub(super) fn cow_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    field: &script::content::CowField,
    tile_constructor: v8::Local<'s, v8::Value>,
    banks: &CowBankTiles<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let row = v8::Object::new(scope);
    let name = v8_str(scope, field.name)?;
    set_key(scope, row, "name", name);
    let anchor = tile_instance(
        scope,
        tile_constructor,
        WorldTile {
            x: field.x,
            z: field.z,
            level: field.level,
        },
    )?;
    set_key(scope, row, "anchor", anchor);
    set_bool(
        scope,
        row,
        "usesAlKharidToll",
        script::content::cow_uses_al_kharid_toll(field),
    );
    if let Some(destination) = field.bank_destination {
        let destination = cow_bank_destination_value(scope, destination, banks)?;
        set_key(scope, row, "bankDestination", destination);
    }
    Ok(row.into())
}
