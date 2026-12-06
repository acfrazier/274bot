//! Item facts: the item database rows, food heals, ranged and loadout data,
//! certificate links and the tradeable and name checks.

use super::*;

pub(super) fn random_event_casket<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let id = selected_data::random_event_casket_id().unwrap_or(-1);
    Ok(v8::Integer::new(scope, id).into())
}

pub(super) fn autocast_component<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    alias: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let alias = js_to_string(scope, alias)?;
    let component = selected_data::selected_data()
        .as_deref()
        .and_then(api::game_data::SelectedGameData::autocast_controls)
        .and_then(|controls| match alias.as_str() {
            "combat_staff_2:auto_choose" => Some(controls.choose_com),
            "combat_staff_2:auto_toggle" => Some(controls.toggle_com),
            _ => None,
        })
        .unwrap_or(-1);
    Ok(v8::Integer::new(scope, component).into())
}

pub(super) fn worth_stocking<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let name = js_to_string(scope, name)?;
    Ok(v8::Boolean::new(scope, crate::compat::market_catalog::worth_stocking(&name)).into())
}

pub(super) fn item_db<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(data) = selected_data::selected_data() else {
        return Ok(v8::Array::new(scope, 0).into());
    };
    let rows: Vec<_> = data
        .items()
        .iter()
        .filter_map(|item| Some((item, item.alias.as_deref()?, item.name.as_deref()?)))
        .collect();
    let array = v8::Array::new(scope, i32::try_from(rows.len()).unwrap_or(i32::MAX));
    for (index, (item, alias, name)) in rows.into_iter().enumerate() {
        let row = item_row(scope, item, alias, name)?;
        array
            .set_index(scope, index as u32, row.into())
            .ok_or_else(|| "selected facts item array".to_string())?;
    }
    Ok(array.into())
}

/// One item database row: its alias as `obj`, id, name and cost.
fn item_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: &api::game_data::GameItem,
    alias: &str,
    name: &str,
) -> Result<v8::Local<'s, v8::Object>, String> {
    let row = v8::Object::new(scope);
    let alias = v8_str(scope, alias)?;
    set_key(scope, row, "obj", alias);
    let id = v8::Integer::new(scope, item.id);
    set_key(scope, row, "id", id.into());
    let name = v8_str(scope, name)?;
    set_key(scope, row, "name", name);
    let cost = v8::Integer::new(scope, item.cost);
    set_key(scope, row, "cost", cost.into());
    Ok(row)
}

pub(super) fn fixed_food_heals<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let array = v8::Array::new(scope, 0);
    let Some(data) = selected_data::selected_data() else {
        return Ok(array.into());
    };
    for (index, name) in data.fixed_food_options_best_first().into_iter().enumerate() {
        let name = v8_str(scope, name)?;
        array
            .set_index(scope, index as u32, name)
            .ok_or_else(|| "selected facts fixed food array".to_string())?;
    }
    Ok(array.into())
}

pub(super) fn food_forms<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    food_name: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let food_name = js_to_string(scope, food_name)?;
    let data = selected_data::selected_data();
    let forms = script::food_policy::food_forms_for(data.as_deref(), &food_name);
    string_array(scope, &forms)
}

pub(super) fn range_loadout<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    weapon: v8::Local<v8::Value>,
    ammo: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let weapon = js_to_string(scope, weapon)?;
    let ammo = js_to_string(scope, ammo)?;
    let data = selected_data::selected_data();
    let loadout = script::ranged::range_loadout_of_items(
        data.as_deref()
            .map_or(&[], api::game_data::SelectedGameData::items),
        &weapon,
        &ammo,
    );
    let row = v8::Object::new(scope);
    let weapon = v8_str(scope, &loadout.weapon)?;
    set_key(scope, row, "weapon", weapon);
    let projectile = v8_str(scope, &loadout.projectile)?;
    set_key(scope, row, "projectile", projectile);
    let thrown = v8::Boolean::new(scope, loadout.thrown);
    set_key(scope, row, "thrown", thrown.into());
    Ok(row.into())
}

