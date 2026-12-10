//! Per-isolate CPED lineage carrier and Rust-to-JavaScript entry guards.

use crate::machine::{CapturedLineage, Handle};
use crate::materialize::callback_v8::{self, Throw};
use crate::runtime::module_loader::ModuleSource;
use crate::runtime::v8_runtime::{CallArgs, JsError, Runtime};
use serde::de::DeserializeOwned;
use std::cell::{Cell, RefCell};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::rc::Rc;
mod interact;
mod snapshot;
pub(crate) use interact::{
    clear_interact_lineages, install_interact_capture, take_interact_lineages,
    take_interact_overflow,
};
const MAX_CAPTURED_INTERACT_ROWS: usize =
    api::script_contract::MAX_INTERACT_REQS + api::script_contract::MAX_RELEASES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lineage {
    Root,
    Token(Handle),
    Foreign,
}
/// Opaque ScriptActivity identity carried in V8's continuation context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ActivityId(pub(crate) u64);

struct CarrierState {
    key: v8::Global<v8::Symbol>,
    activity_key: v8::Global<v8::Symbol>,
    hooks: RefCell<Vec<Handle>>,
    captured_lineages: RefCell<Vec<CapturedLineage>>,
    interact_gate_enabled: bool,
    interact_gameplay_count: Cell<usize>,
    interact_walk_release_ids: RefCell<Vec<v8::Global<v8::Value>>>,
    interact_push_active: Cell<bool>,
    interact_overflow_dropped: Cell<usize>,
    interact_keys: InteractKeys,
    active_entries: Cell<usize>,
    foreign_reported: Cell<bool>,
    foreign_pending: Cell<bool>,
}

struct EntryGuard<'a>(&'a CarrierState);

impl<'a> EntryGuard<'a> {
    fn new(state: &'a CarrierState) -> Self {
        state.active_entries.set(state.active_entries.get() + 1);
        Self(state)
    }
}

impl Drop for EntryGuard<'_> {
    fn drop(&mut self) {
        self.0.active_entries.set(self.0.active_entries.get() - 1);
    }
}

struct HookGuard<'a> {
    state: &'a CarrierState,
    handle: Handle,
}

impl<'a> HookGuard<'a> {
    fn new(state: &'a CarrierState, handle: Handle) -> Self {
        state.hooks.borrow_mut().push(handle);
        Self { state, handle }
    }
}

impl Drop for HookGuard<'_> {
    fn drop(&mut self) {
        let popped = self.state.hooks.borrow_mut().pop();
        debug_assert_eq!(popped, Some(self.handle));
    }
}

/// Interned property names the interact queue reads and writes by.
struct InteractKeys {
    op: v8::Global<v8::String>,
    request_id: v8::Global<v8::String>,
    descriptor_value: v8::Global<v8::String>,
    descriptor_enumerable: v8::Global<v8::String>,
    abort_walk: v8::Global<v8::String>,
    length: v8::Global<v8::String>,
}

impl InteractKeys {
    fn new(scope: &mut v8::PinScope) -> Result<Self, String> {
        Ok(Self {
            op: interned(scope, "op", "lineage interact op key")?,
            request_id: interned(scope, "request_id", "lineage interact request id key")?,
            descriptor_value: interned(scope, "value", "lineage interact descriptor key")?,
            descriptor_enumerable: interned(
                scope,
                "enumerable",
                "lineage interact descriptor enumerable key",
            )?,
            abort_walk: interned(scope, "abort-walk", "lineage interact abort-walk op")?,
            length: interned(scope, "length", "lineage interact length key")?,
        })
    }
}

fn interned(
    scope: &mut v8::PinScope,
    text: &str,
    error: &str,
) -> Result<v8::Global<v8::String>, String> {
    let key = v8::String::new(scope, text).ok_or_else(|| error.to_string())?;
    Ok(v8::Global::new(scope, key))
}

