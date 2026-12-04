//! `ToolAcquire` (frozen `bot/api/acquisition/ToolAcquire.ts`) as one native call per export:
//! `__rs2b0t_tool_acquire(op, ...args)`.
//!
//! The tables, vendors and planners are `script::acquire::tool`; this module is the V8 side. It builds the constant
//! exports once per isolate (the vendor and anvil objects are shared by identity with the plans that name them),
//! reads the caller's `AcquireWorld` and arrays where the frozen code reads them, and builds plan objects in the
//! frozen field order. The fishing members of the module are `gather_catalog_v8` (`fishing_gear.js`);
//! `walkToToolVendor` is the `tool-vendor-walk` machine.

use super::callback_v8::{self as cb, Callback, Flow, ForOf, JsResult, Poll, Throw};
use super::tools_v8::{best_from_tiers_with, TierAvailability};
use crate::runtime::v8_runtime::Runtime;
use api::snapshot::WorldTile;
use script::acquire::tool::{self as acquire, Gear, Plan, Shopkeeper, World};
use script::gather_locations::js_max;
use std::{cell::RefCell, rc::Rc};

type Value<'s> = v8::Local<'s, v8::Value>;

const SLOT_BOB: usize = 0;
const SLOT_NURMOF: usize = 1;
const SLOT_ANVIL_STAND: usize = 2;
const SLOT_ANVIL_BANK: usize = 3;
const SLOTS: usize = 4;

/// Per-isolate state: the `Tile` class the module registered and the objects plans share by identity. It holds
/// no per-bot rows; stopping the isolate drops every `Global` on its owning thread.
#[derive(Default)]
struct State {
    tile: Option<v8::Global<v8::Value>>,
    values: [Option<v8::Global<v8::Value>>; SLOTS],
}

type Shared = Rc<RefCell<State>>;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    if !runtime.isolate().set_slot(Shared::default()) {
        return Err("tool acquire state already installed".into());
    }
    cb::install(runtime, "__rs2b0t_tool_acquire", tool_acquire)
}

fn tool_acquire<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = run(scope, &args);
    cb::finish(scope, rv, result);
}

fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, Value<'s>> {
    let op = args.get(0).to_rust_string_lossy(scope);
    match op.as_str() {
        "tables" => tables(scope, args.get(1)),
        "parseToolAcquireMode" => parse_mode(scope, args.get(1)),
        "bestOwnedTier" => best_owned_tier(scope, args.get(1), args.get(2), args.get(3)),
        "pickaxeShopOffers" => shop_offers(scope, Shopkeeper::Nurmof),
        "axeShopOffers" => shop_offers(scope, Shopkeeper::Bob),
        "bestAffordableShopTier" => best_affordable_shop_tier(
            scope,
            Offering {
                level: args.get(1),
                tiers: args.get(2),
                offers: args.get(3),
                coins: args.get(4),
                owned: args.get(5),
            },
        ),
        "bestSmithableAxe" => best_smithable_axe(
            scope,
            args.get(1),
            args.get(2),
            args.get(3),
            args.get(4),
            args.get(5),
        ),
        "planBrokenToolRepair" => plan_broken_tool_repair(scope, args.get(1)),
        "planPickaxeAcquire" => plan_with(scope, args.get(1), args.get(2), Gear::Pickaxe),
        "planAxeAcquire" => plan_with(scope, args.get(1), args.get(2), Gear::Axe),
        "planGatherToolAcquire" => {
            plan_gather_tool_acquire(scope, args.get(1), args.get(2), args.get(3))
        }
        "coinsToWithdraw" => coins_to_withdraw(scope, args.get(1), args.get(2)),
        "canFundPlan" => can_fund_plan(scope, args.get(1), args.get(2), args.get(3)),
        "acquireKeepNames" => acquire_keep_names(scope, args.get(1), args.get(2)),
        _ => Err(cb::not_impl(scope, "ToolAcquire")),
    }
}

