//! Per-context continuation lineage and Rust-to-JavaScript entry guards.

use crate::js_engine::{JsResult, RootFn, RootVal, Scope, Throw, Val};
use crate::machine::{CapturedLineage, Handle};
use crate::runtime::js_runtime::{CallArgs, JsError, Runtime};
use crate::runtime::module_loader::ModuleSource;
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

/// Opaque ScriptActivity identity carried in the continuation context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ActivityId(pub(crate) u64);

struct CarrierState {
    keys: ContextKeys,
    hooks: RefCell<Vec<Handle>>,
    captured_lineages: RefCell<Vec<CapturedLineage>>,
    interact_gate_enabled: bool,
    interact_gameplay_count: Cell<usize>,
    interact_walk_release_ids: RefCell<Vec<RootVal>>,
    interact_push_active: Cell<bool>,
    interact_overflow_dropped: Cell<usize>,
    snapshot: snapshot::Intrinsics,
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

/// Private keys and the original intrinsics, captured before loading script code.
struct ContextKeys {
    machine: RootVal,
    activity: RootVal,
    assign: RootFn,
    has_own: RootFn,
}

impl ContextKeys {
    fn new(scope: &mut Scope<'_>) -> Option<Self> {
        let keys = scope
            .eval("[Symbol(), Symbol(), Object.assign, Object.hasOwn]")
            .ok()?
            .as_arr()?;
        Some(Self {
            machine: RootVal::new(scope, keys.get(scope, 0).ok()?),
            activity: RootVal::new(scope, keys.get(scope, 1).ok()?),
            assign: RootFn::new(scope, keys.get(scope, 2).ok()?.as_fn()?),
            has_own: RootFn::new(scope, keys.get(scope, 3).ok()?.as_fn()?),
        })
    }

    fn has<'js>(&self, scope: &Scope<'js>, mapping: &Val<'js>, key: &RootVal) -> Option<bool> {
        self.has_own
            .open(scope)?
            .call(
                scope,
                scope.undefined(),
                &[mapping.clone(), key.open(scope)],
            )
            .ok()?
            .as_bool()
    }
}

fn interact_capacity(interact_gate_enabled: bool) -> usize {
    if interact_gate_enabled {
        MAX_CAPTURED_INTERACT_ROWS
    } else {
        api::script_contract::MAX_INTERACT_REQS
    }
}

/// Install the fresh symbols and carrier state on this context.
pub(crate) fn install(runtime: &mut Runtime, interact_gate_enabled: bool) -> Result<(), String> {
    let capacity = interact_capacity(interact_gate_enabled);
    let keys = runtime
        .with_scope(ContextKeys::new)
        .ok_or("lineage continuation keys")?;
    let snapshot = runtime
        .with_scope(snapshot::Intrinsics::new)
        .ok_or("lineage interact snapshot intrinsics")?;
    let state = Rc::new(CarrierState {
        keys,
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
        snapshot,
        active_entries: Cell::new(0),
        foreign_reported: Cell::new(false),
        foreign_pending: Cell::new(false),
    });
    if runtime.set_slot(state) {
        Ok(())
    } else {
        Err("lineage carrier already installed".into())
    }
}

