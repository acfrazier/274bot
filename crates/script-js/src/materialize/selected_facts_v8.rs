//! Typed local V8 marshalling for selected compatibility facts.
//! This is isolate-local calculation, not an isolate-to-host transport.

use crate::materialize::js_values::set_key;
use crate::runtime::v8_runtime::Runtime;
use crate::scene::selected_data;
use api::snapshot::WorldTile;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
pub(crate) mod client_adapter_v8;
mod cow;
mod items;
mod objects;
mod thieving;
mod values;
use self::cow::*;
use self::items::*;
use self::objects::*;
use self::thieving::*;
use self::values::*;

const PENDING: &str = "__pending__";

const OBJ_CATALOG_FIELDS: &[&str] = &["byId", "items", "aliases"];

const OBJ_RECORD_FIELDS: &[&str] = &[
    "id",
    "name",
    "cost",
    "stackable",
    "members",
    "equippable",
    "certlink",
    "certtemplate",
    "stackVariant",
];

const OBJ_ALIAS_FIELDS: &[&str] = &["words", "label"];

pub(crate) fn install(
    runtime: &mut Runtime,
    loc_projection_interest: Arc<AtomicBool>,
) -> Result<(), String> {
    if !runtime.set_slot(Rc::new(loc_projection_interest)) {
        return Err("loc projection interest already installed".to_string());
    }
    let object_shapes = {
        crate::runtime::v8_runtime::scope!(scope, runtime);
        Rc::new(SelectedFactsObjectShapes {
            catalog: object_template(scope, OBJ_CATALOG_FIELDS)?,
            record: object_template(scope, OBJ_RECORD_FIELDS)?,
            alias: object_template(scope, OBJ_ALIAS_FIELDS)?,
            obj_records: RefCell::new(None),
        })
    };
    if !runtime.set_slot(object_shapes) {
        return Err("selected facts object shape cache already installed".to_string());
    }
    client_adapter_v8::install(runtime)?;
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    let name = v8::String::new(scope, "__rs2b0t_selected_facts")
        .ok_or_else(|| "selected facts name".to_string())?;
    let func = v8::Function::new(scope, selected_facts_callback)
        .ok_or_else(|| "selected facts function".to_string())?;
    global
        .set(scope, name.into(), func.into())
        .ok_or_else(|| "selected facts set".to_string())?;
    Ok(())
}

fn selected_facts_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match run_selected_facts(scope, &args) {
        Ok(value) => rv.set(value),
        Err(error) if error == PENDING => {}
        Err(error) => throw_error(scope, &error),
    }
}

fn run_selected_facts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let op = js_to_string(scope, args.get(0))?;
    if let Some(value) = item_facts(scope, args, &op)? {
        return Ok(value);
    }
    if let Some(value) = object_and_client_facts(scope, args, &op)? {
        return Ok(value);
    }
    if let Some(value) = cow_facts(scope, args, &op)? {
        return Ok(value);
    }
    if let Some(value) = thieving_facts(scope, args, &op)? {
        return Ok(value);
    }
    if let Some(value) = anchor_and_rock_facts(scope, args, &op)? {
        return Ok(value);
    }
    Err(format!("unsupported selected facts operation: {op}"))
}

/// The item database, food, ranged, certificate and casket facts.
fn item_facts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    Ok(Some(match op {
        "item-db" => item_db(scope)?,
        "fixed-food-heals" => fixed_food_heals(scope)?,
        "food-forms" => food_forms(scope, args.get(1))?,
        "range-loadout" => range_loadout(scope, args.get(1), args.get(2))?,
        "ranged-item" => ranged_item(scope, args.get(1), args.get(2), args.get(3), args.get(4))?,
        "cert-maps" => cert_maps(scope)?,
        "cert-link" => cert_link(scope, args.get(1), args.get(2))?,
        "random-event-casket" => random_event_casket(scope)?,
        "autocast-component" => autocast_component(scope, args.get(1))?,
        _ => return Ok(None),
    }))
}

