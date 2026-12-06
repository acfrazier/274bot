//! Synchronous native half of the upstream `BankMagicBot` and `fireStaves`
//! shims (`__rs2b0t_bank_magic(op, …)`): the staff constants and pick, the bank
//! access fallback, and the fire-staff task's guard and wield-ready predicate.
//! The async methods run in the `bank_magic` step machine
//! (`compat/bank_magic.rs`).

use super::callback_v8::{self as cb, Callback, Flow, JsResult, Poll};
use crate::compat::bank_magic::{fire_staves, FIRE_STAFF, NATURE_RUNE};
use crate::runtime::v8_runtime::Runtime;

type Value<'s> = v8::Local<'s, v8::Value>;

// `api/magic/BankMagicBot.ts:13`.
const BOOTH_NAME: &str = "Bank booth";
const BOOTH_OP: &str = "Use-quickly";
// `api/magic/BankMagicBot.ts:59`: the menu ops that wield or wear an item.
const WIELD_OPS: [&str; 3] = ["wield", "wear", "equip"];

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_bank_magic", bank_magic)
}

fn bank_magic<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = dispatch(scope, &args);
    cb::finish(scope, rv, result);
}

fn dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, Value<'s>> {
    let op = args.get(0).to_rust_string_lossy(scope);
    match op.as_str() {
        "fireStaves" => fire_staves_table(scope),
        "pickFireStaff" => pick_fire_staff(scope, args),
        "booth" => booth(scope),
        "bankAccess" => bank_access(scope, args.get(1), args.get(2)),
        "fireStaffValidate" => fire_staff_validate_op(scope, args),
        "wieldReady" => wield_ready_op(scope, args),
        _ => Err(cb::not_impl(scope, "BankMagicBot operation")),
    }
}

/// `pickFireStaff(list, has)`: the first staff name the caller's `has` accepts.
fn pick_fire_staff<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, Value<'s>> {
    let has = Callback::plain(scope, args.get(2), "has");
    let found = find_staff(scope, args.get(1), &Probe::Callback(has))?;
    Ok(found.unwrap_or_else(|| v8::undefined(scope).into()))
}

fn fire_staff_validate_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, Value<'s>> {
    let valid = fire_staff_validate(scope, args.get(1), args.get(2), args.get(3), args.get(4))?;
    Ok(v8::Boolean::new(scope, valid).into())
}

fn wield_ready_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, Value<'s>> {
    let ready = wield_ready(scope, args.get(1), args.get(2), args.get(3))?;
    Ok(v8::Boolean::new(scope, ready).into())
}

/// `{ NATURE_RUNE, FIRE_STAFF, FIRE_STAVES }`.
fn fire_staves_table<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    let names: Vec<Value> = fire_staves()
        .iter()
        .map(|name| cb::string(scope, name))
        .collect();
    let staves = v8::Array::new_with_elements(scope, &names).into();
    let nature_rune = cb::string(scope, NATURE_RUNE);
    let fire_staff = cb::string(scope, FIRE_STAFF);
    cb::object(
        scope,
        &[
            ("NATURE_RUNE", nature_rune),
            ("FIRE_STAFF", fire_staff),
            ("FIRE_STAVES", staves),
        ],
    )
}

/// The booth `bankAccess` falls back to and `openResolvedBank` opens.
fn booth<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    let name = cb::string(scope, BOOTH_NAME);
    let op = cb::string(scope, BOOTH_OP);
    cb::object(scope, &[("name", name), ("op", op)])
}

/// `bank?.npcAccess ?? bank?.access ?? booth`.
fn bank_access<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bank: Value<'s>,
    booth: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    if bank.is_null_or_undefined() {
        return Ok(booth);
    }
    for key in ["npcAccess", "access"] {
        let access = cb::get(scope, bank, key)?;
        if !access.is_null_or_undefined() {
            return Ok(access);
        }
    }
    Ok(booth)
}

