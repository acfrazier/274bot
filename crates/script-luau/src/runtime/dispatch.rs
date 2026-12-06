use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use mlua::{Function, Lua, LuaString, MultiValue, Table, Value};

use crate::bindings::convert::{Args, Out, Refusal, MAX_ARGS};
use crate::bindings::{Binding, Call, Frame, Host, Kind, BINDINGS};

use super::state::RunState;

/// The arguments of one indexed call: the row, the argument count, and
/// [`MAX_ARGS`] values. Fixed values, so a call allocates no argument list.
pub(super) type DispatchArgs = (Value, Value, Value, Value, Value, Value, Value);
/// The status, then the value count and up to three values, or the message.
type DispatchReply = (bool, Value, Value, Value, Value);

const _: () = assert!(MAX_ARGS == 5, "DispatchArgs carries five values");

/// Put every row of [`BINDINGS`] in the binding tree that the prelude wraps.
/// An `Output` row is a function; every other row is its index, which the
/// prelude passes to the dispatcher of the entry.
pub(super) fn register_bindings(
    lua: &Lua,
    state: &Arc<RunState>,
    fallback: &LuaString,
    bindings: &Table,
    waiting: &Table,
) -> mlua::Result<()> {
    for (index, row) in BINDINGS.iter().enumerate() {
        let (group, name) = match row.path.split_once('.') {
            Some((group, name)) => (Some(group), name),
            None => (None, row.path),
        };
        let leaf = match row.call {
            Call::Output(_) => Value::Function(output_function(lua, state, fallback, index)?),
            Call::Frame(_) | Call::Host(_) => Value::Number(index as f64),
        };
        group_table(lua, bindings, group)?.raw_set(name, leaf)?;
        if row.kind == Kind::Await {
            group_table(lua, waiting, group)?.raw_set(name, true)?;
        }
    }
    Ok(())
}

pub(super) fn group_table(lua: &Lua, tree: &Table, group: Option<&str>) -> mlua::Result<Table> {
    let Some(group) = group else {
        return Ok(tree.clone());
    };
    match tree.raw_get::<Value>(group)? {
        Value::Table(table) => Ok(table),
        _ => {
            let table = lua.create_table()?;
            tree.raw_set(group, table.clone())?;
            Ok(table)
        }
    }
}

/// The one function that gives an `Output` row to the VM. It returns a
/// status and never an error (ADR 0023 item 30).
pub(super) fn output_function(
    lua: &Lua,
    state: &Arc<RunState>,
    fallback: &LuaString,
    index: usize,
) -> mlua::Result<Function> {
    let state = Arc::clone(state);
    let fallback = fallback.clone();
    lua.create_function(move |lua, values: MultiValue| {
        let row = &BINDINGS[index];
        let reply = invoke_output(lua, &state, row, &values);
        Ok(match reply {
            Ok(_) => (true, Value::Nil),
            Err(refusal) => (
                false,
                refusal_value(lua, &state, row.path, refusal, &fallback),
            ),
        })
    })
}

fn invoke_output(
    lua: &Lua,
    state: &RunState,
    row: &Binding,
    values: &MultiValue,
) -> Result<Out, Refusal> {
    state.check_lua(lua)?;
    match catch_unwind(AssertUnwindSafe(|| {
        output_row_call(lua, state, row, values)
    })) {
        Ok(reply) => reply,
        Err(_) => {
            state.internal_failure();
            Err(Refusal::Run("failed inside the host"))
        }
    }
}

fn output_row_call(
    lua: &Lua,
    state: &RunState,
    row: &Binding,
    values: &MultiValue,
) -> Result<Out, Refusal> {
    match row.call {
        Call::Output(write) => write(lua, Host::new(state, None), values),
        Call::Frame(_) | Call::Host(_) => Err(Refusal::Run("takes fixed arguments")),
    }
}

