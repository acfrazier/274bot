//! Bank pack reads served by one native call each.
//!
//! `Bank.normalBackpackSnapshot` (`src/bot/api/bank/Bank.ts:116-120`): the
//! posted backpack as `{ slot, id, name, count }` rows while the bank is
//! closed, the inv tab has 28 slots and its transmission is ready, else
//! `null`. Readiness is the posted `inv_ready` fact the host derives from the
//! inv tab's transmission (`login_logout/login.rs2:98`), the same fact the
//! reader projection reads.
//!
//! `reader.bankItems` (`src/bot/adapter/ClientAdapter.ts:1123-1130`): the open
//! bank's withdraw-component rows as `{ slot, id, name, count, noted, ops, comId }`;
//! no open bank component is an empty list. The projection is Rust: rows
//! without a slot or with a negative id are omitted, as the shared inventory
//! reader omits them. Rows, nested ops arrays, and the outer list are frozen and reused until the bank
//! session or posted item generation changes.
//!
//! Compatibility `Bank.items()` keeps its separate legacy `noted`/`cert`
//! snapshot projection in `bank_tasks_v8`.

use super::callback_v8::{self as cb, CallArgs, JsResult, RootVal, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
use crate::scene::observed::ItemRow;
use std::cell::RefCell;
use std::rc::Rc;

/// The 289 backpack size (`player/configs/player.inv:1-3`).
const BACKPACK_SLOTS: i32 = 28;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BankItemsKey {
    open: bool,
    bank_generation: Option<u64>,
    snapshot_generation: i64,
}

#[derive(Default)]
struct BankItemsCache {
    key: Option<BankItemsKey>,
    rows: Option<RootVal>,
}

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    if !runtime.set_slot(Rc::new(RefCell::new(BankItemsCache::default()))) {
        return Err("Bank item cache already installed".to_string());
    }
    cb::install(
        runtime,
        "__rs2b0t_bank_normal_backpack",
        normal_backpack_snapshot,
    )?;
    cb::install(runtime, "__rs2b0t_bank_items", bank_items)
}

fn bank_items<'js>(scope: &mut Scope<'js>, _args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let cache = crate::runtime::v8_runtime::slot::<RefCell<BankItemsCache>>(scope)
        .ok_or_else(|| cb::type_error(scope, "Bank item cache is not installed"))?;
    crate::scene::observed::with(|scene| -> JsResult<'js, Val<'js>> {
        let latest = scene.latest();
        let open = latest.bank_open().unwrap_or(false);
        let key = BankItemsKey {
            open,
            bank_generation: latest.bank_generation(),
            snapshot_generation: latest.bank_snapshot_generation().unwrap_or(-1),
        };
        let cacheable = !open || (key.bank_generation.is_some() && key.snapshot_generation >= 0);
        if cacheable {
            let cached = cache.borrow();
            if cached.key == Some(key) {
                if let Some(rows) = cached.rows.as_ref() {
                    return Ok(rows.open(scope));
                }
            }
        }

        let source = if open {
            latest.bank().map_or(&[][..], Vec::as_slice)
        } else {
            &[][..]
        };
        let rows = materialize_bank_items(scope, source)?;
        let mut cached = cache.borrow_mut();
        if cacheable {
            cached.key = Some(key);
            cached.rows = Some(RootVal::new(scope, rows.clone()));
        } else {
            cached.key = None;
            cached.rows = None;
        }
        Ok(rows)
    })
}

fn materialize_bank_items<'js>(scope: &Scope<'js>, rows: &[ItemRow]) -> JsResult<'js, Val<'js>> {
    let out = scope.new_array()?;
    for (index, row) in rows.iter().filter(|row| is_listed(row)).enumerate() {
        let item = bank_item(scope, row)?;
        out.set(scope, index, item)?;
    }
    let out = out.into_val();
    freeze(scope, &out)?;
    Ok(out)
}