fn shared<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Shared> {
    match scope.get_slot::<Shared>().cloned() {
        Some(shared) => Ok(shared),
        None => Err(cb::not_impl(scope, "ToolAcquire state")),
    }
}

fn null<'s>(scope: &mut v8::PinScope<'s, '_>) -> Value<'s> {
    v8::null(scope).into()
}

fn boolean<'s>(scope: &mut v8::PinScope<'s, '_>, value: bool) -> Value<'s> {
    v8::Boolean::new(scope, value).into()
}

fn int<'s>(scope: &mut v8::PinScope<'s, '_>, value: i32) -> Value<'s> {
    v8::Integer::new(scope, value).into()
}

fn array<'s>(scope: &mut v8::PinScope<'s, '_>, items: &[Value<'s>]) -> Value<'s> {
    v8::Array::new_with_elements(scope, items).into()
}

fn strings<'s>(scope: &mut v8::PinScope<'s, '_>, items: &[&str]) -> Value<'s> {
    let items: Vec<Value<'s>> = items.iter().map(|item| cb::string(scope, item)).collect();
    array(scope, &items)
}

fn is_string<'s>(scope: &mut v8::PinScope<'s, '_>, value: Value<'s>, expected: &str) -> bool {
    value.is_string() && value.to_rust_string_lossy(scope) == expected
}

/// `value.toLowerCase()` as text; a value without the method earns the engine's `TypeError`.
fn lowercase<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: Value<'s>,
    label: &str,
) -> JsResult<'s, String> {
    let lowered = cb::call_method(scope, value, "toLowerCase", &[], label)?;
    cb::to_string(scope, lowered)
}

fn remember_tile<'s>(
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
fn tile_value<'s>(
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
fn cached<'s>(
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
fn vendor_value<'s>(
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
fn anvil_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shared: &Shared,
    slot: usize,
    at: WorldTile,
) -> JsResult<'s, Value<'s>> {
    cached(scope, shared, slot, |scope| tile_value(scope, shared, at))
}

/// `{ [name]: value, ... }` in table order.
fn table_object<'s, T>(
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
fn tables<'s>(scope: &mut v8::PinScope<'s, '_>, tile_class: Value<'s>) -> JsResult<'s, Value<'s>> {
    let shared = shared(scope)?;
    remember_tile(scope, &shared, tile_class)?;
    let options = strings(scope, &acquire::TOOL_ACQUIRE_OPTIONS);
    let setting_options = strings(scope, &acquire::TOOL_ACQUIRE_OPTIONS);
    let setting = {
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
        )?
    };
    let forgetful = {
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
        )?
    };
    let bob = vendor_value(scope, &shared, Shopkeeper::Bob)?;
    let nurmof = vendor_value(scope, &shared, Shopkeeper::Nurmof)?;
    let anvil_stand = anvil_tile(
        scope,
        &shared,
        SLOT_ANVIL_STAND,
        acquire::VARROCK_ANVIL_STAND,
    )?;
    let anvil_bank = anvil_tile(scope, &shared, SLOT_ANVIL_BANK, acquire::VARROCK_ANVIL_BANK)?;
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
    let coins = cb::string(scope, acquire::COINS);
    let broken_axe = cb::string(scope, acquire::BROKEN_AXE);
    let odds = int(scope, acquire::FORGETFUL_BANK_ODDS);
    cb::object(
        scope,
        &[
            ("COINS", coins),
            ("BROKEN_AXE", broken_axe),
            ("TOOL_ACQUIRE_OPTIONS", options),
            ("TOOL_ACQUIRE_SETTING", setting),
            ("FORGETFUL_BANK_ODDS", odds),
            ("FORGETFUL_BANK_SETTING", forgetful),
            ("BOB_VENDOR", bob),
            ("NURMOF_VENDOR", nurmof),
            ("VARROCK_ANVIL_STAND", anvil_stand),
            ("VARROCK_ANVIL_BANK", anvil_bank),
            ("PICKAXE_SHOP_COSTS", pickaxe_costs),
            ("AXE_SHOP_COSTS", axe_costs),
            ("AXE_SMITH_LEVEL", smith_levels),
            ("AXE_BAR_FOR", bars),
        ],
    )
}

