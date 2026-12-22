//! Typed conversion between JS values and Rust data (thin facade over
//! [`crate::js_engine::from_js`] / [`crate::js_engine::to_js`]).

pub(crate) use crate::js_engine::SerdeError as Error;
use crate::js_engine::{Scope, Val};
use serde::de::DeserializeOwned;
use serde::Serialize;

/// Read `value` as `T`.
pub(crate) fn from_v8<'js, T: DeserializeOwned>(
    scope: &Scope<'js>,
    value: Val<'js>,
) -> Result<T, Error> {
    crate::js_engine::from_js(scope, value)
}

/// Build the JS value of `value`.
pub(crate) fn to_v8<'js, T: Serialize + ?Sized>(
    scope: &Scope<'js>,
    value: &T,
) -> Result<Val<'js>, Error> {
    crate::js_engine::to_js(scope, value)
}
