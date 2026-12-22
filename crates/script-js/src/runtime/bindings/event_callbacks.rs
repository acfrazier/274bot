//! One per-context registry for compat event listeners and native event delivery.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::js_engine::{CallArgs, FnVal, JsResult, RootVal, Scope, Val};
use crate::materialize::{callback_v8, lineage_v8};
use crate::runtime::v8_runtime::Runtime;

const INVOKE_LISTENER: &str = "__rs2b0t_invoke_native_event_listener";
pub(crate) const BOT_TICK_EVENT: &str = "__rs2b0t_internal_tick__";

struct Listener {
    id: u32,
    event: &'static str,
    callback: RootVal,
    is_frame: bool,
    activity_id: Option<lineage_v8::ActivityId>,
}

struct Registry {
    listeners: Vec<Option<Listener>>,
    next_id: u32,
    dispatch_depth: usize,
    frame_interest: Option<Arc<AtomicUsize>>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            listeners: Vec::new(),
            next_id: 1,
            dispatch_depth: 0,
            frame_interest: None,
        }
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        if let Some(interest) = &self.frame_interest {
            interest.store(0, Ordering::Relaxed);
        }
    }
}

fn registry<'js>(scope: &Scope<'js>) -> JsResult<'js, Rc<RefCell<Registry>>> {
    scope
        .slot::<RefCell<Registry>>()
        .ok_or_else(|| scope.type_error("event registry unavailable"))
}

/// Install the native event bindings into one runtime.
pub(crate) fn install(
    runtime: &mut Runtime,
    frame_interest: Arc<AtomicUsize>,
) -> Result<(), String> {
    runtime.set_slot(Rc::new(RefCell::new(Registry {
        listeners: Vec::new(),
        next_id: 1,
        dispatch_depth: 0,
        frame_interest: Some(frame_interest),
    })));

    let result = (|| {
        callback_v8::install(runtime, "__rs2b0t_native_event_on", on)?;
        callback_v8::install(runtime, "__rs2b0t_native_event_off", off)?;
        callback_v8::install(runtime, "__rs2b0t_bot_event_on", bot_on)?;
        callback_v8::install(runtime, "__rs2b0t_bot_event_dispose", bot_dispose)?;
        callback_v8::install(
            runtime,
            "__rs2b0t_native_event_batch_dispatch",
            batch_dispatch,
        )?;
        Ok(())
    })();
    if result.is_err() {
        clear_all(runtime);
    }
    result
}

/// Retain a callback unless the event/callback pair already exists.
fn add_callback<'js>(
    scope: &mut Scope<'js>,
    event: &'static str,
    callback: Val<'js>,
) -> JsResult<'js, u32> {
    let is_frame = event == "frame";
    let activity_id = lineage_v8::current_activity_id(scope);
    let state = registry(scope)?;
    let mut registry = state.borrow_mut();
    if let Some(existing) = registry
        .listeners
        .iter()
        .flatten()
        .find(|listener| pair_matches(scope, listener, event, &callback))
    {
        return Ok(existing.id);
    }

    let id = allocate_id(&mut registry);
    registry.listeners.push(Some(Listener {
        id,
        event,
        callback: RootVal::new(scope, callback),
        activity_id,
        is_frame,
    }));
    if is_frame {
        if let Some(interest) = &registry.frame_interest {
            interest.fetch_add(1, Ordering::Relaxed);
        }
    }
    Ok(id)
}

fn remove_callback<'js>(scope: &Scope<'js>, id: u32) -> JsResult<'js, ()> {
    let state = registry(scope)?;
    let mut registry = state.borrow_mut();
    if let Some(index) = index_of_id(&registry, id) {
        remove_at(&mut registry, index);
        compact_if_idle(&mut registry);
    }
    Ok(())
}

/// Remove the event/callback pair used by `events.off`.
fn remove_callback_for<'js>(
    scope: &Scope<'js>,
    event: &str,
    callback: &Val<'js>,
) -> JsResult<'js, ()> {
    let state = registry(scope)?;
    let mut registry = state.borrow_mut();
    if let Some(index) = registry.listeners.iter().position(|entry| {
        entry
            .as_ref()
            .is_some_and(|listener| pair_matches(scope, listener, event, callback))
    }) {
        remove_at(&mut registry, index);
        compact_if_idle(&mut registry);
    }
    Ok(())
}

