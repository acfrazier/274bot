//! JS object, array, function, promise, map, and persistent root wrappers over QuickJS-ng.

use super::values::{JsResult, PromiseState, Throw, Val};
use super::Scope;
use rquickjs::function::Args;
use rquickjs::{Array, Error as QjsError, Function, Object, Promise, Value};

/// JavaScript Object handle.
#[derive(Clone, Debug)]
pub struct Obj<'js>(pub(super) Object<'js>);

impl<'js> Obj<'js> {
    pub(super) fn from_raw(o: Object<'js>) -> Self {
        Self(o)
    }

    pub(crate) fn into_val(self) -> Val<'js> {
        Val(self.0.into_value())
    }

    pub(crate) fn as_val(&self) -> Val<'js> {
        Val(self.0.clone().into_value())
    }

    pub(crate) fn strict_equals(&self, other: &Obj<'js>) -> bool {
        self.0 == other.0
    }

    pub(crate) fn get(&self, scope: &Scope<'js>, key: &str) -> JsResult<'js, Val<'js>> {
        self.0
            .get::<_, Value<'js>>(key)
            .map(Val)
            .map_err(|e| scope.error_to_throw(e))
    }

    pub(crate) fn get_val(&self, scope: &Scope<'js>, key: &Val<'js>) -> JsResult<'js, Val<'js>> {
        self.0
            .get::<_, Value<'js>>(key.0.clone())
            .map(Val)
            .map_err(|e| scope.error_to_throw(e))
    }

    pub(crate) fn get_index(&self, scope: &Scope<'js>, index: u32) -> JsResult<'js, Val<'js>> {
        self.0
            .get::<_, Value<'js>>(index)
            .map(Val)
            .map_err(|e| scope.error_to_throw(e))
    }

    pub(crate) fn set(&self, scope: &Scope<'js>, key: &str, val: Val<'js>) -> JsResult<'js, ()> {
        self.0.set(key, val.0).map_err(|e| scope.error_to_throw(e))
    }

    pub(crate) fn set_val(
        &self,
        scope: &Scope<'js>,
        key: &Val<'js>,
        val: Val<'js>,
    ) -> JsResult<'js, ()> {
        self.0
            .set(key.0.clone(), val.0)
            .map_err(|e| scope.error_to_throw(e))
    }

    pub(crate) fn create_data_property(
        &self,
        scope: &Scope<'js>,
        key: &str,
        val: Val<'js>,
    ) -> JsResult<'js, ()> {
        let prop = rquickjs::object::Property::from(val.0)
            .configurable()
            .enumerable()
            .writable();
        self.0.prop(key, prop).map_err(|e| scope.error_to_throw(e))
    }

    pub(crate) fn has_index(&self, scope: &Scope<'js>, index: u32) -> JsResult<'js, bool> {
        self.0
            .contains_key(index)
            .map_err(|e| scope.error_to_throw(e))
    }

    pub(crate) fn delete(&self, scope: &Scope<'js>, key: &str) -> JsResult<'js, ()> {
        self.0.remove(key).map_err(|e| scope.error_to_throw(e))
    }

    /// `[[GetPrototypeOf]]`; `None` for a `null` prototype or when a Proxy trap
    /// throws (the pending exception is cleared).
    pub(crate) fn get_prototype(&self) -> Option<Obj<'js>> {
        let ctx = self.0.ctx();
        // SAFETY: `ctx` and the object's JSValue are live for `'js`. On success
        // `JS_GetPrototype` returns an owned reference that `Value::from_raw`
        // takes over; the exception sentinel is never wrapped.
        let proto = unsafe {
            let raw = rquickjs::qjs::JS_GetPrototype(ctx.as_raw().as_ptr(), self.0.as_raw());
            if rquickjs::qjs::JS_IsException(raw) {
                let _ = ctx.catch();
                return None;
            }
            Value::from_raw(ctx.clone(), raw)
        };
        proto.into_object().map(Obj)
    }

    pub(crate) fn own_enumerable_keys(&self, scope: &Scope<'js>) -> JsResult<'js, Vec<String>> {
        let mut out = Vec::new();
        for key in self.0.keys::<String>() {
            out.push(key.map_err(|e| scope.error_to_throw(e))?);
        }
        Ok(out)
    }
}

/// JavaScript Array handle.
#[derive(Clone, Debug)]
pub struct Arr<'js>(pub(super) Array<'js>);

impl<'js> Arr<'js> {
    pub(crate) fn into_val(self) -> Val<'js> {
        Val(self.0.into_value())
    }
    pub(super) fn from_raw(a: Array<'js>) -> Self {
        Self(a)
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn as_obj(&self) -> Obj<'js> {
        Obj(self.0.as_object().clone())
    }

    pub(crate) fn get(&self, scope: &Scope<'js>, index: usize) -> JsResult<'js, Val<'js>> {
        self.0
            .get::<Value<'js>>(index)
            .map(Val)
            .map_err(|e| scope.error_to_throw(e))
    }

    pub(crate) fn set(&self, scope: &Scope<'js>, index: usize, val: Val<'js>) -> JsResult<'js, ()> {
        self.0
            .set(index, val.0)
            .map_err(|e| scope.error_to_throw(e))
    }

    pub(crate) fn has_index(&self, scope: &Scope<'js>, index: u32) -> JsResult<'js, bool> {
        self.0
            .as_object()
            .contains_key(index)
            .map_err(|e| scope.error_to_throw(e))
    }
}

