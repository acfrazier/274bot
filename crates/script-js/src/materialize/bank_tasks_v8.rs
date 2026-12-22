//! TaskBot `validate` for PeriodicBank and DeathRecovery as one native
//! call each. The shim passes the caller's options object; Rust calls its
//! functions in the frozen order through the one callback path and reads
//! the scene for the rest.
//!
//! - `__rs2b0t_periodic_bank_validate(opts)`: frozen `PeriodicBank.validate`
//!   (`strategy()`, combat, the failure backoff, then `strategy()`,
//!   `countLoot()`, `itemsThreshold()`, `minutesThreshold()` into
//!   `shouldBankNow`). An absent option keeps the shim's default (`'off'`,
//!   0, 15, 10).
//! - `__rs2b0t_death_recovery_validate(instance, opts)`: observe posted chat
//!   for this task instance; call `opts.onDeath()` on a new death; after a
//!   finished run, clear its latch and call `opts.onRecovered()` when the
//!   posted tile is on the anchor's level and within its normalized radius;
//!   answer due.
//! - `__rs2b0t_next_withdraw_chunk(need)`: frozen `nextWithdrawChunk`
//!   ([`crate::bank::ops::next_chunk`]), `null` or `{ kind, count }` /
//!   `{ kind, op }`.
//! - `__rs2b0t_withdraw_op(ops, amount)`: frozen `withdrawOp`
//!   ([`crate::bank::compat::withdraw_op`]), the matching op label or `null`.
//! - `__rs2b0t_bank_snapshot('items')`: the legacy `Bank.items()` projection
//!   (`name`, `count`, `id`, `slot`, `comId`, `ops`, `noted`, `cert`), frozen;
//!   reuse requires both the posted
//!   bank-session and item-snapshot generations.
use super::callback_v8::{self as cb, CallArgs, Callback, JsResult, RootVal, Scope, Val};
use crate::compat::periodic_bank::{
    minutes_since_last_bank, parse_bank_strategy, should_bank_now, suppressed,
};
use crate::runtime::v8_runtime::Runtime;
use script::bank::ops::same_name;
use script::bank::sort::{self as bank_sort, BankCategory};

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BankItemsKey {
    open: bool,
    bank_generation: Option<u64>,
    snapshot_generation: i64,
}

#[derive(Default)]
struct BankItemsCache {
    key: Option<BankItemsKey>,
    items: Option<RootVal>,
}

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let cache = Rc::new(RefCell::new(BankItemsCache::default()));
    if !runtime.set_slot(cache) {
        return Err("Bank item snapshot cache already installed".to_string());
    }
    cb::install(
        runtime,
        "__rs2b0t_periodic_bank_validate",
        periodic_bank_validate,
    )?;
    cb::install(
        runtime,
        "__rs2b0t_death_recovery_validate",
        death_recovery_validate,
    )?;
    cb::install(runtime, "__rs2b0t_next_withdraw_chunk", next_withdraw_chunk)?;
    cb::install(runtime, "__rs2b0t_withdraw_op", withdraw_op)?;
    cb::install(runtime, "__rs2b0t_periodic_bank_rules", periodic_bank_rules)?;
    cb::install(
        runtime,
        "__rs2b0t_bank_sort_category_order",
        bank_sort_category_order,
    )?;
    cb::install(
        runtime,
        "__rs2b0t_bank_sort_category_of",
        bank_sort_category_of,
    )?;
    cb::install(
        runtime,
        "__rs2b0t_bank_sort_is_unmatched",
        bank_sort_is_unmatched,
    )?;
    cb::install(runtime, "__rs2b0t_bank_snapshot", bank_snapshot)?;
    cb::install(runtime, "__rs2b0t_deposit_matcher", deposit_matcher)?;
    cb::install(runtime, "__rs2b0t_deposit_all_except", deposit_all_except)?;
    cb::install(
        runtime,
        "__rs2b0t_periodic_bank_settings",
        periodic_bank_settings,
    )
}

