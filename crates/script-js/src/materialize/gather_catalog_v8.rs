//! The gather catalog the rs2b0t script API publishes: the woodcutting, mining and fishing camp tables, the
//! fishing methods and gear vendors, the fish-camp cook surfaces, and the fishing gear calculations.
//!
//! Tables are immutable Rust statics (`api::gather_camps`, `api::fishing_gear`, `api::cook_locations`). An
//! isolate materializes each exported table once, from a cached object shape (an `ObjectTemplate` per own-key
//! list, so every object has fast properties without a JavaScript path warming it), and every later read returns
//! that one object by identity. The calculations are `script::fishing_gear` over caller-owned pieces: the shim
//! makes one native call per member, and this module calls the script's own count functions where the frozen
//! loops would reach them.

use super::callback_v8::{self as cb, JsResult};
use crate::compat::cook_locations as cook_pairing;
use crate::runtime::v8_runtime::Runtime;
use api::cook_locations::{self as cook, CookRole, FishCookSurface};
use api::fishing_gear::{self, FishingShop, FishingVendor};
use api::gather_camps::{self, CampKey, GatherCamp};
use api::selected::FactError;
use api::snapshot::WorldTile;
use script::fishing_gear::{self as gear, BuyPlan, Count, GearHost, Item};
use script::gather_locations::js_max;
use std::{cell::RefCell, collections::HashMap, rc::Rc};
mod buys;
mod camps;
mod cooking;
mod dispatch;
mod host;
mod tables;
mod values;
use self::buys::*;
use self::camps::*;
use self::cooking::*;
use self::dispatch::*;
use self::host::*;
use self::tables::*;
use self::values::*;

// Constant tables, evaluated once per module (the arguments after the op are the `Tile` class).
const WOODCUTTING_TABLE: i32 = 0;

const MINING_TABLE: i32 = 1;

const FISHING_TABLE: i32 = 2;

const SHILO_VENDOR: i32 = 3;

const METHODS_TABLE: i32 = 4;

const GERRANT_VENDOR: i32 = 5;

const HARRY_VENDOR: i32 = 6;

const MINING_LABELS: i32 = 7;

const METHOD_OPTIONS: i32 = 8;

const GEAR_NAMES: i32 = 9;

const WHIRLPOOL_IDS: i32 = 10;

const SHOP_COSTS: i32 = 11;

const GERRANT_ONLY: i32 = 12;

const COOK_SURFACES: i32 = 13;

const THREE_TICK_FLY_GEAR: i32 = 14;

// Members.
const MINING_LABEL: i32 = 20;

const RESOLVE_METHOD: i32 = 21;

const KEEP_NAMES: i32 = 22;

const GEAR_LABEL: i32 = 23;

const HAS_GEAR: i32 = 24;

const MISSING_GEAR: i32 = 25;

const RESTOCK_PLAN: i32 = 26;

const SPOT_MATCHES: i32 = 27;

const SHOP_COST: i32 = 28;

const VENDOR_FOR: i32 = 29;

const IS_BAIT: i32 = 30;

const WITH_BAIT: i32 = 31;

const PLAN_BUYS: i32 = 32;

const PLAN_ACQUIRE: i32 = 33;

const PLANS_COST: i32 = 34;

const SHOP_CART: i32 = 35;

const SHOPABLE_MISSING: i32 = 36;

const COOK_SURFACE_FOR: i32 = 40;

const RESOLVE_COOK: i32 = 41;

const WITH_THREE_TICK_FLY_GEAR: i32 = 42;

const SLOT_WOODCUTTING: usize = 0;

const SLOT_MINING: usize = 1;

const SLOT_FISHING: usize = 2;

const SLOT_COOK_SURFACES: usize = 3;

const SLOT_METHODS: usize = 4;

const SLOT_GERRANT: usize = 5;

const SLOT_HARRY: usize = 6;

const SLOT_SHILO: usize = 7;

const SLOT_THREE_TICK_FLY: usize = 8;

const SLOTS: usize = 9;

/// Per-isolate state: one object template per own-key list, the `Tile` class, and the materialized tables.
/// It holds no per-bot rows beyond the tables themselves; stopping the isolate drops every `Global` on its owning
/// thread.
#[derive(Default)]
struct Catalog {
    shapes: HashMap<Box<[&'static str]>, v8::Global<v8::ObjectTemplate>>,
    tile: Option<v8::Global<v8::Value>>,
    values: [Option<v8::Global<v8::Value>>; SLOTS],
}

type Shared = Rc<RefCell<Catalog>>;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    if !runtime.isolate().set_slot(Shared::default()) {
        return Err("gather catalog cache already installed".into());
    }
    cb::install(runtime, "__rs2b0t_gather_catalog", catalog_callback)
}

fn catalog_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = dispatch(scope, &args);
    cb::finish(scope, rv, result);
}

fn shared<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Shared> {
    match scope.get_slot::<Shared>().cloned() {
        Some(shared) => Ok(shared),
        None => Err(cb::not_impl(scope, "gather catalog")),
    }
}