fn interact_capacity(interact_gate_enabled: bool) -> usize {
    if interact_gate_enabled {
        MAX_CAPTURED_INTERACT_ROWS
    } else {
        api::script_contract::MAX_INTERACT_REQS
    }
}

/// Install the fresh symbol and carrier state on this isolate.
pub(crate) fn install(runtime: &mut Runtime, interact_gate_enabled: bool) -> Result<(), String> {
    let capacity = interact_capacity(interact_gate_enabled);
    let state = {
        crate::runtime::v8_runtime::scope!(scope, runtime);
        let key = v8::Symbol::new(scope, None);
        let activity_key = v8::Symbol::new(scope, None);
        let interact_keys = InteractKeys::new(scope)?;
        Rc::new(CarrierState {
            key: v8::Global::new(scope, key),
            activity_key: v8::Global::new(scope, activity_key),
            hooks: RefCell::new(Vec::new()),
            captured_lineages: RefCell::new(Vec::with_capacity(capacity)),
            interact_gate_enabled,
            interact_gameplay_count: Cell::new(0),
            interact_walk_release_ids: RefCell::new(Vec::with_capacity(if interact_gate_enabled {
                api::script_contract::MAX_WALK_RELEASES
            } else {
                0
            })),
            interact_push_active: Cell::new(false),
            interact_overflow_dropped: Cell::new(0),
            interact_keys,
            active_entries: Cell::new(0),
            foreign_reported: Cell::new(false),
            foreign_pending: Cell::new(false),
        })
    };
    if runtime.set_slot(state) {
        Ok(())
    } else {
        Err("lineage carrier already installed".into())
    }
}

fn state_for_scope(scope: &v8::PinScope) -> Option<Rc<CarrierState>> {
    crate::runtime::v8_runtime::slot::<CarrierState>(scope)
}

fn state_for_runtime(runtime: &mut Runtime) -> Option<Rc<CarrierState>> {
    runtime.slot::<CarrierState>()
}

fn mark_foreign(state: &CarrierState) {
    if !state.foreign_reported.replace(true) {
        state.foreign_pending.set(true);
    }
}

/// Read the current slot without applying the synchronous-hook fallback.
pub(crate) fn read_lineage(scope: &mut v8::PinScope) -> Lineage {
    let Some(state) = state_for_scope(scope) else {
        return Lineage::Foreign;
    };
    let current = scope.get_continuation_preserved_embedder_data();
    if current.is_undefined() {
        return Lineage::Root;
    }
    let Ok(mapping) = v8::Local::<v8::Object>::try_from(current) else {
        return Lineage::Foreign;
    };
    if mapping.is_proxy() {
        return Lineage::Foreign;
    }
    let key = v8::Local::new(scope, &state.key);
    let activity_key = v8::Local::new(scope, &state.activity_key);
    let parsed = callback_v8::catching(scope, |scope| {
        if mapping.has_own_property(scope, key.into())? {
            let value = mapping.get(scope, key.into())?;
            let token = v8::Local::<v8::BigInt>::try_from(value).ok()?;
            let (handle, lossless) = token.u64_value();
            return Some(if lossless {
                Lineage::Token(handle)
            } else {
                Lineage::Foreign
            });
        }
        Some(if mapping.has_own_property(scope, activity_key.into())? {
            Lineage::Root
        } else {
            Lineage::Foreign
        })
    });
    match parsed {
        Ok(lineage) => lineage,
        Err(_) => Lineage::Foreign,
    }
}

/// Resolve a foreign context to the innermost synchronous hook, or to root.
/// The first foreign value also queues one diagnostic for the isolate run.
pub(crate) fn resolve_lineage(scope: &mut v8::PinScope) -> Lineage {
    match read_lineage(scope) {
        Lineage::Foreign => {
            let Some(state) = state_for_scope(scope) else {
                return Lineage::Foreign;
            };
            mark_foreign(&state);
            let lineage = state
                .hooks
                .borrow()
                .last()
                .copied()
                .map_or(Lineage::Root, Lineage::Token);
            lineage
        }
        lineage => lineage,
    }
}

