//! Core JS value type and classification over QuickJS-ng (`rquickjs`).

use super::{Arr, FnVal, Obj, PromiseVal};
use rquickjs::{ArrayBuffer, Ctx, Function, Type, TypedArray, Value};

/// Result of a fallible JS operation inside a [`Scope`].
pub(crate) type JsResult<'js, T> = Result<T, Throw<'js>>;

/// A JS exception or execution termination caught inside a [`Scope`].
#[derive(Debug)]
pub(crate) enum Throw<'js> {
    /// A thrown JS value (preserves exact identity when rethrown).
    Value(Val<'js>),
    /// Execution was terminated by interrupt or memory ceiling.
    Terminated,
}

/// High-level JS value classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ValueKind {
    Undefined,
    Null,
    Boolean,
    Number,
    String,
    BigInt,
    Symbol,
    Array,
    Function,
    Object,
}

impl ValueKind {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Undefined => "undefined",
            Self::Null => "null",
            Self::Boolean => "a boolean",
            Self::Number => "a number",
            Self::String => "a string",
            Self::BigInt => "a bigint",
            Self::Symbol => "a symbol",
            Self::Array => "an array",
            Self::Function => "a function",
            Self::Object => "an object",
        }
    }
}

/// Promise settlement state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PromiseState {
    Pending,
    Fulfilled,
    Rejected,
}

/// Outcome of validating and filling an integer TypedArray for `crypto.getRandomValues`.
pub(crate) enum TypedArrayFill {
    Filled,
    NotArrayBufferView,
    NotIntegerTypedArray,
    QuotaExceeded { byte_length: usize },
}

/// Any JavaScript value tied to the lifetime `'js` of a [`Scope`].
#[derive(Clone, Debug)]
pub struct Val<'js>(pub(super) Value<'js>);

impl<'js> Val<'js> {
    pub(super) fn from_raw(v: Value<'js>) -> Self {
        Self(v)
    }

    pub(crate) fn is_undefined(&self) -> bool {
        self.0.is_undefined()
    }

    pub(crate) fn is_null(&self) -> bool {
        self.0.is_null()
    }

    pub(crate) fn is_null_or_undefined(&self) -> bool {
        self.0.is_null() || self.0.is_undefined()
    }

    pub(crate) fn is_true(&self) -> bool {
        self.0.as_bool() == Some(true)
    }

    pub(crate) fn is_false(&self) -> bool {
        self.0.as_bool() == Some(false)
    }

    pub(crate) fn is_number(&self) -> bool {
        self.0.is_number()
    }

    pub(crate) fn is_string(&self) -> bool {
        self.0.is_string()
    }

    pub(crate) fn is_big_int(&self) -> bool {
        self.0.is_big_int()
    }

    pub(crate) fn is_symbol(&self) -> bool {
        self.0.is_symbol()
    }

    pub(crate) fn is_array(&self) -> bool {
        self.0.is_array()
    }

    pub(crate) fn is_function(&self) -> bool {
        self.0.is_function()
    }

    pub(crate) fn is_object(&self) -> bool {
        self.0.is_object()
    }

    pub(crate) fn is_promise(&self) -> bool {
        self.0.is_promise()
    }

    pub(crate) fn is_error(&self) -> bool {
        self.0.is_error()
    }

    pub(crate) fn is_proxy(&self) -> bool {
        self.0.is_proxy()
    }