/// Frozen `parseToolAcquireMode(raw)` (`ToolAcquire.ts:20-32`): `true` is on, `false` / `null` / `undefined` are
/// off, anything else is `String(raw).trim().toLowerCase()` against the accepted words.
fn parse_mode<'s>(scope: &mut v8::PinScope<'s, '_>, raw: Value<'s>) -> JsResult<'s, Value<'s>> {
    let on = if raw.is_true() {
        true
    } else if raw.is_false() || raw.is_null_or_undefined() {
        false
    } else {
        let global = scope.get_current_context().global(scope);
        let string = cb::get(scope, global.into(), "String")?;
        let nothing: Value<'s> = v8::undefined(scope).into();
        let text = cb::call(scope, string, nothing, &[raw], "String")?;
        let trimmed = cb::call_method(scope, text, "trim", &[], "String(raw).trim")?;
        let lowered = lowercase(scope, trimmed, "String(raw).trim().toLowerCase")?;
        acquire::tool_acquire_text_is_on(&lowered)
    };
    Ok(cb::string(scope, if on { "on" } else { "off" }))
}

/// Frozen `bestOwnedTier(level, tiers, count)`: `bestFromTiers`' loop with `count(t.name) > 0` as availability.
fn best_owned_tier<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    level: Value<'s>,
    tiers: Value<'s>,
    count: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let count = Callback::plain(scope, count, "count");
    let hit = best_from_tiers_with(scope, level, tiers, TierAvailability::Positive(count))?;
    Ok(hit.unwrap_or_else(|| null(scope)))
}

/// Frozen `pickaxeShopOffers()` / `axeShopOffers()`: a fresh `{ name, cost, vendor }` per price row.
fn shop_offers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    keeper: Shopkeeper,
) -> JsResult<'s, Value<'s>> {
    let shared = shared(scope)?;
    let rows: &[acquire::Offer] = match keeper {
        Shopkeeper::Nurmof => &acquire::PICKAXE_SHOP_COSTS,
        Shopkeeper::Bob => &acquire::AXE_SHOP_COSTS,
    };
    let mut offers = Vec::with_capacity(rows.len());
    for (name, cost) in rows {
        let name = cb::string(scope, name);
        let cost = int(scope, *cost);
        let vendor = vendor_value(scope, &shared, keeper)?;
        offers.push(cb::object(
            scope,
            &[("name", name), ("cost", cost), ("vendor", vendor)],
        )?);
    }
    Ok(array(scope, &offers))
}

/// The arguments of the frozen `bestAffordableShopTier(level, tiers, offers, coins, owned)`.
#[derive(Clone, Copy)]
struct Offering<'s> {
    level: Value<'s>,
    tiers: Value<'s>,
    offers: Value<'s>,
    coins: Value<'s>,
    owned: Value<'s>,
}

/// An array method the frozen code calls on the caller's array; anything without it earns the engine's `TypeError`.
fn array_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: Value<'s>,
    method: &str,
    label: &str,
) -> JsResult<'s, ()> {
    let function = cb::get(scope, array, method)?;
    if function.is_function() {
        Ok(())
    } else {
        Err(cb::type_error(scope, &format!("{label} is not a function")))
    }
}

/// Frozen `tierRank(tiers, name)` (`ToolAcquire.ts:200-203`): the index `tiers.findIndex(t => t.name.toLowerCase()
/// === name.toLowerCase())` finds, else `Infinity`.
fn tier_rank<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tiers: Value<'s>,
    name: Value<'s>,
) -> JsResult<'s, f64> {
    array_method(scope, tiers, "findIndex", "tiers.findIndex")?;
    let length = cb::array_length(scope, tiers)?;
    let poll = Poll::default();
    for index in 0..length {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = tier_rank_step(scope, &poll, tiers, index, name);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            return Ok(f64::from(index));
        }
    }
    Ok(f64::INFINITY)
}

