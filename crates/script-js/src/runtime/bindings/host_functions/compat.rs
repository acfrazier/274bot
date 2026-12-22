//! Host functions that hand a request to one compat module's dispatcher, and
//! the clue and inspect reads that sit beside them.

use super::{dispatch, facts, reply, Args};
use crate::js_engine::{JsResult, Scope, Val};

pub(super) fn duel<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    dispatch(scope, &args, |_, request| {
        crate::compat::economy::duel::dispatch(request)
    })
}

pub(super) fn autocast<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    dispatch(scope, &args, crate::compat::autocast::dispatch)
}

pub(super) fn prayer<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    dispatch(scope, &args, crate::compat::prayer::dispatch)
}

pub(super) fn special<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    dispatch(scope, &args, crate::compat::special::dispatch)
}

pub(super) fn quest_journal<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    dispatch(scope, &args, |_, request| {
        crate::compat::quest_journal::dispatch(request)
    })
}

pub(super) fn clue<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    dispatch(scope, &args, crate::compat::clue_host::dispatch)
}

/// The live clue's paint rows: the clue machine's own `paint` answer.
pub(super) fn clue_paint<'js>(scope: &mut Scope<'js>, _: Args<'js>) -> JsResult<'js, Val<'js>> {
    let rows = crate::compat::clue_host::dispatch(None, &serde_json::json!({ "op": "paint" }));
    reply(scope, &rows)
}

pub(super) fn fire<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    dispatch(scope, &args, |_, request| {
        crate::compat::economy::fire::dispatch(request)
    })
}

pub(super) fn clue_requirements<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(wilderness) = facts(scope).map(|facts| facts.wilderness.clone()) else {
        return Ok(scope.undefined());
    };
    crate::materialize::clue_requirements_v8::requirements(scope, args, &*wilderness)
}

pub(super) fn inspect<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    dispatch(scope, &args, |_, request| {
        crate::scene::inspect_wait::dispatch(request)
    })
}
