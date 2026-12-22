//! The `scriptFrame` / `jiveFrame` configuration and the `frame` plan the
//! caller applies: the strip, the rail on the first page, and the footer.

use super::js::{
    js_obj_opt_string, js_obj_string, js_obj_string_array, js_string_array_value, set,
};
use super::{DEFAULT_DOCK, JIVE_ACCENT, JIVE_BYLINE};
use crate::js_engine::{Obj, Scope, Val};
use crate::materialize::js_values::js_string;
use crate::materialize::paint_chrome::{rail_select, strip_select};

/// The `scriptFrame` / `jiveFrame` configuration: the frame's dock and accent
/// (what `Paint.begin` needs) plus the strip, rail and byline inputs. Returned
/// before the frame begins, because the strip spends a dock row and `begin`
/// resets the budget.
pub(super) fn frame_cfg<'js>(
    scope: &Scope<'js>,
    opts: Val<'js>,
    jive: bool,
) -> Result<Val<'js>, String> {
    let script = js_obj_string(scope, &opts, "script", "");
    let dock = js_obj_string(scope, &opts, "dock", DEFAULT_DOCK);
    let key_opt = js_obj_opt_string(scope, &opts, "key");
    let (accent, byline, key) = frame_look(scope, &opts, jive, &script, key_opt);
    let obj = scope
        .new_object()
        .map_err(|_| "js object alloc failed".to_string())?;
    for (name, value) in [
        ("dock", dock),
        ("accent", accent),
        ("byline", byline),
        ("key", key),
        ("script", script),
    ] {
        let value = js_string(scope, &value)?;
        set(scope, &obj, name, value)?;
    }
    let status = js_obj_opt_string(scope, &opts, "status").unwrap_or_default();
    let status = js_string(scope, &status)?;
    set(scope, &obj, "status", status)?;
    frame_lists(scope, &obj, &opts)?;
    Ok(obj.into_val())
}

/// The accent, byline and key of a frame. A jive frame is always branded;
/// a script frame takes the caller's accent and byline when it gives them.
fn frame_look<'js>(
    scope: &Scope<'js>,
    opts: &Val<'js>,
    jive: bool,
    script: &str,
    key_opt: Option<String>,
) -> (String, String, String) {
    if jive {
        let key = key_opt.unwrap_or_else(|| format!("jive:{script}"));
        return (JIVE_ACCENT.to_string(), JIVE_BYLINE.to_string(), key);
    }
    let accent = js_obj_string(scope, opts, "accent", JIVE_ACCENT);
    let byline = js_obj_string(scope, opts, "byline", JIVE_BYLINE);
    let key = key_opt.unwrap_or_else(|| script.to_string());
    (accent, byline, key)
}

/// Writes the frame's `pages` and `sections` lists onto its config object.
fn frame_lists<'js>(scope: &Scope<'js>, obj: &Obj<'js>, opts: &Val<'js>) -> Result<(), String> {
    for (name, values) in [
        ("pages", js_obj_string_array(scope, opts, "pages")?),
        ("sections", js_obj_string_array(scope, opts, "sections")?),
    ] {
        let value = js_string_array_value(
            scope,
            &values.iter().map(String::as_str).collect::<Vec<_>>(),
        )?;
        set(scope, obj, name, value)?;
    }
    Ok(())
}

/// The inputs a frame plan reads from its config, in the order they are read.
struct PlanInputs {
    key: String,
    script: String,
    byline: String,
    status: String,
    pages: Vec<String>,
    sections: Vec<String>,
}

fn read_plan_inputs<'js>(scope: &Scope<'js>, cfg: &Val<'js>) -> Result<PlanInputs, String> {
    Ok(PlanInputs {
        key: js_obj_string(scope, cfg, "key", ""),
        script: js_obj_string(scope, cfg, "script", ""),
        byline: js_obj_string(scope, cfg, "byline", JIVE_BYLINE),
        status: js_obj_opt_string(scope, cfg, "status").unwrap_or_default(),
        pages: js_obj_string_array(scope, cfg, "pages")?,
        sections: js_obj_string_array(scope, cfg, "sections")?,
    })
}