fn tier_rank_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    poll: &Poll,
    tiers: Value<'s>,
    index: u32,
    name: Value<'s>,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    let tier = cb::get_index(scope, tiers, index)?;
    let tier_name = cb::get(scope, tier, "name")?;
    let have = lowercase(scope, tier_name, "t.name.toLowerCase")?;
    let want = lowercase(scope, name, "name.toLowerCase")?;
    Ok(if have == want {
        Flow::Break(None)
    } else {
        Flow::Continue(None)
    })
}

/// `offers.find(o => o.name.toLowerCase() === t.name.toLowerCase())`.
fn find_offer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    offers: Value<'s>,
    tier: Value<'s>,
) -> JsResult<'s, Option<Value<'s>>> {
    array_method(scope, offers, "find", "offers.find")?;
    let length = cb::array_length(scope, offers)?;
    let poll = Poll::default();
    for index in 0..length {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = find_offer_step(scope, &poll, offers, index, tier);
        if let Flow::Break(found) = cb::iteration(scope, flow)? {
            return Ok(found);
        }
    }
    Ok(None)
}

fn find_offer_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    poll: &Poll,
    offers: Value<'s>,
    index: u32,
    tier: Value<'s>,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    let offer = cb::get_index(scope, offers, index)?;
    let offer_name = cb::get(scope, offer, "name")?;
    let have = lowercase(scope, offer_name, "o.name.toLowerCase")?;
    let tier_name = cb::get(scope, tier, "name")?;
    let want = lowercase(scope, tier_name, "t.name.toLowerCase")?;
    Ok(if have == want {
        Flow::Break(Some(offer))
    } else {
        Flow::Continue(None)
    })
}

/// Frozen `bestAffordableShopTier` (`ToolAcquire.ts:235-265`) over the caller's tier and offer arrays.
fn best_affordable_shop_tier<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    call: Offering<'s>,
) -> JsResult<'s, Value<'s>> {
    let owned_rank = if cb::truthy(scope, call.owned) {
        tier_rank(scope, call.tiers, call.owned)?
    } else {
        f64::INFINITY
    };
    let tiers = ForOf::open(scope, call.tiers, "tiers")?;
    let mut best: Option<Value<'s>> = None;
    let mut best_rank = f64::INFINITY;
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let mut rank = f64::INFINITY;
        let flow = affordable_iteration(scope, &tiers, call, owned_rank, best_rank, &mut rank);
        match cb::iteration(scope, flow)? {
            Flow::Break(_) => break,
            Flow::Continue(Some(offer)) => {
                best = Some(offer);
                best_rank = rank;
            }
            Flow::Continue(None) => {}
        }
    }
    Ok(best.unwrap_or_else(|| null(scope)))
}

fn affordable_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tiers: &ForOf<'s>,
    call: Offering<'s>,
    owned_rank: f64,
    best_rank: f64,
    rank_out: &mut f64,
) -> JsResult<'s, Flow<'s>> {
    let Some(tier) = tiers.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let body = affordable_tier(scope, tier, call, owned_rank, best_rank);
    match tiers.body(scope, body)? {
        Some((offer, rank)) => {
            *rank_out = rank;
            Ok(Flow::Continue(Some(offer)))
        }
        None => Ok(Flow::Continue(None)),
    }
}

/// One tier of the frozen loop: the offer and its rank when it beats the best so far.
fn affordable_tier<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tier: Value<'s>,
    call: Offering<'s>,
    owned_rank: f64,
    best_rank: f64,
) -> JsResult<'s, Option<(Value<'s>, f64)>> {
    let need = cb::get(scope, tier, "level")?;
    if cb::lt(scope, call.level, need)? {
        return Ok(None);
    }
    let name = cb::get(scope, tier, "name")?;
    let rank = tier_rank(scope, call.tiers, name)?;
    if rank >= owned_rank {
        return Ok(None);
    }
    let Some(offer) = find_offer(scope, call.offers, tier)? else {
        return Ok(None);
    };
    if !cb::truthy(scope, offer) {
        return Ok(None);
    }
    let cost = cb::get(scope, offer, "cost")?;
    if cb::gt(scope, cost, call.coins)? {
        return Ok(None);
    }
    Ok((rank < best_rank).then_some((offer, rank)))
}

