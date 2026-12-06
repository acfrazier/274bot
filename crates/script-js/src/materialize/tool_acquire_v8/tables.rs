//! The constant export tables: vendors, anvil stands and the keyed table
//! objects, built once per isolate and returned by identity afterwards.

use super::*;

pub(super) fn remember_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shared: &Shared,
    class: Value<'s>,
) -> JsResult<'s, ()> {
    if v8::Local::<v8::Function>::try_from(class).is_ok() {
        shared.borrow_mut().tile = Some(v8::Global::new(scope, class));
    }
    Ok(())
}

/// `new Tile(x, z, level)` of the class the module registered.
pub(super) fn tile_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shared: &Shared,
    at: WorldTile,
) -> JsResult<'s, Value<'s>> {
    let class = shared
        .borrow()
        .tile
        .as_ref()
        .map(|class| v8::Local::new(scope, class));
    let Some(class) = class else {
        return Err(cb::type_error(
            scope,
            "tool acquire: Tile class not registered",
        ));
    };
    let args = [int(scope, at.x), int(scope, at.z), int(scope, at.level)];
    cb::construct(scope, class, &args, "Tile")
}

/// One materialized value per slot and isolate, returned by identity afterwards.
pub(super) fn cached<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shared: &Shared,
    slot: usize,
    build: impl FnOnce(&mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>>,
) -> JsResult<'s, Value<'s>> {
    let held = shared.borrow().values[slot]
        .as_ref()
        .map(|value| v8::Local::new(scope, value));
    if let Some(value) = held {
        return Ok(value);
    }
    let value = build(scope)?;
    shared.borrow_mut().values[slot] = Some(v8::Global::new(scope, value));
    Ok(value)
}

/// `BOB_VENDOR` / `NURMOF_VENDOR`: the object literal's own keys in order, tiles as `Tile` instances.
pub(super) fn vendor_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shared: &Shared,
    keeper: Shopkeeper,
) -> JsResult<'s, Value<'s>> {
    let slot = match keeper {
        Shopkeeper::Bob => SLOT_BOB,
        Shopkeeper::Nurmof => SLOT_NURMOF,
    };
    cached(scope, shared, slot, |scope| {
        let vendor = keeper.vendor();
        let mut fields = vec![
            ("keeper", cb::string(scope, vendor.keeper)),
            ("stand", tile_value(scope, shared, vendor.stand)?),
            ("bankStand", tile_value(scope, shared, vendor.bank_stand)?),
        ];
        if let Some(hop) = vendor.hop {
            fields.push(("hopFrom", tile_value(scope, shared, hop.from)?));
            fields.push(("hopLoc", cb::string(scope, hop.loc)));
            fields.push(("hopAction", cb::string(scope, hop.action)));
        }
        cb::object(scope, &fields)
    })
}

/// `VARROCK_ANVIL_STAND` (slot `SLOT_ANVIL_STAND`) / `VARROCK_ANVIL_BANK`.
pub(super) fn anvil_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shared: &Shared,
    slot: usize,
    at: WorldTile,
) -> JsResult<'s, Value<'s>> {
    cached(scope, shared, slot, |scope| tile_value(scope, shared, at))
}

/// `{ [name]: value, ... }` in table order.
pub(super) fn table_object<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &[(&str, T)],
    value: impl Fn(&mut v8::PinScope<'s, '_>, &T) -> Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let fields: Vec<(&str, Value<'s>)> = rows
        .iter()
        .map(|(name, row)| (*name, value(scope, row)))
        .collect();
    cb::object(scope, &fields)
}

