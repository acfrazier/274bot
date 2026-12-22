//! Native ScriptActivity callbacks over the slot-owned run context.

use crate::js_engine::{
    CallArgs, FnVal, Obj, PromiseVal, ResolverVal, RootFn, RootObj, RootVal, Scope, Val,
};
use crate::materialize::callback_v8::{self as cb, JsResult, Throw};
use crate::materialize::lineage_v8::{self, ActivityId};
use crate::runtime::v8_runtime::Runtime;
use script::surface::ScriptRuntimeContext;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

mod bookkeeping;
mod calls;
mod child_callbacks;
mod finish;
mod settings_bag;
mod start;

use bookkeeping::*;
use calls::*;
use child_callbacks::*;
use finish::*;
use settings_bag::*;
use start::*;

const DISPATCHER: &str = "__rs2b0t_script_activity";

struct ActiveActivity {
    generation: u64,
    child_id: u64,
    owner: RootObj,
    child: RootVal,
    log: RootVal,
}
struct PendingOuter {
    child_id: u64,
    resolve: RootFn,
    reject: RootFn,
}

/// JS owns the callback data, including cycles such as child → callback → owner.
/// A Rust closure holding a persistent root would hide those edges from the GC.
const ACTIVITY_OPS: &str = "[
    (value, ctor) => value instanceof ctor,
    (callback, data) => value => callback(data, value),
    Promise.prototype.then,
]";

struct ActivityState {
    instance_of: RootFn,
    bind_callback: RootFn,
    then: RootFn,
    context: RefCell<Option<Arc<ScriptRuntimeContext>>>,
    next_child_id: Cell<u64>,
    active: RefCell<Option<ActiveActivity>>,
    pending_outer: RefCell<Option<PendingOuter>>,
    last_owner: RefCell<Option<RootObj>>,
    randoms_override: Cell<bool>,
}

impl ActivityState {
    fn new(scope: &mut Scope<'_>) -> Option<Self> {
        let ops = scope.eval(ACTIVITY_OPS).ok()?.as_arr()?;
        let op = |index| Some(RootFn::new(scope, ops.get(scope, index).ok()?.as_fn()?));
        Some(Self {
            instance_of: op(0)?,
            bind_callback: op(1)?,
            then: op(2)?,
            context: RefCell::new(None),
            next_child_id: Cell::new(1),
            active: RefCell::new(None),
            pending_outer: RefCell::new(None),
            last_owner: RefCell::new(None),
            randoms_override: Cell::new(false),
        })
    }
}

/// Install the isolate-local activity dispatcher.
pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let state = runtime
        .with_scope(ActivityState::new)
        .ok_or_else(|| "could not create ScriptActivity operations".to_string())?;
    let state = Rc::new(state);
    if !runtime.set_slot(state) {
        return Err("activity state already installed".into());
    }
    cb::install(runtime, DISPATCHER, activity_callback)
}

/// Bind the latest slot-owned generation before a script can use the handle.
pub(crate) fn bind_runtime_context(
    runtime: &mut Runtime,
    context: Arc<ScriptRuntimeContext>,
) -> Result<(), String> {
    let state = runtime
        .slot::<ActivityState>()
        .ok_or_else(|| "activity state is not installed".to_string())?;
    state.active.borrow_mut().take();
    state.last_owner.borrow_mut().take();
    state.randoms_override.set(false);
    *state.context.borrow_mut() = Some(context);
    Ok(())
}

/// Release rooted values before the isolate is retired.
pub(crate) fn clear_all(runtime: &mut Runtime) {
    if let Some(state) = runtime.slot::<ActivityState>() {
        state.active.borrow_mut().take();
        state.last_owner.borrow_mut().take();
        state.pending_outer.borrow_mut().take();
        state.context.borrow_mut().take();
        state.randoms_override.set(false);
    }
}

fn state_for_scope(scope: &Scope<'_>) -> Option<Rc<ActivityState>> {
    crate::runtime::v8_runtime::slot::<ActivityState>(scope)
}

fn context_for_generation(
    state: &ActivityState,
    generation: u64,
) -> Option<Arc<ScriptRuntimeContext>> {
    let context = state.context.borrow().as_ref().map(Arc::clone)?;
    (context.snapshot().generation == generation).then_some(context)
}

pub(super) fn generation_arg(value: &Val<'_>) -> Option<u64> {
    value.as_big_int_u64()
}
