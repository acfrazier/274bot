//! Item facts: the item database rows, food heals, ranged and loadout data,
//! certificate links and the tradeable and name checks.

use super::*;

pub(super) fn random_event_casket<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let id = selected_data::random_event_casket_id().unwrap_or(-1);
    Ok(scope.int(id))
}

pub(super) fn autocast_component<'js>(
    scope: &Scope<'js>,
    alias: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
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
    Ok(scope.int(component))
}

pub(super) fn worth_stocking<'js>(scope: &Scope<'js>, name: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let name = js_to_string(scope, name)?;
    Ok(scope.bool(crate::compat::market_catalog::worth_stocking(&name)))
}

pub(super) fn item_db<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let array = scope.new_array()?;
    let Some(data) = selected_data::selected_data() else {
        return Ok(array.into_val());
    };
    let rows = data
        .items()
        .iter()
        .filter_map(|item| Some((item, item.alias.as_deref()?, item.name.as_deref()?)));
    for (index, (item, alias, name)) in rows.enumerate() {
        let row = item_row(scope, item, alias, name)?;
        array.set(scope, index, row.into_val())?;
    }
    Ok(array.into_val())
}

/// One item database row: its alias as `obj`, id, name and cost.
fn item_row<'js>(
    scope: &Scope<'js>,
    item: &api::game_data::GameItem,
    alias: &str,
    name: &str,
) -> JsResult<'js, Obj<'js>> {
    let row = scope.new_object()?;
    set_key(scope, &row, "obj", scope.string(alias)?)?;
    set_i32(scope, &row, "id", item.id)?;
    set_key(scope, &row, "name", scope.string(name)?)?;
    set_i32(scope, &row, "cost", item.cost)?;
    Ok(row)
}

pub(super) fn fixed_food_heals<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let array = scope.new_array()?;
    let Some(data) = selected_data::selected_data() else {
        return Ok(array.into_val());
    };
    for (index, name) in data.fixed_food_options_best_first().into_iter().enumerate() {
        array.set(scope, index, scope.string(name)?)?;
    }
    Ok(array.into_val())
}

pub(super) fn food_forms<'js>(scope: &Scope<'js>, food_name: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let food_name = js_to_string(scope, food_name)?;
    let data = selected_data::selected_data();
    let forms = crate::food_policy::food_forms_for(data.as_deref(), &food_name);
    string_array(scope, &forms)
}

pub(super) fn range_loadout<'js>(
    scope: &Scope<'js>,
    weapon: &Val<'js>,
    ammo: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let weapon = js_to_string(scope, weapon)?;
    let ammo = js_to_string(scope, ammo)?;
    let data = selected_data::selected_data();
    let loadout = crate::ranged::range_loadout_of_items(
        data.as_deref()
            .map_or(&[], api::game_data::SelectedGameData::items),
        &weapon,
        &ammo,
    );
    let row = scope.new_object()?;
    set_key(scope, &row, "weapon", scope.string(&loadout.weapon)?)?;
    set_key(
        scope,
        &row,
        "projectile",
        scope.string(&loadout.projectile)?,
    )?;
    set_bool(scope, &row, "thrown", loadout.thrown)?;
    Ok(row.into_val())
}

pub(super) fn ranged_item<'js>(
    scope: &Scope<'js>,
    selected: &Val<'js>,
    custom: &Val<'js>,
    fallback: &Val<'js>,
    key: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let selected = js_to_string(scope, selected)?;
    let custom = js_to_string(scope, custom)?;
    let fallback = js_to_string(scope, fallback)?;
    let key = js_to_string(scope, key)?;
    let resolved =
        crate::ranged::ranged_item(Some(&selected), Some(&custom), &fallback, key == "bow")
            .map_err(|message| fail(scope, message))?;
    scope.string(resolved)
}

pub(super) fn cert_maps<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let row = scope.new_object()?;
    let Some(data) = selected_data::selected_data() else {
        set_key(scope, &row, "notedOf", scope.new_array()?.into_val())?;
        set_key(scope, &row, "unnotedOf", scope.new_array()?.into_val())?;
        return Ok(row.into_val());
    };
    let pairs: Vec<_> = data
        .items()
        .iter()
        .filter(|item| !item.is_certificate() && item.certificate_link >= 0)
        .map(|item| (item.id, item.certificate_link))
        .collect();
    let noted = int_pairs(scope, pairs.iter().copied())?;
    let unnoted = int_pairs(scope, pairs.iter().map(|(base, cert)| (*cert, *base)))?;
    set_key(scope, &row, "notedOf", noted)?;
    set_key(scope, &row, "unnotedOf", unnoted)?;
    Ok(row.into_val())
}

/// Frozen `notedId(cat, id)` (the note or `null`) and `unnotedId(cat, id)`
/// (the base item or the id itself). `undefined` without selected data.
pub(super) fn cert_link<'js>(
    scope: &Scope<'js>,
    id: &Val<'js>,
    direction: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let direction = js_to_string(scope, direction)?;
    let Some(data) = selected_data::selected_data() else {
        return Ok(scope.undefined());
    };
    let Some(id) = js_i32(id) else {
        return Ok(scope.null());
    };
    let linked = match direction.as_str() {
        "noted" => crate::compat::market_catalog::noted_id(&data, id),
        "unnoted" => Some(crate::compat::market_catalog::unnoted_id(&data, id)),
        _ => return Err(fail(scope, "invalid selected facts op")),
    };
    match linked {
        Some(n) => Ok(scope.int(n)),
        None => Ok(scope.null()),
    }
}

/// Frozen `tradeable(id)`. `undefined` without selected data.
pub(super) fn item_tradeable<'js>(scope: &Scope<'js>, id: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let Some(data) = selected_data::selected_data() else {
        return Ok(scope.undefined());
    };
    let tradeable = js_i32(id).is_none_or(|id| crate::compat::market_catalog::tradeable(&data, id));
    Ok(scope.bool(tradeable))
}

/// Frozen `clientName(cat, id)` (`null` when unnamed) and
/// `displayName(cat, id)`. `undefined` without selected data.
pub(super) fn item_name<'js>(
    scope: &Scope<'js>,
    id: &Val<'js>,
    which: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let which = js_to_string(scope, which)?;
    let Some(data) = selected_data::selected_data() else {
        return Ok(scope.undefined());
    };
    match (which.as_str(), js_i32(id)) {
        ("client", Some(id)) => match crate::compat::market_catalog::client_name(&data, id) {
            Some(name) => scope.string(name),
            None => Ok(scope.null()),
        },
        ("client", None) => Ok(scope.null()),
        ("display", Some(id)) => {
            scope.string(&crate::compat::market_catalog::display_name(&data, id))
        }
        ("display", None) => {
            let raw = js_to_string(scope, id)?;
            scope.string(&format!("item {raw}"))
        }
        _ => Err(fail(scope, "invalid selected facts op")),
    }
}
