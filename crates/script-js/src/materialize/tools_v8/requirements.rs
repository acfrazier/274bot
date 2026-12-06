//! Frozen `hasAllTools` and `hasToolReq` over the tool requirement rows.

use super::*;

/// Frozen `hasAllTools(reqs, skillLevel, count)`:
/// `reqs.every(r => hasToolReq(r, skillLevel, count))`.
pub(super) fn has_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: v8::Local<'s, v8::Value>,
    skill_level: v8::Local<'s, v8::Value>,
    count: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let skill_level = Callback::plain(scope, skill_level, "skillLevel");
    let count = Callback::plain(scope, count, "count");
    let every = get(scope, reqs, "every")?;
    if !every.is_function() {
        return Err(cb::type_error(scope, "reqs.every is not a function"));
    }
    // Array.prototype.every: length read once, holes skipped, first false exits.
    let length = get(scope, reqs, "length")?;
    let length = number(scope, length)?;
    let length = if length.is_nan() || length <= 0.0 {
        0
    } else {
        length.min(f64::from(u32::MAX)) as u32
    };
    let poll = Poll::default();
    let mut every = true;
    for index in 0..length {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = every_iteration(scope, &poll, reqs, index, skill_level, count);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            every = false;
            break;
        }
    }
    Ok(v8::Boolean::new(scope, every).into())
}

/// One `every` index: a hole is skipped (no JS runs, hence the [`Poll`]); a
/// failing requirement breaks.
pub(super) fn every_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    poll: &Poll,
    reqs: v8::Local<'s, v8::Value>,
    index: u32,
    skill_level: Callback<'s>,
    count: Callback<'s>,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    let present = cb::catching(scope, |s| reqs.to_object(s)?.has_index(s, index))?;
    if !present {
        return Ok(Flow::Continue(None));
    }
    let req = cb::get_index(scope, reqs, index)?;
    if has_tool_req(scope, req, skill_level, count)? {
        Ok(Flow::Continue(None))
    } else {
        Ok(Flow::Break(None))
    }
}

/// Frozen `hasToolReq(req, skillLevel, count)` for exact and native tiered rows.
pub(super) fn has_tool_req<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: v8::Local<'s, v8::Value>,
    skill_level: Callback<'s>,
    count: Callback<'s>,
) -> JsResult<'s, bool> {
    let kind = get(scope, req, "kind")?;
    if is_tiered(scope, kind) {
        let skill = get(scope, req, "skill")?;
        let level = skill_level.call(scope, &[skill])?;
        let Some(kind) = tiered_tool_kind(scope, skill) else {
            return Ok(false);
        };
        let best = native_best_tool(scope, kind, level, TierAvailability::Positive(count))?;
        return Ok(best.is_some());
    }
    let name = get(scope, req, "name")?;
    let have = count.call(scope, &[name])?;
    let min = get(scope, req, "min")?;
    let min = if min.is_null_or_undefined() {
        cb::num(scope, 1.0)
    } else {
        min
    };
    cb::ge(scope, have, min)
}

pub(super) fn is_tiered(scope: &mut v8::PinScope, kind: v8::Local<v8::Value>) -> bool {
    kind.is_string() && kind.to_rust_string_lossy(scope) == "tiered"
}

pub(super) fn tiered_tool_kind(
    scope: &mut v8::PinScope,
    skill: v8::Local<v8::Value>,
) -> Option<ToolKind> {
    if !skill.is_string() {
        return None;
    }
    let skill = skill.to_rust_string_lossy(scope);
    ToolKind::for_skill(&skill)
}
