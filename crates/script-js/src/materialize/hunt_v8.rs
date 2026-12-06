//! `__rs2b0t_hunt(op, family, ...)`: the synchronous half of the hunt
//! Task classes (`crate::compat::hunt` rows over `script::hunt`). One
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
use crate::machine::Ended;
use crate::materialize::value_v8;
use crate::runtime::v8_runtime::Runtime;
use script::hunt::fight::{FightKind, HoldKind, RetreatKind, WalkSpotKind};
use script::hunt::lair::Enter;
use script::hunt::{self, Ended as HuntEnded, Host, Kind, HOOKS};
use serde_json::Value;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    callback_v8::install(runtime, "__rs2b0t_hunt", hunt_callback)?;
    callback_v8::install(runtime, "__rs2b0t_hunt_logic", logic_callback)?;
    callback_v8::install(runtime, "__rs2b0t_enclave_targets", enclave_targets)?;
    callback_v8::install(runtime, "__rs2b0t_hunt_dose", dose_callback)
}

/// `__rs2b0t_hunt_logic(name, ...args)`: one frozen hunting function
/// (`script::hunt::catalog::call`) over the caller's plain arguments.
fn logic_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let name = args.get(0).to_rust_string_lossy(scope);
    let mut values = Vec::with_capacity(args.length().max(1) as usize - 1);
    for i in 1..args.length() {
        let arg = args.get(i);
        values.push(if arg.is_undefined() {
            Value::Null
        } else {
            value_v8::from_v8(scope, arg).unwrap_or(Value::Null)
        });
    }
    let result = match script::hunt::catalog::call(&name, &values) {
        Ok(value) => match value_v8::to_v8(scope, &value) {
            Ok(value) => Ok(value),
            Err(e) => Err(callback_v8::type_error(scope, &e.to_string())),
        },
        Err(message) => Err(callback_v8::not_impl(
            scope,
            message.trim_start_matches("not impl: "),
        )),
    };
    callback_v8::finish(scope, rv, result);
}

/// Frozen `enclaveTargets(site, mode)`: the Rust adapter owns the enclave
/// decision and returns the caller's original object for every other site.
fn enclave_targets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = enclave_target_value(scope, args.get(0), args.get(1));
    callback_v8::finish(scope, rv, result);
}

fn enclave_target_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    site: v8::Local<'s, v8::Value>,
    mode: v8::Local<'s, v8::Value>,
) -> callback_v8::JsResult<'s, v8::Local<'s, v8::Value>> {
    let key = callback_v8::get(scope, site, "key")?;
    if !key.strict_equals(callback_v8::string(scope, "gutanoth-blue")) {
        return Ok(site);
    }
    let demons = mode.strict_equals(callback_v8::string(scope, "demons"));
    let dragons = mode.strict_equals(callback_v8::string(scope, "dragons"));
    let global = scope.get_current_context().global(scope);
    let object = callback_v8::get(scope, global.into(), "Object")?;
    let assign = callback_v8::get(scope, object, "assign")?;
    let clone = v8::Object::new(scope);
    let target: v8::Local<v8::Value> = clone.into();
    callback_v8::call(scope, assign, object, &[target, site], "Object.assign")?;

    let target = if demons {
        "Greater demon"
    } else {
        "Blue dragon"
    };
    let bones = if demons { "Ashes" } else { "Dragon bones" };
    let target_name = callback_v8::string(scope, target);
    set_enclave_property(scope, clone, "target", target_name)?;
    let bones_name = callback_v8::string(scope, bones);
    set_enclave_property(scope, clone, "bones", bones_name)?;
    if demons || dragons {
        let also_hunt = v8::undefined(scope).into();
        set_enclave_property(scope, clone, "alsoHunt", also_hunt)?;
    } else {
        let greater_demon = callback_v8::string(scope, "Greater demon");
        let also_hunt = v8::Array::new_with_elements(scope, &[greater_demon]).into();
        set_enclave_property(scope, clone, "alsoHunt", also_hunt)?;
    }
    Ok(clone.into())
}

