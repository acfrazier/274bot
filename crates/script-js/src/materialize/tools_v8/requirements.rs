//! Frozen `hasAllTools` and `hasToolReq` over the tool requirement rows.

use super::*;

/// Frozen `hasAllTools(reqs, skillLevel, count)`:
/// `reqs.every(r => hasToolReq(r, skillLevel, count))`.
pub(super) fn has_all<'js>(
    scope: &mut Scope<'js>,
    reqs: Val<'js>,
    skill_level: Val<'js>,
    count: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let skill_level = Callback::plain(scope, skill_level, "skillLevel");
    let count = Callback::plain(scope, count, "count");
    let every = get(scope, &reqs, "every")?;
    if !every.is_function() {
        return Err(cb::type_error(scope, "reqs.every is not a function"));
    }
    let length = get(scope, &reqs, "length")?;
    let length = number(scope, &length)?;
    let length = if length.is_nan() || length <= 0.0 {
        0
    } else {
        length.min(f64::from(u32::MAX)) as u32
    };
    let poll = Poll::default();
    let mut every = true;
    for index in 0..length {
        if !every_iteration(scope, &poll, &reqs, index, &skill_level, &count)? {
            every = false;
            break;
        }
    }
    Ok(scope.bool(every))
}

/// One `every` index: a hole is skipped (no JS runs, hence the [`Poll`]); a
/// failing requirement ends the scan with `false`.
fn every_iteration<'js>(
    scope: &mut Scope<'js>,
    poll: &Poll,
    reqs: &Val<'js>,
    index: u32,
    skill_level: &Callback<'js>,
    count: &Callback<'js>,
) -> JsResult<'js, bool> {
    poll.check(scope)?;
    if !cb::has_index(scope, reqs, index)? {
        return Ok(true);
    }
    let req = cb::get_index(scope, reqs, index)?;
    has_tool_req(scope, &req, skill_level, count)
}

/// Frozen `hasToolReq(req, skillLevel, count)` for exact and native tiered rows.
pub(super) fn has_tool_req<'js>(
    scope: &mut Scope<'js>,
    req: &Val<'js>,
    skill_level: &Callback<'js>,
    count: &Callback<'js>,
) -> JsResult<'js, bool> {
    let kind = get(scope, req, "kind")?;
    if is_tiered(&kind) {
        let skill = get(scope, req, "skill")?;
        let level = skill_level.call(scope, std::slice::from_ref(&skill))?;
        let Some(kind) = tiered_tool_kind(&skill) else {
            return Ok(false);
        };
        let best = native_best_tool(
            scope,
            kind,
            &level,
            &TierAvailability::Positive(count.clone()),
        )?;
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

pub(super) fn is_tiered(kind: &Val<'_>) -> bool {
    kind.as_rust_string().as_deref() == Some("tiered")
}

pub(super) fn tiered_tool_kind(skill: &Val<'_>) -> Option<ToolKind> {
    let skill = skill.as_rust_string()?;
    ToolKind::for_skill(&skill)
}
