//! The canvas the shims paint into: its begin, style reads, text
//! measurement, and the end of an `onPaint` pass.

use super::{reply, small_integer, string, text, throw_error, Args};

pub(super) fn canvas_begin<'s>(_: &mut v8::PinScope<'s, '_>, _: Args<'s>, mut rv: v8::ReturnValue) {
    script::canvas::begin();
    rv.set_null();
}

pub(super) fn canvas_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    rv: v8::ReturnValue,
) {
    let prop = text(scope, &args, 0);
    reply(scope, rv, &script::canvas::get_style(&prop));
}

pub(super) fn canvas_get_num<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let prop = text(scope, &args, 0);
    rv.set_double(script::canvas::get_number(&prop));
}

pub(super) fn canvas_fill_gradient_id<'s>(
    _: &mut v8::PinScope<'s, '_>,
    _: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(script::canvas::fill_gradient_id());
}

pub(super) fn canvas_measure_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let text = text(scope, &args, 0);
    match script::canvas::measure_text(&text) {
        Ok(width) => rv.set_double(width),
        Err(error) => throw_error(scope, &error.to_string()),
    }
}

pub(super) fn canvas_onpaint_done<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let kind = small_integer(args.get(0)).unwrap_or(0);
    let message = string(scope, args.get(1));
    script::canvas::onpaint_done(kind, message.as_deref());
    rv.set_null();
}