/// What `find_staff` asks of each staff name.
enum Probe<'s> {
    /// The caller's `has(name)`.
    Callback(Callback<'s>),
    /// `Equipment.contains(name)`.
    Worn(Value<'s>),
}

impl<'s> Probe<'s> {
    fn accepts(&self, scope: &mut v8::PinScope<'s, '_>, name: Value<'s>) -> JsResult<'s, bool> {
        match self {
            Self::Callback(has) => has.truthy(scope, &[name]),
            Self::Worn(equipment) => {
                let worn =
                    cb::call_method(scope, *equipment, "contains", &[name], "Equipment.contains")?;
                Ok(cb::truthy(scope, worn))
            }
        }
    }
}

/// `list.find(name => probe(name))`: the first name the probe accepts, `None`
/// for `undefined`.
fn find_staff<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: Value<'s>,
    probe: &Probe<'s>,
) -> JsResult<'s, Option<Value<'s>>> {
    let length = cb::array_length(scope, list)?;
    let poll = Poll::default();
    for index in 0..length {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = find_iteration(scope, &poll, list, index, probe);
        if let Flow::Break(found) = cb::iteration(scope, flow)? {
            return Ok(found);
        }
    }
    Ok(None)
}

fn find_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    poll: &Poll,
    list: Value<'s>,
    index: u32,
    probe: &Probe<'s>,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    let name = cb::get_index(scope, list, index)?;
    if probe.accepts(scope, name)? {
        Ok(Flow::Break(Some(name)))
    } else {
        Ok(Flow::Continue(None))
    }
}

/// The fire-staff task's guard:
/// `!mustYield() && !useFireRunes() && pickFireStaff(name => Equipment.contains(name)) === undefined`.
fn fire_staff_validate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    staves: Value<'s>,
    must_yield: Value<'s>,
    use_fire_runes: Value<'s>,
    equipment: Value<'s>,
) -> JsResult<'s, bool> {
    if Callback::plain(scope, must_yield, "mustYield").truthy(scope, &[])? {
        return Ok(false);
    }
    if Callback::plain(scope, use_fire_runes, "useFireRunes").truthy(scope, &[])? {
        return Ok(false);
    }
    let worn = find_staff(scope, staves, &Probe::Worn(equipment))?;
    Ok(worn.is_none_or(|staff| staff.is_undefined()))
}

/// The wait `closeBankToEquip` runs:
/// `!Bank.isOpen() && (Inventory.first(item)?.actions().some(op => /wield|wear|equip/i.test(op)) ?? false)`.
fn wield_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bank: Value<'s>,
    inventory: Value<'s>,
    item: Value<'s>,
) -> JsResult<'s, bool> {
    let open = cb::call_method(scope, bank, "isOpen", &[], "Bank.isOpen")?;
    if cb::truthy(scope, open) {
        return Ok(false);
    }
    let first = cb::call_method(scope, inventory, "first", &[item], "Inventory.first")?;
    if first.is_null_or_undefined() {
        return Ok(false);
    }
    let actions = cb::call_method(scope, first, "actions", &[], "Inventory.first(...).actions")?;
    any_wield_op(scope, actions)
}

/// `actions.some(op => /wield|wear|equip/i.test(op))`: holes are skipped.
fn any_wield_op<'s>(scope: &mut v8::PinScope<'s, '_>, actions: Value<'s>) -> JsResult<'s, bool> {
    let length = cb::array_length(scope, actions)?;
    let poll = Poll::default();
    for index in 0..length {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = wield_op_iteration(scope, &poll, actions, index);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn wield_op_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    poll: &Poll,
    actions: Value<'s>,
    index: u32,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    if !cb::has_index(scope, actions, index)? {
        return Ok(Flow::Continue(None));
    }
    let op = cb::get_index(scope, actions, index)?;
    let op = cb::to_string(scope, op)?.to_ascii_lowercase();
    if WIELD_OPS.iter().any(|wield| op.contains(wield)) {
        Ok(Flow::Break(None))
    } else {
        Ok(Flow::Continue(None))
    }
}