/// The `frame` plan for a `frame_cfg`: a branded strip, a rail only on the
/// first page, and a byline, as the paint calls the caller's frame must make.
/// The strip and rail selections are resolved here (the chrome store is Rust
/// state), so JS applies the plan without a decision of its own.
pub(super) fn frame_plan<'js>(scope: &Scope<'js>, cfg: Val<'js>) -> Result<Val<'js>, String> {
    let inputs = read_plan_inputs(scope, &cfg)?;
    let page = strip_select(scope, &inputs.key, &inputs.pages)?;
    let rail_on = inputs.pages.first().is_some_and(|first| *first == page);
    let section = if rail_on {
        rail_select(scope, &inputs.key, &inputs.sections)?
    } else {
        String::new()
    };
    Ok(plan_object(scope, &inputs, &page, &section, rail_on)?.into_val())
}

fn plan_object<'js>(
    scope: &Scope<'js>,
    inputs: &PlanInputs,
    page: &str,
    section: &str,
    rail_on: bool,
) -> Result<Obj<'js>, String> {
    let obj = scope
        .new_object()
        .map_err(|_| "js object alloc failed".to_string())?;
    let page_value = js_string(scope, page)?;
    set(scope, &obj, "page", page_value)?;
    let section_value = js_string(scope, section)?;
    set(scope, &obj, "section", section_value)?;
    let ops = plan_ops(scope, inputs, page, section, rail_on)?;
    set(scope, &obj, "ops", ops)?;
    Ok(obj)
}

/// The strip, the rail (first page only) and the footer, in apply order.
fn plan_ops<'js>(
    scope: &Scope<'js>,
    inputs: &PlanInputs,
    page: &str,
    section: &str,
    rail_on: bool,
) -> Result<Val<'js>, String> {
    let ops = scope
        .new_array()
        .map_err(|_| "js array alloc failed".to_string())?;
    let pages_value = js_string_array_value(
        scope,
        &inputs.pages.iter().map(String::as_str).collect::<Vec<_>>(),
    )?;
    let status_value = js_string(scope, &inputs.status)?;
    let script_value = js_string(scope, &inputs.script)?;
    let page_value = js_string(scope, page)?;
    let key_value = js_string(scope, &inputs.key)?;
    push_frame_op(
        scope,
        &ops,
        0,
        "strip",
        vec![
            key_value,
            pages_value,
            status_value,
            script_value,
            page_value,
        ],
    )?;
    let mut next = 1usize;
    if rail_on {
        let sections_value = js_string_array_value(
            scope,
            &inputs
                .sections
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        )?;
        let selected = js_string(scope, section)?;
        let key_value = js_string(scope, &inputs.key)?;
        push_frame_op(
            scope,
            &ops,
            next,
            "rail",
            vec![key_value, sections_value, selected],
        )?;
        next += 1;
    }
    let byline_value = js_string(scope, &inputs.byline)?;
    push_frame_op(scope, &ops, next, "footer", vec![byline_value])?;
    Ok(ops.into_val())
}

/// One `{ m, a }` entry of a frame plan: the frame method to call and its
/// arguments, in the order the caller applies them.
fn push_frame_op<'js>(
    scope: &Scope<'js>,
    ops: &crate::js_engine::Arr<'js>,
    index: usize,
    method: &str,
    args: Vec<Val<'js>>,
) -> Result<(), String> {
    let call = scope
        .new_object()
        .map_err(|_| "js object alloc failed".to_string())?;
    let name = js_string(scope, method)?;
    set(scope, &call, "m", name)?;
    let list = scope
        .new_array()
        .map_err(|_| "js array alloc failed".to_string())?;
    for (i, value) in args.into_iter().enumerate() {
        list.set(scope, i, value)
            .map_err(|_| "js frame arg set failed".to_string())?;
    }
    set(scope, &call, "a", list.into_val())?;
    ops.set(scope, index, call.into_val())
        .map_err(|_| "js frame op set failed".to_string())?;
    Ok(())
}
