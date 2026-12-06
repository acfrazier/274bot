//! One per-isolate registry for compat event listeners and native event delivery.

use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::runtime::v8_runtime::Runtime;

use crate::materialize::callback_v8::{self, JsResult};
use crate::materialize::lineage_v8;

const INVOKE_LISTENER: &str = "__rs2b0t_invoke_native_event_listener";
pub(crate) const BOT_TICK_EVENT: &str = "__rs2b0t_internal_tick__";

struct Listener {
    id: u32,
    event: v8::Global<v8::Value>,
    callback: v8::Global<v8::Value>,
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
pub(crate) fn add_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Value>,
    callback: v8::Local<'s, v8::Value>,
) -> u32 {
    let is_frame = is_frame_event(scope, event);
    let activity_id = lineage_v8::current_activity_id(scope);
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        if let Some(existing) = existing_listener_id(&registry, scope, event, callback) {
            return existing;
        }

        let id = allocate_id(&mut registry);
        let listener = Listener {
            id,
            event: v8::Global::new(scope, event),
            callback: v8::Global::new(scope, callback),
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
pub(crate) fn remove_callback_for<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Value>,
    callback: v8::Local<'s, v8::Value>,
) {
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        let Some(index) = index_of_pair(&registry, scope, event, callback) else {
            return;
        };
        remove_at(&mut registry, index);
        compact_if_idle(&mut registry);
    });
}

/// Deliver a no-argument event to all listeners in registration order.
pub(crate) fn emit_no_args(runtime: &mut Runtime, event: &str) -> Result<(), String> {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    emit_value(scope, event, None, global)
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

/// Whether `event` is a string naming one of the events the host delivers.
fn is_supported_event(scope: &mut v8::PinScope<'_, '_>, event: v8::Local<v8::Value>) -> bool {
    event.is_string() && EVENT_NAMES.contains(&event.to_rust_string_lossy(scope).as_str())
}

fn on<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let event = args.get(0);
    if !is_supported_event(scope, event) {
        let error = callback_v8::type_error(scope, "events.on: unsupported event name");
        callback_v8::finish(scope, rv, Err(error));
        return;
    }
    let id = add_callback(scope, event, args.get(1));
    let value = v8::Number::new(scope, f64::from(id)).into();
    callback_v8::finish(scope, rv, Ok(value));
}

/// `LoopingBot.on(event, callback)`: register the listener and record its unsubscribe function
/// in the bot's `subscriptions` list. A non-function callback is ignored.
fn bot_on<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = subscribe_bot_listener(scope, &args);
    callback_v8::finish(scope, rv, result);
}

fn subscribe_bot_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let (owner, event, callback) = (args.get(0), args.get(1), args.get(2));
    if !callback.is_function() {
        return Ok(v8::undefined(scope).into());
    }
    if !is_supported_event(scope, event) {
        return Err(callback_v8::type_error(
            scope,
            "events.on: unsupported event name",
        ));
    }
    let id = add_callback(scope, event, callback);
    let data: v8::Local<v8::Value> = v8::Number::new(scope, f64::from(id)).into();
    let unsubscribe = v8::Function::builder(unsubscribe)
        .data(data)
        .build(scope)
        .ok_or_else(|| callback_v8::type_error(scope, "events.on: unsubscribe function"))?;
    let subscriptions = callback_v8::get(scope, owner, "subscriptions")?;
    callback_v8::call_method(
        scope,
        subscriptions,
        "push",
        &[unsubscribe.into()],
        "this.subscriptions.push",
    )?;
    Ok(v8::undefined(scope).into())
}

/// The unsubscribe function `bot_on` records: removes the listener whose id it carries.
fn unsubscribe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = callback_id(scope, args.data()) {
        remove_callback(id);
    }
    rv.set(v8::undefined(scope).into());
}

/// `LoopingBot.disposeSubscriptions()`: call every recorded unsubscribe function in order, then
/// reset the list. A throwing function stops the loop and leaves the list as it was.
fn bot_dispose<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let owner = args.get(0);
        let subscriptions = callback_v8::get(scope, owner, "subscriptions")?;
        if callback_v8::truthy(scope, subscriptions) {
            let length = callback_v8::array_length(scope, subscriptions)?;
            for index in 0..length {
                let unsubscribe = callback_v8::get_index(scope, subscriptions, index)?;
                let nothing = v8::undefined(scope).into();
                callback_v8::call(scope, unsubscribe, nothing, &[], "unsubscribe")?;
            }
        }
        let empty = v8::Array::new(scope, 0).into();
        let key = callback_v8::string(scope, "subscriptions");
        callback_v8::assign(scope, owner, key, empty)?;
        Ok(v8::undefined(scope).into())
    })();
    callback_v8::finish(scope, rv, result);
}

fn off<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() > 1 {
        remove_callback_for(scope, args.get(0), args.get(1));
    } else if let Some(id) = callback_id(scope, args.get(0)) {
        remove_callback(id);
    }
    rv.set(v8::undefined(scope).into());
}

fn batch_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = dispatch_batch(scope, args.get(0)).map(|()| v8::undefined(scope).into());
    let result = result.map_err(|error| callback_v8::type_error(scope, &error));
    callback_v8::finish(scope, rv, result);
}

