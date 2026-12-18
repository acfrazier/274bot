//! v1 `boostPotions` (frozen `bot/api/combat/boostPotions.ts`) as one native
//! call per export: `__rs2b0t_boost_potions(op, ...args)`.
//!
//! Dose names and vial come from the selected combat tables.
//! `plannedPotions` walks the caller's carry list and `potionToSip` the
//! caller's plans, calling `s.levels` then `s.held` (receiver `s`) exactly
//! where the frozen loop does and returning the caller's own objects.

use super::callback_v8::{
    self as cb, array_length, call, call_method, get, has_index, not_impl, number, Callback, Flow,
    ForOf, JsResult, Poll,
};
use crate::boost_potions::{boost_faded_by, FadedOperand, BOOST_FLOOR, DEFAULT_WANT};
use crate::runtime::v8_runtime::Runtime;
use script::combat::tables::{BoostPotion, CombatPotions, PotionKind};

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_boost_potions", boost_potions)
}

fn boost_potions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = run(scope, &args);
    cb::finish(scope, rv, result);
}

fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let op = args.get(0).to_rust_string_lossy(scope);
    match op.as_str() {
        "table" => table(scope),
        "boostFaded" => {
            let faded = faded(scope, args.get(1), args.get(2), args.get(3))?;
            Ok(v8::Boolean::new(scope, faded).into())
        }
        "plannedPotions" => planned_potions(scope, args.get(1), args.get(2)),
        "rangingPlan" => ranging_plan(scope, args.get(1), args.get(2)),
        "potionToSip" => potion_to_sip(scope, args.get(1)),
        _ => Err(not_impl(scope, "boostPotions")),
    }
}

fn potion_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    potion: &BoostPotion<'_>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let skill = cb::string(scope, potion.skill);
    let short = cb::string(scope, potion.short);
    let names = potion.doses.map(|name| cb::string(scope, name));
    let flask = names[1];
    let doses = v8::Array::new_with_elements(scope, &names).into();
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
fn table<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let data = crate::scene::selected_data::selected_data();
    let tables = data
        .as_deref()
        .map(CombatPotions::build)
        .transpose()
        .map_err(|_| not_impl(scope, "boostPotions: invalid potion data"))?;
    let mut boost = |kind| {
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
    let potions = v8::Array::new_with_elements(scope, &rows[..2]).into();
    let super_defence = rows[2];
    let super_set = v8::Array::new_with_elements(scope, &rows).into();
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
fn faded<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    base: v8::Local<'s, v8::Value>,
    effective: v8::Local<'s, v8::Value>,
    floor: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    boost_faded_by(scope, |scope, operand| match operand {
        FadedOperand::Base => number(scope, base),
        FadedOperand::Effective => number(scope, effective),
        FadedOperand::Floor if floor.is_undefined() => Ok(BOOST_FLOOR),
        FadedOperand::Floor => number(scope, floor),
    })
}

/// Frozen `plannedPotions(carry, potions = BOOST_POTIONS)`: map each supplied
/// descriptor to a plan, preserving its identity and array holes.
fn planned_potions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    carry: v8::Local<'s, v8::Value>,
    descriptors: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let length = array_length(scope, descriptors)?;
    let plans = v8::Array::new(scope, length as i32);
    let poll = Poll::default();
    for index in 0..length {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = planned_iteration(scope, &poll, descriptors, carry, plans, index);
        cb::iteration(scope, flow)?;
    }
    Ok(plans.into())
}

fn planned_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    poll: &Poll,
    descriptors: v8::Local<'s, v8::Value>,
    carry: v8::Local<'s, v8::Value>,
    plans: v8::Local<'s, v8::Array>,
    index: u32,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    if !has_index(scope, descriptors, index)? {
        return Ok(Flow::Continue(None));
    }
    let descriptor = cb::get_index(scope, descriptors, index)?;
    let plan = plan_for(scope, descriptor, carry)?;
    cb::catching(scope, |s| plans.set_index(s, index, plan))?;
    Ok(Flow::Continue(None))
}

fn ranging_plan<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    descriptor: v8::Local<'s, v8::Value>,
    carry: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    plan_for(scope, descriptor, carry)
}

