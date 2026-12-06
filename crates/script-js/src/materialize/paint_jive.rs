//! In-isolate Jive helper.
//!
//! XpTracker baselines, levelRow formats, paintLevels room, and
//! scriptFrame/jiveFrame branding live here. JS only marshals reader
//! callbacks and applies returned paint ops. Not a FlatBuffer RPC.

mod format;
mod frame;
mod js;
mod ops;
mod progress;
mod text;
mod wrap;

use crate::materialize::js_values::js_string_arg;
use crate::runtime::v8_runtime::Runtime;
use std::cell::RefCell;
use std::collections::HashMap;

const JIVE_ACCENT: &str = "#e05be0";
const JIVE_BYLINE: &str = "Jive scripts";
const COMBAT_SKILLS: &[&str] = &[
    "attack",
    "strength",
    "defence",
    "hitpoints",
    "ranged",
    "magic",
    "prayer",
];
const DEFAULT_EMPTY: &str = "no experience yet";
const DEFAULT_DOCK: &str = "chatbox";
const MAX_LEVEL: i32 = 99;

thread_local! {
    static STATE: RefCell<JiveState> = RefCell::new(JiveState::default());
}

#[derive(Default)]
struct JiveState {
    next_id: u32,
    baselines: HashMap<u32, HashMap<String, i32>>,
}

pub(crate) fn reset() {
    STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.baselines.clear();
        st.next_id = 0;
    });
}

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    let name = v8::String::new(scope, "__rs2b0t_paint_jive")
        .ok_or_else(|| "paint jive name".to_string())?;
    let func = v8::Function::new(scope, paint_jive_callback)
        .ok_or_else(|| "paint jive function".to_string())?;
    global
        .set(scope, name.into(), func.into())
        .ok_or_else(|| "paint jive set".to_string())?;
    Ok(())
}

fn paint_jive_callback(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    match run(scope, &args) {
        Ok(value) => rv.set(value),
        Err(reason) => match v8::String::new(scope, &reason) {
            Some(msg) => {
                let exc = v8::Exception::error(scope, msg);
                scope.throw_exception(exc);
            }
            None => rv.set(v8::undefined(scope).into()),
        },
    }
}

fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let op = js_string_arg(scope, args.get(0));
    match op.as_str() {
        "scriptFrame" => frame::frame_cfg(scope, args.get(1), false),
        "jiveFrame" => frame::frame_cfg(scope, args.get(1), true),
        "frame" => frame::frame_plan(scope, args.get(1)),
        "construct" | "begin" | "progress" | "gains" | "levelRow" | "paintLevels"
        | "xpAtLevel" | "levelProgress" | "etaHours" => {
            progress::run(scope, args, op.as_str())
        }
        other => text::run(scope, args, other),
    }
}
