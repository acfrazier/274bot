//! Native half of the upstream `AgilityCourseBot` compatibility shim
//! (`src/bot/api/bot/AgilityCourseBot.ts`).
//!
//! The bot object stays the authored instance state: subclasses read and write
//! `course` and `laps`, and the private step index lives under a symbol key the
//! shim passes in. Every step goes through the instance (`log`, `logResync`,
//! `currentName`) so subclass overrides apply, as in the upstream body.

use super::callback_v8::{self as cb, CallArgs, JsResult, Scope, Val};
use crate::runtime::v8_runtime::Runtime;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_agility_course_bot", callback)
}

fn callback<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let op = scope.to_js_string(&args.get(scope, 0)).unwrap_or_default();
    let step_key = args.get(scope, 1);
    let bot = args.get(scope, 2);
    match op.as_str() {
        "currentName" => current_name(scope, &bot, &step_key),
        "courseNames" => cb::get(scope, &bot, "course"),
        "advance" => advance(scope, &bot, &step_key),
        "resyncTo" => {
            let name = args.get(scope, 3);
            resync_to(scope, &bot, &step_key, &name)
        }
        _ => Err(cb::type_error(scope, "unknown AgilityCourseBot operation")),
    }
}

/// `this[key]` for a symbol key (getters run; nullish receivers throw).
fn get_key<'js>(scope: &Scope<'js>, target: &Val<'js>, key: &Val<'js>) -> JsResult<'js, Val<'js>> {
    scope.to_object(target)?.get_val(scope, key)
}

/// `return this.course[this.step]`.
fn current_name<'js>(
    scope: &Scope<'js>,
    bot: &Val<'js>,
    step_key: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let course = cb::get(scope, bot, "course")?;
    let step = get_key(scope, bot, step_key)?;
    get_key(scope, &course, &step)
}

/// `this.step++; if (this.step >= this.course.length) { this.step = 0; this.laps++; this.log(...) }`.
fn advance<'js>(
    scope: &Scope<'js>,
    bot: &Val<'js>,
    step_key: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let old = get_key(scope, bot, step_key)?;
    let old = cb::number(scope, &old)?;
    let next = cb::num(scope, old + 1.0);
    cb::assign(scope, bot.clone(), step_key.clone(), next)?;

    let course = cb::get(scope, bot, "course")?;
    let length = cb::get(scope, &course, "length")?;
    let next = get_key(scope, bot, step_key)?;
    if cb::ge(scope, next, length)? {
        let zero = cb::num(scope, 0.0);
        cb::assign(scope, bot.clone(), step_key.clone(), zero)?;
        let laps = cb::get(scope, bot, "laps")?;
        let laps = cb::number(scope, &laps)?;
        let laps = cb::num(scope, laps + 1.0);
        let key = cb::string(scope, "laps");
        cb::assign(scope, bot.clone(), key, laps)?;
        let laps = cb::get(scope, bot, "laps")?;
        let laps = cb::to_string(scope, &laps)?;
        let message = cb::string(scope, &format!("lap {laps} complete"));
        cb::call_method(scope, bot, "log", &[message], "this.log")?;
    }
    Ok(scope.undefined())
}

/// `indexOf(name)`, then `logResync(change)`, then the step write.
fn resync_to<'js>(
    scope: &Scope<'js>,
    bot: &Val<'js>,
    step_key: &Val<'js>,
    name: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let course = cb::get(scope, bot, "course")?;
    let idx = cb::call_method(
        scope,
        &course,
        "indexOf",
        std::slice::from_ref(name),
        "this.course.indexOf",
    )?;
    if idx.as_f64() == Some(-1.0) {
        return Ok(scope.bool(false));
    }
    let step = get_key(scope, bot, step_key)?;
    let step = cb::to_string(scope, &step)?;
    let current = cb::call_method(scope, bot, "currentName", &[], "this.currentName")?;
    let current = cb::to_string(scope, &current)?;
    let idx_text = cb::to_string(scope, &idx)?;
    let name_text = cb::to_string(scope, name)?;
    let change = cb::string(
        scope,
        &format!("step {step} ({current}) -> {idx_text} ({name_text})"),
    );
    cb::call_method(scope, bot, "logResync", &[change], "this.logResync")?;
    cb::assign(scope, bot.clone(), step_key.clone(), idx)?;
    Ok(scope.bool(true))
}
