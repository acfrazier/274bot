//! The isolate's `crypto`: `randomUUID` and `getRandomValues`, nothing else.

use rand::RngCore;

const MAX_RANDOM_VALUES_BYTES: usize = 65_536;

/// `globalThis.crypto = { randomUUID, getRandomValues }`.
pub(super) fn install(scope: &mut v8::PinScope) -> Result<(), String> {
    let crypto = v8::Object::new(scope);
    for (name, function) in [
        ("randomUUID", v8::Function::new(scope, random_uuid)),
        (
            "getRandomValues",
            v8::Function::new(scope, get_random_values),
        ),
    ] {
        let key = v8::String::new(scope, name).ok_or("crypto: name")?;
        let function = function.ok_or("crypto: function")?;
        crypto
            .set(scope, key.into(), function.into())
            .ok_or("crypto: set")?;
    }
    let global = scope.get_current_context().global(scope);
    let key = v8::String::new(scope, "crypto").ok_or("crypto: global name")?;
    global
        .set(scope, key.into(), crypto.into())
        .ok_or("crypto: global set")?;
    Ok(())
}

fn random_uuid<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let mut bytes = [0; 16];
    let mut rng = rand::rngs::OsRng;
    if rng.try_fill_bytes(&mut bytes).is_err() {
        return throw_error(scope, "Secure random number generation failed");
    }

    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut uuid = [0; 36];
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
    let uuid = v8::String::new(scope, uuid).expect("V8 can allocate the UUID string");
    rv.set(uuid.into());
}

/// Fill the caller's integer typed array in place, through its own view of
/// its buffer (byte offset and length), and return that same array.
fn get_random_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let value = args.get(0);
    let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) else {
        return throw_type_error(scope, "The argument must be an ArrayBufferView");
    };
    if !is_integer_typed_array(value) {
        return throw_dom_exception(
            scope,
            "TypeMismatchError",
            "The provided ArrayBufferView is not an integer array type",
        );
    }
    let length = view.byte_length();
    if length > MAX_RANDOM_VALUES_BYTES {
        let message = format!(
            "The ArrayBufferView's byte length ({length}) exceeds the number of bytes of entropy available via this API ({MAX_RANDOM_VALUES_BYTES})",
        );
        return throw_dom_exception(scope, "QuotaExceededError", &message);
    }
    // A zero-length or detached view has nothing to fill.
    if let Some(store) = view.get_backing_store().filter(|_| length != 0) {
        let offset = view.byte_offset();
        let Some(target) = store.get(offset..offset + length) else {
            return throw_error(scope, "Secure random number generation failed");
        };
        let mut rng = rand::rngs::OsRng;
        let mut random = [0; 256];
        for cells in target.chunks(random.len()) {
            let random = &mut random[..cells.len()];
            if rng.try_fill_bytes(random).is_err() {
                return throw_error(scope, "Secure random number generation failed");
            }
            for (cell, byte) in cells.iter().zip(random.iter()) {
                cell.set(*byte);
            }
        }
    }
    rv.set(value);
}

fn is_integer_typed_array(value: v8::Local<v8::Value>) -> bool {
    value.is_int8_array()
        || value.is_uint8_array()
        || value.is_uint8_clamped_array()
        || value.is_int16_array()
        || value.is_uint16_array()
        || value.is_int32_array()
        || value.is_uint32_array()
        || value.is_big_int64_array()
        || value.is_big_uint64_array()
}

fn throw_dom_exception(scope: &mut v8::PinScope, name: &str, message: &str) {
    let constructor = super::host_globals::dom_exception(scope);
    if let Some(constructor) = constructor {
        let message =
            v8::String::new(scope, message).expect("V8 can allocate the crypto exception message");
        let name = v8::String::new(scope, name).expect("V8 can allocate the crypto exception name");
        let arguments: [v8::Local<v8::Value>; 2] = [message.into(), name.into()];
        if let Some(exception) = constructor.new_instance(scope, &arguments) {
            scope.throw_exception(exception.into());
            return;
        }
    }
    throw_error(scope, "DOMException is unavailable");
}

fn throw_type_error(scope: &mut v8::PinScope, message: &str) {
    let message =
        v8::String::new(scope, message).expect("V8 can allocate the crypto error message");
    let exception = v8::Exception::type_error(scope, message);
    scope.throw_exception(exception);
}

fn throw_error(scope: &mut v8::PinScope, message: &str) {
    let message =
        v8::String::new(scope, message).expect("V8 can allocate the crypto error message");
    let exception = v8::Exception::error(scope, message);
    scope.throw_exception(exception);
}
