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
//!   (`name`, `count`, `id`, `slot`, `comId`, `ops`, `noted`, `cert`), frozen
//!   from an install-time cached native shape; reuse requires both the posted
//!   bank-session and item-snapshot generations.
use super::callback_v8::{self as cb, Callback, JsResult};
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
    items: Option<v8::Global<v8::Array>>,
}

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let cache = Rc::new(RefCell::new(BankItemsCache::default()));
    if !runtime.isolate().set_slot(cache) {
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
fn withdraw_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = withdraw_result(scope, &args);
    cb::finish(scope, rv, result);
}

fn withdraw_amount(
    scope: &mut v8::PinScope,
    amount: v8::Local<v8::Value>,
) -> Option<script::bank::compat::WithdrawAmount> {
    amount
        .is_string()
        .then(|| amount.to_rust_string_lossy(scope))
        .and_then(|amount| script::bank::compat::WithdrawAmount::parse(&amount))
}

fn withdraw_flow<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: v8::Local<'s, v8::Value>,
    amount: script::bank::compat::WithdrawAmount,
    index: u32,
    index_result: bool,
) -> cb::Flow<'s> {
    use script::bank::compat::withdraw_op;
    if op.is_string() {
        let label = op.to_rust_string_lossy(scope);
        if withdraw_op([label.as_str()], amount).is_some() {
            let value = if index_result {
                cb::num(scope, f64::from(index) + 1.0)
            } else {
                op
            };
            return cb::Flow::Break(Some(value));
        }
    }
    cb::Flow::Continue(None)
}

fn withdraw_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let amount = withdraw_amount(scope, args.get(1));
    let ops = args.get(0);
    let Ok(list) = v8::Local::<v8::Array>::try_from(ops) else {
        return Err(cb::type_error(scope, "ops.filter is not a function"));
    };
    let Some(amount) = amount else {
        return Ok(v8::undefined(scope).into());
    };
    let index_result = args.get(2).is_true();
    let poll = cb::Poll::default();
    for index in 0..list.length() {
        poll.check(scope)?;
        v8::escapable_handle_scope!(let inner, scope);
        let flow = cb::get_index(inner, ops, index)
            .map(|op| withdraw_flow(inner, op, amount, index, index_result));
        if let cb::Flow::Break(Some(value)) = cb::iteration(inner, flow)? {
            return Ok(value);
        }
    }
    Ok(if index_result {
        cb::num(scope, -1.0)
    } else {
        v8::null(scope).into()
    })
}

fn next_withdraw_chunk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    use script::bank::ops::{next_chunk, Chunk};
    let result = cb::number(scope, args.get(0)).and_then(|need| match next_chunk(need) {
        None => Ok(v8::null(scope).into()),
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
    });
    cb::finish(scope, rv, result);
}

/// `opts[key]()` when it is a function (receiver `opts`), else `None`.
fn call_option<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    opts: v8::Local<'s, v8::Value>,
    key: &'static str,
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    let func = cb::get(scope, opts, key)?;
    if !func.is_function() {
        return Ok(None);
    }
    Callback::method(func, opts, key).call(scope, &[]).map(Some)
}

fn number_option<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    opts: v8::Local<'s, v8::Value>,
    key: &'static str,
    absent: f64,
) -> JsResult<'s, f64> {
    match call_option(scope, opts, key)? {
        Some(value) => cb::number(scope, value),
        None => Ok(absent),
    }
}

/// The strategy string, or `None` for a non-string or an absent option.
fn strategy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    opts: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Option<String>> {
    Ok(call_option(scope, opts, "strategy")?
        .filter(|value| value.is_string())
        .map(|value| value.to_rust_string_lossy(scope)))
}

fn periodic_due<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    opts: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    // The shim's absent strategy is 'off'.
    let first = match call_option(scope, opts, "strategy")? {
        None => return Ok(false),
        Some(value) => value,
    };
    let off = first.is_string() && first.to_rust_string_lossy(scope) == "off";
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

fn periodic_bank_rules<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = periodic_rule(scope, &args);
    cb::finish(scope, rv, result);
}

fn periodic_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    match args.get(0).to_rust_string_lossy(scope).as_str() {
        "parseBankStrategy" => parse_strategy_label(scope, args.get(1)),
        "configuredLootNames" => configured_loot_names(scope, args.get(1)),
        _ => Err(cb::type_error(scope, "unknown periodic bank rule")),
    }
}

