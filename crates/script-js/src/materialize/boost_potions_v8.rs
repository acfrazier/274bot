//! v1 `boostPotions` (frozen `bot/api/combat/boostPotions.ts`) as one native
//! call per export: `__rs2b0t_boost_potions(op, ...args)`.
//!
//! Dose names and vial come from the selected combat tables.
//! `plannedPotions` walks the caller's carry list and `potionToSip` the
//! caller's plans, calling `s.levels` then `s.held` (receiver `s`) exactly
//! where the frozen loop does and returning the caller's own objects.

use super::callback_v8::{
    self as cb, array_length, call, call_method, get, has_index, not_impl, number, CallArgs,
    Callback, ForOf, JsResult, Poll, Scope, Val,
};
use crate::boost_potions::{boost_faded_by, FadedOperand, BOOST_FLOOR, DEFAULT_WANT};
use crate::runtime::v8_runtime::Runtime;
use script::combat::tables::{BoostPotion, CombatPotions, PotionKind};

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_boost_potions", boost_potions)
}

fn boost_potions<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let op = scope.to_js_string(&args.get(scope, 0)).unwrap_or_default();
    match op.as_str() {
        "table" => table(scope),
        "boostFaded" => {
            let faded = faded(
                scope,
                &args.get(scope, 1),
                &args.get(scope, 2),
                &args.get(scope, 3),
            )?;
            Ok(scope.bool(faded))
        }
        "plannedPotions" => planned_potions(scope, &args.get(scope, 1), &args.get(scope, 2)),
        "rangingPlan" => plan_for(scope, &args.get(scope, 1), args.get(scope, 2)),
        "potionToSip" => potion_to_sip(scope, &args.get(scope, 1)),
        _ => Err(not_impl(scope, "boostPotions")),
    }
}

fn potion_row<'js>(scope: &Scope<'js>, potion: &BoostPotion<'_>) -> JsResult<'js, Val<'js>> {
    let skill = cb::string(scope, potion.skill);
    let short = cb::string(scope, potion.short);
    let names = potion.doses.map(|name| cb::string(scope, name));
    let flask = names[1].clone();
    let doses = scope.new_array_from(&names)?.into_val();
    cb::object(
        scope,
        &[
            ("skill", skill),
            ("short", short),
            ("flask", flask),
            ("doses", doses),
        ],
    )
}

/// The exported descriptor rows, the floor and the drained flask name.
fn table<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let data = crate::scene::selected_data::selected_data();
    let tables = data
        .as_deref()
        .map(CombatPotions::build)
        .transpose()
        .map_err(|_| not_impl(scope, "boostPotions: invalid potion data"))?;
    let boost = |kind| {
        BoostPotion::descriptor(kind, tables.as_ref())
            .ok_or_else(|| not_impl(scope, "boostPotions: incomplete dose family"))
    };
    let attack = boost(PotionKind::SuperAttack)?;
    let strength = boost(PotionKind::SuperStrength)?;
    let defence = boost(PotionKind::SuperDefence)?;
    let ranging = boost(PotionKind::Ranging)?;
    let rows = [
        potion_row(scope, &attack)?,
        potion_row(scope, &strength)?,
        potion_row(scope, &defence)?,
    ];
    let ranging_potion = potion_row(scope, &ranging)?;
    let potions = scope.new_array_from(&rows[..2])?.into_val();
    let super_defence = rows[2].clone();
    let super_set = scope.new_array_from(&rows)?.into_val();
    let floor = cb::num(scope, BOOST_FLOOR);
    let vial = cb::string(scope, attack.vial);
    cb::object(
        scope,
        &[
            ("potions", potions),
            ("super_defence", super_defence),
            ("super_set", super_set),
            ("ranging_potion", ranging_potion),
            ("floor", floor),
            ("empty_vial", vial),
        ],
    )
}

/// Frozen `boostFaded(base, effective, floor = BOOST_FLOOR)`.
///
/// Every operand position in the frozen expression (`-`, `>`, `>=`, `<=`,
/// `*`) is numeric against a number, so each read is `ToNumber` of the caller's
/// value, in the frozen order ([`boost_faded_by`]); objects and numeric strings
/// convert exactly as there. Scope: a BigInt level throws `Cannot convert a
/// BigInt value to a number` where the frozen arithmetic throws `Cannot mix
/// BigInt and other types` (or, for all-BigInt `base <= 0`, returns `false`).
fn faded<'js>(
    scope: &mut Scope<'js>,
    base: &Val<'js>,
    effective: &Val<'js>,
    floor: &Val<'js>,
) -> JsResult<'js, bool> {
    boost_faded_by(scope, |scope, operand| match operand {
        FadedOperand::Base => number(scope, base),
        FadedOperand::Effective => number(scope, effective),
        FadedOperand::Floor if floor.is_undefined() => Ok(BOOST_FLOOR),
        FadedOperand::Floor => number(scope, floor),
    })
}

