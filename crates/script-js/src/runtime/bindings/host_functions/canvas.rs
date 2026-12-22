//! The canvas the shims paint into: its begin, style reads, text
//! measurement, and the end of an `onPaint` pass.

use super::{reply, small_integer, string, text, Args};
use crate::js_engine::{JsResult, Scope, Val};

pub(super) fn canvas_begin<'js>(scope: &mut Scope<'js>, _: Args<'js>) -> JsResult<'js, Val<'js>> {
    script::canvas::begin();
    Ok(scope.null())
}

pub(super) fn canvas_get<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    let prop = text(scope, &args, 0);
    reply(scope, &script::canvas::get_style(&prop))
}

pub(super) fn canvas_get_num<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let prop = text(scope, &args, 0);
    Ok(scope.num(script::canvas::get_number(&prop)))
}

pub(super) fn canvas_fill_gradient_id<'js>(
    scope: &mut Scope<'js>,
    _: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    Ok(scope.int(script::canvas::fill_gradient_id()))
}

pub(super) fn canvas_measure_text<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let text = text(scope, &args, 0);
    match script::canvas::measure_text(&text) {
        Ok(width) => Ok(scope.num(width)),
        Err(error) => Err(scope.error_val(&error.to_string())),
    }
}

pub(super) fn canvas_onpaint_done<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let kind = small_integer(&args.get(scope, 0)).unwrap_or(0);
    let message = string(scope, args.get(scope, 1));
    script::canvas::onpaint_done(kind, message.as_deref());
    Ok(scope.null())
}
