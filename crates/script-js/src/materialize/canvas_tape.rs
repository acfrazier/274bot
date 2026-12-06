//! Typed canvas op tape: one crossing per recorded-op flush.
//!
//! The PRELUDE paint ctx records its calls into a `Float64Array` plus a
//! deduplicated string table instead of making one `__rs2b0t_canvas_*` call per
//! member. `__rs2b0t_canvas_submit` replays that tape in order onto the
//! isolate recorder ([`crate::canvas`]), so the recorded ops are the ops the
//! script made, in the order it made them. Not a FlatBuffer RPC and not a host
//! game-action wire.
//!
//! Op codes and arity are mirrored by the PRELUDE's `CANVAS_OP` table; a tape
//! that does not decode is an error the ctx throws, never a silently dropped
//! frame.

use crate::runtime::v8_runtime::Runtime;
use std::cell::RefCell;

const SET: i64 = 1;
const SET_NUM: i64 = 2;
const FILL_GRADIENT: i64 = 3;
const FILL_RECT: i64 = 4;
const FILL_TEXT: i64 = 5;
const SAVE: i64 = 6;
const RESTORE: i64 = 7;
const BEGIN_PATH: i64 = 8;
const CLOSE_PATH: i64 = 9;
const MOVE_TO: i64 = 10;
const LINE_TO: i64 = 11;
const QUAD_TO: i64 = 12;
const ARC: i64 = 13;
const FILL: i64 = 14;
const STROKE: i64 = 15;
const CLIP: i64 = 16;
const CREATE_LINEAR: i64 = 17;
const CREATE_RADIAL: i64 = 18;
const ADD_STOP: i64 = 19;

/// Arguments per op code; `None` is a malformed tape.
fn arity(op: i64) -> Option<usize> {
    Some(match op {
        SET | SET_NUM | MOVE_TO | LINE_TO => 2,
        FILL_GRADIENT => 1,
        FILL_TEXT | ADD_STOP => 3,
        FILL_RECT | QUAD_TO | CREATE_LINEAR => 4,
        ARC | CREATE_RADIAL => 6,
        SAVE | RESTORE | BEGIN_PATH | CLOSE_PATH | FILL | STROKE | CLIP => 0,
        _ => return None,
    })
}

/// The reused read and decode buffers for the typed tape (no per-flush allocation).
struct TapeBuffers {
    bytes: Vec<u8>,
    ops: Vec<f64>,
}

thread_local! {
    static TAPE: RefCell<TapeBuffers> = const {
        RefCell::new(TapeBuffers {
            bytes: Vec::new(),
            ops: Vec::new(),
        })
    };
}

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    let name = v8::String::new(scope, "__rs2b0t_canvas_submit")
        .ok_or_else(|| "canvas tape name".to_string())?;
    let func =
        v8::Function::new(scope, submit_callback).ok_or_else(|| "canvas tape fn".to_string())?;
    global
        .set(scope, name.into(), func.into())
        .ok_or_else(|| "canvas tape set".to_string())?;
    Ok(())
}

fn submit_callback(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    // `undefined` on success, the message on failure: the ctx throws it so a
    // bad op reads like the call-site error the per-member path raised.
    if let Err(msg) = run(scope, &args) {
        if let Some(text) = v8::String::new(scope, &msg) {
            rv.set(text.into());
        }
    }
}

fn run(scope: &mut v8::PinScope, args: &v8::FunctionCallbackArguments) -> Result<(), String> {
    let strs = string_table(scope, args.get(1))?;
    let view = v8::Local::<v8::ArrayBufferView>::try_from(args.get(0))
        .map_err(|_| "canvas tape: expected a Float64Array".to_string())?;
    TAPE.with(|tape| -> Result<(), String> {
        let mut tape = tape.borrow_mut();
        let TapeBuffers { bytes, ops } = &mut *tape;
        read_bytes(bytes, view)?;
        decode_ops(bytes, ops);
        replay(ops, &strs)
    })
}

/// Copy the view's bytes into `bytes`. A short read or a length that is not a
/// whole number of 8-byte ops is an error.
fn read_bytes(bytes: &mut Vec<u8>, view: v8::Local<v8::ArrayBufferView>) -> Result<(), String> {
    let len = view.byte_length();
    bytes.clear();
    bytes.resize(len, 0);
    let written = view.copy_contents(bytes.as_mut_slice());
    if written != len || !len.is_multiple_of(8) {
        return Err(format!("canvas tape: read {written} of {len} bytes"));
    }
    Ok(())
}

/// Decode the bytes as native-endian `f64` words, in order.
fn decode_ops(bytes: &[u8], ops: &mut Vec<f64>) {
    ops.clear();
    ops.extend(
        bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| f64::from_ne_bytes(*c)),
    );
}

