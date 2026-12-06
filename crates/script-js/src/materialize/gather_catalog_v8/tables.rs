//! The constant gather tables: the camp, method, shop and whirlpool tables the
//! catalog publishes as JS objects, built once per isolate.

use super::*;

pub(super) fn camp_table<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &[RowView<'_>],
) -> JsResult<'s, Value<'s>> {
    let mut banks = Vec::new();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(camp_row(scope, &mut banks, row)?);
    }
    Ok(array(scope, &out))
}

pub(super) fn plain_rows(camps: &'static [GatherCamp]) -> Vec<RowView<'static>> {
    camps
        .iter()
        .map(|camp| RowView {
            camp,
            keys: camp.keys,
            range: None,
            obstacles: camp.obstacles,
            notes: camp.notes,
        })
        .collect()
}

pub(super) fn woodcutting_table<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    cached(scope, SLOT_WOODCUTTING, |scope| {
        let camps = facts(scope, gather_camps::woodcutting_camps())?;
        camp_table(scope, &plain_rows(camps))
    })
}

pub(super) fn mining_table<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    cached(scope, SLOT_MINING, |scope| {
        let camps = facts(scope, gather_camps::mining_camps())?;
        camp_table(scope, &plain_rows(camps))
    })
}

pub(super) fn fishing_table<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    cached(scope, SLOT_FISHING, fishing_camp_table)
}

fn fishing_camp_table<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    let fishing = facts(scope, gather_camps::fishing_rows())?;
    let rows: Vec<RowView<'_>> = fishing
        .iter()
        .map(|row| RowView {
            camp: row.camp,
            keys: &row.keys,
            range: row.range,
            obstacles: row.obstacles,
            notes: row.notes.as_deref(),
        })
        .collect();
    camp_table(scope, &rows)
}

pub(super) fn surface_array<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    cached(scope, SLOT_COOK_SURFACES, |scope| {
        let surfaces = facts(scope, cook::fish_camp_cook_surfaces())?;
        let mut out = Vec::with_capacity(surfaces.len());
        for surface in surfaces {
            out.push(surface_object(scope, surface)?);
        }
        Ok(array(scope, &out))
    })
}

/// One curated cook surface object: `approach` first only where the literal wrote it first.
pub(super) fn surface_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    surface: &FishCookSurface,
) -> JsResult<'s, Value<'s>> {
    let mut names: Vec<&'static str> = Vec::with_capacity(7);
    let mut values: Vec<Value<'s>> = Vec::with_capacity(7);
    if surface.approach_first {
        if let Some(approach) = surface.approach {
            names.push("approach");
            values.push(tile(scope, approach)?);
        }
    }
    names.push("stand");
    values.push(tile(scope, surface.stand)?);
    if let Some(loc) = surface.loc {
        names.push("loc");
        values.push(tile(scope, loc)?);
    }
    names.push("locName");
    values.push(cb::string(scope, surface.loc_name));
    names.push("kind");
    values.push(cb::string(scope, surface.kind.as_str()));
    if let Some(label) = surface.label {
        names.push("label");
        values.push(cb::string(scope, label));
    }
    if let Some(notes) = surface.notes {
        names.push("notes");
        values.push(cb::string(scope, notes));
    }
    object(scope, &names, &values)
}

/// The cached object of a surface by index (the one `CATHERBY_RANGE` shared by two roles stays one object).
pub(super) fn surface_by_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: usize,
) -> JsResult<'s, Value<'s>> {
    let surfaces = surface_array(scope)?;
    cb::get_index(scope, surfaces, index as u32)
}

pub(super) fn methods_table<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    cached(scope, SLOT_METHODS, |scope| {
        let methods = facts(scope, fishing_gear::fishing_methods())?;
        let mut out = Vec::with_capacity(methods.len());
        for method in methods {
            let mut pieces = Vec::with_capacity(method.gear.len());
            for piece in method.gear {
                let values = [
                    cb::string(scope, piece.name),
                    int(scope, piece.min),
                    int(scope, piece.restock),
                ];
                pieces.push(object(scope, &["name", "min", "restock"], &values)?);
            }
            let values = [
                cb::string(scope, method.name),
                cb::string(scope, method.op),
                cb::string(scope, method.pair),
                array(scope, &pieces),
            ];
            out.push(object(scope, &["name", "op", "pair", "gear"], &values)?);
        }
        Ok(array(scope, &out))
    })
}