/// Frozen `bestSmithableAxe(woodcuttingLevel, smithingLevel, owned, barCount, hasHammer)`.
fn best_smithable_axe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    woodcutting: Value<'s>,
    smithing: Value<'s>,
    owned: Value<'s>,
    bar_count: Value<'s>,
    has_hammer: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    if !cb::truthy(scope, has_hammer) {
        return Ok(null(scope));
    }
    let owned_lowered = if cb::truthy(scope, owned) {
        Some(lowercase(scope, owned, "name.toLowerCase")?)
    } else {
        None
    };
    let woodcutting = cb::number(scope, woodcutting)?;
    let smithing = cb::number(scope, smithing)?;
    let bar_count = Callback::plain(scope, bar_count, "barCount");
    let hit = acquire::best_smithable_axe(
        woodcutting,
        smithing,
        owned_lowered.as_deref(),
        true,
        |bar| {
            let bar = cb::string(scope, bar);
            let count = bar_count.call(scope, &[bar])?;
            cb::number(scope, count)
        },
    )?;
    let Some(hit) = hit else {
        return Ok(null(scope));
    };
    let name = cb::string(scope, hit.name);
    let bar = cb::string(scope, hit.bar);
    let level = int(scope, hit.smith_level);
    cb::object(
        scope,
        &[("name", name), ("bar", bar), ("smithLevel", level)],
    )
}

/// Frozen `planBrokenToolRepair(heldOrWorn)`.
fn plan_broken_tool_repair<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    held_or_worn: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let held_or_worn = Callback::plain(scope, held_or_worn, "heldOrWorn");
    let repair = acquire::broken_tool_repair(|name| {
        let name = cb::string(scope, name);
        held_or_worn.truthy(scope, &[name])
    })?;
    match repair {
        Some(repair) => plan_value(scope, &Plan::Repair(repair)),
        None => Ok(null(scope)),
    }
}

/// The caller's `AcquireWorld` and `opts`, read as the frozen planners read them: `w.skillLevel(skill)`,
/// `w.heldCount(name)`, `w.invCount(name)`, `w.bankCount(name)` are method calls and `opts.upgrade` a property read.
struct V8World<'a, 's, 'i> {
    scope: &'a mut v8::PinScope<'s, 'i>,
    world: Value<'s>,
    opts: Value<'s>,
}

impl<'s> V8World<'_, 's, '_> {
    fn count(&mut self, method: &str, label: &str, name: &str) -> JsResult<'s, f64> {
        let name = cb::string(self.scope, name);
        let count = cb::call_method(self.scope, self.world, method, &[name], label)?;
        cb::number(self.scope, count)
    }
}

impl<'s> World for V8World<'_, 's, '_> {
    type Error = Throw<'s>;

    fn skill_level(&mut self, skill: &'static str) -> JsResult<'s, f64> {
        self.count("skillLevel", "w.skillLevel", skill)
    }

    fn held_count(&mut self, name: &str) -> JsResult<'s, f64> {
        self.count("heldCount", "w.heldCount", name)
    }

    fn inv_count(&mut self, name: &str) -> JsResult<'s, f64> {
        self.count("invCount", "w.invCount", name)
    }

    fn bank_count(&mut self, name: &str) -> JsResult<'s, f64> {
        self.count("bankCount", "w.bankCount", name)
    }

    fn upgrade(&mut self) -> JsResult<'s, bool> {
        let upgrade = cb::get(self.scope, self.opts, "upgrade")?;
        Ok(cb::truthy(self.scope, upgrade))
    }
}

