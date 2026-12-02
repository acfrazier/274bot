//! Frozen `RecoveryHints` (`runtime/RecoveryHints.ts:3–18`) as a typed V8
//! helper over slot-owned state.
//!
//! Frozen keeps one module object for the page's life, so a StallGuard
//! restart (`StallGuard.ts:34–39`: `pendingRecovery = true`, then
//! `ScriptRunner.start`) finds the anchor the previous run latched. This
//! host recreates the isolate on a watchdog restart, so the slot owns the
//! hints ([`RecoveryHintsCell`]), marks the restart, and posts the same cell
//! to every isolate it spawns. After `onStart` settles, a recovery nobody
//! took clears the hints (`ScriptRunner.ts:221–223`). An isolate the slot
//! did not post a cell to keeps its own hints.
//!
//! JS keeps the frozen names (`takeAnchor`, `anchor`, `pendingRecovery`,
//! `clear`) and makes one native call per member.

use crate::materialize::callback_v8::{self, JsResult};
use crate::runtime::v8_runtime::Runtime;
use script::native::recovery_hints::{HintTile, RecoveryHintsCell};
use std::cell::RefCell;
use std::sync::Arc;

thread_local! {
    /// This isolate thread's hints: the slot's cell once posted.
    static CELL: RefCell<Arc<RecoveryHintsCell>> =
        RefCell::new(Arc::new(RecoveryHintsCell::new()));
}

/// Use the slot's cell for this isolate (`IsolateCmd::RecoveryHints`).
pub(crate) fn post(cell: Arc<RecoveryHintsCell>) {
    CELL.with(|slot| *slot.borrow_mut() = cell);
}

/// The compat runner's `onStart` settled without an error.
pub(crate) fn startup_complete() {
    CELL.with(|slot| slot.borrow().startup_complete());
}

pub(super) fn install(runtime: &mut Runtime) -> Result<(), String> {
    callback_v8::install(runtime, "__rs2b0t_recovery_hints", recovery_hints_callback)
}

fn recovery_hints_callback<'s, 'cb>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'cb>,
) {
    let result = run(scope, &args);
    callback_v8::finish(scope, rv, result);
}

fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let op = callback_v8::to_string(scope, args.get(0))?;
    let cell = CELL.with(|slot| Arc::clone(&slot.borrow()));
    let undefined = v8::undefined(scope).into();
    match op.as_str() {
        "take" => tile_value(scope, cell.take_anchor()),
        "anchor" => tile_value(scope, cell.anchor()),
        "set-anchor" => {
            let anchor = read_tile(scope, args.get(1))?;
            cell.set_anchor(anchor);
            Ok(undefined)
        }
        "pending" => Ok(v8::Boolean::new(scope, cell.pending()).into()),
        "set-pending" => {
            let pending = callback_v8::truthy(scope, args.get(1));
            cell.set_pending(pending);
            Ok(undefined)
        }
        "clear" => {
            cell.clear();
            Ok(undefined)
        }
        other => Err(callback_v8::type_error(
            scope,
            &format!("RecoveryHints: unknown op {other:?}"),
        )),
    }
}

fn tile_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile: Option<HintTile>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(tile) = tile else {
        return Ok(v8::null(scope).into());
    };
    let x = callback_v8::num(scope, f64::from(tile.x));
    let z = callback_v8::num(scope, f64::from(tile.z));
    let level = callback_v8::num(scope, f64::from(tile.level));
    callback_v8::object(scope, &[("x", x), ("z", z), ("level", level)])
}

/// A tile-shaped value (`x`, `z`, `level`), else no anchor.
fn read_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Option<HintTile>> {
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    let mut coord = |key: &str| -> JsResult<'s, Option<i32>> {
        let raw = callback_v8::get(scope, value, key)?;
        if raw.is_undefined() {
            return Ok(Some(0));
        }
        let n = callback_v8::number(scope, raw)?;
        Ok(
            (n.fract() == 0.0 && n >= f64::from(i32::MIN) && n <= f64::from(i32::MAX))
                .then_some(n as i32),
        )
    };
    let (Some(x), Some(z), Some(level)) = (coord("x")?, coord("z")?, coord("level")?) else {
        return Ok(None);
    };
    Ok(Some(HintTile { x, z, level }))
}