/// Frozen `plannedPotions(carry, potions = BOOST_POTIONS)`: map each supplied
/// descriptor to a plan, preserving its identity and array holes.
fn planned_potions<'js>(
    scope: &Scope<'js>,
    carry: &Val<'js>,
    descriptors: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let length = array_length(scope, descriptors)?;
    let plans = scope.new_array()?;
    if let Some(object) = plans.clone().into_val().as_obj() {
        object.set(scope, "length", cb::num(scope, f64::from(length)))?;
    }
    let poll = Poll::default();
    for index in 0..length {
        poll.check(scope)?;
        if !has_index(scope, descriptors, index)? {
            continue;
        }
        let descriptor = cb::get_index(scope, descriptors, index)?;
        let plan = plan_for(scope, &descriptor, carry.clone())?;
        plans.set(scope, index as usize, plan)?;
    }
    Ok(plans.into_val())
}

/// Frozen `planFor(potion, carry)`: the first carried entry whose trimmed,
/// lowercased item matches one of the descriptor's lowercased dose names;
/// otherwise return the descriptor's flask.
fn plan_for<'js>(
    scope: &Scope<'js>,
    descriptor: &Val<'js>,
    carry: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let entries = ForOf::open(scope, carry, "carry")?;
    while let Some(entry) = entries.step(scope)? {
        let matched = matching_dose(scope, descriptor, &entry);
        let Some(flask) = entries.body(scope, matched)? else {
            continue;
        };
        let want = get(scope, &entry, "qty");
        let want = entries.body(scope, want)?;
        entries.close(scope)?;
        return cb::object(
            scope,
            &[
                ("potion", descriptor.clone()),
                ("flask", flask),
                ("want", want),
            ],
        );
    }
    let flask = get(scope, descriptor, "flask")?;
    let want = cb::num(scope, DEFAULT_WANT as f64);
    cb::object(
        scope,
        &[
            ("potion", descriptor.clone()),
            ("flask", flask),
            ("want", want),
        ],
    )
}

/// Frozen `potion.doses.find(d => ...)`, reading the caller's dose values.
fn matching_dose<'js>(
    scope: &Scope<'js>,
    descriptor: &Val<'js>,
    entry: &Val<'js>,
) -> JsResult<'js, Option<Val<'js>>> {
    let doses = get(scope, descriptor, "doses")?;
    let length = array_length(scope, &doses)?;
    let poll = Poll::default();
    for index in 0..length {
        poll.check(scope)?;
        let dose = cb::get_index(scope, &doses, index)?;
        let wanted = call_method(scope, &dose, "toLowerCase", &[], "dose.toLowerCase")?;
        let item = get(scope, entry, "item")?;
        let trimmed = call_method(scope, &item, "trim", &[], "entry.item.trim")?;
        let key = call_method(
            scope,
            &trimmed,
            "toLowerCase",
            &[],
            "entry.item.trim(...).toLowerCase",
        )?;
        if wanted.strict_equals(&key) {
            return Ok(Some(dose));
        }
    }
    Ok(None)
}

/// Frozen `potionToSip(s)`:
///
/// ```text
/// for (const plan of s.plans) {
///     const { base, effective } = s.levels(plan.potion.skill);
///     if (s.held(plan) > 0 && boostFaded(base, effective)) return plan;
/// }
/// return null;
/// ```
fn potion_to_sip<'js>(scope: &mut Scope<'js>, state: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let plans = get(scope, state, "plans")?;
    let plans = ForOf::open(scope, plans, "s.plans")?;
    while let Some(plan) = plans.step(scope)? {
        let due = sip_due(scope, state, &plan);
        if plans.body(scope, due)? {
            plans.close(scope)?;
            return Ok(plan);
        }
    }
    Ok(scope.null())
}

fn sip_due<'js>(scope: &mut Scope<'js>, state: &Val<'js>, plan: &Val<'js>) -> JsResult<'js, bool> {
    let levels = get(scope, state, "levels")?;
    let potion = get(scope, plan, "potion")?;
    let skill = get(scope, &potion, "skill")?;
    let observed = Callback::method(levels, state.clone(), "s.levels").call(scope, &[skill])?;
    let (base, effective) = destructure_levels(scope, &observed)?;
    let held = get(scope, state, "held")?;
    let held = call(
        scope,
        &held,
        state.clone(),
        std::slice::from_ref(plan),
        "s.held",
    )?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, held, zero)? {
        return Ok(false);
    }
    let floor = scope.undefined();
    faded(scope, &base, &effective, &floor)
}

/// `const { base, effective } = s.levels(...)`, with the engine's message
/// for a nullish answer.
fn destructure_levels<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
) -> JsResult<'js, (Val<'js>, Val<'js>)> {
    if value.is_null_or_undefined() {
        let shown = if value.is_null() { "null" } else { "undefined" };
        let message =
            format!("Cannot destructure property 'base' of 's.levels(...)' as it is {shown}.");
        return Err(cb::type_error(scope, &message));
    }
    let base = get(scope, value, "base")?;
    let effective = get(scope, value, "effective")?;
    Ok((base, effective))
}