/// The ctx's deduplicated string table: prop names, text and colors.
fn string_table(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Vec<String>, String> {
    let arr = v8::Local::<v8::Array>::try_from(value)
        .map_err(|_| "canvas tape: expected a string table".to_string())?;
    let len = arr.length();
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let item = arr
            .get_index(scope, i)
            .ok_or_else(|| "canvas tape: string table read failed".to_string())?;
        out.push(item.to_rust_string_lossy(scope));
    }
    Ok(out)
}

/// A string-table index argument. Only the ctx writes these: an in-range
/// index, never a negative one.
fn str_arg(strs: &[String], v: f64) -> &str {
    let index = if v >= 0.0 { v as usize } else { usize::MAX };
    strs.get(index).map(String::as_str).unwrap_or("")
}

fn replay(tape: &[f64], strs: &[String]) -> Result<(), String> {
    let mut i = 0usize;
    while i < tape.len() {
        let op = tape[i];
        let Some(n) = arity(op as i64) else {
            return Err(format!("canvas tape: bad op {op}"));
        };
        let args = tape
            .get(i + 1..i + 1 + n)
            .ok_or_else(|| "canvas tape: truncated args".to_string())?;
        apply(op as i64, args, strs)?;
        i += 1 + n;
    }
    Ok(())
}

/// Route one decoded op to its family.
fn apply(op: i64, args: &[f64], strs: &[String]) -> Result<(), String> {
    match op {
        SET | SET_NUM | FILL_GRADIENT | FILL_RECT | FILL_TEXT | SAVE | RESTORE => {
            style_op(op, args, strs);
            Ok(())
        }
        BEGIN_PATH | CLOSE_PATH | MOVE_TO | LINE_TO | QUAD_TO | ARC | FILL | STROKE | CLIP => {
            path_op(op, args)
        }
        CREATE_LINEAR | CREATE_RADIAL | ADD_STOP => gradient_op(op, args, strs),
        _ => unreachable!("arity() admits only the codes above"),
    }
}

/// Style, fill and state ops: colors, numbers, rectangles, text, save/restore.
fn style_op(op: i64, args: &[f64], strs: &[String]) {
    match op {
        SET => script::canvas::set_style(str_arg(strs, args[0]), str_arg(strs, args[1])),
        SET_NUM => script::canvas::set_number(str_arg(strs, args[0]), args[1]),
        FILL_GRADIENT => script::canvas::set_fill_gradient(args[0] as u32),
        FILL_RECT => script::canvas::fill_rect(args[0], args[1], args[2], args[3]),
        FILL_TEXT => script::canvas::fill_text(str_arg(strs, args[0]), args[1], args[2]),
        SAVE => script::canvas::save(),
        RESTORE => script::canvas::restore(),
        _ => unreachable!("arity() admits only the codes above"),
    }
}

/// Path and paint ops: path construction, curves, arcs, fill, stroke and clip.
fn path_op(op: i64, args: &[f64]) -> Result<(), String> {
    match op {
        BEGIN_PATH => script::canvas::begin_path(),
        CLOSE_PATH => script::canvas::close_path(),
        MOVE_TO => script::canvas::move_to(args[0], args[1]),
        LINE_TO => script::canvas::line_to(args[0], args[1]),
        QUAD_TO => script::canvas::quadratic_curve_to(args[0], args[1], args[2], args[3]),
        ARC => script::canvas::arc(args[0], args[1], args[2], args[3], args[4], args[5] != 0.0)
            .map_err(|error| error.to_string())?,
        FILL => script::canvas::fill(),
        STROKE => script::canvas::stroke(),
        CLIP => script::canvas::clip(),
        _ => unreachable!("arity() admits only the codes above"),
    }
    Ok(())
}

/// Gradient ops. The ctx assigns the same ids the recorder does (creation
/// order), so `addColorStop` and `fillStyle = gradient` reference them
/// without a return crossing.
fn gradient_op(op: i64, args: &[f64], strs: &[String]) -> Result<(), String> {
    match op {
        CREATE_LINEAR => {
            script::canvas::create_linear(args[0], args[1], args[2], args[3])
                .map_err(|error| error.to_string())?;
        }
        CREATE_RADIAL => {
            script::canvas::create_radial(args[0], args[1], args[2], args[3], args[4], args[5])
                .map_err(|error| error.to_string())?;
        }
        ADD_STOP => script::canvas::add_color_stop(args[0] as u32, args[1], str_arg(strs, args[2]))
            .map_err(|error| error.to_string())?,
        _ => unreachable!("arity() admits only the codes above"),
    }
    Ok(())
}