/// Every constant export, built once: the data the shim publishes as `COINS`, `BOB_VENDOR`, `PICKAXE_SHOP_COSTS`, ...
pub(super) fn tables<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_class: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let shared = shared(scope)?;
    remember_tile(scope, &shared, tile_class)?;
    let options = strings(scope, &acquire::TOOL_ACQUIRE_OPTIONS);
    let mut fields = vec![
        ("COINS", cb::string(scope, acquire::COINS)),
        ("BROKEN_AXE", cb::string(scope, acquire::BROKEN_AXE)),
        ("TOOL_ACQUIRE_OPTIONS", options),
        ("TOOL_ACQUIRE_SETTING", tool_setting(scope)?),
        (
            "FORGETFUL_BANK_ODDS",
            int(scope, acquire::FORGETFUL_BANK_ODDS),
        ),
        ("FORGETFUL_BANK_SETTING", forgetful_setting(scope)?),
    ];
    fields.extend(vendor_fields(scope, &shared)?);
    fields.extend(cost_fields(scope)?);
    cb::object(scope, &fields)
}

/// The `TOOL_ACQUIRE_SETTING` option descriptor.
fn tool_setting<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    let setting_options = strings(scope, &acquire::TOOL_ACQUIRE_OPTIONS);
    let kind = cb::string(scope, "string");
    let default = cb::string(scope, acquire::TOOL_ACQUIRE_OPTIONS[0]);
    let label = cb::string(scope, acquire::TOOL_ACQUIRE_LABEL);
    let group = cb::string(scope, acquire::TOOL_ACQUIRE_GROUP);
    let help = cb::string(scope, acquire::TOOL_ACQUIRE_HELP);
    cb::object(
        scope,
        &[
            ("type", kind),
            ("default", default),
            ("options", setting_options),
            ("label", label),
            ("group", group),
            ("help", help),
        ],
    )
}

/// The `FORGETFUL_BANK_SETTING` option descriptor.
fn forgetful_setting<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    let kind = cb::string(scope, "boolean");
    let default = boolean(scope, false);
    let label = cb::string(scope, acquire::FORGETFUL_BANK_LABEL);
    let group = cb::string(scope, acquire::TOOL_ACQUIRE_GROUP);
    let help = cb::string(scope, &acquire::forgetful_bank_help());
    cb::object(
        scope,
        &[
            ("type", kind),
            ("default", default),
            ("label", label),
            ("group", group),
            ("help", help),
        ],
    )
}

/// The vendor objects and the two Varrock anvil tiles, in table key order.
fn vendor_fields<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shared: &Shared,
) -> JsResult<'s, Vec<(&'static str, Value<'s>)>> {
    let bob = vendor_value(scope, shared, Shopkeeper::Bob)?;
    let nurmof = vendor_value(scope, shared, Shopkeeper::Nurmof)?;
    let anvil_stand = anvil_tile(
        scope,
        shared,
        SLOT_ANVIL_STAND,
        acquire::VARROCK_ANVIL_STAND,
    )?;
    let anvil_bank = anvil_tile(scope, shared, SLOT_ANVIL_BANK, acquire::VARROCK_ANVIL_BANK)?;
    Ok(vec![
        ("BOB_VENDOR", bob),
        ("NURMOF_VENDOR", nurmof),
        ("VARROCK_ANVIL_STAND", anvil_stand),
        ("VARROCK_ANVIL_BANK", anvil_bank),
    ])
}

/// The shop cost tables, the smith levels and the bar table, in table key order.
fn cost_fields<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> JsResult<'s, Vec<(&'static str, Value<'s>)>> {
    let pickaxe_costs = table_object(scope, &acquire::PICKAXE_SHOP_COSTS, |scope, cost| {
        int(scope, *cost)
    })?;
    let axe_costs = table_object(scope, &acquire::AXE_SHOP_COSTS, |scope, cost| {
        int(scope, *cost)
    })?;
    let smith_levels = table_object(scope, &acquire::AXE_SMITH_LEVEL, |scope, level| {
        int(scope, *level)
    })?;
    let bars = table_object(scope, &acquire::AXE_BAR_FOR, |scope, bar| {
        cb::string(scope, bar)
    })?;
    Ok(vec![
        ("PICKAXE_SHOP_COSTS", pickaxe_costs),
        ("AXE_SHOP_COSTS", axe_costs),
        ("AXE_SMITH_LEVEL", smith_levels),
        ("AXE_BAR_FOR", bars),
    ])
}