/// `planPickaxeAcquire` / `planAxeAcquire` over the caller's world, the plan as the frozen object (or `null`).
fn plan_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    world: Value<'s>,
    opts: Value<'s>,
    gear: Gear,
) -> JsResult<'s, Value<'s>> {
    let plan = {
        let mut host = V8World {
            scope: &mut *scope,
            world,
            opts,
        };
        match gear {
            Gear::Pickaxe => acquire::plan_pickaxe_acquire(&mut host)?,
            Gear::Axe => acquire::plan_axe_acquire(&mut host)?,
        }
    };
    match plan {
        Some(plan) => plan_value(scope, &plan),
        None => Ok(null(scope)),
    }
}

/// Frozen `planGatherToolAcquire(reqs, w, opts)` (`ToolAcquire.ts:567-595`).
fn plan_gather_tool_acquire<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: Value<'s>,
    world: Value<'s>,
    opts: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let repair = {
        let mut host = V8World {
            scope: &mut *scope,
            world,
            opts,
        };
        acquire::world_repair(&mut host)?
    };
    if let Some(repair) = repair {
        return plan_value(scope, &Plan::Repair(repair));
    }
    let reqs = ForOf::open(scope, reqs, "reqs")?;
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = gather_iteration(scope, &reqs, world, opts);
        match cb::iteration(scope, flow)? {
            Flow::Break(Some(plan)) => return Ok(plan),
            Flow::Break(None) => break,
            Flow::Continue(_) => {}
        }
    }
    Ok(null(scope))
}

fn gather_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: &ForOf<'s>,
    world: Value<'s>,
    opts: Value<'s>,
) -> JsResult<'s, Flow<'s>> {
    let Some(req) = reqs.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let body = gather_row(scope, req, world, opts);
    match reqs.body(scope, body)? {
        Some(plan) => {
            reqs.close(scope)?;
            Ok(Flow::Break(Some(plan)))
        }
        None => Ok(Flow::Continue(None)),
    }
}

/// One `ToolReq`: only tiered mining and woodcutting rows plan; the first plan ends the loop.
fn gather_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: Value<'s>,
    world: Value<'s>,
    opts: Value<'s>,
) -> JsResult<'s, Option<Value<'s>>> {
    let kind = cb::get(scope, req, "kind")?;
    if !is_string(scope, kind, "tiered") {
        return Ok(None);
    }
    let skill = cb::get(scope, req, "skill")?;
    if is_string(scope, skill, "mining") {
        let plan = plan_with(scope, world, opts, Gear::Pickaxe)?;
        if !plan.is_null() {
            return Ok(Some(plan));
        }
    }
    let skill = cb::get(scope, req, "skill")?;
    if is_string(scope, skill, "woodcutting") {
        let plan = plan_with(scope, world, opts, Gear::Axe)?;
        if !plan.is_null() {
            return Ok(Some(plan));
        }
    }
    Ok(None)
}

/// A plan as the frozen object literal (`kind`-specific own keys in order, shared vendors by identity).
fn plan_value<'s>(scope: &mut v8::PinScope<'s, '_>, plan: &Plan) -> JsResult<'s, Value<'s>> {
    let shared = shared(scope)?;
    match plan {
        Plan::Repair(repair) => {
            let kind = cb::string(scope, "repair");
            let broken = cb::string(scope, repair.broken_name);
            let label = cb::string(scope, repair.gear.label());
            let vendor = vendor_value(scope, &shared, repair.vendor)?;
            let prefer = strings(scope, &acquire::REPAIR_PREFER);
            cb::object(
                scope,
                &[
                    ("kind", kind),
                    ("brokenName", broken),
                    ("label", label),
                    ("vendor", vendor),
                    ("prefer", prefer),
                ],
            )
        }
        Plan::Buy {
            name,
            cost,
            vendor,
            reason,
        } => {
            let kind = cb::string(scope, "buy");
            let name = cb::string(scope, name);
            let cost = int(scope, *cost);
            let qty = int(scope, 1);
            let vendor = vendor_value(scope, &shared, *vendor)?;
            let equip = boolean(scope, true);
            let reason = cb::string(scope, reason);
            cb::object(
                scope,
                &[
                    ("kind", kind),
                    ("name", name),
                    ("cost", cost),
                    ("qty", qty),
                    ("vendor", vendor),
                    ("equip", equip),
                    ("reason", reason),
                ],
            )
        }
        Plan::Smith {
            name,
            bar,
            smith_level,
            reason,
        } => {
            let kind = cb::string(scope, "smith");
            let name = cb::string(scope, name);
            let bar = cb::string(scope, bar);
            let level = int(scope, *smith_level);
            let bank = anvil_tile(scope, &shared, SLOT_ANVIL_BANK, acquire::VARROCK_ANVIL_BANK)?;
            let stand = anvil_tile(
                scope,
                &shared,
                SLOT_ANVIL_STAND,
                acquire::VARROCK_ANVIL_STAND,
            )?;
            let equip = boolean(scope, true);
            let reason = cb::string(scope, reason);
            cb::object(
                scope,
                &[
                    ("kind", kind),
                    ("name", name),
                    ("bar", bar),
                    ("smithLevel", level),
                    ("vendorBank", bank),
                    ("anvilStand", stand),
                    ("equip", equip),
                    ("reason", reason),
                ],
            )
        }
    }
}