fn set_enclave_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    name: &str,
    value: v8::Local<'s, v8::Value>,
) -> callback_v8::JsResult<'s, ()> {
    let name = callback_v8::string(scope, name);
    callback_v8::catching(scope, |s| target.set(s, name, value)).map(|_| ())
}

/// Frozen `doseToDrink(count, doses)`: the smallest held dose form, the
/// caller's `count` asked in the frozen order (last dose form first).
fn dose_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let count = args.get(0);
    let doses: Vec<String> = value_v8::from_v8(scope, args.get(1)).unwrap_or_default();
    let recv = v8::undefined(scope).into();
    let mut result = Ok(v8::null(scope).into());
    for name in doses.iter().rev() {
        let arg = callback_v8::string(scope, name);
        let held = callback_v8::call(scope, count, recv, &[arg], "count")
            .and_then(|held| callback_v8::number(scope, held));
        match held {
            Ok(held) if held > 0.0 => {
                result = Ok(arg);
                break;
            }
            Ok(_) => {}
            Err(throw) => {
                result = Err(throw);
                break;
            }
        }
    }
    callback_v8::finish(scope, rv, result);
}

fn hunt_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let op = args.get(0).to_rust_string_lossy(scope);
    let family = args.get(1).to_rust_string_lossy(scope);
    let result = match op.as_str() {
        "begin" => begin(scope, &family, args.get(2)),
        "validate" | "blocksLoot" => read(scope, &op, &family, args.get(2), args.get(3)),
        // Frozen `feePrepaid(site)`: the script's module-level paid-for key.
        "feePrepaid" => {
            let key = args.get(2).to_rust_string_lossy(scope);
            Ok(v8::Boolean::new(scope, script::hunt::lair::fee_paid_for(&key)).into())
        }
        "reset" | "interruptWatch" if family == FightKind::NAME => {
            let token = token(scope, args.get(2));
            if op == "reset" {
                script::hunt::fight::reset(token);
            } else {
                script::hunt::fight::interrupt_watch(token);
            }
            Ok(v8::undefined(scope).into())
        }
        _ => Err(callback_v8::not_impl(scope, &format!("hunt {op} {family}"))),
    };
    callback_v8::finish(scope, rv, result);
}

fn token(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> u64 {
    value
        .number_value(scope)
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map_or(0, |n| n as u64)
}

fn begin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    family: &str,
    site: v8::Local<'s, v8::Value>,
) -> callback_v8::JsResult<'s, v8::Local<'s, v8::Value>> {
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

fn read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &str,
    family: &str,
    token: v8::Local<'s, v8::Value>,
    hooks: v8::Local<'s, v8::Value>,
) -> callback_v8::JsResult<'s, v8::Local<'s, v8::Value>> {
    let token = self::token(scope, token);
    let mut host = V8Host {
        scope,
        hooks,
        held: vec![None; HOOKS.len()],
        thrown: None,
    };
    let answer = match (op, family) {
        ("blocksLoot", FightKind::NAME) => {
            hunt::with_session::<FightKind, _>(token, &mut host, script::hunt::fight::blocks_loot)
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
        // A token this isolate never began reads false, as a dead one did.
        None => Ok(v8::Boolean::new(scope, false).into()),
        Some(Ok(value)) => Ok(v8::Boolean::new(scope, value).into()),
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
struct V8Host<'a, 's, 'i> {
    scope: &'a mut v8::PinScope<'s, 'i>,
    hooks: v8::Local<'s, v8::Value>,
    held: Vec<Option<v8::Local<'s, v8::Value>>>,
    thrown: Option<Throw<'s>>,
}

impl<'s> V8Host<'_, 's, '_> {
    fn hook(&mut self, hook: usize) -> Result<v8::Local<'s, v8::Value>, Ended> {
        if let Some(func) = self.held.get(hook).copied().flatten() {
            return Ok(func);
        }
        let name = HOOKS.get(hook).copied().unwrap_or("");
        match callback_v8::get(self.scope, self.hooks, name) {
            Ok(func) => {
                if let Some(slot) = self.held.get_mut(hook) {
                    *slot = Some(func);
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

impl Host for V8Host<'_, '_, '_> {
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
        let value = match callback_v8::call(self.scope, func, self.hooks, &argv, name) {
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