fn parse_strategy_label<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    label: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let label = if cb::truthy(scope, label) {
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

fn loot_names_selected<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    names: v8::Local<'s, v8::Array>,
) -> cb::JsResult<'s, Vec<v8::Local<'s, v8::Value>>> {
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    for index in 0..names.length() {
        let name = cb::get_index(scope, names.into(), index)?;
        if !name.is_string() {
            return Err(cb::type_error(
                scope,
                "configuredLootNames: expected a string",
            ));
        }
        let name = name.to_rust_string_lossy(scope).trim().to_lowercase();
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

fn configured_loot_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let names = v8::Local::<v8::Array>::try_from(value)
        .map_err(|_| cb::type_error(scope, "configuredLootNames: expected an array"))?;
    let selected = loot_names_selected(scope, names)?;
    Ok(v8::Array::new_with_elements(scope, &selected).into())
}

fn periodic_bank_validate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = periodic_due(scope, args.get(0)).map(|due| v8::Boolean::new(scope, due).into());
    cb::finish(scope, rv, result);
}

fn death_due<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Object>,
    opts: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    use crate::compat::death_recovery as death;
    let observed = death::observe(scope, instance);
    if observed.died {
        call_option(scope, opts, "onDeath")?;
    }
    if let Some(home) = observed.check_from {
        // Frozen `near(home, this.opts.anchor, this.opts.radius ?? 6)`:
        // level must match, and both coordinates use the execute radius rule.
        let anchor = cb::get(scope, opts, "anchor")?;
        let radius = cb::get(scope, opts, "radius")?;
        let radius = if radius.is_null_or_undefined() || !radius.is_number() {
            None
        } else {
            radius.number_value(scope)
        };
        let radius = f64::from(death::normalized_radius(radius));
        let level = cb::get(scope, anchor, "level")?;
        let level = level
            .is_number()
            .then(|| level.number_value(scope).unwrap_or(f64::NAN));
        let near = if level == Some(f64::from(home.level)) {
            let x = cb::get(scope, anchor, "x")?;
            let x = cb::number(scope, x)?;
            if (f64::from(home.x) - x).abs() <= radius {
                let z = cb::get(scope, anchor, "z")?;
                let z = cb::number(scope, z)?;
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

fn death_recovery_validate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = match args.get(0).try_cast::<v8::Object>() {
        Ok(instance) => {
            death_due(scope, instance, args.get(1)).map(|due| v8::Boolean::new(scope, due).into())
        }
        Err(_) => Ok(v8::Boolean::new(scope, false).into()),
    };
    cb::finish(scope, rv, result);
}
fn bank_sort_category_order<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let values: [v8::Local<'s, v8::Value>; 19] =
        std::array::from_fn(|index| cb::string(scope, bank_sort::CATEGORY_ORDER[index].as_str()));
    let result = Ok(v8::Array::new_with_elements(scope, &values).into());
    cb::finish(scope, rv, result);
}

fn bank_sort_category_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let category = bank_sort_rule(scope, args.get(0))?.unwrap_or(BankCategory::Junk);
        Ok(cb::string(scope, category.as_str()))
    })();
    cb::finish(scope, rv, result);
}

fn bank_sort_is_unmatched<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let unmatched = bank_sort_rule(scope, args.get(0))?.is_none();
        Ok(v8::Boolean::new(scope, unmatched).into())
    })();
    cb::finish(scope, rv, result);
}

fn bank_sort_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Option<BankCategory>> {
    let name_value = cb::get(scope, item, "name")?;
    let name = if name_value.is_null_or_undefined() {
        String::new()
    } else {
        let lowered = cb::call_method(
            scope,
            name_value,
            "toLowerCase",
            &[],
            "item.name.toLowerCase",
        )?;
        if !lowered.is_string() {
            return Err(cb::type_error(
                scope,
                "item.name.toLowerCase did not return a string",
            ));
        }
        lowered.to_rust_string_lossy(scope)
    };

    let id_value = cb::get(scope, item, "id")?;
    let id = id_value
        .is_number()
        .then(|| id_value.number_value(scope))
        .flatten()
        .filter(|id| (0.0..=u32::MAX as f64).contains(id) && id.fract() == 0.0)
        .map(|id| id as u32)
        .unwrap_or(u32::MAX);
    let id = i32::try_from(id).unwrap_or(-1);

    Ok(bank_sort::rule_for_lowercase(id, &name))
}