/// Frozen `withdrawOp(ops, amount)` (`api/bank/bankOps.ts:5-21`): the first
/// posted label matching the amount, `null` when none does, `undefined` for
/// an amount outside the frozen cases (the `switch` falls through).
fn withdraw_op<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let amount = args
        .get(scope, 1)
        .as_rust_string()
        .and_then(|amount| crate::bank::compat::WithdrawAmount::parse(&amount));
    let ops = args.get(scope, 0);
    let Some(list) = ops.as_arr() else {
        return Err(cb::type_error(scope, "ops.filter is not a function"));
    };
    let Some(amount) = amount else {
        return Ok(scope.undefined());
    };
    let index_result = args.get(scope, 2).is_true();
    let poll = cb::Poll::default();
    for index in 0..list.len() {
        poll.check(scope)?;
        let op = list.get(scope, index)?;
        let Some(label) = op.as_rust_string() else {
            continue;
        };
        if crate::bank::compat::withdraw_op([label.as_str()], amount).is_some() {
            return Ok(if index_result {
                cb::num(scope, index as f64 + 1.0)
            } else {
                op
            });
        }
    }
    Ok(if index_result {
        cb::num(scope, -1.0)
    } else {
        scope.null()
    })
}

fn next_withdraw_chunk<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    use script::bank::ops::{next_chunk, Chunk};
    let need = cb::number(scope, &args.get(scope, 0))?;
    match next_chunk(need) {
        None => Ok(scope.null()),
        Some(Chunk::X(count)) => {
            let kind = cb::string(scope, "x");
            let count = cb::num(scope, count);
            cb::object(scope, &[("kind", kind), ("count", count)])
        }
        Some(Chunk::Op(op)) => {
            let kind = cb::string(scope, "op");
            let op = cb::string(scope, op);
            cb::object(scope, &[("kind", kind), ("op", op)])
        }
    }
}

/// `opts[key]()` when it is a function (receiver `opts`), else `None`.
fn call_option<'js>(
    scope: &Scope<'js>,
    opts: &Val<'js>,
    key: &'static str,
) -> JsResult<'js, Option<Val<'js>>> {
    let func = cb::get(scope, opts, key)?;
    if !func.is_function() {
        return Ok(None);
    }
    Callback::method(func, opts.clone(), key)
        .call(scope, &[])
        .map(Some)
}

fn number_option<'js>(
    scope: &Scope<'js>,
    opts: &Val<'js>,
    key: &'static str,
    absent: f64,
) -> JsResult<'js, f64> {
    match call_option(scope, opts, key)? {
        Some(value) => cb::number(scope, &value),
        None => Ok(absent),
    }
}

/// The strategy string, or `None` for a non-string or an absent option.
fn strategy<'js>(scope: &Scope<'js>, opts: &Val<'js>) -> JsResult<'js, Option<String>> {
    Ok(call_option(scope, opts, "strategy")?.and_then(|value| value.as_rust_string()))
}

fn periodic_due<'js>(scope: &Scope<'js>, opts: &Val<'js>) -> JsResult<'js, bool> {
    let first = match call_option(scope, opts, "strategy")? {
        None => return Ok(false),
        Some(value) => value,
    };
    let off = first.as_rust_string().is_some_and(|text| text == "off");
    let in_combat =
        crate::scene::observed::with(|scene| scene.since_login().in_combat().unwrap_or(false));
    if off || in_combat || suppressed() {
        return Ok(false);
    }
    let strategy = parse_bank_strategy(strategy(scope, opts)?.as_deref().unwrap_or("off"));
    let loot = number_option(scope, opts, "countLoot", 0.0)?;
    let minutes = minutes_since_last_bank();
    let items_threshold = number_option(scope, opts, "itemsThreshold", 15.0)?;
    let minutes_threshold = number_option(scope, opts, "minutesThreshold", 10.0)?;
    Ok(should_bank_now(
        strategy,
        loot,
        items_threshold,
        minutes,
        minutes_threshold,
    ))
}

fn periodic_bank_rules<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let rule = args.get(scope, 0).as_rust_string().unwrap_or_default();
    match rule.as_str() {
        "parseBankStrategy" => parse_strategy_label(scope, &args.get(scope, 1)),
        "configuredLootNames" => configured_loot_names(scope, &args.get(scope, 1)),
        _ => Err(cb::type_error(scope, "unknown periodic bank rule")),
    }
}

fn parse_strategy_label<'js>(scope: &Scope<'js>, label: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let label = if cb::truthy(label) {
        cb::to_string(scope, label)?
    } else {
        String::new()
    };
    let strategy = match parse_bank_strategy(&label) {
        crate::compat::periodic_bank::BankStrategy::Off => "off",
        crate::compat::periodic_bank::BankStrategy::Items => "items",
        crate::compat::periodic_bank::BankStrategy::Time => "time",
        crate::compat::periodic_bank::BankStrategy::Either => "either",
    };
    Ok(cb::string(scope, strategy))
}

