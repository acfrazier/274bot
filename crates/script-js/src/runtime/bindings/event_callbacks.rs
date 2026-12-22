//! One per-isolate registry for compat event listeners and native event delivery.

use std::cell::RefCell;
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

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::new(Registry::default());
}

/// Install the native event bindings into one runtime.
pub(crate) fn install(
    runtime: &mut Runtime,
    frame_interest: Arc<AtomicUsize>,
) -> Result<(), String> {
    clear_all();
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        registry.frame_interest = Some(frame_interest);
        registry.next_id = 1;
    });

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
        clear_all();
    }
    result
}

/// Retain a callback unless the event/callback pair already exists.
pub(crate) fn add_callback<'js>(
    scope: &mut Scope<'js>,
    event: &'static str,
    callback: Val<'js>,
) -> u32 {
    let is_frame = event == "frame";
    let activity_id = lineage_v8::current_activity_id(scope);
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        if let Some(existing) = registry
            .listeners
            .iter()
            .flatten()
            .find(|listener| pair_matches(scope, listener, event, &callback))
        {
            return existing.id;
        }

        let id = allocate_id(&mut registry);
        let listener = Listener {
            id,
            event,
            callback: RootVal::new(scope, callback),
            activity_id,
            is_frame,
        };
        registry.listeners.push(Some(listener));
        if is_frame {
            if let Some(interest) = &registry.frame_interest {
                interest.fetch_add(1, Ordering::Relaxed);
            }
        }
        id
    })
}

/// Remove one callback by its registration id.
pub(crate) fn remove_callback(id: u32) {
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        let Some(index) = index_of_id(&registry, id) else {
            return;
        };
        remove_at(&mut registry, index);
        compact_if_idle(&mut registry);
    });
}

/// Remove the event/callback pair used by `events.off`.
pub(crate) fn remove_callback_for<'js>(scope: &Scope<'js>, event: &str, callback: &Val<'js>) {
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        let Some(index) = registry.listeners.iter().position(|entry| {
            entry
                .as_ref()
                .is_some_and(|listener| pair_matches(scope, listener, event, callback))
        }) else {
            return;
        };
        remove_at(&mut registry, index);
        compact_if_idle(&mut registry);
    });
}

/// Deliver a no-argument event to all listeners in registration order.
pub(crate) fn emit_no_args(runtime: &mut Runtime, event: &str) -> Result<(), String> {
    runtime.with_scope(|scope| emit_value(scope, event, None))
}

/// Drop every callback after one loaded script stops while retaining the
/// per-isolate frame-interest handle for a later Load in the same isolate.
pub(crate) fn clear_listeners() {
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        registry.listeners.clear();
        if let Some(interest) = &registry.frame_interest {
            interest.store(0, Ordering::Relaxed);
        }
    });
}

/// Drop every callback before its isolate is destroyed.
pub(crate) fn clear_all() {
    clear_listeners();
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        registry.next_id = 1;
        registry.dispatch_depth = 0;
        registry.frame_interest.take();
    });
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
    let id = add_callback(scope, event, callback);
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
    let id = add_callback(scope, event, callback);
    let unsubscribe = scope
        .new_fn(move |scope, _| {
            remove_callback(id);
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
            remove_callback_for(scope, event, &args.get(scope, 1));
        }
    } else if let Some(id) = callback_id(&first) {
        remove_callback(id);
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
    let _dispatch = DispatchGuard::enter();
    loop {
        if crate::runtime::engine::heap_exhausted(scope) {
            return Err("event listeners skipped: heap exhausted".to_string());
        }
        let Some((callback, activity_id)) = next_listener_for(&mut index, scope, event) else {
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
    index: &mut usize,
    scope: &Scope<'js>,
    event: &str,
) -> Option<(Val<'js>, Option<lineage_v8::ActivityId>)> {
    REGISTRY.with(|registry| {
        let registry = registry.borrow();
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
    })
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

struct DispatchGuard;

impl DispatchGuard {
    fn enter() -> Self {
        REGISTRY.with(|registry| registry.borrow_mut().dispatch_depth += 1);
        Self
    }
}

impl Drop for DispatchGuard {
    fn drop(&mut self) {
        REGISTRY.with(|registry| {
            let mut registry = registry.borrow_mut();
            registry.dispatch_depth = registry.dispatch_depth.saturating_sub(1);
            if registry.dispatch_depth == 0 {
                registry.listeners.retain(Option::is_some);
            }
        });
    }
}