/// Frozen `planFor(potion, carry)`: the first carried entry whose trimmed,
/// lowercased item matches one of the descriptor's lowercased dose names;
/// otherwise return the descriptor's flask.
fn plan_for<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    descriptor: v8::Local<'s, v8::Value>,
    carry: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let entries = ForOf::open(scope, carry, "carry")?;
    let planned = loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = plan_iteration(scope, &entries, descriptor);
        if let Flow::Break(planned) = cb::iteration(scope, flow)? {
            break planned;
        }
    };
    if let Some(planned) = planned {
        return Ok(planned);
    }
    let flask = get(scope, descriptor, "flask")?;
    let want = cb::num(scope, DEFAULT_WANT as f64);
    cb::object(
        scope,
        &[("potion", descriptor), ("flask", flask), ("want", want)],
    )
}

/// One carried entry: the plan on a dose match, else on to the next entry.
fn plan_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entries: &ForOf<'s>,
    descriptor: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Flow<'s>> {
    let Some(entry) = entries.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let matched = matching_dose(scope, descriptor, entry);
    let Some(flask) = entries.body(scope, matched)? else {
        return Ok(Flow::Continue(None));
    };
    let want = get(scope, entry, "qty");
    let want = entries.body(scope, want)?;
    entries.close(scope)?;
    let plan = cb::object(
        scope,
        &[("potion", descriptor), ("flask", flask), ("want", want)],
    )?;
    Ok(Flow::Break(Some(plan)))
}

/// Frozen `potion.doses.find(d => ...)`, reading the caller's dose values.
fn matching_dose<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    descriptor: v8::Local<'s, v8::Value>,
    entry: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    let doses = get(scope, descriptor, "doses")?;
    let length = array_length(scope, doses)?;
    let poll = Poll::default();
    for index in 0..length {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = matching_dose_iteration(scope, &poll, doses, entry, index);
        if let Flow::Break(matched) = cb::iteration(scope, flow)? {
            return Ok(matched);
        }
    }
    Ok(None)
}

fn matching_dose_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    poll: &Poll,
    doses: v8::Local<'s, v8::Value>,
    entry: v8::Local<'s, v8::Value>,
    index: u32,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    let dose = cb::get_index(scope, doses, index)?;
    let wanted = call_method(scope, dose, "toLowerCase", &[], "dose.toLowerCase")?;
    let item = get(scope, entry, "item")?;
    let trimmed = call_method(scope, item, "trim", &[], "entry.item.trim")?;
    let key = call_method(
        scope,
        trimmed,
        "toLowerCase",
        &[],
        "entry.item.trim(...).toLowerCase",
    )?;
    if wanted.strict_equals(key) {
        Ok(Flow::Break(Some(dose)))
    } else {
        Ok(Flow::Continue(None))
    }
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
fn potion_to_sip<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let plans = get(scope, state, "plans")?;
    let plans = ForOf::open(scope, plans, "s.plans")?;
    let chosen = loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = sip_iteration(scope, &plans, state);
        if let Flow::Break(chosen) = cb::iteration(scope, flow)? {
            break chosen;
        }
    };
    Ok(chosen.unwrap_or_else(|| v8::null(scope).into()))
}

fn sip_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    plans: &ForOf<'s>,
    state: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Flow<'s>> {
    let Some(plan) = plans.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let due = sip_due(scope, state, plan);
    if plans.body(scope, due)? {
        plans.close(scope)?;
        return Ok(Flow::Break(Some(plan)));
    }
    Ok(Flow::Continue(None))
}

fn sip_due<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'s, v8::Value>,
    plan: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    let levels = get(scope, state, "levels")?;
    let potion = get(scope, plan, "potion")?;
    let skill = get(scope, potion, "skill")?;
    let observed = Callback::method(levels, state, "s.levels").call(scope, &[skill])?;
    let (base, effective) = destructure_levels(scope, observed)?;
    let held = get(scope, state, "held")?;
    let held = call(scope, held, state, &[plan], "s.held")?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, held, zero)? {
        return Ok(false);
    }
    let floor = v8::undefined(scope).into();
    faded(scope, base, effective, floor)
}

/// `const { base, effective } = s.levels(...)`, with the engine's message
/// for a nullish answer.
fn destructure_levels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, (v8::Local<'s, v8::Value>, v8::Local<'s, v8::Value>)> {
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
