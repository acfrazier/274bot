//! `__rs2b0t_hunt(op, family, ...)`: the synchronous half of the hunt
//! Task classes (`crate::compat::hunt` rows over `crate::hunt`). One
//! native call per class method:
//!
//! - `('begin', family, site)` mints a session token and keeps its site;
//! - `('validate', family, token, hooks)` / `('blocksLoot', 'hunt-fight',
//!   token, hooks)` read the script's getters and `inArea` predicate off
//!   `hooks` through the callback path, then answer from the policy;
//! - `('reset' | 'interruptWatch', 'hunt-fight', token)`.
//!
//! A getter that throws rethrows here unchanged. Nothing is sent to the
//! host: the asynchronous half (`execute`) is one machine run.

use super::callback_v8::{self, Throw};
use crate::hunt::fight::{FightKind, HoldKind, RetreatKind, WalkSpotKind};
use crate::hunt::lair::Enter;
use crate::hunt::{self, Ended as HuntEnded, Host, Kind, HOOKS};
use crate::js_engine::{CallArgs, Obj, Scope, Val};
use crate::machine::Ended;
use crate::materialize::value_v8;
use crate::runtime::v8_runtime::Runtime;
use serde_json::Value;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    callback_v8::install(runtime, "__rs2b0t_hunt", hunt_callback)?;
    callback_v8::install(runtime, "__rs2b0t_hunt_logic", logic_callback)?;
    callback_v8::install(runtime, "__rs2b0t_enclave_targets", enclave_targets)?;
    callback_v8::install(runtime, "__rs2b0t_hunt_dose", dose_callback)
}

/// `__rs2b0t_hunt_logic(name, ...args)`: one frozen hunting function
/// (`crate::hunt::catalog::call`) over the caller's plain arguments.
fn logic_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> callback_v8::JsResult<'js, Val<'js>> {
    let name = callback_v8::to_string(scope, &args.get(scope, 0))?;
    let mut values = Vec::with_capacity(args.len().saturating_sub(1));
    for i in 1..args.len() {
        let arg = args.get(scope, i);
        values.push(if arg.is_undefined() {
            Value::Null
        } else {
            value_v8::from_v8(scope, arg).unwrap_or(Value::Null)
        });
    }
    match crate::hunt::catalog::call(&name, &values) {
        Ok(value) => value_v8::to_v8(scope, &value)
            .map_err(|e| callback_v8::type_error(scope, &e.to_string())),
        Err(message) => Err(callback_v8::not_impl(
            scope,
            message.trim_start_matches("not impl: "),
        )),
    }
}

/// Frozen `enclaveTargets(site, mode)`: the Rust adapter owns the enclave
/// decision and returns the caller's original object for every other site.
fn enclave_targets<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> callback_v8::JsResult<'js, Val<'js>> {
    enclave_target_value(scope, args.get(scope, 0), args.get(scope, 1))
}

fn enclave_target_value<'js>(
    scope: &Scope<'js>,
    site: Val<'js>,
    mode: Val<'js>,
) -> callback_v8::JsResult<'js, Val<'js>> {
    let site_obj = scope.to_object(&site)?;
    let key = site_obj.get(scope, "key")?;
    if !key.strict_equals(&callback_v8::string(scope, "gutanoth-blue")) {
        return Ok(site);
    }
    let demons = mode.strict_equals(&callback_v8::string(scope, "demons"));
    let dragons = mode.strict_equals(&callback_v8::string(scope, "dragons"));
    let global = scope.global();
    let object = global.get(scope, "Object")?;
    let assign = callback_v8::get(scope, &object, "assign")?;
    let clone = scope.new_object()?;
    let _ = callback_v8::call(
        scope,
        &assign,
        object,
        &[clone.clone().into_val(), site.clone()],
        "Object.assign",
    )?;

    let target = if demons {
        "Greater demon"
    } else {
        "Blue dragon"
    };
    let bones = if demons { "Ashes" } else { "Dragon bones" };
    let target_name = callback_v8::string(scope, target);
    set_enclave_property(scope, &clone, "target", target_name)?;
    let bones_name = callback_v8::string(scope, bones);
    set_enclave_property(scope, &clone, "bones", bones_name)?;
    if demons || dragons {
        set_enclave_property(scope, &clone, "alsoHunt", scope.undefined())?;
    } else {
        let also_hunt = scope.new_array()?;
        also_hunt.set(scope, 0, callback_v8::string(scope, "Greater demon"))?;
        set_enclave_property(scope, &clone, "alsoHunt", also_hunt.into_val())?;
    }
    Ok(clone.into_val())
}

