//! Offer-screen decisions and offer-slot counting for the receiver and giver
//! trade screens, read from the JS slot arrays.

use super::*;

/// `{ partnerHeader, partners, myOfferSlots, theirProductCount }` to the
/// frozen `{ action, reason? }` shape.
pub(super) fn receiver_decision<'js>(
    scope: &Scope<'js>,
    opts: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let header = field(scope, opts, "partnerHeader")?;
    let header = optional_string(scope, &header)?;
    let partners = field(scope, opts, "partners")?;
    let partners = string_array(scope, &partners)?;
    let mine = field(scope, opts, "myOfferSlots")?;
    let mine = number(scope, &mine)?;
    let theirs = field(scope, opts, "theirProductCount")?;
    let theirs = number(scope, &theirs)?;
    let (action, reason) =
        match pt::decide_receiver_offer_screen(header.as_deref(), &partners, mine, theirs) {
            ReceiverOfferDecision::WaitHeader => ("wait-header", None),
            ReceiverOfferDecision::Decline(reason) => ("decline", Some(reason)),
            ReceiverOfferDecision::WaitOffer => ("wait-offer", None),
            ReceiverOfferDecision::Accept => ("accept", None),
        };
    let out = scope.new_object()?;
    out.set(scope, "action", scope.string(action)?)?;
    if let Some(reason) = reason {
        out.set(scope, "reason", scope.string(&reason)?)?;
    }
    Ok(out.into_val())
}

/// A non-string mode matches no role, as the frozen `===` checks.
pub(super) fn mule_mode(value: &Val<'_>) -> MuleMode {
    match value.as_rust_string() {
        Some(mode) => MuleMode::from_mode(&mode),
        None => MuleMode::Off,
    }
}

pub(super) fn offer_slots<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
) -> JsResult<'js, Vec<OfferSlot>> {
    let Some(array) = value.as_arr() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(array.len());
    for i in 0..array.len() {
        let row = array.get(scope, i)?;
        let name = field(scope, &row, "name")?;
        let name = optional_string(scope, &name)?;
        let count = field(scope, &row, "count")?;
        let count = number(scope, &count)?;
        out.push(OfferSlot { name, count });
    }
    Ok(out)
}

fn sum_matching_offers<'js>(
    scope: &Scope<'js>,
    items: &Val<'js>,
    length: usize,
    predicate: &FnVal<'js>,
) -> JsResult<'js, f64> {
    let mut total = 0.0;
    for index in 0..length as u32 {
        if !cb::has_index(scope, items, index)? {
            continue;
        }
        let slot = cb::get_index(scope, items, index)?;
        let name = field(scope, &slot, "name")?;
        if name.is_null_or_undefined() {
            continue;
        }
        let matches = predicate.call(scope, scope.undefined(), &[name])?;
        if !cb::truthy(&matches) {
            continue;
        }
        let count = field(scope, &slot, "count")?;
        let count = number(scope, &count)?;
        total += if count.is_nan() {
            f64::NAN
        } else {
            count.max(1.0)
        };
    }
    Ok(total)
}

pub(super) fn count_offer_matching<'js>(
    scope: &Scope<'js>,
    items: &Val<'js>,
    predicate: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let length = items
        .as_arr()
        .ok_or_else(|| cb::type_error(scope, "items.filter is not a function"))?
        .len();
    let predicate = predicate
        .as_fn()
        .ok_or_else(|| cb::type_error(scope, "match is not a function"))?;
    let total = sum_matching_offers(scope, items, length, &predicate)?;
    Ok(scope.num(total))
}
