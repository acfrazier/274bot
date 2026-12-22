//! Synchronous native half of the upstream `BankMagicBot` and `fireStaves`
//! shims (`__rs2b0t_bank_magic(op, …)`): the staff constants and pick, the bank
//! access fallback, and the fire-staff task's guard and wield-ready predicate.
//! The async methods run in the `bank_magic` step machine
//! (`compat/bank_magic.rs`).

use super::callback_v8::{self as cb, CallArgs, Callback, JsResult, Poll, Scope, Val};
use crate::compat::bank_magic::{fire_staves, FIRE_STAFF, NATURE_RUNE};
use crate::runtime::v8_runtime::Runtime;

// `api/magic/BankMagicBot.ts:13`.
const BOOTH_NAME: &str = "Bank booth";
const BOOTH_OP: &str = "Use-quickly";
// `api/magic/BankMagicBot.ts:59`: the menu ops that wield or wear an item.
const WIELD_OPS: [&str; 3] = ["wield", "wear", "equip"];

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_bank_magic", bank_magic)
}

fn bank_magic<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let op = scope.to_js_string(&args.get(scope, 0)).unwrap_or_default();
    match op.as_str() {
        "fireStaves" => fire_staves_table(scope),
        "pickFireStaff" => pick_fire_staff(scope, &args),
        "booth" => booth(scope),
        "bankAccess" => bank_access(scope, &args.get(scope, 1), args.get(scope, 2)),
        "fireStaffValidate" => fire_staff_validate_op(scope, &args),
        "wieldReady" => wield_ready_op(scope, &args),
        _ => Err(cb::not_impl(scope, "BankMagicBot operation")),
    }
}

/// `pickFireStaff(list, has)`: the first staff name the caller's `has` accepts.
fn pick_fire_staff<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let has = Callback::plain(scope, args.get(scope, 2), "has");
    let found = find_staff(scope, &args.get(scope, 1), &Probe::Callback(has))?;
    Ok(found.unwrap_or_else(|| scope.undefined()))
}

fn fire_staff_validate_op<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let valid = fire_staff_validate(
        scope,
        &args.get(scope, 1),
        args.get(scope, 2),
        args.get(scope, 3),
        args.get(scope, 4),
    )?;
    Ok(scope.bool(valid))
}

fn wield_ready_op<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let ready = wield_ready(
        scope,
        &args.get(scope, 1),
        &args.get(scope, 2),
        args.get(scope, 3),
    )?;
    Ok(scope.bool(ready))
}

/// `{ NATURE_RUNE, FIRE_STAFF, FIRE_STAVES }`.
fn fire_staves_table<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let names: Vec<Val<'js>> = fire_staves()
        .iter()
        .map(|name| cb::string(scope, name))
        .collect();
    let staves = scope.new_array_from(&names)?.into_val();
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
fn booth<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let name = cb::string(scope, BOOTH_NAME);
    let op = cb::string(scope, BOOTH_OP);
    cb::object(scope, &[("name", name), ("op", op)])
}

/// `bank?.npcAccess ?? bank?.access ?? booth`.
fn bank_access<'js>(
    scope: &Scope<'js>,
    bank: &Val<'js>,
    booth: Val<'js>,
) -> JsResult<'js, Val<'js>> {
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
enum Probe<'js> {
    /// The caller's `has(name)`.
    Callback(Callback<'js>),
    /// `Equipment.contains(name)`.
    Worn(Val<'js>),
}

impl<'js> Probe<'js> {
    fn accepts(&self, scope: &Scope<'js>, name: Val<'js>) -> JsResult<'js, bool> {
        match self {
            Self::Callback(has) => has.truthy(scope, &[name]),
            Self::Worn(equipment) => {
                let worn =
                    cb::call_method(scope, equipment, "contains", &[name], "Equipment.contains")?;
                Ok(cb::truthy(&worn))
            }
        }
    }
}

/// `list.find(name => probe(name))`: the first name the probe accepts, `None`
/// for `undefined`.
fn find_staff<'js>(
    scope: &Scope<'js>,
    list: &Val<'js>,
    probe: &Probe<'js>,
) -> JsResult<'js, Option<Val<'js>>> {
    let length = cb::array_length(scope, list)?;
    let poll = Poll::default();
    for index in 0..length {
        poll.check(scope)?;
        let name = cb::get_index(scope, list, index)?;
        if probe.accepts(scope, name.clone())? {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

/// The fire-staff task's guard:
/// `!mustYield() && !useFireRunes() && pickFireStaff(name => Equipment.contains(name)) === undefined`.
fn fire_staff_validate<'js>(
    scope: &Scope<'js>,
    staves: &Val<'js>,
    must_yield: Val<'js>,
    use_fire_runes: Val<'js>,
    equipment: Val<'js>,
) -> JsResult<'js, bool> {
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
fn wield_ready<'js>(
    scope: &Scope<'js>,
    bank: &Val<'js>,
    inventory: &Val<'js>,
    item: Val<'js>,
) -> JsResult<'js, bool> {
    let open = cb::call_method(scope, bank, "isOpen", &[], "Bank.isOpen")?;
    if cb::truthy(&open) {
        return Ok(false);
    }
    let first = cb::call_method(scope, inventory, "first", &[item], "Inventory.first")?;
    if first.is_null_or_undefined() {
        return Ok(false);
    }
    let actions = cb::call_method(
        scope,
        &first,
        "actions",
        &[],
        "Inventory.first(...).actions",
    )?;
    any_wield_op(scope, &actions)
}

/// `actions.some(op => /wield|wear|equip/i.test(op))`: holes are skipped.
fn any_wield_op<'js>(scope: &Scope<'js>, actions: &Val<'js>) -> JsResult<'js, bool> {
    let length = cb::array_length(scope, actions)?;
    let poll = Poll::default();
    for index in 0..length {
        poll.check(scope)?;
        if !cb::has_index(scope, actions, index)? {
            continue;
        }
        let op = cb::get_index(scope, actions, index)?;
        let op = cb::to_string(scope, &op)?.to_ascii_lowercase();
        if WIELD_OPS.iter().any(|wield| op.contains(wield)) {
            return Ok(true);
        }
    }
    Ok(false)
}