fn loot_names_selected<'js>(
    scope: &Scope<'js>,
    names: &crate::js_engine::Arr<'js>,
) -> JsResult<'js, Vec<Val<'js>>> {
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    for index in 0..names.len() {
        let name = names.get(scope, index)?;
        let Some(name) = name.as_rust_string() else {
            return Err(cb::type_error(
                scope,
                "configuredLootNames: expected a string",
            ));
        };
        let name = name.trim().to_lowercase();
        if !name.is_empty() && !seen.contains(&name) {
            selected.push(cb::string(scope, &name));
            seen.insert(name);
        }
    }
    if seen.contains("rune platelegs") && !seen.contains("rune plateskirt") {
        selected.push(cb::string(scope, "rune plateskirt"));
    }
    Ok(selected)
}

fn configured_loot_names<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let names = value
        .as_arr()
        .ok_or_else(|| cb::type_error(scope, "configuredLootNames: expected an array"))?;
    let selected = loot_names_selected(scope, &names)?;
    Ok(scope.new_array_from(&selected)?.into_val())
}

fn periodic_bank_validate<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let due = periodic_due(scope, &args.get(scope, 0))?;
    Ok(scope.bool(due))
}

fn death_due<'js>(
    scope: &Scope<'js>,
    instance: &crate::js_engine::Obj<'js>,
    opts: &Val<'js>,
) -> JsResult<'js, bool> {
    use crate::compat::death_recovery as death;
    let observed = death::observe(scope, instance);
    if observed.died {
        call_option(scope, opts, "onDeath")?;
    }
    if let Some(home) = observed.check_from {
        let anchor = cb::get(scope, opts, "anchor")?;
        let radius = cb::get(scope, opts, "radius")?.as_f64();
        let radius = f64::from(death::normalized_radius(radius));
        let level = cb::get(scope, &anchor, "level")?.as_f64();
        let near = if level == Some(f64::from(home.level)) {
            let x = cb::get(scope, &anchor, "x")?;
            let x = cb::number(scope, &x)?;
            if (f64::from(home.x) - x).abs() <= radius {
                let z = cb::get(scope, &anchor, "z")?;
                let z = cb::number(scope, &z)?;
                death::near(home, level, x, z, radius)
            } else {
                false
            }
        } else {
            false
        };
        if near {
            death::recover(scope, instance);
            call_option(scope, opts, "onRecovered")?;
        }
    }
    Ok(death::due(scope, instance))
}

fn death_recovery_validate<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let due = match args.get(scope, 0).as_obj() {
        Some(instance) => death_due(scope, &instance, &args.get(scope, 1))?,
        None => false,
    };
    Ok(scope.bool(due))
}

fn bank_sort_category_order<'js>(
    scope: &mut Scope<'js>,
    _args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let values: [Val<'js>; 19] =
        std::array::from_fn(|index| cb::string(scope, bank_sort::CATEGORY_ORDER[index].as_str()));
    Ok(scope.new_array_from(&values)?.into_val())
}

fn bank_sort_category_of<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let category = bank_sort_rule(scope, &args.get(scope, 0))?.unwrap_or(BankCategory::Junk);
    Ok(cb::string(scope, category.as_str()))
}

fn bank_sort_is_unmatched<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let unmatched = bank_sort_rule(scope, &args.get(scope, 0))?.is_none();
    Ok(scope.bool(unmatched))
}

fn bank_sort_rule<'js>(scope: &Scope<'js>, item: &Val<'js>) -> JsResult<'js, Option<BankCategory>> {
    let name_value = cb::get(scope, item, "name")?;
    let name = if name_value.is_null_or_undefined() {
        String::new()
    } else {
        let lowered = cb::call_method(
            scope,
            &name_value,
            "toLowerCase",
            &[],
            "item.name.toLowerCase",
        )?;
        lowered
            .as_rust_string()
            .ok_or_else(|| cb::type_error(scope, "item.name.toLowerCase did not return a string"))?
    };

    let id = cb::get(scope, item, "id")?
        .as_f64()
        .filter(|id| (0.0..=u32::MAX as f64).contains(id) && id.fract() == 0.0)
        .map(|id| id as u32)
        .unwrap_or(u32::MAX);
    let id = i32::try_from(id).unwrap_or(-1);

    Ok(bank_sort::rule_for_lowercase(id, &name))
}

