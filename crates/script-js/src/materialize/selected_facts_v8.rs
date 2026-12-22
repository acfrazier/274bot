//! Typed local marshalling for selected compatibility facts.
//! This is isolate-local calculation, not an isolate-to-host transport.

use super::callback_v8 as cb;
use crate::js_engine::{CallArgs, JsResult, Obj, RootVal, Scope, Throw, Val};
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

pub(crate) fn install(
    runtime: &mut Runtime,
    loc_projection_interest: Arc<AtomicBool>,
) -> Result<(), String> {
    if !runtime.set_slot(Rc::new(loc_projection_interest)) {
        return Err("loc projection interest already installed".to_string());
    }
    let object_cache = Rc::new(SelectedFactsObjectCache {
        obj_records: RefCell::new(None),
    });
    if !runtime.set_slot(object_cache) {
        return Err("selected facts object shape cache already installed".to_string());
    }
    cb::install(runtime, "__rs2b0t_selected_facts", selected_facts_callback)
}

fn selected_facts_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let op = js_to_string(scope, &args.get(scope, 0))?;
    if let Some(value) = item_facts(scope, &args, &op)? {
        return Ok(value);
    }
    if let Some(value) = object_and_client_facts(scope, &args, &op)? {
        return Ok(value);
    }
    if let Some(value) = cow_facts(scope, &args, &op)? {
        return Ok(value);
    }
    if let Some(value) = thieving_facts(scope, &args, &op)? {
        return Ok(value);
    }
    if let Some(value) = anchor_and_rock_facts(scope, &args, &op)? {
        return Ok(value);
    }
    Err(fail(
        scope,
        &format!("unsupported selected facts operation: {op}"),
    ))
}

/// The item database, food, ranged, certificate and casket facts.
fn item_facts<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    op: &str,
) -> JsResult<'js, Option<Val<'js>>> {
    Ok(Some(match op {
        "item-db" => item_db(scope)?,
        "fixed-food-heals" => fixed_food_heals(scope)?,
        "food-forms" => food_forms(scope, &args.get(scope, 1))?,
        "range-loadout" => range_loadout(scope, &args.get(scope, 1), &args.get(scope, 2))?,
        "ranged-item" => ranged_item(
            scope,
            &args.get(scope, 1),
            &args.get(scope, 2),
            &args.get(scope, 3),
            &args.get(scope, 4),
        )?,
        "cert-maps" => cert_maps(scope)?,
        "cert-link" => cert_link(scope, &args.get(scope, 1), &args.get(scope, 2))?,
        "random-event-casket" => random_event_casket(scope)?,
        "autocast-component" => autocast_component(scope, &args.get(scope, 1))?,
        _ => return Ok(None),
    }))
}

/// The tradeable, name, object-record, world-number and client-adapter facts.
fn object_and_client_facts<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    op: &str,
) -> JsResult<'js, Option<Val<'js>>> {
    Ok(Some(match op {
        "item-tradeable" => item_tradeable(scope, &args.get(scope, 1))?,
        "item-name" => item_name(scope, &args.get(scope, 1), &args.get(scope, 2))?,
        "worth-stocking" => worth_stocking(scope, &args.get(scope, 1))?,
        "obj-records" => obj_records(scope)?,
        "obj-catalog" => obj_catalog(scope)?,
        "obj-resolve-by-name" => obj_resolve_by_name(
            scope,
            &args.get(scope, 1),
            &args.get(scope, 2),
            &args.get(scope, 3),
        )?,
        "world-number" => world_number(
            scope,
            &args.get(scope, 1),
            &args.get(scope, 2),
            &args.get(scope, 3),
        )?,
        "quest-statuses" => client_adapter_v8::posted_quest_rows(scope)?,
        "client-adapter-action" => client_adapter_v8::action(
            scope,
            &args.get(scope, 1),
            [
                args.get(scope, 2),
                args.get(scope, 3),
                args.get(scope, 4),
                args.get(scope, 5),
                args.get(scope, 6),
            ],
        )?,
        _ => return Ok(None),
    }))
}

/// The cow location facts.
fn cow_facts<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    op: &str,
) -> JsResult<'js, Option<Val<'js>>> {
    Ok(Some(match op {
        "cow-locations" => cow_locations(scope, &args.get(scope, 1))?,
        "cow-resolve" => cow_resolve(
            scope,
            &args.get(scope, 1),
            &args.get(scope, 2),
            &args.get(scope, 3),
        )?,
        "cow-nearest" => cow_nearest(scope, &args.get(scope, 1), &args.get(scope, 2))?,
        "cow-loot-tile" => cow_loot_tile(
            scope,
            &args.get(scope, 1),
            &args.get(scope, 2),
            &args.get(scope, 3),
        )?,
        "cow-needs-toll" => cow_needs_toll(scope, &args.get(scope, 1), &args.get(scope, 2))?,
        "cow-bank-destination" => cow_bank_destination(
            scope,
            &args.get(scope, 1),
            &args.get(scope, 2),
            &args.get(scope, 3),
        )?,
        "cow-bootstrap-toll" => cow_bootstrap_toll(
            scope,
            &args.get(scope, 1),
            &args.get(scope, 2),
            &args.get(scope, 3),
            &args.get(scope, 4),
        )?,
        _ => return Ok(None),
    }))
}

/// The thieving-spot facts.
fn thieving_facts<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    op: &str,
) -> JsResult<'js, Option<Val<'js>>> {
    Ok(Some(match op {
        "pickpocket-spot" => pickpocket_spot(scope, &args.get(scope, 1))?,
        "required-thieving" => required_thieving(scope, &args.get(scope, 1))?,
        _ => return Ok(None),
    }))
}

/// The anchor walk, thieving readiness, rock and client-adapter reader facts.
fn anchor_and_rock_facts<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    op: &str,
) -> JsResult<'js, Option<Val<'js>>> {
    Ok(Some(match op {
        "hostile-attacker-names" => hostile_attacker_names(scope)?,
        "anchor-walk-home" => {
            anchor_predicate(scope, &args.get(scope, 1), &args.get(scope, 2), false)?
        }
        "anchor-soft-home" => {
            anchor_predicate(scope, &args.get(scope, 1), &args.get(scope, 2), true)?
        }
        "thieving-ready" => thieving_ready(scope, &args.get(scope, 1), &args.get(scope, 2))?,
        "gas-rock-ids" => gas_rock_ids(scope)?,
        "mining-rock-data" => mining_rock_data(scope)?,
        "rock-tier-by-id" => selected_rock_tier_by_id(scope, &args.get(scope, 1))?,
        "resolve-rock-ids" => selected_resolve_rock_ids(scope, &args.get(scope, 1))?,
        "client-adapter-reader" => client_adapter_v8::read(
            scope,
            &args.get(scope, 1),
            [
                args.get(scope, 2),
                args.get(scope, 3),
                args.get(scope, 4),
                args.get(scope, 5),
                args.get(scope, 6),
            ],
        )?,
        _ => return Ok(None),
    }))
}

fn anchor_predicate<'js>(
    scope: &Scope<'js>,
    distance: &Val<'js>,
    threshold: &Val<'js>,
    soft_home: bool,
) -> JsResult<'js, Val<'js>> {
    let distance = finite_number(distance);
    let threshold = finite_number(threshold);
    let allowed = if soft_home {
        script::native::walk::should_soft_home_from_gather_miss(distance, threshold)
    } else {
        script::native::walk::should_walk_home_to_gather_anchor(distance, threshold)
    };
    Ok(scope.bool(allowed))
}