fn bank_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = bank_query(scope, &args);
    cb::finish(scope, rv, result);
}

fn bank_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let operation = args.get(0);
    if !operation.is_string() {
        return Err(cb::type_error(
            scope,
            "bank snapshot operation must be a string",
        ));
    }
    let operation = operation.to_rust_string_lossy(scope);
    if operation == "items" {
        return bank_items(scope);
    }
    let name = if operation == "count" {
        let name = args.get(1);
        if !name.is_string() {
            return Err(cb::type_error(scope, "bank count name must be a string"));
        }
        Some(name.to_rust_string_lossy(scope))
    } else {
        None
    };
    let wanted_id = if operation == "countById" {
        let id = args.get(1);
        if id.is_number() {
            id.number_value(scope).unwrap_or(f64::NAN)
        } else {
            f64::NAN
        }
    } else {
        f64::NAN
    };

    crate::scene::observed::with(|scene| {
        bank_answer(scope, scene, &operation, name.as_deref(), wanted_id)
    })
}

fn bank_answer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    scene: &crate::scene::observed::Scene,
    operation: &str,
    name: Option<&str>,
    wanted_id: f64,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let latest = scene.latest();
    let rows = latest.bank().map_or(&[][..], Vec::as_slice);
    if let Some(answer) = bank_state_answer(scope, &latest, rows.is_empty(), operation) {
        return Ok(answer);
    }
    match operation {
        "count" => {
            // The public reduction starts at positive zero, even with no matches.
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
fn bank_state_answer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    latest: &crate::scene::observed::Lens<'_>,
    rows_empty: bool,
    operation: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    Some(match operation {
        "isOpen" => v8::Boolean::new(scope, latest.bank_open().unwrap_or(false)).into(),
        "loaded" => v8::Boolean::new(scope, !rows_empty).into(),
        "ready" => v8::Boolean::new(
            scope,
            latest.bank_open().unwrap_or(false)
                && (latest.bank_loaded().unwrap_or(false) || !rows_empty),
        )
        .into(),
        "snapshotReady" => v8::Boolean::new(scope, latest.bank_loaded().unwrap_or(false)).into(),
        "snapshotGeneration" => {
            // A generation below zero (none posted) reads as -1.
            let generation = latest.bank_snapshot_generation().unwrap_or(-1);
            cb::num(scope, generation.max(-1) as f64)
        }
        _ => return None,
    })
}

fn bank_items<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let cache = scope
        .get_slot::<Rc<RefCell<BankItemsCache>>>()
        .cloned()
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
                    return Ok(v8::Local::new(scope, items).into());
                }
            }
        }

        let rows = latest.bank().map_or(&[][..], Vec::as_slice);
        let items = materialize_bank_items(scope, rows)?;
        let mut cached = cache.borrow_mut();
        if cacheable {
            cached.key = Some(key);
            cached.items = Some(v8::Global::new(scope, items));
        } else {
            cached.key = None;
            cached.items = None;
        }
        Ok(items.into())
    })
}

fn materialize_bank_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &[crate::scene::observed::ItemRow],
) -> JsResult<'s, v8::Local<'s, v8::Array>> {
    let length = i32::try_from(rows.len())
        .map_err(|_| cb::type_error(scope, "bank items exceed the V8 array limit"))?;
    let items = v8::Array::new(scope, length);
    for (index, row) in rows.iter().enumerate() {
        let index = u32::try_from(index)
            .map_err(|_| cb::type_error(scope, "bank items exceed the V8 array limit"))?;
        let ops = super::bank_backpack_v8::item_ops(scope, row)?;
        super::bank_backpack_v8::freeze(scope, ops.into())?;
        let item = super::bank_backpack_v8::legacy_bank_item(scope, row, ops)?;
        super::bank_backpack_v8::freeze(scope, item)?;
        if !cb::catching(scope, |s| items.set_index(s, index, item))? {
            return Err(cb::type_error(scope, "could not materialize bank items"));
        }
    }
    super::bank_backpack_v8::freeze(scope, items.into())?;
    Ok(items)
}
fn deposit_matcher<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let own = args.get(0);
        if !own.is_function() {
            return Err(cb::not_impl(scope, "depositMatcher: requires a function"));
        }
        let include_common = cb::truthy(scope, args.get(1));
        let include_common = v8::Boolean::new(scope, include_common).into();
        let common = args.get(2);
        let data = cb::object(
            scope,
            &[
                ("own", own),
                ("includeCommon", include_common),
                ("common", common),
            ],
        )?;
        let Some(function) = v8::Function::builder(deposit_matcher_predicate)
            .data(data)
            .build(scope)
        else {
            return Err(cb::type_error(
                scope,
                "could not create bank deposit matcher",
            ));
        };
        Ok(function.into())
    })();
    cb::finish(scope, rv, result);
}