/// Return the pending carrier diagnostic once, for the isolate-thread logger.
pub(crate) fn take_foreign_diagnostic(runtime: &mut Runtime) -> bool {
    state_for_runtime(runtime).is_some_and(|state| state.foreign_pending.replace(false))
}

/// Assert that a native callback runs inside a root or hook guard.
pub(crate) fn assert_guarded(scope: &v8::PinScope) {
    debug_assert!(state_for_scope(scope).is_some_and(|state| state.active_entries.get() != 0));
}

fn copy_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    previous: v8::Local<'s, v8::Value>,
    machine_key: v8::Local<'s, v8::Symbol>,
    activity_key: v8::Local<'s, v8::Symbol>,
    machine_handle: Option<Handle>,
    activity_id: Option<ActivityId>,
) -> Option<v8::Local<'s, v8::Value>> {
    let mapping = v8::Object::new(scope);
    let null = v8::null(scope);
    if !mapping.set_prototype(scope, null.into())? {
        return None;
    }
    if let Ok(previous) = v8::Local::<v8::Object>::try_from(previous) {
        let names = previous.get_own_property_names(
            scope,
            v8::GetPropertyNamesArgs {
                mode: v8::KeyCollectionMode::OwnOnly,
                property_filter: v8::PropertyFilter::ONLY_ENUMERABLE,
                index_filter: v8::IndexFilter::IncludeIndices,
                key_conversion: v8::KeyConversionMode::KeepNumbers,
            },
        )?;
        for index in 0..names.length() {
            let name = names.get_index(scope, index)?;
            let value = previous.get(scope, name)?;
            if !mapping.set(scope, name, value)? {
                return None;
            }
        }
        for key in [machine_key.into(), activity_key.into()] {
            if previous.has_own_property(scope, key)? {
                let value = previous.get(scope, key.into())?;
                if !mapping.set(scope, key.into(), value)? {
                    return None;
                }
            }
        }
    }
    if let Some(handle) = machine_handle {
        let token = v8::BigInt::new_from_u64(scope, handle);
        if !mapping.set(scope, machine_key.into(), token.into())? {
            return None;
        }
    }
    if let Some(activity_id) = activity_id {
        let id = v8::BigInt::new_from_u64(scope, activity_id.0);
        if !mapping.set(scope, activity_key.into(), id.into())? {
            return None;
        }
    }
    Some(mapping.into())
}

/// Run one held machine hook with its row token in the composed CPED mapping.
pub(crate) fn enter_hook<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    handle: Handle,
    call: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
) -> Result<R, Throw<'s>> {
    let Some(state) = state_for_scope(scope) else {
        return Err(Throw::Terminated);
    };
    let previous = scope.get_continuation_preserved_embedder_data();
    let _entry = EntryGuard::new(&state);
    let _hook = HookGuard::new(&state, handle);
    let machine_key = v8::Local::new(scope, &state.key);
    let activity_key = v8::Local::new(scope, &state.activity_key);
    let mapping = callback_v8::catching(scope, |scope| {
        copy_context(
            scope,
            previous,
            machine_key,
            activity_key,
            Some(handle),
            None,
        )
    })?;
    scope.set_continuation_preserved_embedder_data(mapping);

    let result = catch_unwind(AssertUnwindSafe(|| call(scope)));
    scope.set_continuation_preserved_embedder_data(previous);
    match result {
        Ok(value) => Ok(value),
        Err(panic) => resume_unwind(panic),
    }
}