fn set_enclave_property<'js>(
    scope: &Scope<'js>,
    target: &Obj<'js>,
    name: &str,
    value: Val<'js>,
) -> callback_v8::JsResult<'js, ()> {
    target.set(scope, name, value)
}

/// Frozen `doseToDrink(count, doses)`: the smallest held dose form, the
/// caller's `count` asked in the frozen order (last dose form first).
fn dose_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> callback_v8::JsResult<'js, Val<'js>> {
    let count = args.get(scope, 0);
    let doses: Vec<String> = value_v8::from_v8(scope, args.get(scope, 1)).unwrap_or_default();
    for name in doses.iter().rev() {
        let arg = callback_v8::string(scope, name);
        let held = callback_v8::call(
            scope,
            &count,
            scope.undefined(),
            std::slice::from_ref(&arg),
            "count",
        )
        .and_then(|held| callback_v8::number(scope, &held));
        match held {
            Ok(held) if held > 0.0 => return Ok(arg),
            Ok(_) => {}
            Err(throw) => return Err(throw),
        }
    }
    Ok(scope.null())
}

fn hunt_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> callback_v8::JsResult<'js, Val<'js>> {
    let op = callback_v8::to_string(scope, &args.get(scope, 0))?;
    let family = callback_v8::to_string(scope, &args.get(scope, 1))?;
    match op.as_str() {
        "begin" => begin(scope, &family, args.get(scope, 2)),
        "validate" | "blocksLoot" => {
            read(scope, &op, &family, args.get(scope, 2), args.get(scope, 3))
        }
        "feePrepaid" => {
            let key = callback_v8::to_string(scope, &args.get(scope, 2))?;
            Ok(scope.bool(crate::hunt::lair::fee_paid_for(&key)))
        }
        "reset" | "interruptWatch" if family == FightKind::NAME => {
            let token = token(scope, &args.get(scope, 2));
            if op == "reset" {
                crate::hunt::fight::reset(token);
            } else {
                crate::hunt::fight::interrupt_watch(token);
            }
            Ok(scope.undefined())
        }
        _ => Err(callback_v8::not_impl(scope, &format!("hunt {op} {family}"))),
    }
}

fn token<'js>(scope: &Scope<'js>, value: &Val<'js>) -> u64 {
    scope
        .to_js_number(value)
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map_or(0, |n| n as u64)
}

fn begin<'js>(
    scope: &Scope<'js>,
    family: &str,
    site: Val<'js>,
) -> callback_v8::JsResult<'js, Val<'js>> {
    let site: Value = match value_v8::from_v8(scope, site) {
        Ok(site @ Value::Object(_)) => site,
        _ => {
            return Err(callback_v8::type_error(
                scope,
                "hunt site must be an object",
            ))
        }
    };
    let token = match family {
        FightKind::NAME => hunt::begin_session::<FightKind>(&site),
        HoldKind::NAME => hunt::begin_session::<HoldKind>(&site),
        RetreatKind::NAME => hunt::begin_session::<RetreatKind>(&site),
        WalkSpotKind::NAME => hunt::begin_session::<WalkSpotKind>(&site),
        Enter::NAME => hunt::begin_session::<Enter>(&site),
        _ => {
            return Err(callback_v8::not_impl(
                scope,
                &format!("hunt begin {family}"),
            ))
        }
    };
    Ok(callback_v8::num(scope, token as f64))
}

