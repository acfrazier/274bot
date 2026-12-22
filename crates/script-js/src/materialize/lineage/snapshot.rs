//! Own-data reads and the bounded deep copy an interact row is queued with.
//! Proxies, accessors and oversized graphs refuse the whole row.

use crate::js_engine::{FnVal, JsResult, Obj, RootObj, Scope, Throw, Val};

const MAX_INTERACT_SNAPSHOT_DEPTH: usize = 8;
const MAX_INTERACT_SNAPSHOT_ITEMS: usize = 1024;

/// Capture the original intrinsics before scripts run. Keep keys as JS values
/// (including numeric indices and strings that aren't valid UTF-8). A null
/// prototype on the descriptor prevents inherited `get`/`set` hooks.
const SNAPSHOT_OPS: &str = r#"(() => {
    const { getOwnPropertyNames, getOwnPropertyDescriptor, hasOwn, defineProperty } = Object;
    return {
        names: getOwnPropertyNames,
        data(object, key) {
            const d = getOwnPropertyDescriptor(object, key);
            return d && hasOwn(d, 'value') ? d : undefined;
        },
        define(object, key, value) {
            defineProperty(object, key, {
                __proto__: null, value, enumerable: true, writable: true, configurable: true
            });
        },
        op: 'op', requestId: 'request_id', abortWalk: 'abort-walk'
    };
})()"#;

pub(super) struct Intrinsics(RootObj);

impl Intrinsics {
    pub(super) fn new(scope: &mut Scope<'_>) -> Option<Self> {
        let ops = scope.eval(SNAPSHOT_OPS).ok()?.as_obj()?;
        Some(Self(RootObj::new(scope, ops)))
    }

    pub(super) fn open<'js>(&self, scope: &Scope<'js>) -> JsResult<'js, Snapshot<'js>> {
        let ops = self.0.open(scope).ok_or(Throw::Terminated)?;
        let function = |name| ops.get(scope, name)?.as_fn().ok_or(Throw::Terminated);
        Ok(Snapshot {
            names: function("names")?,
            data: function("data")?,
            define: function("define")?,
            op: ops.get(scope, "op")?,
            request_id: ops.get(scope, "requestId")?,
            abort_walk: ops.get(scope, "abortWalk")?,
        })
    }
}

/// One push borrows these operations for all of its items and nested values.
pub(super) struct Snapshot<'js> {
    names: FnVal<'js>,
    data: FnVal<'js>,
    define: FnVal<'js>,
    op: Val<'js>,
    request_id: Val<'js>,
    abort_walk: Val<'js>,
}

impl<'js> Snapshot<'js> {
    fn descriptor(
        &self,
        scope: &Scope<'js>,
        source: &Val<'js>,
        key: Val<'js>,
    ) -> JsResult<'js, Option<Obj<'js>>> {
        let descriptor = self
            .data
            .call(scope, scope.undefined(), &[source.clone(), key])?;
        Ok(descriptor.as_obj())
    }

    fn field(
        &self,
        scope: &Scope<'js>,
        source: &Val<'js>,
        key: Val<'js>,
    ) -> JsResult<'js, Val<'js>> {
        match self.descriptor(scope, source, key)? {
            Some(descriptor) => descriptor.get(scope, "value"),
            None => Ok(scope.undefined()),
        }
    }

    /// Only a walk release has an id here; a missing id on such a release
    /// still participates in strict equality as `undefined`.
    pub(super) fn release_id(
        &self,
        scope: &Scope<'js>,
        row: &Val<'js>,
    ) -> JsResult<'js, Option<Val<'js>>> {
        let op = self.field(scope, row, self.op.clone())?;
        if !op.strict_equals(&self.abort_walk) {
            return Ok(None);
        }
        self.field(scope, row, self.request_id.clone()).map(Some)
    }

    pub(super) fn define_index(
        &self,
        scope: &Scope<'js>,
        rows: &Val<'js>,
        index: u32,
        row: Val<'js>,
    ) -> JsResult<'js, ()> {
        self.define.call(
            scope,
            scope.undefined(),
            &[rows.clone(), scope.num(f64::from(index)), row],
        )?;
        Ok(())
    }

    /// Read an array slot by its own data descriptor, never via `Get`.
    pub(super) fn item(
        &self,
        scope: &Scope<'js>,
        items: &Val<'js>,
        index: u32,
    ) -> JsResult<'js, Option<Val<'js>>> {
        let result = self
            .field(scope, items, scope.num(f64::from(index)))
            .and_then(|value| {
                if !value.is_object() {
                    return Ok(None);
                }
                let mut objects = 0;
                self.copy(scope, value, 0, &mut objects)
            });
        match result {
            Err(Throw::Value(_)) => Ok(None),
            other => other,
        }
    }

    fn copy(
        &self,
        scope: &Scope<'js>,
        value: Val<'js>,
        depth: usize,
        objects: &mut usize,
    ) -> JsResult<'js, Option<Val<'js>>> {
        if value.is_proxy() || value.is_symbol() || value.is_function() {
            return Ok(None);
        }
        if !value.is_object() {
            return Ok(Some(value));
        }
        if depth >= MAX_INTERACT_SNAPSHOT_DEPTH || *objects >= MAX_INTERACT_SNAPSHOT_ITEMS {
            return Ok(None);
        }
        *objects += 1;
        let copy = if value.is_array() {
            let length = scope.to_object(&value)?.get(scope, "length")?;
            if length
                .as_f64()
                .is_none_or(|n| n > MAX_INTERACT_SNAPSHOT_ITEMS as f64)
            {
                return Ok(None);
            }
            let array = scope.new_array()?.into_val();
            scope.to_object(&array)?.set(scope, "length", length)?;
            array
        } else {
            scope.new_null_proto_object()?.into_val()
        };
        let names = self
            .names
            .call(scope, scope.undefined(), std::slice::from_ref(&value))?
            .as_arr()
            .ok_or(Throw::Terminated)?;
        let count = names.len();
        if count > MAX_INTERACT_SNAPSHOT_ITEMS {
            return Ok(None);
        }
        for index in 0..count {
            let name = names.get(scope, index)?;
            let Some(descriptor) = self.descriptor(scope, &value, name.clone())? else {
                return Ok(None);
            };
            if !descriptor.get(scope, "enumerable")?.is_true() {
                continue;
            }
            let child = descriptor.get(scope, "value")?;
            let Some(child) = self.copy(scope, child, depth + 1, objects)? else {
                return Ok(None);
            };
            self.define
                .call(scope, scope.undefined(), &[copy.clone(), name, child])?;
        }
        Ok(Some(copy))
    }
}
