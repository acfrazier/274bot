//! Implementation of `Scope` methods for creating and operating on JS values.

use super::handles::{Arr, FnVal, MapVal, Obj, PromiseVal, ResolverVal};
use super::roots::CallArgs;
use super::values::{describe_raw_value, JsResult, Throw, TypedArrayFill, Val};
use super::Scope;
use rquickjs::function::{Rest, This};
use rquickjs::{
    Array, BigInt, Ctx, Error as QjsError, Exception, Function, Object, TypedArray, Value,
};

impl<'js> Scope<'js> {
    pub(crate) fn undefined(&self) -> Val<'js> {
        Val(Value::new_undefined(self.ctx.clone()))
    }

    pub(crate) fn null(&self) -> Val<'js> {
        Val(Value::new_null(self.ctx.clone()))
    }

    pub(crate) fn bool(&self, b: bool) -> Val<'js> {
        Val(Value::new_bool(self.ctx.clone(), b))
    }

    pub(crate) fn int(&self, i: i32) -> Val<'js> {
        Val(Value::new_int(self.ctx.clone(), i))
    }

    pub(crate) fn num(&self, n: f64) -> Val<'js> {
        Val(Value::new_float(self.ctx.clone(), n))
    }

    pub(crate) fn big_int_i64(&self, n: i64) -> JsResult<'js, Val<'js>> {
        BigInt::from_i64(self.ctx.clone(), n)
            .map(|b| Val(b.into_value()))
            .map_err(|e| self.error_to_throw(e))
    }

    pub(crate) fn big_int_u64(&self, n: u64) -> JsResult<'js, Val<'js>> {
        BigInt::from_u64(self.ctx.clone(), n)
            .map(|b| Val(b.into_value()))
            .map_err(|e| self.error_to_throw(e))
    }

    pub(crate) fn string(&self, s: &str) -> JsResult<'js, Val<'js>> {
        rquickjs::String::from_str(self.ctx.clone(), s)
            .map(|st| Val(st.into_value()))
            .map_err(|e| self.error_to_throw(e))
    }

    pub(crate) fn new_object(&self) -> JsResult<'js, Obj<'js>> {
        Object::new(self.ctx.clone())
            .map(Obj::from_raw)
            .map_err(|e| self.error_to_throw(e))
    }

    /// Create an object with `null` prototype (`Object.create(null)`).
    pub(crate) fn new_null_proto_object(&self) -> JsResult<'js, Obj<'js>> {
        let obj = Object::new(self.ctx.clone()).map_err(|e| self.error_to_throw(e))?;
        obj.set_prototype(None)
            .map_err(|e| self.error_to_throw(e))?;
        Ok(Obj::from_raw(obj))
    }

    pub(crate) fn new_array(&self) -> JsResult<'js, Arr<'js>> {
        Array::new(self.ctx.clone())
            .map(Arr::from_raw)
            .map_err(|e| self.error_to_throw(e))
    }

    pub(crate) fn new_array_from(&self, items: &[Val<'js>]) -> JsResult<'js, Arr<'js>> {
        let arr = self.new_array()?;
        for (i, item) in items.iter().enumerate() {
            arr.set(self, i, item.clone())?;
        }
        Ok(arr)
    }

    pub(crate) fn new_uint8_array(&self, bytes: &[u8]) -> JsResult<'js, Val<'js>> {
        TypedArray::<u8>::new_copy(self.ctx.clone(), bytes)
            .map(|ta| Val(ta.into_value()))
            .map_err(|e| self.error_to_throw(e))
    }

    pub(crate) fn new_map(&self) -> JsResult<'js, MapVal<'js>> {
        let ctor = self.global().get(self, "Map")?;
        let Some(f) = ctor.as_fn() else {
            return Err(self.type_error("Map constructor missing"));
        };
        let inst = f.construct(self, &[])?;
        let Some(obj) = inst.as_obj() else {
            return Err(self.type_error("new Map() did not return object"));
        };
        Ok(MapVal::new(obj))
    }

    pub(crate) fn new_resolver(&self) -> JsResult<'js, ResolverVal<'js>> {
        let (p, res, rej) =
            rquickjs::Promise::new(&self.ctx).map_err(|e| self.error_to_throw(e))?;
        Ok(ResolverVal::new(
            PromiseVal::from_raw(p),
            FnVal::from_raw(res),
            FnVal::from_raw(rej),
        ))
    }

    pub(crate) fn new_fn<F>(&self, callback: F) -> JsResult<'js, FnVal<'js>>
    where
        F: for<'a> Fn(&mut Scope<'a>, CallArgs<'a>) -> JsResult<'a, Val<'a>> + 'static,
    {
        let meta = self.meta.clone();
        let loader = self.loader.clone();
        let ctx_key = self.ctx_key;
        let func = Function::new(
            self.ctx.clone(),
            move |ctx: Ctx<'js>,
                  This(this): This<Value<'js>>,
                  Rest(args): Rest<Value<'js>>|
                  -> rquickjs::Result<Value<'js>> {
                if !meta.live.borrow().contains(&ctx_key) {
                    return Err(Exception::throw_type(&ctx, "inactive context"));
                }
                let mut inner_scope =
                    Scope::new(ctx.clone(), ctx_key, meta.clone(), loader.clone());
                if !crate::machine::callback_allowed(&inner_scope) {
                    return Err(Exception::throw_type(&ctx, "inactive context"));
                }
                let call_args = CallArgs::new(
                    Val::from_raw(this),
                    args.into_iter().map(Val::from_raw).collect(),
                );
                match callback(&mut inner_scope, call_args) {
                    Ok(v) => Ok(v.0),
                    Err(Throw::Value(v)) => Err(ctx.throw(v.0)),
                    Err(Throw::Terminated) => {
                        Err(Exception::throw_internal(&ctx, "execution terminated"))
                    }
                }
            },
        )
        .map_err(|e| self.error_to_throw(e))?;
        Ok(FnVal::from_raw(func))
    }

    /// Create a function whose first callback argument is `data`.
    ///
    /// The binding closure is the context's pristine data binder, built before
    /// guest code ran (`intrinsics.rs`), so guest changes to `Function.prototype.call`,
    /// array iterators, or `Array.prototype` indices cannot alter dispatch.
    pub(crate) fn new_fn_with_data<F>(
        &self,
        data: Val<'js>,
        callback: F,
    ) -> JsResult<'js, FnVal<'js>>
    where
        F: for<'a> Fn(&mut Scope<'a>, Val<'a>, CallArgs<'a>) -> JsResult<'a, Val<'a>> + 'static,
    {
        let binder = self
            .meta
            .cped
            .borrow()
            .get(&self.ctx_key)
            .map(|c| c.bind_data.clone())
            .and_then(|p| p.restore(&self.ctx).ok())
            .ok_or_else(|| self.type_error("data binder unavailable"))?;
        let binder = FnVal::from_raw(binder);
        let raw = self.new_fn(move |scope, args| {
            let bound = args.get(scope, 0);
            let mut rest = Vec::with_capacity(args.len().saturating_sub(1));
            for i in 1..args.len() {
                rest.push(args.get(scope, i));
            }
            callback(scope, bound, CallArgs::new(args.this(), rest))
        })?;
        let wrapped = binder.call(self, self.undefined(), &[raw.into_val(), data])?;
        wrapped
            .as_fn()
            .ok_or_else(|| self.type_error("data binder did not return function"))
    }

    /// JavaScript `ToObject(val)` (boxes primitive values like strings/numbers;
    /// throws `TypeError` on `null`/`undefined`).
    pub(crate) fn to_object(&self, val: &Val<'js>) -> JsResult<'js, Obj<'js>> {
        if let Some(obj) = val.as_obj() {
            return Ok(obj);
        }
        if val.is_null_or_undefined() {
            return Err(self.type_error("Cannot convert undefined or null to object"));
        }
        let ctor = self.global().get(self, "Object")?;
        let Some(f) = ctor.as_fn() else {
            return Err(self.type_error("Object missing"));
        };
        let boxed = f.call(self, self.undefined(), std::slice::from_ref(val))?;
        boxed
            .as_obj()
            .ok_or_else(|| self.type_error("Object() did not return an object"))
    }

    /// `Symbol.iterator` well-known symbol.
    pub(crate) fn symbol_iterator(&self) -> JsResult<'js, Val<'js>> {
        let sym = self.global().get(self, "Symbol")?;
        let Some(obj) = sym.as_obj() else {
            return Err(self.type_error("Symbol missing"));
        };
        obj.get(self, "iterator")
    }

    pub(crate) fn new_error(&self, message: &str) -> Val<'js> {
        let _ = Exception::throw_message(&self.ctx, message);
        Val(self.ctx.catch())
    }

    pub(crate) fn new_type_error(&self, message: &str) -> Val<'js> {
        let _ = Exception::throw_type(&self.ctx, message);
        Val(self.ctx.catch())
    }

    pub(crate) fn type_error(&self, message: &str) -> Throw<'js> {
        Throw::Value(self.new_type_error(message))
    }

    pub(crate) fn error_val(&self, message: &str) -> Throw<'js> {
        Throw::Value(self.new_error(message))
    }

    pub(crate) fn error(&self, message: &str) -> Throw<'js> {
        self.error_val(message)
    }

    /// JavaScript `ToString` coercion via QuickJS's intrinsic `JS_ToString`
    /// (runs `toString`/`valueOf`, throws `TypeError` on `Symbol`, un-spoofable).
    pub(crate) fn to_js_string(&self, val: &Val<'js>) -> JsResult<'js, String> {
        if let Some(s) = val.as_rust_string() {
            return Ok(s);
        }
        let ctx_ptr = self.ctx.as_raw().as_ptr();
        // SAFETY: `ctx_ptr` and `val.0.as_raw()` are live for `'js`; `js_str`
        // is an owned JSValue freed before returning.
        unsafe {
            let js_str = rquickjs::qjs::JS_ToString(ctx_ptr, val.0.as_raw());
            if rquickjs::qjs::JS_IsException(js_str) {
                return Err(self.error_to_throw(QjsError::Exception));
            }
            let out = super::values::lossy_string(&self.ctx, js_str);
            rquickjs::qjs::JS_FreeValue(ctx_ptr, js_str);
            out.ok_or_else(|| self.error_to_throw(QjsError::Allocation))
        }
    }

    /// JavaScript `ToNumber` coercion via QuickJS's intrinsic `JS_ToFloat64`
    /// (runs `valueOf`/`toString`, throws `TypeError` on `BigInt`/`Symbol`, un-spoofable).
    pub(crate) fn to_js_number(&self, val: &Val<'js>) -> JsResult<'js, f64> {
        if let Some(n) = val.as_f64() {
            return Ok(n);
        }
        let ctx_ptr = self.ctx.as_raw().as_ptr();
        let mut out = 0.0f64;
        // SAFETY: `ctx_ptr` and `val.0.as_raw()` are live for `'js`, and `&mut out` is valid.
        let rc = unsafe { rquickjs::qjs::JS_ToFloat64(ctx_ptr, &mut out, val.0.as_raw()) };
        if rc < 0 {
            return Err(self.error_to_throw(QjsError::Exception));
        }
        Ok(out)
    }

    /// Fill an integer TypedArray's backing slice in place (for `crypto.getRandomValues`).
    ///
    /// Uses QuickJS C intrinsics (`JS_GetTypedArrayType`, `JS_IsDataView`,
    /// `JS_GetTypedArrayBuffer`) so scripts cannot spoof `ArrayBuffer.isView`,
    /// `Symbol.toStringTag`, `byteOffset`, or `byteLength`, and fills a
    /// Rust-owned staging buffer first so `fill` never aliases JS memory.
    pub(crate) fn fill_integer_typed_array(
        &self,
        val: &Val<'js>,
        max_bytes: usize,
        fill: impl FnOnce(&mut [u8]) -> Result<(), String>,
    ) -> Result<TypedArrayFill, String> {
        let raw_val = val.0.as_raw();
        // SAFETY: `JS_GetTypedArrayType` and `JS_IsDataView` inspect internal class tags only.
        let ta_type = unsafe { rquickjs::qjs::JS_GetTypedArrayType(raw_val) };
        if ta_type < 0 {
            // SAFETY: `JS_IsDataView` inspects internal class tag only without allocating.
            let is_dv = unsafe { rquickjs::qjs::JS_IsDataView(raw_val) };
            return Ok(if is_dv {
                TypedArrayFill::NotIntegerTypedArray
            } else {
                TypedArrayFill::NotArrayBufferView
            });
        }
        if !is_integer_typed_array_type(ta_type) {
            return Ok(TypedArrayFill::NotIntegerTypedArray);
        }
        self.fill_typed_array_bytes(raw_val, max_bytes, fill)
    }

    fn fill_typed_array_bytes(
        &self,
        raw_val: rquickjs::qjs::JSValue,
        max_bytes: usize,
        fill: impl FnOnce(&mut [u8]) -> Result<(), String>,
    ) -> Result<TypedArrayFill, String> {
        let ctx_ptr = self.ctx.as_raw().as_ptr();
        let mut byte_offset: rquickjs::qjs::size_t = 0;
        let mut byte_length: rquickjs::qjs::size_t = 0;
        let mut bytes_per_element: rquickjs::qjs::size_t = 0;
        // SAFETY: `ctx_ptr` and `raw_val` are live for `'js`; output pointers are valid.
        let buf = unsafe {
            rquickjs::qjs::JS_GetTypedArrayBuffer(
                ctx_ptr,
                raw_val,
                &mut byte_offset,
                &mut byte_length,
                &mut bytes_per_element,
            )
        };
        // SAFETY: `JS_IsException` inspects the JSValue tag only.
        if unsafe { rquickjs::qjs::JS_IsException(buf) } {
            let _ = self.ctx.catch();
            return Err("typed array backing ArrayBuffer is detached or out of bounds".to_owned());
        }
        let result = self.copy_filled_into_buffer(
            buf,
            byte_offset as usize,
            byte_length as usize,
            max_bytes,
            fill,
        );
        // SAFETY: `buf` is an owned non-exception JSValue returned by `JS_GetTypedArrayBuffer`.
        unsafe { rquickjs::qjs::JS_FreeValue(ctx_ptr, buf) };
        result
    }

    fn copy_filled_into_buffer(
        &self,
        buf: rquickjs::qjs::JSValue,
        byte_offset: usize,
        byte_length: usize,
        max_bytes: usize,
        fill: impl FnOnce(&mut [u8]) -> Result<(), String>,
    ) -> Result<TypedArrayFill, String> {
        // SAFETY: `JS_IsImmutableArrayBuffer` reads the buffer's class flag only.
        if unsafe { rquickjs::qjs::JS_IsImmutableArrayBuffer(buf) } != 0 {
            return Err("typed array backing ArrayBuffer is immutable".to_owned());
        }
        if byte_length > max_bytes {
            return Ok(TypedArrayFill::QuotaExceeded { byte_length });
        }
        if byte_length == 0 {
            return Ok(TypedArrayFill::Filled);
        }
        let mut staging = vec![0u8; byte_length];
        fill(&mut staging)?;

        let ctx_ptr = self.ctx.as_raw().as_ptr();
        let mut ab_size: rquickjs::qjs::size_t = 0;
        // SAFETY: `ctx_ptr` and `buf` are live for `'js`; QuickJS is single-threaded
        // with no SharedArrayBuffer cross-thread sharing configured (`sab_funcs` unset).
        let ptr = unsafe { rquickjs::qjs::JS_GetArrayBuffer(ctx_ptr, &mut ab_size, buf) };
        if ptr.is_null() {
            let _ = self.ctx.catch();
            return Err("typed array backing ArrayBuffer is detached".to_owned());
        }
        let end = byte_offset
            .checked_add(byte_length)
            .ok_or_else(|| "typed array view bounds overflow".to_owned())?;
        // SAFETY: `ptr` is non-null and valid for `ab_size` bytes; no JS executes
        // during the `copy_from_slice` below and the slice is dropped immediately.
        let slice = unsafe { std::slice::from_raw_parts_mut(ptr, ab_size as usize) };
        let Some(target) = slice.get_mut(byte_offset..end) else {
            return Err("typed array view out of ArrayBuffer bounds".to_owned());
        };
        target.copy_from_slice(&staging);
        Ok(TypedArrayFill::Filled)
    }

    pub(crate) fn describe_val(&self, val: &Val<'js>) -> String {
        describe_raw_value(&self.ctx, val.0.clone())
    }
}

fn is_integer_typed_array_type(ta_type: std::ffi::c_int) -> bool {
    const UINT8C: i64 = rquickjs::qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_UINT8C as i64;
    const INT8: i64 = rquickjs::qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_INT8 as i64;
    const UINT8: i64 = rquickjs::qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_UINT8 as i64;
    const INT16: i64 = rquickjs::qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_INT16 as i64;
    const UINT16: i64 = rquickjs::qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_UINT16 as i64;
    const INT32: i64 = rquickjs::qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_INT32 as i64;
    const UINT32: i64 = rquickjs::qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_UINT32 as i64;
    const BIG_INT64: i64 = rquickjs::qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_BIG_INT64 as i64;
    const BIG_UINT64: i64 = rquickjs::qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_BIG_UINT64 as i64;

    matches!(
        i64::from(ta_type),
        UINT8C | INT8 | UINT8 | INT16 | UINT16 | INT32 | UINT32 | BIG_INT64 | BIG_UINT64
    )
}
