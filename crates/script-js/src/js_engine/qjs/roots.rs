//! Persistent GC roots surviving across ticks/entries (`v8::Global<T>` equivalents).

use super::{FnVal, Obj, PromiseVal, Scope, Val};
use rquickjs::{Function, Object, Persistent, Promise, Value};

/// Persistent GC root for any JS value.
#[derive(Clone)]
pub struct RootVal(Persistent<Value<'static>>);

impl RootVal {
    pub(crate) fn new<'js>(scope: &Scope<'js>, val: Val<'js>) -> Self {
        Self(Persistent::save(&scope.ctx, val.0))
    }

    pub(crate) fn open<'js>(&self, scope: &Scope<'js>) -> Val<'js> {
        self.0
            .clone()
            .restore(&scope.ctx)
            .map(Val)
            .unwrap_or_else(|_| scope.undefined())
    }
}

/// Persistent GC root for a JS Object.
#[derive(Clone)]
pub struct RootObj(Persistent<Object<'static>>);

impl RootObj {
    pub(crate) fn new<'js>(scope: &Scope<'js>, obj: Obj<'js>) -> Self {
        Self(Persistent::save(&scope.ctx, obj.0))
    }

    pub(crate) fn open<'js>(&self, scope: &Scope<'js>) -> Option<Obj<'js>> {
        self.0.clone().restore(&scope.ctx).ok().map(Obj)
    }
}

/// Persistent GC root for a JS Function.
#[derive(Clone)]
pub struct RootFn(Persistent<Function<'static>>);

impl RootFn {
    pub(crate) fn new<'js>(scope: &Scope<'js>, func: FnVal<'js>) -> Self {
        Self(Persistent::save(&scope.ctx, func.0))
    }

    pub(crate) fn open<'js>(&self, scope: &Scope<'js>) -> Option<FnVal<'js>> {
        self.0.clone().restore(&scope.ctx).ok().map(FnVal)
    }
}

/// Persistent GC root for a JS Promise.
#[derive(Clone)]
pub struct RootPromise(Persistent<Promise<'static>>);

impl RootPromise {
    pub(crate) fn new<'js>(scope: &Scope<'js>, promise: PromiseVal<'js>) -> Self {
        Self(Persistent::save(&scope.ctx, promise.0))
    }

    pub(crate) fn open<'js>(&self, scope: &Scope<'js>) -> Option<PromiseVal<'js>> {
        self.0.clone().restore(&scope.ctx).ok().map(PromiseVal)
    }
}

/// Arguments passed into a Rust host callback.
pub struct CallArgs<'js> {
    this: Val<'js>,
    args: Vec<Val<'js>>,
}

impl<'js> CallArgs<'js> {
    pub(super) fn new(this: Val<'js>, args: Vec<Val<'js>>) -> Self {
        Self { this, args }
    }

    pub(crate) fn len(&self) -> usize {
        self.args.len()
    }

    pub(crate) fn this(&self) -> Val<'js> {
        self.this.clone()
    }

    pub(crate) fn get(&self, scope: &Scope<'js>, idx: usize) -> Val<'js> {
        self.args
            .get(idx)
            .cloned()
            .unwrap_or_else(|| scope.undefined())
    }
}