/// The tradeable, name, object-record, world-number and client-adapter facts.
fn object_and_client_facts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    Ok(Some(match op {
        "item-tradeable" => item_tradeable(scope, args.get(1))?,
        "item-name" => item_name(scope, args.get(1), args.get(2))?,
        "worth-stocking" => worth_stocking(scope, args.get(1))?,
        "obj-records" => obj_records(scope)?,
        "obj-catalog" => obj_catalog(scope)?,
        "obj-resolve-by-name" => obj_resolve_by_name(scope, args.get(1), args.get(2), args.get(3))?,
        "world-number" => world_number(scope, args.get(1), args.get(2), args.get(3))?,
        "quest-statuses" => client_adapter_v8::posted_quest_rows(scope)?,
        "client-adapter-action" => client_adapter_v8::action(
            scope,
            args.get(1),
            [
                args.get(2),
                args.get(3),
                args.get(4),
                args.get(5),
                args.get(6),
            ],
        )?,
        _ => return Ok(None),
    }))
}

/// The cow location facts.
fn cow_facts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    Ok(Some(match op {
        "cow-locations" => cow_locations(scope, args.get(1))?,
        "cow-resolve" => cow_resolve(scope, args.get(1), args.get(2), args.get(3))?,
        "cow-nearest" => cow_nearest(scope, args.get(1), args.get(2))?,
        "cow-loot-tile" => cow_loot_tile(scope, args.get(1), args.get(2), args.get(3))?,
        "cow-needs-toll" => cow_needs_toll(scope, args.get(1), args.get(2))?,
        "cow-bank-destination" => {
            cow_bank_destination(scope, args.get(1), args.get(2), args.get(3))?
        }
        "cow-bootstrap-toll" => {
            cow_bootstrap_toll(scope, args.get(1), args.get(2), args.get(3), args.get(4))?
        }
        _ => return Ok(None),
    }))
}

/// The thieving-spot facts.
fn thieving_facts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    Ok(Some(match op {
        "pickpocket-spot" => pickpocket_spot(scope, args.get(1))?,
        "required-thieving" => required_thieving(scope, args.get(1))?,
        _ => return Ok(None),
    }))
}

/// The anchor walk, thieving readiness, rock and client-adapter reader facts.
fn anchor_and_rock_facts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    Ok(Some(match op {
        "hostile-attacker-names" => hostile_attacker_names(scope)?,
        "anchor-walk-home" => anchor_predicate(scope, args.get(1), args.get(2), false)?,
        "anchor-soft-home" => anchor_predicate(scope, args.get(1), args.get(2), true)?,
        "thieving-ready" => thieving_ready(scope, args.get(1), args.get(2))?,
        "gas-rock-ids" => gas_rock_ids(scope)?,
        "mining-rock-data" => mining_rock_data(scope)?,
        "rock-tier-by-id" => selected_rock_tier_by_id(scope, args.get(1))?,
        "resolve-rock-ids" => selected_resolve_rock_ids(scope, args.get(1))?,
        "client-adapter-reader" => client_adapter_v8::read(
            scope,
            args.get(1),
            [
                args.get(2),
                args.get(3),
                args.get(4),
                args.get(5),
                args.get(6),
            ],
        )?,
        _ => return Ok(None),
    }))
}

fn anchor_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    distance: v8::Local<'s, v8::Value>,
    threshold: v8::Local<'s, v8::Value>,
    soft_home: bool,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let distance = finite_number(scope, distance);
    let threshold = finite_number(scope, threshold);
    let allowed = if soft_home {
        script::native::walk::should_soft_home_from_gather_miss(distance, threshold)
    } else {
        script::native::walk::should_walk_home_to_gather_anchor(distance, threshold)
    };
    Ok(v8::Boolean::new(scope, allowed).into())
}