fn bank_snapshot<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let Some(operation) = args.get(scope, 0).as_rust_string() else {
        return Err(cb::type_error(
            scope,
            "bank snapshot operation must be a string",
        ));
    };
    if operation == "items" {
        return bank_items(scope);
    }
    let name = if operation == "count" {
        let Some(name) = args.get(scope, 1).as_rust_string() else {
            return Err(cb::type_error(scope, "bank count name must be a string"));
        };
        Some(name)
    } else {
        None
    };
    let wanted_id = if operation == "countById" {
        args.get(scope, 1).as_f64().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    };

    crate::scene::observed::with(|scene| {
        bank_answer(scope, scene, &operation, name.as_deref(), wanted_id)
    })
}

fn bank_answer<'js>(
    scope: &Scope<'js>,
    scene: &crate::scene::observed::Scene,
    operation: &str,
    name: Option<&str>,
    wanted_id: f64,
) -> JsResult<'js, Val<'js>> {
    let latest = scene.latest();
    let rows = latest.bank().map_or(&[][..], Vec::as_slice);
    if let Some(answer) = bank_state_answer(scope, &latest, rows.is_empty(), operation) {
        return Ok(answer);
    }
    match operation {
        "count" => {
            let name = name.unwrap_or_default();
            let mut total: f64 = 0.0;
            for row in rows {
                if let Some(actual) = row.name.as_deref() {
                    if same_name(actual, name) {
                        total += f64::from(row.count);
                    }
                }
            }
            Ok(cb::num(scope, total))
        }
        "countById" => {
            if rows.is_empty() {
                return Ok(cb::num(scope, 0.0));
            }
            let mut has_id = false;
            for row in rows {
                has_id |= row.id != 0;
            }
            if !has_id {
                return Err(cb::not_impl(scope, "Bank.countById"));
            }
            let mut total: f64 = 0.0;
            for row in rows {
                if f64::from(row.id) == wanted_id {
                    total += f64::from(row.count);
                }
            }
            Ok(cb::num(scope, total))
        }
        _ => Err(cb::type_error(scope, "unknown bank snapshot query")),
    }
}

/// The open, loaded and snapshot state answers, or `None` for a count query.
fn bank_state_answer<'js>(
    scope: &Scope<'js>,
    latest: &crate::scene::observed::Lens<'_>,
    rows_empty: bool,
    operation: &str,
) -> Option<Val<'js>> {
    Some(match operation {
        "isOpen" => scope.bool(latest.bank_open().unwrap_or(false)),
        "loaded" => scope.bool(!rows_empty),
        "ready" => scope.bool(
            latest.bank_open().unwrap_or(false)
                && (latest.bank_loaded().unwrap_or(false) || !rows_empty),
        ),
        "snapshotReady" => scope.bool(latest.bank_loaded().unwrap_or(false)),
        "snapshotGeneration" => {
            let generation = latest.bank_snapshot_generation().unwrap_or(-1);
            cb::num(scope, generation.max(-1) as f64)
        }
        _ => return None,
    })
}

fn bank_items<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let cache = crate::runtime::v8_runtime::slot::<RefCell<BankItemsCache>>(scope)
        .ok_or_else(|| cb::type_error(scope, "Bank item snapshot cache is not installed"))?;
    crate::scene::observed::with(|scene| {
        let latest = scene.latest();
        let key = BankItemsKey {
            open: latest.bank_open().unwrap_or(false),
            bank_generation: latest.bank_generation(),
            snapshot_generation: latest.bank_snapshot_generation().unwrap_or(-1),
        };
        let cacheable = key.bank_generation.is_some() && key.snapshot_generation >= 0;
        if cacheable {
            let cached = cache.borrow();
            if cached.key == Some(key) {
                if let Some(items) = cached.items.as_ref() {
                    return Ok(items.open(scope));
                }
            }
        }

        let rows = latest.bank().map_or(&[][..], Vec::as_slice);
        let items = materialize_bank_items(scope, rows)?;
        let mut cached = cache.borrow_mut();
        if cacheable {
            cached.key = Some(key);
            cached.items = Some(RootVal::new(scope, items.clone()));
        } else {
            cached.key = None;
            cached.items = None;
        }
        Ok(items)
    })
}

