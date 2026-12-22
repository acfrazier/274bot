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

use crate::js_engine::{CallArgs, JsResult, Scope, Val};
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
    super::callback_v8::install(runtime, "__rs2b0t_paint_jive", paint_jive_callback)
}

fn paint_jive_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    run(scope, args).map_err(|reason| scope.error(&reason))
}

fn run<'js>(scope: &Scope<'js>, args: CallArgs<'js>) -> Result<Val<'js>, String> {
    let op = js_string_arg(scope, &args.get(scope, 0));
    match op.as_str() {
        "scriptFrame" => frame::frame_cfg(scope, args.get(scope, 1), false),
        "jiveFrame" => frame::frame_cfg(scope, args.get(scope, 1), true),
        "frame" => frame::frame_plan(scope, args.get(scope, 1)),
        "construct" | "begin" | "progress" | "gains" | "levelRow" | "paintLevels" | "xpAtLevel"
        | "levelProgress" | "etaHours" => progress::run(scope, args, op.as_str()),
        other => text::run(scope, args, other),
    }
}