/// Deliver a no-argument event to all listeners in registration order.
pub(crate) fn emit_no_args(runtime: &mut Runtime, event: &str) -> Result<(), String> {
    runtime.with_scope(|scope| emit_value(scope, event, None))
}

/// Release the stopping script's listeners before its other host state.
pub(crate) fn clear_all(runtime: &mut Runtime) {
    if let Some(state) = runtime.slot::<RefCell<Registry>>() {
        state.replace(Registry::default());
    }
}

const EVENT_NAMES: [&str; 8] = [
    "chat.message",
    "skill.xp",
    "skill.level",
    "inventory.changed",
    "script.finish",
    "tick",
    "frame",
    "__rs2b0t_internal_tick__",
];

/// Use the canonical name so equal strings from separate calls share a listener list.
fn supported_event(event: &Val<'_>) -> Option<&'static str> {
    let name = event.as_rust_string()?;
    EVENT_NAMES.iter().copied().find(|&event| event == name)
}

fn on<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let event = supported_event(&args.get(scope, 0))
        .ok_or_else(|| scope.type_error("events.on: unsupported event name"))?;
    let callback = args.get(scope, 1);
    let id = add_callback(scope, event, callback)?;
    Ok(scope.num(f64::from(id)))
}

/// `LoopingBot.on(event, callback)`: register the listener and record its unsubscribe function
/// in the bot's `subscriptions` list. A non-function callback is ignored.
fn bot_on<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let callback = args.get(scope, 2);
    if !callback.is_function() {
        return Ok(scope.undefined());
    }
    let event = supported_event(&args.get(scope, 1))
        .ok_or_else(|| scope.type_error("events.on: unsupported event name"))?;
    let id = add_callback(scope, event, callback)?;
    let unsubscribe = scope
        .new_fn(move |scope, _| {
            remove_callback(scope, id)?;
            Ok(scope.undefined())
        })
        .map_err(|_| scope.type_error("events.on: unsubscribe function"))?;
    let subscriptions = callback_v8::get(scope, &args.get(scope, 0), "subscriptions")?;
    callback_v8::call_method(
        scope,
        &subscriptions,
        "push",
        &[unsubscribe.into_val()],
        "this.subscriptions.push",
    )?;
    Ok(scope.undefined())
}

/// A throwing unsubscribe stops the loop and leaves the list as it was.
fn bot_dispose<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let owner = args.get(scope, 0);
    let subscriptions = callback_v8::get(scope, &owner, "subscriptions")?;
    if callback_v8::truthy(&subscriptions) {
        let length = callback_v8::array_length(scope, &subscriptions)?;
        for index in 0..length {
            let unsubscribe = callback_v8::get_index(scope, &subscriptions, index)?;
            callback_v8::call(scope, &unsubscribe, scope.undefined(), &[], "unsubscribe")?;
        }
    }
    let key = scope.string("subscriptions")?;
    callback_v8::assign(scope, owner, key, scope.new_array()?.into_val())?;
    Ok(scope.undefined())
}

fn off<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let first = args.get(scope, 0);
    if args.len() > 1 {
        if let Some(event) = supported_event(&first) {
            remove_callback_for(scope, event, &args.get(scope, 1))?;
        }
    } else if let Some(id) = callback_id(&first) {
        remove_callback(scope, id)?;
    }
    Ok(scope.undefined())
}

fn batch_dispatch<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let batch = args.get(scope, 0);
    dispatch_batch(scope, batch).map_err(|error| scope.type_error(&error))?;
    Ok(scope.undefined())
}

fn dispatch_batch<'js>(scope: &mut Scope<'js>, batch: Val<'js>) -> Result<(), String> {
    let batch = batch.as_arr().ok_or("native event batch is not an array")?;
    for index in 0..batch.len() {
        let event = batch
            .get(scope, index)
            .map_err(|_| "native event batch entry")?
            .as_obj()
            .ok_or("native event entry is not an object")?;
        let event_type = event
            .get(scope, "type")
            .map_err(|_| "native event type")?
            .as_rust_string()
            .ok_or("native event type is not a string")?;
        let payload = event
            .get(scope, "payload")
            .map_err(|_| "native event payload")?;
        emit_value(scope, &event_type, Some(payload))?;
    }
    Ok(())
}

