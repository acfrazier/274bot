//! The isolate's `crypto`: `randomUUID` and `getRandomValues`, nothing else.

use crate::js_engine::{CallArgs, JsResult, Scope, Throw, TypedArrayFill, Val};
use rand::RngCore;

const MAX_RANDOM_VALUES_BYTES: usize = 65_536;

/// `globalThis.crypto = { randomUUID, getRandomValues }`.
pub(super) fn install(scope: &mut Scope<'_>) -> Result<(), String> {
    let crypto = scope.new_object().map_err(|_| "crypto: obj".to_owned())?;
    let uuid_fn = scope
        .new_fn(random_uuid)
        .map_err(|_| "crypto: randomUUID".to_owned())?;
    let rand_fn = scope
        .new_fn(get_random_values)
        .map_err(|_| "crypto: getRandomValues".to_owned())?;
    crypto
        .set(scope, "randomUUID", uuid_fn.into_val())
        .map_err(|_| "crypto: set randomUUID".to_owned())?;
    crypto
        .set(scope, "getRandomValues", rand_fn.into_val())
        .map_err(|_| "crypto: set getRandomValues".to_owned())?;
    scope
        .global()
        .set(scope, "crypto", crypto.into_val())
        .map_err(|_| "crypto: global set".to_owned())?;
    Ok(())
}

fn random_uuid<'js>(scope: &mut Scope<'js>, _args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let mut bytes = [0u8; 16];
    let mut rng = rand::rngs::OsRng;
    if rng.try_fill_bytes(&mut bytes).is_err() {
        return Err(scope.error_val("Secure random number generation failed"));
    }

    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut uuid = [0u8; 36];
    let mut position = 0;
    for (index, byte) in bytes.into_iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            uuid[position] = b'-';
            position += 1;
        }
        uuid[position] = HEX[(byte >> 4) as usize];
        uuid[position + 1] = HEX[(byte & 0x0f) as usize];
        position += 2;
    }

    let uuid = std::str::from_utf8(&uuid).expect("UUID bytes are ASCII");
    scope.string(uuid)
}

/// Fill the caller's integer typed array in place, through its own view of its
/// buffer (byte offset and length), and return that same array.
fn get_random_values<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let value = args.get(scope, 0);
    let outcome = scope
        .fill_integer_typed_array(&value, MAX_RANDOM_VALUES_BYTES, |target| {
            let mut rng = rand::rngs::OsRng;
            rng.try_fill_bytes(target)
                .map_err(|_| "Secure random number generation failed".to_owned())
        })
        .map_err(|msg| scope.error_val(&msg))?;

    match outcome {
        TypedArrayFill::Filled => Ok(value),
        TypedArrayFill::NotArrayBufferView => {
            Err(scope.type_error("The argument must be an ArrayBufferView"))
        }
        TypedArrayFill::NotIntegerTypedArray => Err(dom_exception_throw(
            scope,
            "TypeMismatchError",
            "The provided ArrayBufferView is not an integer array type",
        )),
        TypedArrayFill::QuotaExceeded { byte_length } => {
            let message = format!(
                "The ArrayBufferView's byte length ({byte_length}) exceeds the number of bytes of entropy available via this API ({MAX_RANDOM_VALUES_BYTES})",
            );
            Err(dom_exception_throw(scope, "QuotaExceededError", &message))
        }
    }
}

fn dom_exception_throw<'js>(scope: &Scope<'js>, name: &str, message: &str) -> Throw<'js> {
    if let Some(ctor) = super::host_globals::dom_exception(scope) {
        if let (Ok(msg_val), Ok(name_val)) = (scope.string(message), scope.string(name)) {
            if let Ok(exc) = ctor.construct(scope, &[msg_val, name_val]) {
                return Throw::Value(exc);
            }
        }
    }
    scope.error_val("DOMException is unavailable")
}
