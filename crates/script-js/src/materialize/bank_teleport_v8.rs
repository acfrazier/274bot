//! V8 half of `api/bank/BankTeleport.ts`: the option list, `bankTeleportSpec`,
//! `bankTeleportSupplies` and `BankTeleport.unlocked`, answered natively from the selected content
//! and the posted scene ([`crate::compat::bank_teleport`]). The `stock`, `cast` and `depart`
//! machines run on the machine host.

use super::callback_v8 as cb;
use crate::compat::bank_teleport::{self as native, MagicUnposted, Spell};
use crate::runtime::v8_runtime::Runtime;
use crate::scene::observed;

const OPTIONS: i32 = 0;
const SPEC: i32 = 1;
const SUPPLIES: i32 = 2;
const UNLOCKED: i32 = 3;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_bank_teleport", bank_teleport_callback)
}

fn bank_teleport_callback<'s>(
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
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let op = args.get(0);
    if !op.is_int32() {
        return Err(cb::not_impl(scope, "BankTeleport"));
    }
    match op.int32_value(scope).unwrap_or(-1) {
        OPTIONS => {
            let options: Vec<_> = native::OPTIONS
                .iter()
                .map(|option| cb::string(scope, option))
                .collect();
            Ok(v8::Array::new_with_elements(scope, &options).into())
        }
        SPEC => {
            let name = lowered(scope, args.get(1))?;
            match native::with_spell(&name, |spell| spec(scope, spell)) {
                Err(reason) => Err(unavailable(scope, reason)),
                Ok(None) => Ok(v8::undefined(scope).into()),
                Ok(Some(spec)) => spec,
            }
        }
        SUPPLIES => {
            let name = lowered(scope, args.get(1))?;
            match native::with_spell(&name, |spell| supplies(scope, spell)) {
                Err(reason) => Err(unavailable(scope, reason)),
                Ok(None) => Ok(v8::Array::new(scope, 0).into()),
                Ok(Some(rows)) => rows,
            }
        }
        UNLOCKED => {
            let name = lowered(scope, args.get(1))?;
            let verdict = native::with_spell(&name, |spell| {
                observed::with(|scene| native::unlocked(scene, spell))
            });
            match verdict {
                Err(reason) => Err(unavailable(scope, reason)),
                Ok(None) => Ok(v8::Boolean::new(scope, false).into()),
                // `Skills.effective('magic')` throws while the stats page is not posted.
                Ok(Some(Err(MagicUnposted))) => Err(cb::not_impl(scope, "Skills.effective")),
                Ok(Some(Ok(open))) => Ok(v8::Boolean::new(scope, open).into()),
            }
        }
        _ => Err(cb::not_impl(scope, "BankTeleport")),
    }
}

/// `name.toLowerCase()` as `bankTeleportSpec` runs it: a non-string throws the engine's
/// `TypeError`.
fn lowered<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, String> {
    let text = cb::call_method(scope, name, "toLowerCase", &[], "name.toLowerCase")?;
    cb::to_string(scope, text)
}

/// No content is selected: the spell cannot be read.
fn unavailable<'s>(scope: &mut v8::PinScope<'s, '_>, reason: &str) -> cb::Throw<'s> {
    cb::not_impl(scope, &format!("BankTeleport: {reason}"))
}

fn int<'s>(scope: &mut v8::PinScope<'s, '_>, value: i32) -> v8::Local<'s, v8::Value> {
    cb::num(scope, f64::from(value))
}

fn array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    elements: &[v8::Local<'s, v8::Value>],
) -> v8::Local<'s, v8::Value> {
    v8::Array::new_with_elements(scope, elements).into()
}

/// The `TeleportDestination` of one catalog spell (`teleportCatalog.ts:50-137`), key order as
/// upstream writes it.
fn spec<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    spell: &Spell<'_>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let teleport_id = cb::string(scope, spell.id());
    let family = cb::string(scope, "spell");
    let label = cb::string(scope, &format!("{} teleport", spell.name()));
    let to = spell.to();
    let (x, z, level) = (int(scope, to.x), int(scope, to.z), int(scope, to.level));
    let landing = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;

    let mut requires: Vec<(&str, v8::Local<'s, v8::Value>)> = Vec::new();
    if spell.members() {
        requires.push(("members", v8::Boolean::new(scope, true).into()));
    }
    let magic = cb::string(scope, "magic");
    let magic_level = int(scope, spell.level());
    let skill = cb::object(scope, &[("name", magic), ("level", magic_level)])?;
    requires.push(("skills", array(scope, &[skill])));
    requires.push(("items", items(scope, spell)?));
    if let Some(quest) = spell.quest() {
        let quest_name = cb::string(scope, quest);
        let min_status = cb::string(scope, "complete");
        let gate = cb::object(scope, &[("quest", quest_name), ("minStatus", min_status)])?;
        requires.push(("quests", array(scope, &[gate])));
    }
    let requires = cb::object(scope, &requires)?;

    let max_wilderness = int(scope, native::MAX_WILDERNESS);
    let origin = cb::object(scope, &[("maxWildernessLevel", max_wilderness)])?;
    let source = cb::string(scope, spell.source());
    cb::object(
        scope,
        &[
            ("teleportId", teleport_id),
            ("family", family),
            ("label", label),
            ("to", landing),
            ("requires", requires),
            ("origin", origin),
            ("source", source),
        ],
    )
}

/// `requires.items`: `{ name, count, consumed: true }` per rune.
fn items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    spell: &Spell<'_>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let mut rows = Vec::new();
    for (name, count) in spell.needs() {
        let name = cb::string(scope, name);
        let count = int(scope, count);
        let consumed = v8::Boolean::new(scope, true).into();
        rows.push(cb::object(
            scope,
            &[("name", name), ("count", count), ("consumed", consumed)],
        )?);
    }
    Ok(array(scope, &rows))
}

/// `bankTeleportSupplies`: `{ item, count }` per rune.
fn supplies<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    spell: &Spell<'_>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let mut rows = Vec::new();
    for (name, count) in spell.needs() {
        let item = cb::string(scope, name);
        let count = int(scope, count);
        rows.push(cb::object(scope, &[("item", item), ("count", count)])?);
    }
    Ok(array(scope, &rows))
}