fn read<'js>(
    scope: &mut Scope<'js>,
    op: &str,
    family: &str,
    token: Val<'js>,
    hooks: Val<'js>,
) -> callback_v8::JsResult<'js, Val<'js>> {
    let token = self::token(scope, &token);
    let mut host = V8Host {
        scope,
        hooks,
        held: vec![None; HOOKS.len()],
        thrown: None,
    };
    let answer = match (op, family) {
        ("blocksLoot", FightKind::NAME) => {
            hunt::with_session::<FightKind, _>(token, &mut host, crate::hunt::fight::blocks_loot)
                .map(ended)
        }
        ("validate", FightKind::NAME) => validate::<FightKind>(token, &mut host),
        ("validate", HoldKind::NAME) => validate::<HoldKind>(token, &mut host),
        ("validate", RetreatKind::NAME) => validate::<RetreatKind>(token, &mut host),
        ("validate", WalkSpotKind::NAME) => validate::<WalkSpotKind>(token, &mut host),
        ("validate", Enter::NAME) => validate::<Enter>(token, &mut host),
        _ => {
            let scope = host.scope;
            return Err(callback_v8::not_impl(scope, &format!("hunt {op} {family}")));
        }
    };
    let V8Host { scope, thrown, .. } = host;
    match answer {
        None => Ok(scope.bool(false)),
        Some(Ok(value)) => Ok(scope.bool(value)),
        Some(Err(Ended)) => Err(thrown.unwrap_or(Throw::Terminated)),
    }
}

fn validate<K: Kind>(token: u64, host: &mut dyn Host) -> Option<Result<bool, Ended>> {
    hunt::with_session::<K, _>(token, host, K::validate).map(ended)
}

/// A hunt step's `Err` is the session's end: the caller reads it as `Ended`.
fn ended<T, E>(result: Result<T, E>) -> Result<T, Ended> {
    result.map_err(|_| Ended)
}

/// The class's `hooks` object as the hunt host: each hook is read once,
/// when first needed, and called with `this = hooks`.
struct V8Host<'a, 'js> {
    scope: &'a mut Scope<'js>,
    hooks: Val<'js>,
    held: Vec<Option<Val<'js>>>,
    thrown: Option<Throw<'js>>,
}

impl<'js> V8Host<'_, 'js> {
    fn hook(&mut self, hook: usize) -> Result<Val<'js>, Ended> {
        if let Some(func) = self.held.get(hook).cloned().flatten() {
            return Ok(func);
        }
        let name = HOOKS.get(hook).copied().unwrap_or("");
        match callback_v8::get(self.scope, &self.hooks, name) {
            Ok(func) => {
                if let Some(slot) = self.held.get_mut(hook) {
                    *slot = Some(func.clone());
                }
                Ok(func)
            }
            Err(throw) => {
                self.thrown = Some(throw);
                Err(Ended)
            }
        }
    }
}

impl Host for V8Host<'_, '_> {
    fn has(&mut self, hook: usize) -> bool {
        self.thrown.is_none()
            && self
                .hook(hook)
                .is_ok_and(|func| !func.is_null_or_undefined())
    }

    fn ask(&mut self, hook: usize, args: &[Value]) -> Result<Value, HuntEnded> {
        if self.thrown.is_some() {
            return Err(HuntEnded);
        }
        let func = self.hook(hook).map_err(|_| HuntEnded)?;
        let name = HOOKS.get(hook).copied().unwrap_or("hook");
        let mut argv = Vec::with_capacity(args.len());
        for arg in args {
            match value_v8::to_v8(self.scope, arg) {
                Ok(value) => argv.push(value),
                Err(e) => {
                    self.thrown = Some(callback_v8::type_error(self.scope, &e.to_string()));
                    return Err(HuntEnded);
                }
            }
        }
        let value = match callback_v8::call(self.scope, &func, self.hooks.clone(), &argv, name) {
            Ok(value) => value,
            Err(throw) => {
                self.thrown = Some(throw);
                return Err(HuntEnded);
            }
        };
        if value.is_promise() {
            let feature = format!("{name} returned a promise; a synchronous answer is required");
            self.thrown = Some(callback_v8::not_impl(self.scope, &feature));
            return Err(HuntEnded);
        }
        Ok(value_v8::from_v8(self.scope, value).unwrap_or(Value::Null))
    }
}