/// A bank row with a listed slot and a non-negative item id.
fn is_listed(row: &ItemRow) -> bool {
    row.slot.is_some_and(|slot| slot >= 0) && row.id >= 0
}

fn bank_item<'js>(scope: &Scope<'js>, row: &ItemRow) -> JsResult<'js, Val<'js>> {
    let ops = item_ops(scope, row)?;
    freeze(scope, &ops)?;
    let item = reader_bank_item(scope, row, &ops)?;
    freeze(scope, &item)?;
    Ok(item)
}

pub(super) fn item_ops<'js>(scope: &Scope<'js>, row: &ItemRow) -> JsResult<'js, Val<'js>> {
    let ops = scope.new_array()?;
    for (index, op) in row.ops.iter().enumerate() {
        ops.set(scope, index, cb::string(scope, op))?;
    }
    Ok(ops.into_val())
}

fn name_value<'js>(scope: &Scope<'js>, row: &ItemRow) -> Val<'js> {
    match row.name.as_deref() {
        Some(name) => cb::string(scope, name),
        None => scope.null(),
    }
}

pub(super) fn legacy_bank_item<'js>(
    scope: &Scope<'js>,
    row: &ItemRow,
    ops: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    cb::object(
        scope,
        &[
            ("name", name_value(scope, row)),
            ("count", cb::num(scope, f64::from(row.count))),
            ("id", cb::num(scope, f64::from(row.id))),
            ("slot", cb::num(scope, f64::from(row.slot.unwrap_or(-1)))),
            (
                "comId",
                cb::num(scope, f64::from(row.component_id.unwrap_or(-1))),
            ),
            ("ops", ops.clone()),
            ("noted", scope.bool(row.noted)),
            ("cert", cb::num(scope, f64::from(row.cert))),
        ],
    )
}

fn reader_bank_item<'js>(
    scope: &Scope<'js>,
    row: &ItemRow,
    ops: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    cb::object(
        scope,
        &[
            ("slot", cb::num(scope, f64::from(row.slot.unwrap_or(-1)))),
            ("id", cb::num(scope, f64::from(row.id))),
            ("name", name_value(scope, row)),
            ("count", cb::num(scope, f64::from(row.count))),
            ("noted", scope.bool(row.noted)),
            ("ops", ops.clone()),
            (
                "comId",
                cb::num(scope, f64::from(row.component_id.unwrap_or(-1))),
            ),
        ],
    )
}

/// `Object.freeze(value)`.
pub(super) fn freeze<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, ()> {
    let object = scope.global().get(scope, "Object")?;
    cb::call_method(
        scope,
        &object,
        "freeze",
        std::slice::from_ref(value),
        "Object.freeze",
    )?;
    Ok(())
}

fn normal_backpack_snapshot<'js>(
    scope: &mut Scope<'js>,
    _args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    crate::scene::observed::with(|scene| -> JsResult<'js, Val<'js>> {
        let latest = scene.latest();
        if latest.bank_open().unwrap_or(false)
            || latest.inv_size() != Some(BACKPACK_SLOTS)
            || !latest.inv_ready().unwrap_or(false)
        {
            return Ok(scope.null());
        }
        let rows = latest.inv().map_or(&[][..], Vec::as_slice);
        let out = scope.new_array()?;
        for (index, row) in rows.iter().enumerate() {
            out.set(scope, index, backpack_item(scope, row)?)?;
        }
        Ok(out.into_val())
    })
}

/// One inventory row as the normal backpack's `{ slot, id, name, count }`.
fn backpack_item<'js>(scope: &Scope<'js>, row: &ItemRow) -> JsResult<'js, Val<'js>> {
    let slot = cb::num(scope, f64::from(row.slot.unwrap_or(-1)));
    let id = cb::num(scope, f64::from(row.id));
    let count = cb::num(scope, f64::from(row.count));
    cb::object(
        scope,
        &[
            ("slot", slot),
            ("id", id),
            ("name", name_value(scope, row)),
            ("count", count),
        ],
    )
}
