use super::*;

type DomainEdit = api::local_state::DomainEdit;
type DomainIdentity = api::local_state::DomainIdentity;
type ErrorCode = api::local_state::ErrorCode;
type LocalStateDomain = api::local_state::LocalStateDomain;
type RuntimeSettingsEdit = api::local_state::RuntimeSettingsEdit;
type SubmitReceipt = api::local_state::SubmitReceipt;

pub(super) struct SettingsListener {
    pub(super) callback: Option<v8::Global<v8::Function>>,
    pub(super) order: u64,
}

pub(super) struct SettingsState {
    pub(super) local_state: Option<Arc<SlotState>>,
    pub(super) listeners: RefCell<Vec<SettingsListener>>,
    pub(super) next_order: Cell<u64>,
}

pub(super) fn settings_state_for_scope(scope: &v8::PinScope) -> Option<Rc<SettingsState>> {
    scope.get_slot::<Rc<SettingsState>>().cloned()
}

pub(super) fn settings_fallback_namespace(name: &str) -> Option<&'static str> {
    (name == "JiveRC").then_some("NatureCrafter")
}

pub(super) fn settings_raw(
    slot: &SlotState,
    identity: &DomainIdentity,
    name: &str,
    key: &str,
) -> Result<Option<String>, ErrorCode> {
    let raw = slot.port().runtime_setting_raw(identity, name, key)?;
    match (raw, settings_fallback_namespace(name)) {
        (None, Some(fallback)) => slot.port().runtime_setting_raw(identity, fallback, key),
        (raw, _) => Ok(raw),
    }
}

pub(super) fn settings_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = dispatch_settings(scope, args);
    cb::finish(scope, rv, result);
}

pub(super) fn dispatch_settings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let operation = args.get(0);
    if !operation.is_string() {
        return Err(cb::type_error(
            scope,
            "SettingsStore operation must be a string",
        ));
    }
    let operation = operation.to_rust_string_lossy(scope);
    let state = settings_state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "SettingsStore native state is not installed"))?;
    match operation.as_str() {
        "resolve" => {
            let name = settings_string_arg(scope, args.get(1), "SettingsStore name")?;
            resolve_settings(scope, &state, &name, args.get(2))
        }
        "saved" => saved_setting(scope, &state, &args),
        "clear" => clear_setting(scope, &state, &args),
        "isUrlOverride" => {
            settings_string_arg(scope, args.get(1), "SettingsStore name")?;
            settings_string_arg(scope, args.get(2), "SettingsStore key")?;
            // Native catalog sessions have no browser URL override source.
            Ok(v8::Boolean::new(scope, false).into())
        }
        "save" => save_setting(scope, &state, &args),
        "subscribe" => subscribe_listener(scope, &state, &args),
        "unsubscribe" => unsubscribe_listener(scope, &state, &args),
        _ => Err(cb::type_error(scope, "unknown SettingsStore operation")),
    }
}

/// `saved`: the stored raw value of a setting, `null` without a local-state service and
/// `undefined` when nothing is stored.
fn saved_setting<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &SettingsState,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let name = settings_string_arg(scope, args.get(1), "SettingsStore name")?;
    let key = settings_string_arg(scope, args.get(2), "SettingsStore key")?;
    let Some(slot) = state.local_state.as_ref() else {
        return Ok(v8::null(scope).into());
    };
    let identity = slot.identity(LocalStateDomain::ScriptRuntimeSettings);
    match settings_raw(slot, &identity, &name, &key) {
        Ok(Some(raw)) => {
            let value = v8::String::new(scope, &raw)
                .ok_or_else(|| cb::type_error(scope, "SettingsStore saved value"))?;
            Ok(value.into())
        }
        Ok(None) => Ok(v8::undefined(scope).into()),
        Err(error) => Err(settings_error(
            scope,
            &format!("SettingsStore read refused: {error:?}"),
        )),
    }
}

/// `clear`: removes a setting from its namespace and from the legacy fallback namespace.
fn clear_setting<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &SettingsState,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let name = settings_string_arg(scope, args.get(1), "SettingsStore name")?;
    let key = settings_string_arg(scope, args.get(2), "SettingsStore key")?;
    let slot = state
        .local_state
        .as_ref()
        .ok_or_else(|| settings_error(scope, "SettingsStore local-state service is unavailable"))?;
    let identity = slot.identity(LocalStateDomain::ScriptRuntimeSettings);
    // Clear the legacy row too so it cannot reappear on the next read.
    for namespace in std::iter::once(name.as_str()).chain(settings_fallback_namespace(&name)) {
        let edit = RuntimeSettingsEdit::try_remove(identity.clone(), None, namespace, &key)
            .map_err(|error| {
                settings_error(scope, &format!("SettingsStore clear refused: {error:?}"))
            })?;
        if let SubmitReceipt::Refused(error) =
            slot.port().submit(DomainEdit::ScriptRuntimeSettings(edit))
        {
            return Err(settings_error(
                scope,
                &format!("SettingsStore clear refused: {error:?}"),
            ));
        }
    }
    Ok(v8::undefined(scope).into())
}

