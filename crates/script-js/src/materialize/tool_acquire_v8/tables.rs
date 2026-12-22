//! Constant exports: vendors, anvil stands and keyed tables, cached per runtime.
use super::*;

pub(super) fn remember_tile<'js>(scope: &Scope<'js>, shared: &Shared, class: Value<'js>) {
    if class.as_fn().is_some() {
        shared.borrow_mut().tile = Some(RootVal::new(scope, class));
    }
}

/// `new Tile(x, z, level)` of the class the module registered.
pub(super) fn tile_value<'js>(
    scope: &mut Scope<'js>,
    shared: &Shared,
    at: WorldTile,
) -> JsResult<'js, Value<'js>> {
    let class = shared.borrow().tile.as_ref().map(|class| class.open(scope));
    let Some(class) = class else {
        return Err(cb::type_error(
            scope,
            "tool acquire: Tile class not registered",
        ));
    };
    let args = [int(scope, at.x), int(scope, at.z), int(scope, at.level)];
    cb::construct(scope, &class, &args, "Tile")
}

/// One materialized value per slot and runtime, returned by identity afterwards.
pub(super) fn cached<'js>(
    scope: &mut Scope<'js>,
    shared: &Shared,
    slot: usize,
    build: impl FnOnce(&mut Scope<'js>) -> JsResult<'js, Value<'js>>,
) -> JsResult<'js, Value<'js>> {
    if let Some(value) = shared.borrow().values[slot].as_ref() {
        return Ok(value.open(scope));
    }
    let value = build(scope)?;
    shared.borrow_mut().values[slot] = Some(RootVal::new(scope, value.clone()));
    Ok(value)
}

pub(super) fn vendor_value<'js>(
    scope: &mut Scope<'js>,
    shared: &Shared,
    keeper: Shopkeeper,
) -> JsResult<'js, Value<'js>> {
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

pub(super) fn anvil_tile<'js>(
    scope: &mut Scope<'js>,
    shared: &Shared,
    slot: usize,
    at: WorldTile,
) -> JsResult<'js, Value<'js>> {
    cached(scope, shared, slot, |scope| tile_value(scope, shared, at))
}

fn table_object<'js, T>(
    scope: &Scope<'js>,
    rows: &[(&str, T)],
    value: impl Fn(&Scope<'js>, &T) -> Value<'js>,
) -> JsResult<'js, Value<'js>> {
    let fields: Vec<(&str, Value<'js>)> = rows
        .iter()
        .map(|(name, row)| (*name, value(scope, row)))
        .collect();
    cb::object(scope, &fields)
}

pub(super) fn tables<'js>(
    scope: &mut Scope<'js>,
    tile_class: Value<'js>,
) -> JsResult<'js, Value<'js>> {
    let shared = shared(scope)?;
    remember_tile(scope, &shared, tile_class);
    let options = strings(scope, &acquire::TOOL_ACQUIRE_OPTIONS)?;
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

fn tool_setting<'js>(scope: &Scope<'js>) -> JsResult<'js, Value<'js>> {
    cb::object(
        scope,
        &[
            ("type", cb::string(scope, "string")),
            (
                "default",
                cb::string(scope, acquire::TOOL_ACQUIRE_OPTIONS[0]),
            ),
            ("options", strings(scope, &acquire::TOOL_ACQUIRE_OPTIONS)?),
            ("label", cb::string(scope, acquire::TOOL_ACQUIRE_LABEL)),
            ("group", cb::string(scope, acquire::TOOL_ACQUIRE_GROUP)),
            ("help", cb::string(scope, acquire::TOOL_ACQUIRE_HELP)),
        ],
    )
}

fn forgetful_setting<'js>(scope: &Scope<'js>) -> JsResult<'js, Value<'js>> {
    cb::object(
        scope,
        &[
            ("type", cb::string(scope, "boolean")),
            ("default", boolean(scope, false)),
            ("label", cb::string(scope, acquire::FORGETFUL_BANK_LABEL)),
            ("group", cb::string(scope, acquire::TOOL_ACQUIRE_GROUP)),
            ("help", cb::string(scope, &acquire::forgetful_bank_help())),
        ],
    )
}

fn vendor_fields<'js>(
    scope: &mut Scope<'js>,
    shared: &Shared,
) -> JsResult<'js, Vec<(&'static str, Value<'js>)>> {
    Ok(vec![
        ("BOB_VENDOR", vendor_value(scope, shared, Shopkeeper::Bob)?),
        (
            "NURMOF_VENDOR",
            vendor_value(scope, shared, Shopkeeper::Nurmof)?,
        ),
        (
            "VARROCK_ANVIL_STAND",
            anvil_tile(
                scope,
                shared,
                SLOT_ANVIL_STAND,
                acquire::VARROCK_ANVIL_STAND,
            )?,
        ),
        (
            "VARROCK_ANVIL_BANK",
            anvil_tile(scope, shared, SLOT_ANVIL_BANK, acquire::VARROCK_ANVIL_BANK)?,
        ),
    ])
}

fn cost_fields<'js>(scope: &Scope<'js>) -> JsResult<'js, Vec<(&'static str, Value<'js>)>> {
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
