//! Offer-screen decisions and offer-slot counting for the receiver and giver
//! trade screens, read from the JS slot arrays.

use super::*;

/// `{ partnerHeader, partners, myOfferSlots, theirProductCount }` to the
/// frozen `{ action, reason? }` shape.
pub(super) fn receiver_decision<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    opts: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let header = field(scope, opts, "partnerHeader")?;
    let header = optional_string(scope, header)?;
    let partners = field(scope, opts, "partners")?;
    let partners = string_array(scope, partners)?;
    let mine = field(scope, opts, "myOfferSlots")?;
    let mine = number(scope, mine);
    let theirs = field(scope, opts, "theirProductCount")?;
    let theirs = number(scope, theirs);
    let (action, reason) =
        match pt::decide_receiver_offer_screen(header.as_deref(), &partners, mine, theirs) {
            ReceiverOfferDecision::WaitHeader => ("wait-header", None),
            ReceiverOfferDecision::Decline(reason) => ("decline", Some(reason)),
            ReceiverOfferDecision::WaitOffer => ("wait-offer", None),
            ReceiverOfferDecision::Accept => ("accept", None),
        };
    let out = v8::Object::new(scope);
    let action = v8_str(scope, action)?;
    set_key(scope, out, "action", action);
    if let Some(reason) = reason {
        let reason = v8_str(scope, &reason)?;
        set_key(scope, out, "reason", reason);
    }
    Ok(out.into())
}

/// A non-string mode matches no role, as the frozen `===` checks.
pub(super) fn mule_mode(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> MuleMode {
    if !value.is_string() {
        return MuleMode::Off;
    }
    MuleMode::from_mode(&value.to_rust_string_lossy(scope))
}

pub(super) fn offer_slots(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Vec<OfferSlot>, String> {
    let Ok(array) = v8::Local::<v8::Array>::try_from(value) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(array.length() as usize);
    for i in 0..array.length() {
        let row = array
            .get_index(scope, i)
            .ok_or_else(|| PENDING.to_string())?;
        let name = field(scope, row, "name")?;
        let name = optional_string(scope, name)?;
        let count = field(scope, row, "count")?;
        let count = number(scope, count);
        out.push(OfferSlot { name, count });
    }
    Ok(out)
}

fn throw_type_error<T>(scope: &mut v8::PinScope, message: &str) -> Result<T, String> {
    let message = v8::String::new(scope, message).ok_or("string")?;
    let exception = v8::Exception::type_error(scope, message);
    scope.throw_exception(exception);
    Err(PENDING.to_string())
}

fn offer_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Array>, String> {
    v8::Local::<v8::Array>::try_from(items)
        .or_else(|_| throw_type_error(scope, "items.filter is not a function"))
}

fn offer_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    predicate: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Function>, String> {
    v8::Local::<v8::Function>::try_from(predicate)
        .or_else(|_| throw_type_error(scope, "match is not a function"))
}

fn sum_matching_offers(
    scope: &mut v8::PinScope,
    items: v8::Local<v8::Array>,
    predicate: v8::Local<v8::Function>,
) -> Result<f64, String> {
    let mut total = 0.0;
    let receiver = v8::undefined(scope).into();
    let length = items.length();
    for index in 0..length {
        let present = items
            .has_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        if !present {
            continue;
        }
        let slot = items
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        let name = field(scope, slot, "name")?;
        if name.is_null_or_undefined() {
            continue;
        }
        let Some(matches) = predicate.call(scope, receiver, &[name]) else {
            return Err(PENDING.to_string());
        };
        if !matches.boolean_value(scope) {
            continue;
        }
        let count = field(scope, slot, "count")?;
        let count = number(scope, count);
        total += if count.is_nan() {
            f64::NAN
        } else {
            count.max(1.0)
        };
    }
    Ok(total)
}

pub(super) fn count_offer_matching<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: v8::Local<'s, v8::Value>,
    predicate: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let items = offer_items(scope, items)?;
    let predicate = offer_predicate(scope, predicate)?;
    let total = sum_matching_offers(scope, items, predicate)?;
    Ok(v8::Number::new(scope, total).into())
}