    pub(crate) fn proxy_target(&self) -> Option<Val<'js>> {
        self.0
            .as_proxy()
            .and_then(|p| p.target().ok())
            .map(|o| Val(o.into_value()))
    }

    /// Exact ECMA-262 `ToBoolean` via QuickJS's `JS_ToBool` (never invokes JS).
    pub(crate) fn is_truthy(&self) -> bool {
        let ctx = self.0.ctx();
        // SAFETY: `ctx` and `self.0.as_raw()` are live for `'js`; `ToBoolean`
        // never runs guest code.
        let truth = unsafe { rquickjs::qjs::JS_ToBool(ctx.as_raw().as_ptr(), self.0.as_raw()) };
        if truth < 0 {
            let _ = ctx.catch();
        }
        truth > 0
    }

    /// Exact JS `typeof` string.
    pub(crate) fn type_of(&self) -> &'static str {
        match self.kind() {
            ValueKind::Undefined => "undefined",
            ValueKind::Boolean => "boolean",
            ValueKind::Number => "number",
            ValueKind::String => "string",
            ValueKind::BigInt => "bigint",
            ValueKind::Symbol => "symbol",
            ValueKind::Function => "function",
            ValueKind::Null | ValueKind::Array | ValueKind::Object => "object",
        }
    }

    pub(crate) fn kind(&self) -> ValueKind {
        match self.0.type_of() {
            Type::Undefined | Type::Uninitialized => ValueKind::Undefined,
            Type::Null => ValueKind::Null,
            Type::Bool => ValueKind::Boolean,
            Type::Int | Type::Float => ValueKind::Number,
            Type::String => ValueKind::String,
            Type::BigInt => ValueKind::BigInt,
            Type::Symbol => ValueKind::Symbol,
            Type::Array => ValueKind::Array,
            Type::Function | Type::Constructor => ValueKind::Function,
            _ => ValueKind::Object,
        }
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        self.0.as_bool()
    }

    pub(crate) fn as_f64(&self) -> Option<f64> {
        self.0.as_number()
    }

    pub(crate) fn as_number(&self) -> Option<f64> {
        self.0.as_number()
    }

    pub(crate) fn as_i32(&self) -> Option<i32> {
        self.0.as_int()
    }

    /// Integer inside `[i32::MIN, u32::MAX]`, excluding `-0.0` (matches V8's `is_int32 || is_uint32`).
    pub(crate) fn as_small_integer(&self) -> Option<i64> {
        if let Some(i) = self.0.as_int() {
            return Some(i64::from(i));
        }
        let n = self.0.as_number()?;
        if !n.is_finite() || n.fract() != 0.0 || (n == 0.0 && n.is_sign_negative()) {
            return None;
        }
        let i = n as i64;
        (i >= i64::from(i32::MIN) && i <= i64::from(u32::MAX)).then_some(i)
    }

    /// Lossless conversion of a JS BigInt in `i64` range (`None` for non-BigInt
    /// or out-of-range values; never wraps modulo 2^64).
    pub(crate) fn as_big_int_i64(&self) -> Option<i64> {
        self.big_int_decimal()?.parse::<i64>().ok()
    }

    /// Lossless conversion of a JS BigInt in `0..=u64::MAX` (returns `None` for
    /// non-BigInt, negative, or `> u64::MAX` values).
    pub(crate) fn as_big_int_u64(&self) -> Option<u64> {
        self.big_int_decimal()?.parse::<u64>().ok()
    }

    fn big_int_decimal(&self) -> Option<String> {
        if !self.0.is_big_int() {
            return None;
        }
        let ctx = self.0.ctx();
        let ctx_ptr = ctx.as_raw().as_ptr();
        // SAFETY: `ctx_ptr` and `self.0.as_raw()` are live for `'js`; `js_str`
        // is an owned JSValue freed before returning.
        unsafe {
            let js_str = rquickjs::qjs::JS_ToString(ctx_ptr, self.0.as_raw());
            if rquickjs::qjs::JS_IsException(js_str) {
                let _ = ctx.catch();
                return None;
            }
            let out = lossy_string(ctx, js_str);
            rquickjs::qjs::JS_FreeValue(ctx_ptr, js_str);
            out
        }
    }

    /// Rust string of a JS string; lone UTF-16 surrogates become U+FFFD
    /// (V8's `to_rust_string_lossy`).
    pub(crate) fn as_rust_string(&self) -> Option<String> {
        if !self.0.is_string() {
            return None;
        }
        // SAFETY: `self.0.as_raw()` is a live string value borrowed for the call.
        unsafe { lossy_string(self.0.ctx(), self.0.as_raw()) }
    }

    pub(crate) fn strict_equals(&self, other: &Val<'js>) -> bool {
        self.0.strict_eq(&other.0)
    }

    pub(crate) fn as_obj(&self) -> Option<Obj<'js>> {
        self.0.as_object().cloned().map(Obj::from_raw)
    }

    pub(crate) fn as_arr(&self) -> Option<Arr<'js>> {
        self.0.as_array().cloned().map(Arr::from_raw)
    }

    pub(crate) fn as_fn(&self) -> Option<FnVal<'js>> {
        self.0.as_function().cloned().map(FnVal::from_raw)
    }

    pub(crate) fn as_promise(&self) -> Option<PromiseVal<'js>> {
        self.0.as_promise().cloned().map(PromiseVal::from_raw)
    }

    pub(crate) fn as_bytes(&self) -> Option<Vec<u8>> {
        if let Ok(ta) = TypedArray::<u8>::from_value(self.0.clone()) {
            // SAFETY: No JavaScript executes while the slice is borrowed;
            // we copy into an owned Vec<u8> immediately and drop the slice.
            let out = unsafe { ta.as_bytes() }.map(|b| b.to_vec());
            if out.is_none() {
                let _ = self.0.ctx().catch();
            }
            return out;
        }
        // SAFETY: `JS_IsArrayBuffer` inspects the value tag/class without allocating or throwing.
        if unsafe { rquickjs::qjs::JS_IsArrayBuffer(self.0.as_raw()) } {
            if let Some(ab) = ArrayBuffer::from_value(self.0.clone()) {
                // SAFETY: No JavaScript executes while the slice is borrowed;
                // we copy into an owned Vec<u8> immediately and drop the slice.
                let out = unsafe { ab.as_bytes() }.map(|b| b.to_vec());
                if out.is_none() {
                    let _ = self.0.ctx().catch();
                }
                return out;
            }
            let _ = self.0.ctx().catch();
        }
        None
    }
}