fn materialize_bank_items<'js>(
    scope: &Scope<'js>,
    rows: &[crate::scene::observed::ItemRow],
) -> JsResult<'js, Val<'js>> {
    let items = scope.new_array()?;
    for (index, row) in rows.iter().enumerate() {
        let ops = super::bank_backpack_v8::item_ops(scope, row)?;
        super::bank_backpack_v8::freeze(scope, &ops)?;
        let item = super::bank_backpack_v8::legacy_bank_item(scope, row, &ops)?;
        super::bank_backpack_v8::freeze(scope, &item)?;
        items.set(scope, index, item)?;
    }
    let items = items.into_val();
    super::bank_backpack_v8::freeze(scope, &items)?;
    Ok(items)
}

fn deposit_matcher<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let own = args.get(scope, 0);
    if !own.is_function() {
        return Err(cb::not_impl(scope, "depositMatcher: requires a function"));
    }
    let include_common = scope.bool(cb::truthy(&args.get(scope, 1)));
    let common = args.get(scope, 2);
    let data = cb::object(
        scope,
        &[
            ("own", own),
            ("includeCommon", include_common),
            ("common", common),
        ],
    )?;
    let data = RootVal::new(scope, data);
    Ok(scope
        .new_fn(move |scope, args| deposit_matcher_predicate(scope, &args, &data))?
        .into_val())
}

fn deposit_matcher_predicate<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &RootVal,
) -> JsResult<'js, Val<'js>> {
    let data = data.open(scope);
    let own = cb::get(scope, &data, "own")?;
    let own = Callback::plain(scope, own, "own");
    let name = args.get(scope, 0);
    let own_result = own.call(scope, std::slice::from_ref(&name))?;
    if cb::truthy(&own_result) {
        return Ok(own_result);
    }

    let include_common = cb::get(scope, &data, "includeCommon")?;
    if !cb::truthy(&include_common) {
        return Ok(scope.bool(false));
    }
    let common = cb::get(scope, &data, "common")?;
    Callback::plain(scope, common, "matchesCommonBankLoot").call(scope, &[name, args.get(scope, 1)])
}

fn deposit_all_except<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let keep = args.get(scope, 0);
    let keep = if cb::truthy(&keep) {
        keep
    } else {
        scope.new_array()?.into_val()
    };
    let global = scope.global();
    let array = global.get(scope, "Array")?;
    let from = cb::get(scope, &array, "from")?;
    let array = cb::call(scope, &from, array, &[keep], "Array.from")?;
    let mapper = scope
        .new_fn(|scope, args| lower_string(scope, &args))?
        .into_val();
    let mapped = cb::call_method(scope, &array, "map", &[mapper], "Array.from(...).map")?;
    let set_constructor = global.get(scope, "Set")?;
    let set = cb::construct(scope, &set_constructor, &[mapped], "Set")?;
    let set = RootVal::new(scope, set);
    Ok(scope
        .new_fn(move |scope, args| deposit_all_except_predicate(scope, &args, &set))?
        .into_val())
}

fn lower_string<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let string = scope.global().get(scope, "String")?;
    let value = cb::call(
        scope,
        &string,
        scope.undefined(),
        &[args.get(scope, 0)],
        "String",
    )?;
    cb::call_method(scope, &value, "toLowerCase", &[], "String(...).toLowerCase")
}

fn deposit_all_except_predicate<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    set: &RootVal,
) -> JsResult<'js, Val<'js>> {
    let name = args.get(scope, 0);
    let length = cb::get(scope, &name, "length")?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, length, zero)? {
        return Ok(scope.bool(false));
    }
    let set = set.open(scope);
    let has = cb::get(scope, &set, "has")?;
    let lowered = cb::call_method(scope, &name, "toLowerCase", &[], "name.toLowerCase")?;
    let matched = cb::call(scope, &has, set, &[lowered], "set.has")?;
    Ok(scope.bool(!cb::truthy(&matched)))
}

fn periodic_bank_settings<'js>(
    scope: &mut Scope<'js>,
    _args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    crate::materialize::value_v8::to_v8(scope, &script::bank::PERIODIC_SETTINGS)
        .map_err(|error| cb::type_error(scope, &format!("periodic bank settings: {error}")))
}
