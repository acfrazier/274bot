//! Frozen missing-label and tool-kit label lists.

use super::*;

pub(super) fn missing_labels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: v8::Local<'s, v8::Value>,
    skill_level: v8::Local<'s, v8::Value>,
    count: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let skill_level = Callback::plain(scope, skill_level, "skillLevel");
    let count = Callback::plain(scope, count, "count");
    let labels = v8::Array::new(scope, 0);
    let reqs = ForOf::open(scope, reqs, "reqs")?;
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = missing_label_iteration(scope, &reqs, labels, skill_level, count);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            break;
        }
    }
    Ok(labels.into())
}

pub(super) fn missing_label_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: &ForOf<'s>,
    labels: v8::Local<'s, v8::Array>,
    skill_level: Callback<'s>,
    count: Callback<'s>,
) -> JsResult<'s, Flow<'s>> {
    let Some(req) = reqs.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let body = missing_label_body(scope, req, labels, skill_level, count);
    reqs.body(scope, body)?;
    Ok(Flow::Continue(None))
}

fn missing_label_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: v8::Local<'s, v8::Value>,
    labels: v8::Local<'s, v8::Array>,
    skill_level: Callback<'s>,
    count: Callback<'s>,
) -> JsResult<'s, ()> {
    if has_tool_req(scope, req, skill_level, count)? {
        return Ok(());
    }
    let kind = get(scope, req, "kind")?;
    let label = if is_tiered(scope, kind) {
        get(scope, req, "label")?
    } else {
        get(scope, req, "name")?
    };
    let index = labels.length();
    cb::catching(scope, |s| labels.set_index(s, index, label))?;
    Ok(())
}

/// The output array and the two callbacks the kit-label loop reads through.
#[derive(Clone, Copy)]
struct KitCtx<'s> {
    labels: v8::Local<'s, v8::Array>,
    skill_level: Callback<'s>,
    count: Callback<'s>,
}

pub(super) fn tool_kit_label<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: v8::Local<'s, v8::Value>,
    skill_level: v8::Local<'s, v8::Value>,
    count: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let length = get(scope, reqs, "length")?;
    if length.is_number() && length.number_value(scope) == Some(0.0) {
        return Ok(cb::string(scope, "gear"));
    }
    let map = get(scope, reqs, "map")?;
    if !map.is_function() {
        return Err(cb::type_error(scope, "reqs.map is not a function"));
    }
    let ctx = KitCtx {
        labels: v8::Array::new(scope, 0),
        skill_level: Callback::plain(scope, skill_level, "skillLevel"),
        count: Callback::plain(scope, count, "count"),
    };
    let length = cb::array_length(scope, reqs)?;
    let poll = Poll::default();
    for index in 0..length {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = tool_kit_label_iteration(scope, &poll, reqs, index, ctx);
        cb::iteration(scope, flow)?;
    }
    let separator = cb::string(scope, " + ");
    cb::call_method(scope, ctx.labels.into(), "join", &[separator], "join")
}

fn tool_kit_label_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    poll: &Poll,
    reqs: v8::Local<'s, v8::Value>,
    index: u32,
    ctx: KitCtx<'s>,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    if !cb::has_index(scope, reqs, index)? {
        return Ok(Flow::Continue(None));
    }
    let req = cb::get_index(scope, reqs, index)?;
    let label = kit_label(scope, req, ctx)?;
    cb::catching(scope, |s| ctx.labels.set_index(s, index, label))?;
    Ok(Flow::Continue(None))
}

/// One requirement's kit label: the held tier's name, or the row's own label.
fn kit_label<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: v8::Local<'s, v8::Value>,
    ctx: KitCtx<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let kind = get(scope, req, "kind")?;
    if !is_tiered(scope, kind) {
        return get(scope, req, "name");
    }
    let skill = get(scope, req, "skill")?;
    let level = ctx.skill_level.call(scope, &[skill])?;
    let held = match tiered_tool_kind(scope, skill) {
        Some(kind) => native_best_tool(scope, kind, level, TierAvailability::Positive(ctx.count))?,
        None => None,
    };
    match held {
        Some(name) => Ok(cb::string(scope, name)),
        None => {
            let label = get(scope, req, "label")?;
            let label = cb::to_string(scope, label)?;
            Ok(cb::string(scope, &format!("{label} (bronze→rune)")))
        }
    }
}
