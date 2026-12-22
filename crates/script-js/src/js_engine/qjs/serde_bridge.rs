//! Direct `serde::Serialize` / `serde::DeserializeOwned` bridge over [`Val`].
//!
//! Matches `materialize/value.rs` semantics:
//! - Reading: `null`/`undefined` as unit/None, `undefined` object fields skipped,
//!   `Uint8Array`/`ArrayBuffer` as bytes, BigInt/Symbol refused on untagged reads.
//! - Writing: structs/maps -> `Object.create(null)`, sequences -> `Array`,
//!   `None`/unit -> `null`, 64-bit integers outside `[-2^53+1, 2^53-1]` -> `BigInt`.

use super::serde_budget::TraversalBudget;
use super::serde_read::Reader;
use super::serde_write::Writer;
use super::{RootVal, Scope, Throw, Val};
use serde::de::{self, DeserializeOwned};
use serde::ser;
use std::fmt;

/// Why a serde <-> JS conversion failed, preserving exact JS throw identity
/// and execution termination when a getter/coercion threw during conversion.
pub(crate) struct SerdeError {
    pub(super) message: String,
    thrown: Option<RootVal>,
    terminated: bool,
}

impl fmt::Debug for SerdeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SerdeError")
            .field("message", &self.message)
            .field("has_thrown", &self.thrown.is_some())
            .field("terminated", &self.terminated)
            .finish()
    }
}

impl SerdeError {
    pub(crate) fn is_terminated(&self) -> bool {
        self.terminated
    }

    pub(super) fn msg(message: String) -> Self {
        Self {
            message,
            thrown: None,
            terminated: false,
        }
    }

    pub(super) fn expected(what: &str, got: &Val<'_>) -> Self {
        Self::msg(format!("expected {what}, got {}", got.kind().label()))
    }

    pub(super) fn from_throw<'js>(scope: &Scope<'js>, t: Throw<'js>) -> Self {
        match t {
            Throw::Value(v) => Self {
                message: scope.describe_val(&v),
                thrown: Some(RootVal::new(scope, v)),
                terminated: false,
            },
            Throw::Terminated => Self {
                message: "execution terminated".to_owned(),
                thrown: None,
                terminated: true,
            },
        }
    }

    /// Convert back into a [`Throw`]: rethrows the exact JS exception value or
    /// termination if a getter threw, otherwise raises a `TypeError`.
    pub(crate) fn into_throw<'js>(self, scope: &Scope<'js>) -> Throw<'js> {
        if self.terminated {
            return Throw::Terminated;
        }
        if let Some(root) = self.thrown {
            return Throw::Value(root.open(scope));
        }
        scope.type_error(&self.message)
    }
}

impl fmt::Display for SerdeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SerdeError {}

impl de::Error for SerdeError {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self::msg(message.to_string())
    }
}

impl ser::Error for SerdeError {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self::msg(message.to_string())
    }
}

/// Deserialize a JS value directly into `T`.
pub(crate) fn from_js<'js, T: DeserializeOwned>(
    scope: &Scope<'js>,
    value: Val<'js>,
) -> Result<T, SerdeError> {
    let budget = TraversalBudget::new();
    T::deserialize(Reader {
        scope,
        budget: &budget,
        value,
    })
}

/// Serialize `value` directly into a JS value.
pub(crate) fn to_js<'js, T: serde::Serialize + ?Sized>(
    scope: &Scope<'js>,
    value: &T,
) -> Result<Val<'js>, SerdeError> {
    serde::Serialize::serialize(value, Writer { scope })
}