/// `save`: stores a setting, then tells the listeners about it.
fn save_setting<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &SettingsState,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let name = settings_string_arg(scope, args.get(1), "SettingsStore name")?;
    let key = settings_string_arg(scope, args.get(2), "SettingsStore key")?;
    let raw = settings_string_arg(scope, args.get(3), "SettingsStore raw value")?;
    let slot = state
        .local_state
        .as_ref()
        .ok_or_else(|| settings_error(scope, "SettingsStore local-state service is unavailable"))?;
    let identity = slot.identity(LocalStateDomain::ScriptRuntimeSettings);
    let edit =
        RuntimeSettingsEdit::try_set(identity, None, &name, &key, &raw).map_err(|error| {
            settings_error(scope, &format!("SettingsStore save refused: {error:?}"))
        })?;
    match slot.port().submit(DomainEdit::ScriptRuntimeSettings(edit)) {
        SubmitReceipt::Accepted { .. } => {}
        SubmitReceipt::Refused(error) => {
            return Err(settings_error(
                scope,
                &format!("SettingsStore save refused: {error:?}"),
            ));
        }
    }
    notify_settings_listeners(scope, state, &name, &key, &raw)
}

/// `subscribe`: adds `callback` as a change listener unless it already is one.
fn subscribe_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &SettingsState,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Ok(callback) = v8::Local::<v8::Function>::try_from(args.get(1)) else {
        return Err(cb::type_error(
            scope,
            "SettingsStore.onChange listener must be a function",
        ));
    };
    let mut listeners = state.listeners.borrow_mut();
    let duplicate = listeners
        .iter()
        .any(|listener| holds(scope, listener, callback));
    if !duplicate {
        add_listener(scope, state, &mut listeners, callback)?;
    }
    Ok(v8::undefined(scope).into())
}

/// Whether `listener` holds `callback`.
fn holds(
    scope: &mut v8::PinScope<'_, '_>,
    listener: &SettingsListener,
    callback: v8::Local<v8::Function>,
) -> bool {
    listener
        .callback
        .as_ref()
        .is_some_and(|current| v8::Local::new(scope, current).strict_equals(callback.into()))
}

/// Adds `callback` to `listeners`, in the first vacated slot when there is one.
fn add_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &SettingsState,
    listeners: &mut Vec<SettingsListener>,
    callback: v8::Local<'s, v8::Function>,
) -> JsResult<'s, ()> {
    let live = listeners
        .iter()
        .filter(|listener| listener.callback.is_some())
        .count();
    if live >= MAX_SETTINGS_LISTENERS {
        return Err(settings_error(
            scope,
            "SettingsStore.onChange listener limit reached",
        ));
    }
    let order = state.next_order.get();
    let Some(next_order) = order.checked_add(1) else {
        return Err(settings_error(
            scope,
            "SettingsStore listener order exhausted",
        ));
    };
    state.next_order.set(next_order);
    let listener = SettingsListener {
        callback: Some(v8::Global::new(scope, callback)),
        order,
    };
    if let Some(slot) = listeners
        .iter_mut()
        .find(|listener| listener.callback.is_none())
    {
        *slot = listener;
    } else {
        listeners.push(listener);
    }
    Ok(())
}

/// `unsubscribe`: clears the listener that holds `callback`.
fn unsubscribe_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &SettingsState,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Ok(callback) = v8::Local::<v8::Function>::try_from(args.get(1)) else {
        return Err(cb::type_error(
            scope,
            "SettingsStore unsubscribe listener must be a function",
        ));
    };
    let mut listeners = state.listeners.borrow_mut();
    if let Some(listener) = listeners
        .iter_mut()
        .find(|listener| holds(scope, listener, callback))
    {
        listener.callback.take();
    }
    Ok(v8::undefined(scope).into())
}