fn state_for_scope(scope: &Scope<'_>) -> Option<Rc<CarrierState>> {
    scope.slot::<CarrierState>()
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
pub(crate) fn read_lineage(scope: &Scope<'_>) -> Lineage {
    let Some(state) = state_for_scope(scope) else {
        return Lineage::Foreign;
    };
    let current = scope.continuation_data();
    if current.is_undefined() {
        return Lineage::Root;
    }
    let Some(mapping) = current.as_obj().filter(|_| !current.is_proxy()) else {
        return Lineage::Foreign;
    };
    let keys = &state.keys;
    match keys.has(scope, &current, &keys.machine) {
        Some(true) => mapping
            .get_val(scope, &keys.machine.open(scope))
            .ok()
            .and_then(|token| token.as_big_int_u64())
            .map_or(Lineage::Foreign, Lineage::Token),
        Some(false) if keys.has(scope, &current, &keys.activity) == Some(true) => Lineage::Root,
        _ => Lineage::Foreign,
    }
}

/// Resolve a foreign context to the innermost synchronous hook, or to root.
/// The first foreign value also queues one diagnostic for the isolate run.
pub(crate) fn resolve_lineage(scope: &Scope<'_>) -> Lineage {
    match read_lineage(scope) {
        Lineage::Foreign => {
            let Some(state) = state_for_scope(scope) else {
                return Lineage::Foreign;
            };
            mark_foreign(&state);
            let hook = state.hooks.borrow().last().copied();
            hook.map_or(Lineage::Root, Lineage::Token)
        }
        lineage => lineage,
    }
}

/// Return the pending carrier diagnostic once, for the isolate-thread logger.
pub(crate) fn take_foreign_diagnostic(runtime: &mut Runtime) -> bool {
    state_for_runtime(runtime).is_some_and(|state| state.foreign_pending.replace(false))
}

/// Assert that a native callback runs inside a root or hook guard.
pub(crate) fn assert_guarded(scope: &Scope<'_>) {
    debug_assert!(state_for_scope(scope).is_some_and(|state| state.active_entries.get() != 0));
}

/// Never mutate an existing map: continuations scheduled before this entry
/// still reference it. Both private symbol properties are enumerable, so
/// Object.assign carries the other owner and any foreign enumerable fields.
fn enter_context<'js, R>(
    scope: &mut Scope<'js>,
    state: &CarrierState,
    key: &RootVal,
    id: u64,
    call: impl FnOnce(&mut Scope<'js>) -> R,
) -> JsResult<'js, R> {
    let _entry = EntryGuard::new(state);
    let previous = scope.continuation_data();
    let mapping = scope.new_null_proto_object()?;
    if previous.is_object() {
        state
            .keys
            .assign
            .open(scope)
            .ok_or(Throw::Terminated)?
            .call(
                scope,
                scope.undefined(),
                &[mapping.as_val(), previous.clone()],
            )?;
    }
    mapping.set_val(scope, &key.open(scope), scope.big_int_u64(id)?)?;
    scope.set_continuation_data(mapping.into_val());
    let result = catch_unwind(AssertUnwindSafe(|| call(scope)));
    scope.set_continuation_data(previous);
    match result {
        Ok(value) => Ok(value),
        Err(panic) => resume_unwind(panic),
    }
}

/// Run one held machine hook with its row token in the composed context.
pub(crate) fn enter_hook<'js, R>(
    scope: &mut Scope<'js>,
    handle: Handle,
    call: impl FnOnce(&mut Scope<'js>) -> R,
) -> JsResult<'js, R> {
    let state = state_for_scope(scope).ok_or(Throw::Terminated)?;
    let _hook = HookGuard::new(&state, handle);
    enter_context(scope, &state, &state.keys.machine, handle, call)
}

/// Return the current child activity identity, if this call is inside one.
pub(crate) fn current_activity_id(scope: &Scope<'_>) -> Option<ActivityId> {
    let state = state_for_scope(scope)?;
    let current = scope.continuation_data();
    let mapping = current.as_obj().filter(|_| !current.is_proxy())?;
    let key = &state.keys.activity;
    if !state.keys.has(scope, &current, key)? {
        return None;
    }
    mapping
        .get_val(scope, &key.open(scope))
        .ok()?
        .as_big_int_u64()
        .map(ActivityId)
}

/// Run one activity-owned callback while preserving machine lineage.
pub(crate) fn enter_activity<'js, R>(
    scope: &mut Scope<'js>,
    id: ActivityId,
    call: impl FnOnce(&mut Scope<'js>) -> R,
) -> JsResult<'js, R> {
    let state = state_for_scope(scope).ok_or(Throw::Terminated)?;
    enter_context(scope, &state, &state.keys.activity, id.0, call)
}

fn clear_context(runtime: &mut Runtime) {
    runtime.with_scope(|scope| scope.set_continuation_data(scope.undefined()));
}

/// Run one Rust-to-JavaScript entry with an undefined ambient context.
pub(crate) fn enter_root<R>(runtime: &mut Runtime, call: impl FnOnce(&mut Runtime) -> R) -> R {
    clear_context(runtime);
    let state = state_for_runtime(runtime);
    let _entry = state.as_deref().map(EntryGuard::new);
    let result = catch_unwind(AssertUnwindSafe(|| call(runtime)));
    clear_context(runtime);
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
pub(crate) fn load_modules(
    runtime: &mut Runtime,
    side: &[ModuleSource],
    main: &ModuleSource,
) -> Result<(), JsError> {
    enter_root(runtime, |runtime| runtime.load_modules(side, main))
}