/// Return the current child activity identity, if this call is inside one.
pub(crate) fn current_activity_id(scope: &mut v8::PinScope) -> Option<ActivityId> {
    let state = state_for_scope(scope)?;
    let current = scope.get_continuation_preserved_embedder_data();
    let Ok(mapping) = v8::Local::<v8::Object>::try_from(current) else {
        return None;
    };
    if mapping.is_proxy() {
        return None;
    }
    let key = v8::Local::new(scope, &state.activity_key);
    callback_v8::catching(scope, |scope| {
        if !mapping.has_own_property(scope, key.into())? {
            return Some(None);
        }
        let value = mapping.get(scope, key.into())?;
        let id = v8::Local::<v8::BigInt>::try_from(value).ok()?;
        let (id, lossless) = id.u64_value();
        Some(lossless.then_some(ActivityId(id)))
    })
    .ok()
    .flatten()
}

/// Run one activity-owned callback while preserving machine lineage in CPED.
pub(crate) fn enter_activity<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    id: ActivityId,
    call: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
) -> Result<R, Throw<'s>> {
    let Some(state) = state_for_scope(scope) else {
        return Err(Throw::Terminated);
    };
    let previous = scope.get_continuation_preserved_embedder_data();
    let _entry = EntryGuard::new(&state);
    let machine_key = v8::Local::new(scope, &state.key);
    let activity_key = v8::Local::new(scope, &state.activity_key);
    let mapping = callback_v8::catching(scope, |scope| {
        copy_context(scope, previous, machine_key, activity_key, None, Some(id))
    })?;
    scope.set_continuation_preserved_embedder_data(mapping);
    let result = catch_unwind(AssertUnwindSafe(|| call(scope)));
    scope.set_continuation_preserved_embedder_data(previous);
    match result {
        Ok(value) => Ok(value),
        Err(panic) => resume_unwind(panic),
    }
}

/// Reset the ambient CPED value to undefined.
fn clear_context(runtime: &mut Runtime) {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let undefined = v8::undefined(scope);
    scope.set_continuation_preserved_embedder_data(undefined.into());
}

/// Reset the ambient CPED value to undefined for a root entry, and answer
/// the carrier of the runtime's context from the same scope.
fn open_root(runtime: &mut Runtime) -> Option<Rc<CarrierState>> {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let undefined = v8::undefined(scope);
    scope.set_continuation_preserved_embedder_data(undefined.into());
    state_for_scope(scope)
}

/// Run one Rust-to-JavaScript entry with an undefined ambient CPED value.
pub(crate) fn enter_root<R>(runtime: &mut Runtime, call: impl FnOnce(&mut Runtime) -> R) -> R {
    let state = open_root(runtime);
    let entry = state.as_ref().map(|state| EntryGuard::new(state.as_ref()));
    let result = catch_unwind(AssertUnwindSafe(|| call(runtime)));
    clear_context(runtime);
    drop(entry);
    match result {
        Ok(value) => value,
        Err(panic) => resume_unwind(panic),
    }
}

/// Call the global function `name` as a root entry and read its answer.
pub(crate) fn call_global<T: DeserializeOwned>(
    runtime: &mut Runtime,
    name: &str,
    args: impl CallArgs,
) -> Result<T, JsError> {
    enter_root(runtime, |runtime| runtime.call_global(name, args))
}

/// Evaluate a classic script as a root entry and read its completion value.
pub(crate) fn eval<T: DeserializeOwned>(
    runtime: &mut Runtime,
    expression: &str,
) -> Result<T, JsError> {
    enter_root(runtime, |runtime| runtime.eval(expression))
}

/// Load the card's modules as a root entry: `side` in order, then `main`.
///
/// Nothing here waits. A module whose top-level await is still pending once
/// the microtask queue is empty cannot settle (host waits are tick-driven and
/// no tick runs during a load), so it fails the load at once. The setup
/// owner's deadline (`SETUP_TIMEOUT`) still interrupts non-yielding module
/// code.
pub(crate) fn load_modules(
    runtime: &mut Runtime,
    side: &[ModuleSource],
    main: &ModuleSource,
) -> Result<(), JsError> {
    enter_root(runtime, |runtime| runtime.load_modules(side, main))
}
