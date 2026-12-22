//! Frozen `RecoveryHints` (`runtime/RecoveryHints.ts:3–18`) as a typed JS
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

use crate::js_engine::{CallArgs, JsResult, Scope, Val};
use crate::materialize::callback_v8;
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

fn recovery_hints_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let op = callback_v8::to_string(scope, &args.get(scope, 0))?;
    let cell = CELL.with(|slot| Arc::clone(&slot.borrow()));
    let undefined = scope.undefined();
    match op.as_str() {
        "take" => tile_value(scope, cell.take_anchor()),
        "anchor" => tile_value(scope, cell.anchor()),
        "set-anchor" => {
            let anchor = read_tile(scope, &args.get(scope, 1))?;
            cell.set_anchor(anchor);
            Ok(undefined)
        }
        "pending" => Ok(scope.bool(cell.pending())),
        "set-pending" => {
            let pending = callback_v8::truthy(&args.get(scope, 1));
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

fn tile_value<'js>(scope: &Scope<'js>, tile: Option<HintTile>) -> JsResult<'js, Val<'js>> {
    let Some(tile) = tile else {
        return Ok(scope.null());
    };
    let x = callback_v8::num(scope, f64::from(tile.x));
    let z = callback_v8::num(scope, f64::from(tile.z));
    let level = callback_v8::num(scope, f64::from(tile.level));
    callback_v8::object(scope, &[("x", x), ("z", z), ("level", level)])
}

/// A tile-shaped value (`x`, `z`, `level`), else no anchor.
fn read_tile<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, Option<HintTile>> {
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    let coord = |key: &str| -> JsResult<'js, Option<i32>> {
        let raw = callback_v8::get(scope, value, key)?;
        if raw.is_undefined() {
            return Ok(Some(0));
        }
        let n = callback_v8::number(scope, &raw)?;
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