pub(super) fn three_tick_fly_gear<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    cached(scope, SLOT_THREE_TICK_FLY, |scope| {
        // The setup adds one knife and one log (289 obj.pack:947,1512;
        // fishingMethods.ts:97–103). Reuse these objects across calls.
        let mut pieces = [v8::undefined(scope).into(); 2];
        for (piece, name) in pieces.iter_mut().zip(["Knife", "Logs"]) {
            let values = [cb::string(scope, name), int(scope, 1), int(scope, 1)];
            *piece = object(scope, &["name", "min", "restock"], &values)?;
        }
        Ok(array(scope, &pieces))
    })
}

pub(super) fn with_three_tick_fly_gear<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let original = cb::get(scope, method, "gear")?;
    let extra = three_tick_fly_gear(scope)?;
    cb::call_method(scope, original, "concat", &[extra], "method.gear.concat")
}

pub(super) fn vendor_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shop: FishingShop,
) -> JsResult<'s, Value<'s>> {
    let slot = match shop {
        FishingShop::Gerrant => SLOT_GERRANT,
        FishingShop::Harry => SLOT_HARRY,
    };
    cached(scope, slot, |scope| {
        let tables = facts(scope, fishing_gear::fishing_tables())?;
        let vendor: &FishingVendor = tables.vendor(shop);
        let values = [
            cb::string(scope, vendor.keeper),
            tile(scope, vendor.stand)?,
            tile(scope, vendor.bank_stand)?,
        ];
        object(scope, &["keeper", "stand", "bankStand"], &values)
    })
}

pub(super) fn shilo_vendor<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    cached(scope, SLOT_SHILO, |scope| {
        let vendor = facts(scope, gather_camps::shilo_water_vendor())?;
        let values = [
            cb::string(scope, vendor.keeper),
            tile(scope, vendor.stand)?,
            cb::string(scope, vendor.item),
        ];
        object(scope, &["keeper", "stand", "item"], &values)
    })
}

pub(super) fn mining_labels<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    let labels = facts(scope, gather_camps::mining_option_labels())?;
    let rows: Vec<(&'static str, String)> = labels.collect();
    let names: Vec<&'static str> = rows.iter().map(|(name, _)| *name).collect();
    let values: Vec<Value<'s>> = rows
        .iter()
        .map(|(_, label)| cb::string(scope, label))
        .collect();
    object(scope, &names, &values)
}

pub(super) fn shop_costs<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    let costs = facts(scope, fishing_gear::fishing_shop_costs())?;
    let names: Vec<&'static str> = costs.iter().map(|(name, _)| *name).collect();
    let values: Vec<Value<'s>> = costs.iter().map(|(_, cost)| int(scope, *cost)).collect();
    object(scope, &names, &values)
}

pub(super) fn set_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: &[Value<'s>],
) -> JsResult<'s, Value<'s>> {
    let set = v8::Set::new(scope);
    for item in items {
        cb::catching(scope, |s| set.add(s, *item))?;
    }
    Ok(set.into())
}

/// `WHIRLPOOL_IDS` from the selected content's NPC records; `undefined` (the shim then refuses) without them.
pub(super) fn whirlpool_ids<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    let Some(ids) = crate::scene::selected_data::selected_data()
        .and_then(|data| fishing_gear::whirlpool_ids(&data))
    else {
        return Ok(undefined(scope));
    };
    let items: Vec<Value<'s>> = ids.into_iter().map(|id| int(scope, id)).collect();
    set_of(scope, &items)
}

/// The constant table `op` as a build without local game data publishes it.
pub(super) fn unavailable_table<'s>(scope: &mut v8::PinScope<'s, '_>, op: i32) -> Value<'s> {
    match op {
        SHILO_VENDOR | GERRANT_VENDOR | HARRY_VENDOR | WHIRLPOOL_IDS => undefined(scope),
        MINING_LABELS | SHOP_COSTS => v8::Object::new(scope).into(),
        GERRANT_ONLY => v8::Set::new(scope).into(),
        _ => array(scope, &[]),
    }
}
