//! Typed V8 marshalling for v1 `meleeWeapons.js`: one native call per export
//! (`__rs2b0t_melee_weapon('best' | 'known', …)`), deciding in
//! `script::combat::tables::melee` over the selected `melee_weapons` family.

use crate::js_engine::{CallArgs, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
use script::combat::tables::melee::{self, WeaponPick};

const PENDING: &str = "__pending__";

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    super::callback_v8::install(runtime, "__rs2b0t_melee_weapon", melee_weapon_callback)
}

fn melee_weapon_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> crate::js_engine::JsResult<'js, Val<'js>> {
    match run(scope, args) {
        Ok(Some(name)) => scope
            .string(&name)
            .map_err(|_| crate::js_engine::Throw::Value(scope.null())),
        Ok(None) => Ok(scope.null()),
        Err(err) if err == PENDING => Ok(scope.undefined()),
        Err(err) if err.starts_with("not impl: meleeWeapons.") => {
            Err(super::callback_v8::not_impl(scope, &err))
        }
        Err(err) => Err(scope.error(&err)),
    }
}

/// `best`: (available, attack, preferStab, unusable[]); `known`: (names).
fn run<'js>(scope: &Scope<'js>, args: CallArgs<'js>) -> Result<Option<String>, String> {
    let op = super::callback_v8::to_string(scope, &args.get(scope, 0))
        .map_err(|_| PENDING.to_owned())?;
    let export = match op.as_str() {
        "best" => "bestMeleeWeapon",
        "known" => "knownMeleeWeapon",
        _ => return Err(format!("not impl: meleeWeapons.{op}")),
    };
    let absent = || format!("not impl: {export}: selected melee_weapons facts absent");
    let data = crate::scene::selected_data::selected_data().ok_or_else(absent)?;
    let family = &data.equipment_names().ok_or_else(absent)?.melee_weapons;
    if op == "known" {
        let names = string_array(scope, args.get(scope, 1))?;
        return Ok(melee::known_melee_weapon(family, &names));
    }
    let available = string_array(scope, args.get(scope, 1))?;
    let attack = super::callback_v8::number(scope, &args.get(scope, 2)).unwrap_or(f64::NAN);
    let prefer_stab = super::callback_v8::truthy(&args.get(scope, 3));
    let unusable = string_array(scope, args.get(scope, 4))?;
    Ok(melee::best_melee_weapon(
        &data,
        family,
        &available,
        &WeaponPick {
            attack,
            prefer_stab,
            unusable: &unusable,
        },
    ))
}

/// Array elements coerced with `String(x)`; anything else is empty.
fn string_array<'js>(scope: &Scope<'js>, value: Val<'js>) -> Result<Vec<String>, String> {
    let Some(array) = value.as_arr() else {
        return Ok(Vec::new());
    };
    let len = array.len();
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let item = array.get(scope, i).map_err(|_| PENDING.to_owned())?;
        out.push(super::callback_v8::to_string(scope, &item).map_err(|_| PENDING.to_owned())?);
    }
    Ok(out)
}
