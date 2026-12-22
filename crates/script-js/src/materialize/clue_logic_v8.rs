//! Typed local JS marshalling for the held-step identify helper.
//! Not a clue machine.

use crate::materialize::callback_v8::{self as cb, CallArgs, JsResult, Scope, Throw, Val};
use crate::materialize::js_values::set_key;
use crate::runtime::v8_runtime::Runtime;
use crate::scene::selected_data;
use serde_json::Value;

/// Why the helper stops: a wrapper error token the shim reads as `{ ok: false }`,
/// or a JS exception from the caller's own objects, which propagates unchanged.
enum Failure<'js> {
    Token(String),
    Thrown(Throw<'js>),
}

impl From<String> for Failure<'_> {
    fn from(token: String) -> Self {
        Self::Token(token)
    }
}

impl From<&str> for Failure<'_> {
    fn from(token: &str) -> Self {
        Self::Token(token.to_owned())
    }
}

impl<'js> From<Throw<'js>> for Failure<'js> {
    fn from(thrown: Throw<'js>) -> Self {
        Self::Thrown(thrown)
    }
}

type Outcome<'js, T> = Result<T, Failure<'js>>;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_clue_logic_v2", clue_logic_callback)
}

fn clue_logic_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    match run_clue_logic(scope, &args) {
        Ok(value) => Ok(value),
        Err(Failure::Thrown(thrown)) => Err(thrown),
        Err(Failure::Token(token)) => {
            Ok(helper_err(scope, &token).unwrap_or_else(|_| scope.null()))
        }
    }
}

fn run_clue_logic<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Outcome<'js, Val<'js>> {
    match args.get(scope, 0).as_rust_string().as_deref() {
        Some("heldStep") => held_step_op(scope),
        _ => Err("invalid-args".into()),
    }
}

/// The wrapper's order: `missing-selected-data`, then the helper's family
/// token, then `none-held`, then the landed row. The page is the already
/// posted `host().snapshot.inv`; nothing here rebuilds the tab or accepts a
/// caller-supplied page.
fn held_step_op<'js>(scope: &Scope<'js>) -> Outcome<'js, Val<'js>> {
    let Some(data) = selected_data::selected_data() else {
        return Err(selected_data::GAME_DATA_UNAVAILABLE.into());
    };
    let held = posted_page(scope)?;
    match crate::clue_logic::identify_step(&held, data.trails()) {
        Ok(row) => {
            let landed =
                crate::clue_facts::clue_row(data.trails(), crate::clue_facts::CluePin::Id(row.id))
                    .map_err(|error| error.to_string())?;
            let value = materialize(scope, &landed)?;
            helper_ok(scope, value)
        }
        Err(error) => Err(error.into()),
    }
}

/// The posted `(obj id, count)` page in posted order, from the host object the
/// materializer wrote — including a delta that kept the last rows. A missing
/// host handle, snapshot, or page is an empty held list, never a second
/// snapshot error token. A row that is not an `i32` pair cannot be held.
fn posted_page<'js>(scope: &Scope<'js>) -> Outcome<'js, Vec<(i32, i32)>> {
    let global = scope.global().into_val();
    let snapshot = match optional_field(scope, &global, "__rs2b0t_host")? {
        Some(host) => optional_field(scope, &host, "snapshot")?,
        None => None,
    };
    let page = match snapshot {
        Some(snapshot) => optional_field(scope, &snapshot, "inv")?,
        None => None,
    };
    let Some(array) = page.and_then(|page| page.as_arr()) else {
        return Ok(Vec::new());
    };
    let mut held = Vec::with_capacity(array.len());
    for index in 0..array.len() {
        let row = array.get(scope, index)?;
        if !row.is_object() || row.is_array() {
            continue;
        }
        let (Some(id), Some(count)) = (
            optional_field(scope, &row, "id")?,
            optional_field(scope, &row, "count")?,
        ) else {
            continue;
        };
        if let (Some(id), Some(count)) = (page_i32(&id), page_i32(&count)) {
            held.push((id, count));
        }
    }
    Ok(held)
}

/// The host writes page numbers as doubles. A finite integral value in `i32`
/// range is a pair member; anything else (a string, a bigint, a fraction, a
/// double out of range) is skipped the same way an unheld pair is.
fn page_i32(value: &Val<'_>) -> Option<i32> {
    let number = value.as_f64()?;
    if !number.is_finite() || number.fract() != 0.0 {
        return None;
    }
    if number < i32::MIN as f64 || number > i32::MAX as f64 {
        return None;
    }
    Some(number as i32)
}

fn optional_field<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    name: &str,
) -> Outcome<'js, Option<Val<'js>>> {
    let Ok(obj) = scope.to_object(value) else {
        return Ok(None);
    };
    let field = obj.get(scope, name)?;
    if field.is_null_or_undefined() {
        return Ok(None);
    }
    Ok(Some(field))
}

fn helper_ok<'js>(scope: &Scope<'js>, value: Val<'js>) -> Outcome<'js, Val<'js>> {
    let obj = scope.new_object()?;
    set_key(scope, &obj, "ok", scope.bool(true));
    set_key(scope, &obj, "value", value);
    Ok(obj.into_val())
}

fn helper_err<'js>(scope: &Scope<'js>, error: &str) -> Outcome<'js, Val<'js>> {
    let obj = scope.new_object()?;
    set_key(scope, &obj, "ok", scope.bool(false));
    let error = if error == "missing-selected-data" {
        selected_data::GAME_DATA_UNAVAILABLE
    } else {
        error
    };
    set_key(scope, &obj, "error", scope.string(error)?);
    Ok(obj.into_val())
}

fn materialize<'js>(scope: &Scope<'js>, value: &Value) -> Outcome<'js, Val<'js>> {
    match value {
        Value::Null => Ok(scope.null()),
        Value::Bool(flag) => Ok(scope.bool(*flag)),
        Value::Number(number) => materialize_number(scope, number),
        Value::String(text) => Ok(scope.string(text)?),
        Value::Array(items) => materialize_array(scope, items),
        Value::Object(map) => materialize_object(scope, map),
    }
}

fn materialize_number<'js>(
    scope: &Scope<'js>,
    number: &serde_json::Number,
) -> Outcome<'js, Val<'js>> {
    if let Some(integer) = number.as_i64() {
        let integer = i32::try_from(integer).map_err(|_| "number".to_string())?;
        Ok(scope.int(integer))
    } else {
        let float = number.as_f64().ok_or_else(|| "number".to_string())?;
        Ok(scope.num(float))
    }
}

fn materialize_array<'js>(scope: &Scope<'js>, items: &[Value]) -> Outcome<'js, Val<'js>> {
    let arr = scope.new_array()?;
    for (index, item) in items.iter().enumerate() {
        let value = materialize(scope, item)?;
        arr.set(scope, index, value)?;
    }
    Ok(arr.into_val())
}

fn materialize_object<'js>(
    scope: &Scope<'js>,
    map: &serde_json::Map<String, Value>,
) -> Outcome<'js, Val<'js>> {
    let obj = scope.new_object()?;
    for (key, item) in map {
        let value = materialize(scope, item)?;
        set_key(scope, &obj, key, value);
    }
    Ok(obj.into_val())
}