pub(super) fn resolve_settings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &SettingsState,
    name: &str,
    schema: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let schema = if schema.is_null_or_undefined() {
        v8::Object::new(scope).into()
    } else {
        schema
    };
    let keys = schema_keys(scope, schema)?;
    let identity = state
        .local_state
        .as_ref()
        .map(|slot| slot.identity(LocalStateDomain::ScriptRuntimeSettings));
    let result = v8::Object::new(scope);
    for index in 0..keys.length() {
        let key = cb::get_index(scope, keys.into(), index)?;
        let value = resolve_setting(scope, state, name, schema, identity.as_ref(), key)?;
        cb::assign(scope, result.into(), key, value)?;
    }
    Ok(result.into())
}

/// `Object.keys(schema)`, which must be an array.
fn schema_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    schema: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Array>> {
    let global = scope.get_current_context().global(scope);
    let object_ctor = cb::get(scope, global.into(), "Object")?;
    let keys = cb::call_method(scope, object_ctor, "keys", &[schema], "Object.keys")?;
    v8::Local::<v8::Array>::try_from(keys)
        .map_err(|_| cb::type_error(scope, "SettingsStore schema keys are not an array"))
}

/// The value one schema `key` resolves to: its stored setting parsed by its definition, else the
/// definition's default.
fn resolve_setting<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &SettingsState,
    name: &str,
    schema: v8::Local<'s, v8::Value>,
    identity: Option<&DomainIdentity>,
    key: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let key = v8::Local::<v8::String>::try_from(key)
        .map_err(|_| cb::type_error(scope, "SettingsStore schema key is not a string"))?;
    let key_text = key.to_rust_string_lossy(scope);
    let definition = cb::get(scope, schema, &key_text)?;
    let raw = stored_raw(scope, state, identity, name, &key_text)?;
    if let Some(raw) = raw {
        parse_setting_value(scope, definition, &raw)
    } else {
        cb::get(scope, definition, "default")
    }
}

/// The stored raw value of `name`'s `key`, or `None` without a local-state service.
fn stored_raw<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &SettingsState,
    identity: Option<&DomainIdentity>,
    name: &str,
    key: &str,
) -> JsResult<'s, Option<String>> {
    match (state.local_state.as_ref(), identity) {
        (Some(slot), Some(identity)) => settings_raw(slot, identity, name, key).map_err(|error| {
            settings_error(scope, &format!("SettingsStore read refused: {error:?}"))
        }),
        _ => Ok(None),
    }
}

pub(super) fn settings_string_arg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    label: &str,
) -> JsResult<'s, String> {
    if !value.is_string() {
        return Err(cb::type_error(scope, &format!("{label} must be a string")));
    }
    Ok(value.to_rust_string_lossy(scope))
}

pub(super) fn settings_error<'s>(scope: &mut v8::PinScope<'s, '_>, message: &str) -> cb::Throw<'s> {
    let message = v8::String::new(scope, message).unwrap_or_else(|| v8::String::empty(scope));
    cb::Throw::Value(v8::Exception::error(scope, message))
}

pub(super) const MAX_SETTINGS_LISTENERS: usize = 256;

pub(super) fn notify_settings_listeners<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &SettingsState,
    name: &str,
    key: &str,
    raw: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let name =
        v8::String::new(scope, name).ok_or_else(|| cb::type_error(scope, "SettingsStore name"))?;
    let key =
        v8::String::new(scope, key).ok_or_else(|| cb::type_error(scope, "SettingsStore key"))?;
    let raw = v8::String::new(scope, raw)
        .ok_or_else(|| cb::type_error(scope, "SettingsStore raw value"))?;
    let callback_args = [name.into(), key.into(), raw.into()];
    let receiver = v8::undefined(scope).into();
    let mut cursor = None;
    while let Some((order, callback)) = next_listener(scope, state, cursor) {
        cursor = Some(order);
        match cb::call(
            scope,
            callback.into(),
            receiver,
            &callback_args,
            "SettingsStore change listener",
        ) {
            Ok(_) | Err(cb::Throw::Value(_)) => {}
            Err(cb::Throw::Terminated) => return Err(cb::Throw::Terminated),
        }
    }
    Ok(v8::undefined(scope).into())
}

/// The live listener that comes first in order after `cursor`, with its callback.
fn next_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &SettingsState,
    cursor: Option<u64>,
) -> Option<(u64, v8::Local<'s, v8::Function>)> {
    let listeners = state.listeners.borrow();
    let listener = listeners
        .iter()
        .filter(|listener| listener.callback.is_some() && after_cursor(cursor, listener.order))
        .min_by_key(|listener| listener.order)?;
    let callback = listener.callback.as_ref()?;
    Some((listener.order, v8::Local::new(scope, callback)))
}

/// Whether `order` comes after `cursor`; with no cursor every order does.
fn after_cursor(cursor: Option<u64>, order: u64) -> bool {
    cursor.is_none_or(|last| order > last)
}