fn dispatch_batch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    batch: v8::Local<'s, v8::Value>,
) -> Result<(), String> {
    let batch = v8::Local::<v8::Array>::try_from(batch)
        .map_err(|_| "native event batch is not an array")?;
    let global = scope.get_current_context().global(scope);
    let type_key = v8::String::new(scope, "type").ok_or("native event type key")?;
    let payload_key = v8::String::new(scope, "payload").ok_or("native event payload key")?;
    for index in 0..batch.length() {
        let value = batch
            .get_index(scope, index)
            .ok_or("native event batch entry")?;
        let event = v8::Local::<v8::Object>::try_from(value)
            .map_err(|_| "native event entry is not an object")?;
        let event_type = event
            .get(scope, type_key.into())
            .ok_or("native event type")?;
        if !event_type.is_string() {
            return Err("native event type is not a string".into());
        }
        let event_type = event_type.to_rust_string_lossy(scope);
        let payload = event
            .get(scope, payload_key.into())
            .ok_or("native event payload")?;
        emit_value(scope, &event_type, Some(payload), global)?;
    }
    Ok(())
}

/// Calls every listener of `event` in registration order through the
/// JavaScript invoker, passing `payload` when one is given.
fn emit_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: &str,
    payload: Option<v8::Local<'s, v8::Value>>,
    global: v8::Local<'s, v8::Object>,
) -> Result<(), String> {
    let event_key = v8::String::new(scope, event).ok_or("event name")?;
    let event_key: v8::Local<v8::Value> = event_key.into();
    let helper = event_invoker(scope, global)?;
    let receiver = v8::undefined(scope).into();
    let has_payload = v8::Boolean::new(scope, payload.is_some()).into();
    let payload = payload.unwrap_or_else(|| v8::undefined(scope).into());

    let mut index = 0;
    let _dispatch = DispatchGuard::enter();
    loop {
        // A runtime at its heap limit runs no more JavaScript.
        if crate::runtime::v8_runtime::heap_exhausted(scope) {
            return Err("event listeners skipped: heap exhausted".to_string());
        }
        let Some((callback, activity_id)) = next_listener_for(&mut index, scope, event_key) else {
            break;
        };
        invoke_listener(
            scope,
            helper,
            receiver,
            activity_id,
            &[callback, payload, has_payload],
        )?;
    }
    Ok(())
}

fn event_invoker<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Result<v8::Local<'s, v8::Function>, String> {
    let helper_key = v8::String::new(scope, INVOKE_LISTENER).ok_or("event invoker name")?;
    let helper = global
        .get(scope, helper_key.into())
        .ok_or("event invoker missing")?;
    let helper = v8::Local::<v8::Function>::try_from(helper)
        .map_err(|_| "event invoker is not a function")?;
    Ok(helper)
}

/// The next registered listener at or after `*index` for `event_key`,
/// advancing `*index` past it.
fn next_listener_for<'s>(
    index: &mut usize,
    scope: &mut v8::PinScope<'s, '_>,
    event_key: v8::Local<'s, v8::Value>,
) -> Option<(v8::Local<'s, v8::Value>, Option<lineage_v8::ActivityId>)> {
    REGISTRY.with(|registry| {
        let registry = registry.borrow();
        while *index < registry.listeners.len() {
            let current = *index;
            *index += 1;
            let Some(listener) = registry.listeners[current].as_ref() else {
                continue;
            };
            if v8::Local::new(scope, &listener.event).strict_equals(event_key) {
                return Some((
                    v8::Local::new(scope, &listener.callback),
                    listener.activity_id,
                ));
            }
        }
        None
    })
}

fn invoke_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    helper: v8::Local<'s, v8::Function>,
    receiver: v8::Local<'s, v8::Value>,
    activity_id: Option<lineage_v8::ActivityId>,
    arguments: &[v8::Local<'s, v8::Value>],
) -> Result<(), String> {
    let invoked = match activity_id {
        Some(activity_id) => lineage_v8::enter_activity(scope, activity_id, |scope| {
            helper.call(scope, receiver, arguments)
        }),
        None => Ok(helper.call(scope, receiver, arguments)),
    };
    if !matches!(invoked, Ok(Some(_))) {
        return Err("event listener invocation failed".to_string());
    }
    Ok(())
}

/// The id of a live listener already registered for this event/callback pair.
fn existing_listener_id(
    registry: &Registry,
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<v8::Value>,
    callback: v8::Local<v8::Value>,
) -> Option<u32> {
    for listener in registry.listeners.iter().flatten() {
        if pair_matches(scope, listener, event, callback) {
            return Some(listener.id);
        }
    }
    None
}

fn index_of_pair(
    registry: &Registry,
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<v8::Value>,
    callback: v8::Local<v8::Value>,
) -> Option<usize> {
    for (index, entry) in registry.listeners.iter().enumerate() {
        let Some(listener) = entry else {
            continue;
        };
        if pair_matches(scope, listener, event, callback) {
            return Some(index);
        }
    }
    None
}

fn pair_matches(
    scope: &mut v8::PinScope<'_, '_>,
    listener: &Listener,
    event: v8::Local<v8::Value>,
    callback: v8::Local<v8::Value>,
) -> bool {
    v8::Local::new(scope, &listener.event).strict_equals(event)
        && v8::Local::new(scope, &listener.callback).strict_equals(callback)
}

fn index_of_id(registry: &Registry, id: u32) -> Option<usize> {
    registry
        .listeners
        .iter()
        .position(|entry| matches!(entry, Some(listener) if listener.id == id))
}

fn callback_id(scope: &mut v8::PinScope<'_, '_>, value: v8::Local<v8::Value>) -> Option<u32> {
    if !value.is_number() {
        return None;
    }
    let id = value.number_value(scope)?;
    (id.is_finite() && id.fract() == 0.0 && (1.0..=f64::from(u32::MAX)).contains(&id))
        .then_some(id as u32)
}

fn is_frame_event(scope: &mut v8::PinScope<'_, '_>, event: v8::Local<v8::Value>) -> bool {
    event.is_string() && event.to_rust_string_lossy(scope) == "frame"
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
            let _ = interest.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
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
