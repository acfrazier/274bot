//! Native half of the upstream `AgilityCourseBot` compatibility shim
//! (`src/bot/api/bot/AgilityCourseBot.ts`).
//!
//! The bot object stays the authored instance state: subclasses read and write
//! `course` and `laps`, and the private step index lives under a symbol key the
//! shim passes in. Every step goes through the instance (`log`, `logResync`,
//! `currentName`) so subclass overrides apply, as in the upstream body.

use super::callback_v8 as cb;
use crate::runtime::v8_runtime::Runtime;

type Value<'s> = v8::Local<'s, v8::Value>;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_agility_course_bot", callback)
}

fn callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = dispatch(scope, args);
    cb::finish(scope, rv, result);
}

fn dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let op = args.get(0).to_rust_string_lossy(scope);
    let step_key = args.get(1);
    let bot = args.get(2);
    match op.as_str() {
        "currentName" => current_name(scope, bot, step_key),
        "courseNames" => cb::get(scope, bot, "course"),
        "advance" => advance(scope, bot, step_key),
        "resyncTo" => resync_to(scope, bot, step_key, args.get(3)),
        _ => Err(cb::type_error(scope, "unknown AgilityCourseBot operation")),
    }
}

/// `this[key]` for a symbol key (getters run; nullish receivers throw).
fn get_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: Value<'s>,
    key: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    cb::catching(scope, |s| target.to_object(s)?.get(s, key))
}

/// `return this.course[this.step]`.
fn current_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: Value<'s>,
    step_key: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let course = cb::get(scope, bot, "course")?;
    let step = get_key(scope, bot, step_key)?;
    cb::catching(scope, |s| course.to_object(s)?.get(s, step))
}

/// `this.step++; if (this.step >= this.course.length) { this.step = 0; this.laps++; this.log(...) }`.
fn advance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: Value<'s>,
    step_key: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let old = get_key(scope, bot, step_key)?;
    let old = cb::number(scope, old)?;
    let next = cb::num(scope, old + 1.0);
    cb::assign(scope, bot, step_key, next)?;

    let course = cb::get(scope, bot, "course")?;
    let length = cb::get(scope, course, "length")?;
    let next = get_key(scope, bot, step_key)?;
    if cb::ge(scope, next, length)? {
        let zero = cb::num(scope, 0.0);
        cb::assign(scope, bot, step_key, zero)?;
        let laps = cb::get(scope, bot, "laps")?;
        let laps = cb::number(scope, laps)?;
        let laps = cb::num(scope, laps + 1.0);
        let key = cb::string(scope, "laps");
        cb::assign(scope, bot, key, laps)?;
        let laps = cb::get(scope, bot, "laps")?;
        let laps = cb::to_string(scope, laps)?;
        let message = cb::string(scope, &format!("lap {laps} complete"));
        cb::call_method(scope, bot, "log", &[message], "this.log")?;
    }
    Ok(v8::undefined(scope).into())
}

/// `indexOf(name)`, then `logResync(change)`, then the step write.
fn resync_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: Value<'s>,
    step_key: Value<'s>,
    name: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let course = cb::get(scope, bot, "course")?;
    let idx = cb::call_method(scope, course, "indexOf", &[name], "this.course.indexOf")?;
    if idx.is_number() && idx.number_value(scope) == Some(-1.0) {
        return Ok(v8::Boolean::new(scope, false).into());
    }
    let step = get_key(scope, bot, step_key)?;
    let step = cb::to_string(scope, step)?;
    let current = cb::call_method(scope, bot, "currentName", &[], "this.currentName")?;
    let current = cb::to_string(scope, current)?;
    let idx_text = cb::to_string(scope, idx)?;
    let name_text = cb::to_string(scope, name)?;
    let change = cb::string(
        scope,
        &format!("step {step} ({current}) -> {idx_text} ({name_text})"),
    );
    cb::call_method(scope, bot, "logResync", &[change], "this.logResync")?;
    cb::assign(scope, bot, step_key, idx)?;
    Ok(v8::Boolean::new(scope, true).into())
}
