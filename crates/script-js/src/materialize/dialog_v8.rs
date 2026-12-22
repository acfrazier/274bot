//! Quest `pickPreferred(options, prefer)` as one native call:
//! `__rs2b0t_pick_preferred(options, prefer)` returns the index of the
//! frozen pick ([`crate::task::dialog::pick_preferred`]) or `-1`. JavaScript
//! passes the option and fragment strings and maps the index back.

use super::callback_v8::{self, CallArgs, JsResult, Scope, Val};
use crate::materialize::value_v8;
use crate::runtime::v8_runtime::Runtime;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    callback_v8::install(runtime, "__rs2b0t_pick_preferred", pick_preferred)?;
    callback_v8::install(runtime, "__rs2b0t_pick_by_line", pick_by_line)?;
    callback_v8::install(runtime, "__rs2b0t_is_underground", is_underground)?;
    callback_v8::install(runtime, "__rs2b0t_needs_hop", needs_hop)
}

fn pick_preferred<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let options = value_v8::from_v8::<Vec<String>>(scope, args.get(scope, 0));
    let prefer = value_v8::from_v8::<Vec<String>>(scope, args.get(scope, 1));
    match (options, prefer) {
        (Ok(options), Ok(prefer)) => {
            let index = crate::task::dialog::pick_preferred(&options, &prefer);
            Ok(callback_v8::num(scope, index.map_or(-1.0, |i| i as f64)))
        }
        _ => Err(callback_v8::type_error(
            scope,
            "pickPreferred: options and prefer must be string arrays",
        )),
    }
}

fn pick_by_line<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let lines = value_v8::from_v8::<Vec<String>>(scope, args.get(scope, 0));
    let options = value_v8::from_v8::<Vec<String>>(scope, args.get(scope, 1));
    let rules = value_v8::from_v8::<Vec<crate::task::dialog::LineRule>>(scope, args.get(scope, 2));
    match (lines, options, rules) {
        (Ok(lines), Ok(options), Ok(rules)) => Ok(
            match crate::task::dialog::pick_by_line(&lines, &options, &rules) {
                Some(index) => callback_v8::string(scope, &options[index]),
                None => scope.null(),
            },
        ),
        _ => Err(callback_v8::type_error(
            scope,
            "pickByLine: lines, options, and rules must have the frozen string-array shapes",
        )),
    }
}

fn is_underground<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let z = callback_v8::number(scope, &args.get(scope, 0))?;
    Ok(scope.bool(crate::compat::reach_entity::is_underground_z(z)))
}

fn needs_hop<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let here_z = callback_v8::number(scope, &args.get(scope, 0))?;
    let anchor_z = callback_v8::number(scope, &args.get(scope, 1))?;
    Ok(scope.bool(crate::compat::reach_entity::needs_hop_z(here_z, anchor_z)))
}
