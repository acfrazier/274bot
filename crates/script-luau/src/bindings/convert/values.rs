use mlua::{BorrowedStr, Lua, LuaString, Value};
use script::native::snapshot_source::TileInput;
use script::surface::client::ClientError;

/// The most arguments that a fixed-arity binding takes.
pub(crate) const MAX_ARGS: usize = 5;
pub(crate) const RAW_NEXT_KEY: &str = "__274bot_raw_next";
const MAX_SAFE_U64: f64 = 9_007_199_254_740_991.0;

/// The fixed arguments of one call. A missing argument is `nil`.
pub(crate) struct Args {
    values: [Value; MAX_ARGS],
}

impl Args {
    pub(crate) fn new(values: [Value; MAX_ARGS]) -> Self {
        Self { values }
    }

    pub(crate) fn first(&self) -> &Value {
        &self.values[0]
    }

    pub(crate) fn second(&self) -> &Value {
        &self.values[1]
    }

    pub(crate) fn third(&self) -> &Value {
        &self.values[2]
    }

    pub(crate) fn fourth(&self) -> &Value {
        &self.values[3]
    }

    pub(crate) fn fifth(&self) -> &Value {
        &self.values[4]
    }
}

/// The values that a binding returns to the script.
pub(crate) enum Out {
    Nothing,
    One(Value),
    Three(Value, Value, Value),
}

impl From<()> for Out {
    fn from((): ()) -> Self {
        Out::Nothing
    }
}

