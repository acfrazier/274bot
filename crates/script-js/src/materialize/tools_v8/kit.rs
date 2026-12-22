//! Frozen missing-label and tool-kit label lists.

use super::*;

pub(super) fn missing_labels<'js>(
    scope: &mut Scope<'js>,
    reqs: Val<'js>,
    skill_level: Val<'js>,
    count: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let skill_level = Callback::plain(scope, skill_level, "skillLevel");
    let count = Callback::plain(scope, count, "count");
    let labels = scope.new_array()?;
    let reqs = ForOf::open(scope, reqs, "reqs")?;
    while let Some(req) = reqs.step(scope)? {
        let body = missing_label_body(scope, &req, &labels, &skill_level, &count);
        reqs.body(scope, body)?;
    }
    Ok(labels.into_val())
}

fn missing_label_body<'js>(
    scope: &mut Scope<'js>,
    req: &Val<'js>,
    labels: &Arr<'js>,
    skill_level: &Callback<'js>,
    count: &Callback<'js>,
) -> JsResult<'js, ()> {
    if has_tool_req(scope, req, skill_level, count)? {
        return Ok(());
    }
    let kind = get(scope, req, "kind")?;
    let label = if is_tiered(&kind) {
        get(scope, req, "label")?
    } else {
        get(scope, req, "name")?
    };
    push(scope, labels, label)
}

/// The output array and the two callbacks the kit-label loop reads through.
struct KitCtx<'js> {
    labels: Arr<'js>,
    skill_level: Callback<'js>,
    count: Callback<'js>,
}

pub(super) fn tool_kit_label<'js>(
    scope: &mut Scope<'js>,
    reqs: Val<'js>,
    skill_level: Val<'js>,
    count: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let length = get(scope, &reqs, "length")?;
    if length.as_f64() == Some(0.0) {
        return Ok(cb::string(scope, "gear"));
    }
    let map = get(scope, &reqs, "map")?;
    if !map.is_function() {
        return Err(cb::type_error(scope, "reqs.map is not a function"));
    }
    let ctx = KitCtx {
        labels: scope.new_array()?,
        skill_level: Callback::plain(scope, skill_level, "skillLevel"),
        count: Callback::plain(scope, count, "count"),
    };
    let length = cb::array_length(scope, &reqs)?;
    let poll = Poll::default();
    for index in 0..length {
        poll.check(scope)?;
        if !cb::has_index(scope, &reqs, index)? {
            continue;
        }
        let req = cb::get_index(scope, &reqs, index)?;
        let label = kit_label(scope, &req, &ctx)?;
        ctx.labels.set(scope, index as usize, label)?;
    }
    let separator = cb::string(scope, " + ");
    cb::call_method(scope, &ctx.labels.into_val(), "join", &[separator], "join")
}

/// One requirement's kit label: the held tier's name, or the row's own label.
fn kit_label<'js>(
    scope: &mut Scope<'js>,
    req: &Val<'js>,
    ctx: &KitCtx<'js>,
) -> JsResult<'js, Val<'js>> {
    let kind = get(scope, req, "kind")?;
    if !is_tiered(&kind) {
        return get(scope, req, "name");
    }
    let skill = get(scope, req, "skill")?;
    let level = ctx.skill_level.call(scope, std::slice::from_ref(&skill))?;
    let held = match tiered_tool_kind(&skill) {
        Some(kind) => native_best_tool(
            scope,
            kind,
            &level,
            &TierAvailability::Positive(ctx.count.clone()),
        )?,
        None => None,
    };
    match held {
        Some(name) => Ok(cb::string(scope, name)),
        None => {
            let label = get(scope, req, "label")?;
            let label = cb::to_string(scope, &label)?;
            Ok(cb::string(scope, &format!("{label} (bronze→rune)")))
        }
    }
}
