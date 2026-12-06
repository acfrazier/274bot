//! Native runtime registries and run-context handles exposed to compat shims.
//!
//! This is the isolate-local owner for caller-provided runtime descriptors.
//! The static catalog parser remains an input adapter; this registry retains
//! the exact JavaScript metadata object and its original `create` callback.

use super::activity_v8::generation_arg;
use crate::materialize::callback_v8::{self as cb, JsResult};
use crate::materialize::lineage_v8;
use crate::runtime::v8_runtime::Runtime;
use script::local_state::SlotState;
use script::surface::{RuntimeRunState, ScriptRuntimeContext};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

mod clean_stop;
mod context_view;
mod runtime_ops;
mod script_registry;
mod setting_store;
mod settings_parse;
mod waiters;

use clean_stop::*;
use context_view::*;
use runtime_ops::*;
use script_registry::*;
use setting_store::*;
use settings_parse::*;
use waiters::*;

pub(crate) use clean_stop::{clean_stop_requested, CLEAN_STOP_DRAIN};
pub(crate) use waiters::abort_activity_waiters;

const REGISTRY_DISPATCHER: &str = "__rs2b0t_script_registry";
const SETTINGS_DISPATCHER: &str = "__rs2b0t_settings_store";
const RUNTIME_DISPATCHER: &str = "__rs2b0t_script_runtime";

/// Install native registry and local settings dispatchers for one isolate.
pub(crate) fn install(
    runtime: &mut Runtime,
    local_state: Option<Arc<SlotState>>,
) -> Result<(), String> {
    let registry = Rc::new(RegistryState::default());
    if !runtime.isolate().set_slot(registry) {
        return Err("runtime registry state already installed".into());
    }
    cb::install(runtime, REGISTRY_DISPATCHER, registry_callback)?;

    let settings = Rc::new(SettingsState {
        local_state,
        next_order: Cell::new(0),
        listeners: RefCell::new(Vec::new()),
    });
    if !runtime.isolate().set_slot(settings) {
        return Err("runtime settings state already installed".into());
    }
    cb::install(runtime, SETTINGS_DISPATCHER, settings_callback)?;
    cb::install(runtime, RUNTIME_DISPATCHER, runtime_callback)?;
    cb::install(runtime, CLEAN_STOP_DRAIN, clean_stop_drain_callback)
}

/// Bind the slot-owned context before the next isolate command can read it.
pub(crate) fn bind_runtime_context(
    runtime: &mut Runtime,
    context: Arc<ScriptRuntimeContext>,
) -> Result<(), String> {
    let state = runtime
        .isolate()
        .get_slot::<Rc<RegistryState>>()
        .cloned()
        .ok_or_else(|| "runtime registry state is not installed".to_string())?;
    *state.runtime_context.borrow_mut() = Some(context);
    Ok(())
}

/// Release callback handles and registry metadata before the isolate exits.
pub(crate) fn clear_all(runtime: &mut Runtime) {
    if let Some(registry) = runtime.isolate().get_slot::<Rc<RegistryState>>().cloned() {
        registry.entries.borrow_mut().clear();
        registry.by_name.borrow_mut().clear();
        registry.by_origin.borrow_mut().clear();
        registry.runtime_context.borrow_mut().take();
        registry.clean_stop.borrow_mut().take();
    }
    if let Some(settings) = runtime.isolate().get_slot::<Rc<SettingsState>>().cloned() {
        settings.listeners.borrow_mut().clear();
        settings.next_order.set(0);
    }
}