/// A typed binding failure. The registration function maps it to a Luau
/// error with the source position of the call (ADR 0023 item 30).
#[derive(Debug)]
pub(crate) enum Refusal {
    /// An argument has the wrong kind or range.
    Argument {
        argument: &'static str,
        expected: &'static str,
    },
    /// One interaction text argument exceeds its byte bound.
    TextTooLong {
        argument: &'static str,
        max_bytes: usize,
    },
    /// More arguments than the member takes.
    Arity(usize),
    /// A read outside an entry that lends game input.
    NoInput,
    /// The run refuses the call in this entry or state.
    Run(&'static str),
    /// One core validation refusal string (`CombatRequestError` or `settings_refusal`).
    Detail(String),
    /// An unrecognized key in a structured request or settings table.
    UnknownKey { context: &'static str, key: String },
    /// The seat client refuses the request.
    Seat(ClientError),
    /// The VM failed while the binding made its result.
    Vm(mlua::Error),
}

impl From<mlua::Error> for Refusal {
    fn from(error: mlua::Error) -> Self {
        Refusal::Vm(error)
    }
}

impl From<ClientError> for Refusal {
    fn from(error: ClientError) -> Self {
        Refusal::Seat(error)
    }
}

pub(crate) type Reply = Result<Out, Refusal>;

/// The two walk members.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WalkShape {
    Exact,
    Near,
}

pub(crate) fn refuse(argument: &'static str, expected: &'static str) -> Refusal {
    Refusal::Argument { argument, expected }
}

/// A Luau number with an integral value in the `i32` range.
pub(crate) fn integer(value: &Value, argument: &'static str) -> Result<i32, Refusal> {
    match value {
        Value::Integer(number) => match i32::try_from(*number) {
            Ok(number) => Ok(number),
            Err(_) => Err(refuse(argument, "a 32-bit integer")),
        },
        Value::Number(number)
            if number.is_finite()
                && number.fract() == 0.0
                && *number >= f64::from(i32::MIN)
                && *number <= f64::from(i32::MAX) =>
        {
            Ok(*number as i32)
        }
        _ => Err(refuse(argument, "a 32-bit integer")),
    }
}

/// A Luau number with an integral value from 0 to `i32::MAX`.
pub(crate) fn nonnegative(value: &Value, argument: &'static str) -> Result<i32, Refusal> {
    match integer(value, argument) {
        Ok(number) if number >= 0 => Ok(number),
        _ => Err(refuse(argument, "an integer from 0")),
    }
}

/// A Luau number with an integral value in `0..=2^53-1`.
pub(crate) fn nonnegative_u64(value: &Value, argument: &'static str) -> Result<u64, Refusal> {
    match value {
        Value::Integer(number) if *number >= 0 => Ok(*number as u64),
        Value::Number(number)
            if number.is_finite()
                && number.fract() == 0.0
                && *number >= 0.0
                && *number <= MAX_SAFE_U64 =>
        {
            Ok(*number as u64)
        }
        _ => Err(refuse(argument, "a non-negative safe integer")),
    }
}

pub(crate) fn optional_u64(value: &Value, argument: &'static str) -> Result<Option<u64>, Refusal> {
    match value {
        Value::Nil => Ok(None),
        _ => nonnegative_u64(value, argument).map(Some),
    }
}

pub(crate) fn required_bool(value: &Value, argument: &'static str) -> Result<bool, Refusal> {
    match value {
        Value::Boolean(flag) => Ok(*flag),
        _ => Err(refuse(argument, "a boolean")),
    }
}

/// The string key of a settings read.
pub(crate) fn key(value: &Value) -> Result<BorrowedStr, Refusal> {
    match value {
        Value::String(text) => match text.to_str() {
            Ok(key) => Ok(key),
            Err(_) => Err(refuse("key", "UTF-8 text")),
        },
        _ => Err(refuse("key", "a string")),
    }
}

pub(crate) fn text_fallback(
    value: &Value,
    argument: &'static str,
) -> Result<Option<LuaString>, Refusal> {
    match value {
        Value::Nil => Ok(None),
        Value::String(text) => Ok(Some(text.clone())),
        _ => Err(refuse(argument, "a string or nil")),
    }
}

pub(crate) fn number_fallback(value: &Value, argument: &'static str) -> Result<f64, Refusal> {
    match value {
        Value::Nil => Ok(0.0),
        Value::Integer(number) => Ok(*number as f64),
        Value::Number(number) => Ok(*number),
        _ => Err(refuse(argument, "a number or nil")),
    }
}

pub(crate) fn boolean_fallback(value: &Value, argument: &'static str) -> Result<bool, Refusal> {
    match value {
        Value::Nil => Ok(false),
        Value::Boolean(flag) => Ok(*flag),
        _ => Err(refuse(argument, "a boolean or nil")),
    }
}

/// `NativeSettings.str`: the bag value when it is a string, else the fallback.
pub(crate) fn setting_text(
    lua: &Lua,
    value: Option<serde_json::Value>,
    fallback: Option<LuaString>,
) -> Reply {
    match (value, fallback) {
        (Some(serde_json::Value::String(text)), _) => {
            Ok(Out::One(Value::String(lua.create_string(text)?)))
        }
        (_, Some(fallback)) => Ok(Out::One(Value::String(fallback))),
        (_, None) => Ok(Out::One(Value::String(lua.create_string("")?))),
    }
}

/// `NativeSettings.num`: the bag value when it is a number, else the fallback.
pub(crate) fn setting_number(value: Option<serde_json::Value>, fallback: f64) -> Out {
    Out::One(Value::Number(
        value
            .as_ref()
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(fallback),
    ))
}

/// `NativeSettings.bool`: the bag value when it is a boolean, else the fallback.
pub(crate) fn setting_boolean(value: Option<serde_json::Value>, fallback: bool) -> Out {
    Out::One(Value::Boolean(
        value
            .as_ref()
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(fallback),
    ))
}

pub(crate) fn unsigned_out(number: u64) -> Out {
    Out::One(Value::Number(number as f64))
}

pub(crate) fn integer_out(number: i32) -> Out {
    Out::One(Value::Number(f64::from(number)))
}

pub(crate) fn boolean_out(flag: bool) -> Out {
    Out::One(Value::Boolean(flag))
}

pub(crate) fn tile_out(tile: Option<TileInput>) -> Out {
    match tile {
        Some(tile) => Out::Three(
            Value::Number(f64::from(tile.x)),
            Value::Number(f64::from(tile.z)),
            Value::Number(f64::from(tile.level)),
        ),
        None => Out::Nothing,
    }
}

pub(crate) fn text_out(lua: &Lua, text: Option<&str>) -> Reply {
    match text {
        Some(text) => Ok(Out::One(Value::String(lua.create_string(text)?))),
        None => Ok(Out::One(Value::Nil)),
    }
}
