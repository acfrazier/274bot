//! Host functions that hand a request to one compat module's dispatcher, and
//! the clue and inspect reads that sit beside them.

use super::{dispatch, reply, Args, HostFacts};

pub(super) fn duel<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, |_, request| {
        crate::compat::economy::duel::dispatch(request)
    });
}

pub(super) fn autocast<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, crate::compat::autocast::dispatch);
}

pub(super) fn prayer<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, crate::compat::prayer::dispatch);
}

pub(super) fn special<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, crate::compat::special::dispatch);
}

pub(super) fn quest_journal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    rv: v8::ReturnValue,
) {
    dispatch(scope, &args, rv, |_, request| {
        crate::compat::quest_journal::dispatch(request)
    });
}

pub(super) fn clue<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, crate::compat::clue_host::dispatch);
}

/// The live clue's paint rows: the clue machine's own `paint` answer.
pub(super) fn clue_paint<'s>(scope: &mut v8::PinScope<'s, '_>, _: Args<'s>, rv: v8::ReturnValue) {
    let rows = crate::compat::clue_host::dispatch(None, &serde_json::json!({ "op": "paint" }));
    reply(scope, rv, &rows);
}

pub(super) fn fire<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, |_, request| {
        crate::compat::economy::fire::dispatch(request)
    });
}

pub(super) fn clue_requirements<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    rv: v8::ReturnValue,
) {
    let Some(wilderness) = scope
        .get_slot::<HostFacts>()
        .map(|facts| facts.wilderness.clone())
    else {
        return;
    };
    crate::materialize::clue_requirements_v8::requirements(scope, args, rv, &*wilderness);
}

pub(super) fn inspect<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, |_, request| {
        crate::scene::inspect_wait::dispatch(request)
    });
}
