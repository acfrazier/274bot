//! Typed conversion between V8 values and Rust data.
//!
//! This is local marshalling inside the isolate, never a host transport: the
//! FlatBuffer stays the only isolate/host wire, and no JSON text is produced
//! or parsed here. A Rust type names the shape it reads ([`from_v8`]) or
//! builds ([`to_v8`]); the V8 object graph is walked directly.
//!
//! # Reading ([`from_v8`])
//!
//! - A self-describing read (`serde_json::Value`, an untagged enum) follows
//!   the JS value: a boolean, a number (an unsigned 32-bit integer, a signed
//!   32-bit integer, otherwise a double), a string, an array, a typed-array
//!   or `ArrayBuffer` as bytes, any other object as a map of its own
//!   enumerable string-keyed properties, and `null`/`undefined` as unit. A
//!   BigInt or a Symbol is refused.
//! - A property whose value is `undefined` is absent: a struct field or map
//!   entry with it is skipped, so `Option` fields and `#[serde(default)]`
//!   read as they do from a missing key.
//! - Property reads are ordinary `[[Get]]`s (getters run). A read that throws
//!   or is terminated is an error of the conversion; the caller's `TryCatch`
//!   still holds the thrown value.
//!
//! # Building ([`to_v8`])
//!
//! - Structs and maps become objects with a `null` prototype, sequences and
//!   tuples become arrays, `None` and unit become `null`.
//! - A 64-bit integer inside the safe-integer range is a number, otherwise a
//!   BigInt.
//! - Enums use serde's external tagging: a unit variant is its name, any
//!   other variant is `{ Variant: payload }`.

use serde::de::{self, DeserializeOwned};
use serde::ser::{self, Serialize};
use std::fmt;

/// Why a conversion failed.
#[derive(Debug)]
pub(crate) struct Error(String);

impl Error {
    fn expected(what: &str, got: v8::Local<v8::Value>) -> Self {
        Self(format!("expected {what}, got {}", kind(got)))
    }

    /// A V8 operation returned no value: it threw or was terminated.
    fn interrupted(what: &str) -> Self {
        Self(format!("{what} threw"))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl de::Error for Error {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

impl ser::Error for Error {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

/// The JS kind of `value`, for an error message.
fn kind(value: v8::Local<v8::Value>) -> &'static str {
    match () {
        () if value.is_undefined() => "undefined",
        () if value.is_null() => "null",
        () if value.is_boolean() => "a boolean",
        () if value.is_number() => "a number",
        () if value.is_string() => "a string",
        () if value.is_big_int() => "a bigint",
        () if value.is_symbol() => "a symbol",
        () if value.is_array() => "an array",
        () if value.is_function() => "a function",
        () => "an object",
    }
}

/// Read `value` as `T`.
pub(crate) fn from_v8<'s, T: DeserializeOwned>(
    scope: &v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<T, Error> {
    T::deserialize(Reader { scope, value })
}

/// Build the V8 value of `value`.
pub(crate) fn to_v8<'s, T: Serialize + ?Sized>(
    scope: &v8::PinScope<'s, '_>,
    value: &T,
) -> Result<v8::Local<'s, v8::Value>, Error> {
    value.serialize(Writer { scope })
}

/// `2^53 - 1`: the largest integer a JS number holds exactly.
mod read;
mod read_access;
mod write;
mod write_access;

use read::Reader;
use write::Writer;

/// `2^53 - 1`: the largest integer a JS number holds exactly.
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;