/// UTF-8 text of the string JSValue `raw` (U+FFFD for lone surrogates), or
/// `None` when QuickJS cannot allocate it (the pending exception is cleared).
///
/// # Safety
/// `raw` must be a live string JSValue belonging to `ctx`.
pub(super) unsafe fn lossy_string(ctx: &Ctx<'_>, raw: rquickjs::qjs::JSValue) -> Option<String> {
    let ctx_ptr = ctx.as_raw().as_ptr();
    let mut len: rquickjs::qjs::size_t = 0;
    // SAFETY: Caller guarantees `raw` is a live string of `ctx`; the C string
    // is copied and freed below.
    let c_ptr = unsafe { rquickjs::qjs::JS_ToCStringLen2(ctx_ptr, &mut len, raw, false) };
    if c_ptr.is_null() {
        let _ = ctx.catch();
        return None;
    }
    // SAFETY: `c_ptr` is valid for `len` bytes until `JS_FreeCString`.
    let bytes = unsafe { std::slice::from_raw_parts(c_ptr.cast::<u8>(), len as usize) };
    let text = decode_lossy(bytes);
    // SAFETY: `c_ptr` came from `JS_ToCStringLen2` above.
    unsafe { rquickjs::qjs::JS_FreeCString(ctx_ptr, c_ptr) };
    Some(text)
}

fn decode_lossy(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                out.push_str(valid);
                break;
            }
            Err(err) => {
                let (valid, tail) = rest.split_at(err.valid_up_to());
                out.push_str(&String::from_utf8_lossy(valid));
                let bad = match tail {
                    [0xED, 0xA0..=0xBF, 0x80..=0xBF, ..] => 3,
                    _ => err.error_len().unwrap_or(tail.len()),
                };
                out.push('\u{FFFD}');
                rest = &tail[bad..];
            }
        }
    }
    out
}

pub(super) fn describe_raw_value<'js>(ctx: &Ctx<'js>, val: Value<'js>) -> String {
    if let Some(exc) = val.as_exception() {
        let msg = exc.message().unwrap_or_default();
        if let Some(stack) = exc.stack() {
            if !stack.is_empty() {
                return format!("{msg}\n{stack}");
            }
        }
        if !msg.is_empty() {
            return msg;
        }
    }
    if val.is_string() {
        // SAFETY: `val` is a live string value of `ctx`.
        if let Some(s) = unsafe { lossy_string(ctx, val.as_raw()) } {
            return s;
        }
    }
    ctx.globals()
        .get::<_, Function<'js>>("String")
        .ok()
        .and_then(|f| f.call::<_, String>((val,)).ok())
        .unwrap_or_else(|| "<unprintable JS value>".to_owned())
}
