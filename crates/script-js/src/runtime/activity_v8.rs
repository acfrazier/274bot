//! Native ScriptActivity callbacks over the slot-owned run context.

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
    owner: v8::Global<v8::Object>,
    child: v8::Global<v8::Value>,
    log: v8::Global<v8::Value>,
    meta: v8::Global<v8::Value>,
}
struct PendingOuter {
    child_id: u64,
    resolver: v8::Global<v8::PromiseResolver>,
}

struct ActivityState {
    context: RefCell<Option<Arc<ScriptRuntimeContext>>>,
    next_child_id: Cell<u64>,
    active: RefCell<Option<ActiveActivity>>,
    pending_outer: RefCell<Option<PendingOuter>>,
    last_owner: RefCell<Option<v8::Global<v8::Object>>>,
    randoms_override: Cell<bool>,
}

impl ActivityState {
    fn new() -> Self {
        Self {
            context: RefCell::new(None),
            next_child_id: Cell::new(1),
            active: RefCell::new(None),
            pending_outer: RefCell::new(None),
            last_owner: RefCell::new(None),
            randoms_override: Cell::new(false),
        }
    }
}

/// Install the isolate-local activity dispatcher.
pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let state = Rc::new(ActivityState::new());
    if !runtime.isolate().set_slot(state) {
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
        .isolate()
        .get_slot::<Rc<ActivityState>>()
        .cloned()
        .ok_or_else(|| "activity state is not installed".to_string())?;
    state.active.borrow_mut().take();
    state.last_owner.borrow_mut().take();
    state.randoms_override.set(false);
    *state.context.borrow_mut() = Some(context);
    Ok(())
}

/// Release V8 handles before the isolate is retired.
pub(crate) fn clear_all(runtime: &mut Runtime) {
    if let Some(state) = runtime.isolate().get_slot::<Rc<ActivityState>>().cloned() {
        state.active.borrow_mut().take();
        state.last_owner.borrow_mut().take();
        state.pending_outer.borrow_mut().take();
        state.context.borrow_mut().take();
        state.randoms_override.set(false);
    }
}

fn state_for_scope(scope: &v8::PinScope) -> Option<Rc<ActivityState>> {
    scope.get_slot::<Rc<ActivityState>>().cloned()
}

fn context_for_generation(
    state: &ActivityState,
    generation: u64,
) -> Option<Arc<ScriptRuntimeContext>> {
    let context = state.context.borrow().as_ref().map(Arc::clone)?;
    (context.snapshot().generation == generation).then_some(context)
}

pub(super) fn generation_arg(value: v8::Local<v8::Value>) -> Option<u64> {
    let token = v8::Local::<v8::BigInt>::try_from(value).ok()?;
    let (generation, lossless) = token.u64_value();
    lossless.then_some(generation)
}