/// Calls every listener of `event` in registration order through the
/// JavaScript invoker, passing `payload` when one is given.
fn emit_value<'js>(
    scope: &mut Scope<'js>,
    event: &str,
    payload: Option<Val<'js>>,
) -> Result<(), String> {
    let helper = scope
        .global()
        .get(scope, INVOKE_LISTENER)
        .map_err(|_| "event invoker missing")?
        .as_fn()
        .ok_or("event invoker is not a function")?;
    let has_payload = scope.bool(payload.is_some());
    let payload = payload.unwrap_or_else(|| scope.undefined());
    let mut index = 0;
    let state = registry(scope).map_err(|_| "event registry unavailable")?;
    let _dispatch = DispatchGuard::enter(&state);
    loop {
        if crate::runtime::engine::heap_exhausted(scope) {
            return Err("event listeners skipped: heap exhausted".to_string());
        }
        let Some((callback, activity_id)) = next_listener_for(&state, &mut index, scope, event)
        else {
            break;
        };
        invoke_listener(
            scope,
            &helper,
            activity_id,
            &[callback, payload.clone(), has_payload.clone()],
        )?;
    }
    Ok(())
}

/// Advance past the next matching listener. Release the registry borrow
/// before calling JS: the callback may change the remaining listeners.
fn next_listener_for<'js>(
    state: &RefCell<Registry>,
    index: &mut usize,
    scope: &Scope<'js>,
    event: &str,
) -> Option<(Val<'js>, Option<lineage_v8::ActivityId>)> {
    let registry = state.borrow();
    while *index < registry.listeners.len() {
        let current = *index;
        *index += 1;
        let Some(listener) = registry.listeners[current].as_ref() else {
            continue;
        };
        if listener.event == event {
            return Some((listener.callback.open(scope), listener.activity_id));
        }
    }
    None
}

fn invoke_listener<'js>(
    scope: &mut Scope<'js>,
    helper: &FnVal<'js>,
    activity_id: Option<lineage_v8::ActivityId>,
    arguments: &[Val<'js>],
) -> Result<(), String> {
    let invoke = |scope: &mut Scope<'js>| helper.call(scope, scope.undefined(), arguments);
    let invoked = match activity_id {
        Some(id) => lineage_v8::enter_activity(scope, id, invoke).and_then(|result| result),
        None => invoke(scope),
    };
    invoked
        .map(|_| ())
        .map_err(|_| "event listener invocation failed".to_string())
}

fn pair_matches<'js>(
    scope: &Scope<'js>,
    listener: &Listener,
    event: &str,
    callback: &Val<'js>,
) -> bool {
    listener.event == event && listener.callback.open(scope).strict_equals(callback)
}

fn index_of_id(registry: &Registry, id: u32) -> Option<usize> {
    registry
        .listeners
        .iter()
        .position(|entry| matches!(entry, Some(listener) if listener.id == id))
}

fn callback_id(value: &Val<'_>) -> Option<u32> {
    let id = value.as_f64()?;
    (id.is_finite() && id.fract() == 0.0 && (1.0..=f64::from(u32::MAX)).contains(&id))
        .then_some(id as u32)
}

fn allocate_id(registry: &mut Registry) -> u32 {
    loop {
        let id = registry.next_id.max(1);
        registry.next_id = id.wrapping_add(1).max(1);
        if registry
            .listeners
            .iter()
            .flatten()
            .all(|listener| listener.id != id)
        {
            return id;
        }
    }
}

fn remove_at(registry: &mut Registry, index: usize) {
    let Some(listener) = registry.listeners[index].take() else {
        return;
    };
    if listener.is_frame {
        if let Some(interest) = &registry.frame_interest {
            let _ = interest.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                count.checked_sub(1)
            });
        }
    }
}

fn compact_if_idle(registry: &mut Registry) {
    if registry.dispatch_depth == 0 {
        registry.listeners.retain(Option::is_some);
    }
}

struct DispatchGuard<'a>(&'a RefCell<Registry>);

impl<'a> DispatchGuard<'a> {
    fn enter(state: &'a RefCell<Registry>) -> Self {
        state.borrow_mut().dispatch_depth += 1;
        Self(state)
    }
}

impl Drop for DispatchGuard<'_> {
    fn drop(&mut self) {
        let mut registry = self.0.borrow_mut();
        registry.dispatch_depth -= 1;
        compact_if_idle(&mut registry);
    }
}
