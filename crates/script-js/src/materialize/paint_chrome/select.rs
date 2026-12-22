//! Selection bands: strip and rail choose one name from a list, and tabs
//! spend their own rows. The stored choice persists across frames.

use super::js::{js_string, js_string_arg, js_string_array};
use super::state::STATE;
use super::{PAD, RAIL_W, TAB_H, TAB_INSET, TAB_TRAIL};
use crate::js_engine::{CallArgs, Scope, Val};

pub(super) fn run<'js>(
    scope: &Scope<'js>,
    op: &str,
    args: &CallArgs<'js>,
) -> Result<Val<'js>, String> {
    match op {
        "strip" => strip_op(scope, args),
        "rail" => rail_op(scope, args),
        "tabs" => tabs_op(scope, args),
        other => Err(format!("unknown paint chrome selection op {other}")),
    }
}

fn strip_op<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Result<Val<'js>, String> {
    let id = js_string_arg(scope, &args.get(scope, 1));
    let names = js_string_array(scope, &args.get(scope, 2))?;
    let selected = super::strip_select(scope, &id, &names)?;
    js_string(scope, &selected)
}

fn rail_op<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Result<Val<'js>, String> {
    let id = js_string_arg(scope, &args.get(scope, 1));
    let names = js_string_array(scope, &args.get(scope, 2))?;
    let selected = super::rail_select(scope, &id, &names)?;
    if !names.is_empty() {
        STATE.with(|s| {
            let mut state = s.borrow_mut();
            if !state.collapsed {
                state.body_x = RAIL_W + PAD;
            }
        });
    }
    js_string(scope, &selected)
}

fn tabs_op<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Result<Val<'js>, String> {
    let id = js_string_arg(scope, &args.get(scope, 1));
    let names = js_string_array(scope, &args.get(scope, 2))?;
    let selected = STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.consume(TAB_INSET + TAB_H + TAB_TRAIL);
        st.resolve(scope, &format!("tabs:{id}"), &names)
    })?;
    js_string(scope, &selected)
}