/// The one call path of every indexed row. `frame` is `Some` only inside
/// the scope of a lending entry; this is the only function that knows how
/// the frame arrives (`design-r3.md` rule B8 item 3).
pub(super) fn dispatch_row(
    lua: &Lua,
    state: &RunState,
    frame: Option<&Frame<'_>>,
    fallback: &LuaString,
    (index, count, first, second, third, fourth, fifth): DispatchArgs,
) -> DispatchReply {
    let Some(row) = prelude_count(&index).and_then(|index| BINDINGS.get(index)) else {
        state.internal_failure();
        return (
            false,
            Value::String(fallback.clone()),
            Value::Nil,
            Value::Nil,
            Value::Nil,
        );
    };
    let count = prelude_count(&count).unwrap_or(usize::MAX);
    let args = Args::new([first, second, third, fourth, fifth]);
    let reply = invoke(lua, state, || {
        if count > row.arity {
            return Err(Refusal::Arity(row.arity));
        }
        row_call(lua, state, frame, row, &args)
    });
    match reply {
        Ok(Out::Nothing) => (true, Value::Number(0.0), Value::Nil, Value::Nil, Value::Nil),
        Ok(Out::One(value)) => (true, Value::Number(1.0), value, Value::Nil, Value::Nil),
        Ok(Out::Three(first, second, third)) => (true, Value::Number(3.0), first, second, third),
        Err(refusal) => (
            false,
            refusal_value(lua, state, row.path, refusal, fallback),
            Value::Nil,
            Value::Nil,
            Value::Nil,
        ),
    }
}

fn row_call(
    lua: &Lua,
    state: &RunState,
    frame: Option<&Frame<'_>>,
    row: &Binding,
    args: &Args,
) -> Result<Out, Refusal> {
    match row.call {
        Call::Frame(read) => match frame {
            Some(frame) => read(lua, frame, args),
            None => Err(Refusal::NoInput),
        },
        Call::Host(act) => act(lua, Host::new(state, frame), args),
        Call::Output(_) => Err(Refusal::Run("takes no fixed arguments")),
    }
}

/// A row index or an argument count that the prelude passed.
fn prelude_count(value: &Value) -> Option<usize> {
    match value {
        Value::Integer(number) => usize::try_from(*number).ok(),
        Value::Number(number) if number.is_finite() && number.fract() == 0.0 && *number >= 0.0 => {
            Some(*number as usize)
        }
        _ => None,
    }
}

/// Check the run before the body, and contain a panic of the body
/// (`design-r3.md` rule X11).
fn invoke(
    lua: &Lua,
    state: &RunState,
    body: impl FnOnce() -> Result<Out, Refusal>,
) -> Result<Out, Refusal> {
    state.check_lua(lua)?;
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(reply) => reply,
        Err(_) => {
            state.internal_failure();
            Err(Refusal::Run("failed inside the host"))
        }
    }
}

/// The Luau error value of a refusal. A VM error sets the latch when it
/// holds a refused allocation, and the script then gets the fixed text.
fn refusal_value(
    lua: &Lua,
    state: &RunState,
    path: &str,
    refusal: Refusal,
    fallback: &LuaString,
) -> Value {
    if let Refusal::Vm(error) = refusal {
        state.observe_callback_error(&error);
        return Value::String(fallback.clone());
    }
    let message = refusal_message(path, refusal);
    match lua.create_string(message) {
        Ok(message) => Value::String(message),
        Err(error) => {
            state.observe_callback_error(&error);
            Value::String(fallback.clone())
        }
    }
}

fn refusal_message(path: &str, refusal: Refusal) -> String {
    match refusal {
        Refusal::Argument { argument, expected } => {
            format!("api.{path}: {argument} must be {expected}")
        }
        Refusal::TextTooLong {
            argument,
            max_bytes,
        } => {
            format!("api.{path}: {argument} exceeds {max_bytes} bytes")
        }
        Refusal::Arity(arity) => refusal_arity_message(path, arity),
        Refusal::NoInput => {
            format!("api.{path}: game input is lent only to tick and onPaint")
        }
        Refusal::UnknownKey { context, key } => {
            format!("api.{path}: invalid-settings: unknown {context} key `{key}`")
        }
        other => refusal_plain(path, other),
    }
}

fn refusal_plain(path: &str, refusal: Refusal) -> String {
    match refusal {
        Refusal::Run(text) => format!("api.{path}: {text}"),
        Refusal::Detail(text) => format!("api.{path}: {text}"),
        Refusal::Seat(error) => format!("api.{path}: {error}"),
        Refusal::Vm(error) => format!("api.{path}: {error}"),
        _ => unreachable!(),
    }
}

fn refusal_arity_message(path: &str, arity: usize) -> String {
    if arity == 1 {
        format!("api.{path}: expects at most 1 argument")
    } else {
        format!("api.{path}: expects at most {arity} arguments")
    }
}

pub(super) fn print_refusal(refusal: Refusal) -> String {
    match refusal {
        Refusal::Run(text) => text.to_owned(),
        other => format!("print: {other:?}"),
    }
}