pub(super) fn ranged_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selected: v8::Local<v8::Value>,
    custom: v8::Local<v8::Value>,
    fallback: v8::Local<v8::Value>,
    key: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let selected = js_to_string(scope, selected)?;
    let custom = js_to_string(scope, custom)?;
    let fallback = js_to_string(scope, fallback)?;
    let key = js_to_string(scope, key)?;
    let resolved =
        script::ranged::ranged_item(Some(&selected), Some(&custom), &fallback, key == "bow")?;
    v8_str(scope, resolved)
}

pub(super) fn cert_maps<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(data) = selected_data::selected_data() else {
        let row = v8::Object::new(scope);
        let noted = v8::Array::new(scope, 0);
        set_key(scope, row, "notedOf", noted.into());
        let unnoted = v8::Array::new(scope, 0);
        set_key(scope, row, "unnotedOf", unnoted.into());
        return Ok(row.into());
    };
    let pairs: Vec<_> = data
        .items()
        .iter()
        .filter(|item| !item.is_certificate() && item.certificate_link >= 0)
        .map(|item| (item.id, item.certificate_link))
        .collect();
    let noted = int_pairs(scope, pairs.iter().copied())?;
    let unnoted = int_pairs(scope, pairs.iter().map(|(base, cert)| (*cert, *base)))?;
    let row = v8::Object::new(scope);
    set_key(scope, row, "notedOf", noted);
    set_key(scope, row, "unnotedOf", unnoted);
    Ok(row.into())
}

/// Frozen `notedId(cat, id)` (the note or `null`) and `unnotedId(cat, id)`
/// (the base item or the id itself). `undefined` without selected data.
pub(super) fn cert_link<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: v8::Local<v8::Value>,
    direction: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let direction = js_to_string(scope, direction)?;
    let Some(data) = selected_data::selected_data() else {
        return Ok(v8::undefined(scope).into());
    };
    let Some(id) = js_i32(scope, id)? else {
        return Ok(v8::null(scope).into());
    };
    let linked = match direction.as_str() {
        "noted" => crate::compat::market_catalog::noted_id(&data, id),
        "unnoted" => Some(crate::compat::market_catalog::unnoted_id(&data, id)),
        _ => return Err("invalid selected facts op".into()),
    };
    match linked {
        Some(n) => Ok(v8::Integer::new(scope, n).into()),
        None => Ok(v8::null(scope).into()),
    }
}

/// Frozen `tradeable(id)`. `undefined` without selected data.
pub(super) fn item_tradeable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(data) = selected_data::selected_data() else {
        return Ok(v8::undefined(scope).into());
    };
    let tradeable =
        js_i32(scope, id)?.is_none_or(|id| crate::compat::market_catalog::tradeable(&data, id));
    Ok(v8::Boolean::new(scope, tradeable).into())
}

/// Frozen `clientName(cat, id)` (`null` when unnamed) and
/// `displayName(cat, id)`. `undefined` without selected data.
pub(super) fn item_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: v8::Local<v8::Value>,
    which: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let which = js_to_string(scope, which)?;
    let Some(data) = selected_data::selected_data() else {
        return Ok(v8::undefined(scope).into());
    };
    match (which.as_str(), js_i32(scope, id)?) {
        ("client", Some(id)) => match crate::compat::market_catalog::client_name(&data, id) {
            Some(name) => v8_str(scope, name),
            None => Ok(v8::null(scope).into()),
        },
        ("client", None) => Ok(v8::null(scope).into()),
        ("display", Some(id)) => v8_str(
            scope,
            &crate::compat::market_catalog::display_name(&data, id),
        ),
        ("display", None) => {
            let raw = js_to_string(scope, id)?;
            v8_str(scope, &format!("item {raw}"))
        }
        _ => Err("invalid selected facts op".into()),
    }
}