/// Frozen `coinsToWithdraw(need, invCoins)`: `Math.max(0, need - invCoins)`.
fn coins_to_withdraw<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    need: Value<'s>,
    inv_coins: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let short = cb::sub(scope, need, inv_coins)?;
    let short = cb::number(scope, short)?;
    Ok(cb::num(scope, js_max(0.0, short)))
}

/// Frozen `canFundPlan(plan, invCoins, bankCoins)`: repairs and smiths are free, a buy needs the list price.
fn can_fund_plan<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    plan: Value<'s>,
    inv_coins: Value<'s>,
    bank_coins: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    for free in ["repair", "smith"] {
        let kind = cb::get(scope, plan, "kind")?;
        if is_string(scope, kind, free) {
            return Ok(boolean(scope, true));
        }
    }
    let total = cb::add(scope, inv_coins, bank_coins)?;
    let cost = cb::get(scope, plan, "cost")?;
    let funded = cb::ge(scope, total, cost)?;
    Ok(boolean(scope, funded))
}

/// JS `SameValueZero`, the equality `Set` dedupes by.
fn same_value_zero(a: Value, b: Value) -> bool {
    let nan = |value: Value| {
        v8::Local::<v8::Number>::try_from(value).is_ok_and(|number| number.value().is_nan())
    };
    a.strict_equals(b) || (nan(a) && nan(b))
}

/// `keep.add(value)` on an insertion-ordered list.
fn keep_add<'s>(keep: &mut Vec<Value<'s>>, value: Value<'s>) {
    if !keep.iter().any(|have| same_value_zero(*have, value)) {
        keep.push(value);
    }
}

/// Frozen `acquireKeepNames(plan, extra = [])`: `[...new Set([COINS, ...extra, ...plan materials])]`.
fn acquire_keep_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    plan: Value<'s>,
    extra: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let mut keep = vec![cb::string(scope, acquire::COINS)];
    let rows = ForOf::open(scope, extra, "extra")?;
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = keep_extra_iteration(scope, &rows);
        match cb::iteration(scope, flow)? {
            Flow::Break(_) => break,
            Flow::Continue(Some(name)) => keep_add(&mut keep, name),
            Flow::Continue(None) => {}
        }
    }
    let kind = cb::get(scope, plan, "kind")?;
    if is_string(scope, kind, "repair") {
        let broken = cb::get(scope, plan, "brokenName")?;
        keep_add(&mut keep, broken);
    }
    let kind = cb::get(scope, plan, "kind")?;
    if is_string(scope, kind, "smith") {
        let bar = cb::get(scope, plan, "bar")?;
        keep_add(&mut keep, bar);
        keep_add(&mut keep, cb::string(scope, acquire::HAMMER));
    }
    Ok(array(scope, &keep))
}

fn keep_extra_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &ForOf<'s>,
) -> JsResult<'s, Flow<'s>> {
    Ok(match rows.step(scope)? {
        Some(name) => Flow::Continue(Some(name)),
        None => Flow::Break(None),
    })
}