/// JavaScript Function handle.
#[derive(Clone, Debug)]
pub struct FnVal<'js>(pub(super) Function<'js>);

impl<'js> FnVal<'js> {
    pub(crate) fn into_val(self) -> Val<'js> {
        Val(self.0.into_value())
    }
    pub(super) fn from_raw(f: Function<'js>) -> Self {
        Self(f)
    }

    pub(crate) fn call(
        &self,
        scope: &Scope<'js>,
        recv: Val<'js>,
        args: &[Val<'js>],
    ) -> JsResult<'js, Val<'js>> {
        let mut call_args = Args::new(scope.ctx.clone(), args.len());
        call_args
            .this(recv.0)
            .map_err(|e| scope.error_to_throw(e))?;
        for arg in args {
            call_args
                .push_arg(arg.0.clone())
                .map_err(|e| scope.error_to_throw(e))?;
        }
        self.0
            .call_arg::<Value<'js>>(call_args)
            .map(Val)
            .map_err(|e| scope.error_to_throw(e))
    }

    pub(crate) fn construct(
        &self,
        scope: &Scope<'js>,
        args: &[Val<'js>],
    ) -> JsResult<'js, Val<'js>> {
        let Some(ctor) = self.0.as_constructor() else {
            return Err(scope.type_error("value is not a constructor"));
        };
        let mut call_args = Args::new(scope.ctx.clone(), args.len());
        for arg in args {
            call_args
                .push_arg(arg.0.clone())
                .map_err(|e| scope.error_to_throw(e))?;
        }
        ctor.construct_args::<Value<'js>>(call_args)
            .map(Val)
            .map_err(|e| scope.error_to_throw(e))
    }
}

/// JavaScript Promise handle.
#[derive(Clone, Debug)]
pub struct PromiseVal<'js>(pub(super) Promise<'js>);

impl<'js> PromiseVal<'js> {
    pub(super) fn from_raw(p: Promise<'js>) -> Self {
        Self(p)
    }

    pub(super) fn as_raw_value(&self) -> Value<'js> {
        self.0.clone().into_value()
    }

    pub(crate) fn into_val(self) -> Val<'js> {
        Val(self.0.into_value())
    }

    pub(crate) fn state(&self) -> PromiseState {
        match self.0.state() {
            rquickjs::promise::PromiseState::Pending => PromiseState::Pending,
            rquickjs::promise::PromiseState::Resolved => PromiseState::Fulfilled,
            rquickjs::promise::PromiseState::Rejected => PromiseState::Rejected,
        }
    }

    pub(crate) fn result(&self, scope: &Scope<'js>) -> Option<Result<Val<'js>, Val<'js>>> {
        match self.0.result::<Value<'js>>()? {
            Ok(v) => Some(Ok(Val(v))),
            Err(QjsError::Exception) => Some(Err(Val(scope.ctx.catch()))),
            Err(other) => match scope.error_val(&other.to_string()) {
                Throw::Value(v) => Some(Err(v)),
                Throw::Terminated => Some(Err(scope.undefined())),
            },
        }
    }
}

/// Promise capability `(promise, resolve, reject)`.
pub struct ResolverVal<'js> {
    promise: PromiseVal<'js>,
    resolve_fn: FnVal<'js>,
    reject_fn: FnVal<'js>,
}

impl<'js> ResolverVal<'js> {
    pub(super) fn new(
        promise: PromiseVal<'js>,
        resolve_fn: FnVal<'js>,
        reject_fn: FnVal<'js>,
    ) -> Self {
        Self {
            promise,
            resolve_fn,
            reject_fn,
        }
    }

    pub(crate) fn promise(&self) -> PromiseVal<'js> {
        self.promise.clone()
    }

    pub(crate) fn into_parts(self) -> (PromiseVal<'js>, FnVal<'js>, FnVal<'js>) {
        (self.promise, self.resolve_fn, self.reject_fn)
    }

    pub(crate) fn resolve(&self, scope: &Scope<'js>, value: Val<'js>) -> JsResult<'js, ()> {
        let _ = self.resolve_fn.call(scope, scope.undefined(), &[value])?;
        Ok(())
    }

    pub(crate) fn reject(&self, scope: &Scope<'js>, reason: Val<'js>) -> JsResult<'js, ()> {
        let _ = self.reject_fn.call(scope, scope.undefined(), &[reason])?;
        Ok(())
    }
}

/// JavaScript `Map` handle.
#[derive(Clone, Debug)]
pub struct MapVal<'js>(Obj<'js>);

impl<'js> MapVal<'js> {
    pub(crate) fn new(obj: Obj<'js>) -> Self {
        Self(obj)
    }

    pub(crate) fn into_val(self) -> Val<'js> {
        self.0.into_val()
    }

    pub(crate) fn set(
        &self,
        scope: &Scope<'js>,
        key: Val<'js>,
        val: Val<'js>,
    ) -> JsResult<'js, ()> {
        let f = self.0.get(scope, "set")?;
        let Some(func) = f.as_fn() else {
            return Err(scope.type_error("Map.prototype.set is not a function"));
        };
        let _ = func.call(scope, self.0.as_val(), &[key, val])?;
        Ok(())
    }
}