fn deposit_matcher_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let data = args.data();
        let own = cb::get(scope, data, "own")?;
        let own = Callback::plain(scope, own, "own");
        let name = args.get(0);
        let own_result = own.call(scope, &[name])?;
        if cb::truthy(scope, own_result) {
            return Ok(own_result);
        }

        let include_common = cb::get(scope, data, "includeCommon")?;
        if !cb::truthy(scope, include_common) {
            return Ok(v8::Boolean::new(scope, false).into());
        }
        let common = cb::get(scope, data, "common")?;
        Callback::plain(scope, common, "matchesCommonBankLoot").call(scope, &[name, args.get(1)])
    })();
    cb::finish(scope, rv, result);
}

fn deposit_all_except<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = deposit_except_matcher(scope, &args);
    cb::finish(scope, rv, result);
}

fn deposit_except_matcher<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let keep = args.get(0);
    let keep = if cb::truthy(scope, keep) {
        keep
    } else {
        v8::Array::new(scope, 0).into()
    };
    let global = scope.get_current_context().global(scope);
    let array = cb::get(scope, global.into(), "Array")?;
    let from = cb::get(scope, array, "from")?;
    let array = cb::call(scope, from, array, &[keep], "Array.from")?;
    let Some(mapper) = v8::Function::new(scope, lower_string) else {
        return Err(cb::type_error(
            scope,
            "could not create bank matcher mapper",
        ));
    };
    let mapped = cb::call_method(scope, array, "map", &[mapper.into()], "Array.from(...).map")?;
    let set_constructor = cb::get(scope, global.into(), "Set")?;
    let set = cb::construct(scope, set_constructor, &[mapped], "Set")?;
    let data = cb::object(scope, &[("set", set)])?;
    let Some(function) = v8::Function::builder(deposit_all_except_predicate)
        .data(data)
        .build(scope)
    else {
        return Err(cb::type_error(
            scope,
            "could not create bank deposit-except matcher",
        ));
    };
    Ok(function.into())
}

fn lower_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let global = scope.get_current_context().global(scope);
        let string = cb::get(scope, global.into(), "String")?;
        let undefined = v8::undefined(scope).into();
        let value = cb::call(scope, string, undefined, &[args.get(0)], "String")?;
        cb::call_method(scope, value, "toLowerCase", &[], "String(...).toLowerCase")
    })();
    cb::finish(scope, rv, result);
}

fn deposit_all_except_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let name = args.get(0);
        let length = cb::get(scope, name, "length")?;
        let zero = cb::num(scope, 0.0);
        if !cb::gt(scope, length, zero)? {
            return Ok(v8::Boolean::new(scope, false).into());
        }
        let set = cb::get(scope, args.data(), "set")?;
        let has = cb::get(scope, set, "has")?;
        let lowered = cb::call_method(scope, name, "toLowerCase", &[], "name.toLowerCase")?;
        let matched = cb::call(scope, has, set, &[lowered], "set.has")?;
        let matched = cb::truthy(scope, matched);
        Ok(v8::Boolean::new(scope, !matched).into())
    })();
    cb::finish(scope, rv, result);
}

fn periodic_bank_settings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = crate::materialize::value_v8::to_v8(scope, &script::bank::PERIODIC_SETTINGS)
        .map_err(|error| cb::type_error(scope, &format!("periodic bank settings: {error}")));
    cb::finish(scope, rv, result);
}
