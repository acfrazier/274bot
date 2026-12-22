//! Local V8 access to the compat Skills methods over the posted stats snapshot.
//!
//! This reads the already-applied V8 snapshot directly. It is not an
//! isolate-to-host transport and retains no per-isolate or per-call Rust state.

use super::callback_v8 as cb;
use crate::js_engine::{CallArgs, JsResult, Scope, Val};
use crate::runtime::v8_runtime::Runtime;

const HELPER: &str = "__rs2b0t_skills";

const INDEX: i32 = 0;
const XP: i32 = 1;
const LEVEL: i32 = 2;
const EFFECTIVE: i32 = 3;
const HP_FRACTION: i32 = 4;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, HELPER, skills_callback)
}

fn skills_callback<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    run(scope, args)
}

fn run<'s>(scope: &mut Scope<'s>, args: CallArgs<'s>) -> JsResult<'s, Val<'s>> {
    let Some(operation) = args.get(scope, 0).as_i32() else {
        return Err(cb::not_impl(scope, "Skills"));
    };
    match operation {
        INDEX => index(scope, args.get(scope, 1)),
        XP => stat(scope, args.get(scope, 1), "Skills.xp", "xp"),
        LEVEL => stat(scope, args.get(scope, 1), "Skills.level", "base"),
        EFFECTIVE => stat(scope, args.get(scope, 1), "Skills.effective", "effective"),
        HP_FRACTION => hp_fraction(scope, args.get(scope, 1)),
        _ => Err(cb::not_impl(scope, "Skills")),
    }
}

fn index<'s>(scope: &mut Scope<'s>, name: Val<'s>) -> JsResult<'s, Val<'s>> {
    let wanted = lower_string(scope, name)?;
    let stats = stats(scope)?;
    let unused_name = scope.undefined();
    find_index(scope, stats, unused_name, wanted, false)
}

fn stat<'s>(
    scope: &mut Scope<'s>,
    name: Val<'s>,
    operation: &'static str,
    field: &'static str,
) -> JsResult<'s, Val<'s>> {
    let rows = stats(scope)?;
    let unused_wanted = scope.undefined();
    let position = find_index(scope, rows, name, unused_wanted, true)?;
    let missing = cb::num(scope, -1.0);
    if position.strict_equals(&missing) {
        return Err(cb::not_impl(scope, operation));
    }

    let fresh_stats = stats(scope)?;
    let row = fresh_stats
        .as_arr()
        .and_then(|arr| {
            position
                .as_i32()
                .and_then(|idx| arr.get(scope, idx.max(0) as usize).ok())
        })
        .unwrap_or_else(|| scope.undefined());
    if !cb::truthy(&row) {
        return Err(cb::not_impl(scope, operation));
    }

    if !cb::get(scope, &row, field)?.is_number() {
        return Err(cb::not_impl(scope, operation));
    }
    cb::get(scope, &row, field)
}

fn hp_fraction<'s>(scope: &mut Scope<'s>, skills: Val<'s>) -> JsResult<'s, Val<'s>> {
    let hitpoints = cb::string(scope, "hitpoints");
    let base = cb::call_method(
        scope,
        &skills,
        "level",
        std::slice::from_ref(&hitpoints),
        "Skills.level",
    )?;
    let zero = cb::num(scope, 0.0);
    if cb::le(scope, base.clone(), zero)? {
        return Err(cb::not_impl(scope, "Skills.hpFraction"));
    }

    let effective = cb::call_method(
        scope,
        &skills,
        "effective",
        &[hitpoints],
        "Skills.effective",
    )?;
    cb::div(scope, effective, base)
}

fn stats<'s>(scope: &mut Scope<'s>) -> JsResult<'s, Val<'s>> {
    let global = scope.global().into_val();
    let host = cb::get(scope, &global, "__rs2b0t_host")?;
    let host = if cb::truthy(&host) {
        host
    } else {
        scope.new_object()?.into_val()
    };
    let snapshot = cb::get(scope, &host, "snapshot")?;
    let snapshot = if cb::truthy(&snapshot) {
        snapshot
    } else {
        scope.new_object()?.into_val()
    };
    let stats = cb::get(scope, &snapshot, "stats")?;
    if cb::truthy(&stats) {
        Ok(stats)
    } else {
        Ok(scope.new_array()?.into_val())
    }
}

fn lower_string<'s>(scope: &mut Scope<'s>, value: Val<'s>) -> JsResult<'s, Val<'s>> {
    let global = scope.global();
    let string = cb::get(scope, &global.into_val(), "String")?;
    let undefined = scope.undefined();
    let converted = cb::call(scope, &string, undefined, &[value], "String")?;
    cb::call_method(
        scope,
        &converted,
        "toLowerCase",
        &[],
        "String(name).toLowerCase",
    )
}

fn find_index<'s>(
    scope: &mut Scope<'s>,
    stats: Val<'s>,
    name: Val<'s>,
    wanted: Val<'s>,
    stringify_per_row: bool,
) -> JsResult<'s, Val<'s>> {
    let Some(rows) = stats.as_arr() else {
        return Ok(cb::num(scope, -1.0));
    };
    for index in 0..rows.len() {
        let row = rows.get(scope, index)?;
        if !cb::truthy(&row) {
            continue;
        }
        let row_name = cb::get(scope, &row, "name")?;
        if !row_name.is_string() {
            continue;
        }
        let lowered =
            cb::call_method(scope, &row_name, "toLowerCase", &[], "row.name.toLowerCase")?;
        let target = if stringify_per_row {
            lower_string(scope, name.clone())?
        } else {
            wanted.clone()
        };
        if lowered.strict_equals(&target) {
            return Ok(cb::num(scope, index as f64));
        }
    }
    Ok(cb::num(scope, -1.0))
}
