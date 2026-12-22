use super::*;

type DomainEdit = api::local_state::DomainEdit;
type DomainIdentity = api::local_state::DomainIdentity;
type ErrorCode = api::local_state::ErrorCode;
type LocalStateDomain = api::local_state::LocalStateDomain;
type RuntimeSettingsEdit = api::local_state::RuntimeSettingsEdit;
type SubmitReceipt = api::local_state::SubmitReceipt;

pub(super) struct SettingsListener {
    pub(super) callback: Option<RootFn>,
    pub(super) order: u64,
}

pub(super) struct SettingsState {
    pub(super) local_state: Option<Arc<SlotState>>,
    pub(super) listeners: RefCell<Vec<SettingsListener>>,
    pub(super) next_order: Cell<u64>,
}

pub(super) fn settings_state_for_scope(scope: &Scope<'_>) -> Option<Rc<SettingsState>> {
    crate::runtime::js_runtime::slot::<SettingsState>(scope)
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

pub(super) fn settings_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let operation = args
        .get(scope, 0)
        .as_rust_string()
        .ok_or_else(|| cb::type_error(scope, "SettingsStore operation must be a string"))?;
    let state = settings_state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "SettingsStore native state is not installed"))?;
    match operation.as_str() {
        "resolve" => {
            let name = settings_string_arg(scope, args.get(scope, 1), "SettingsStore name")?;
            resolve_settings(scope, &state, &name, args.get(scope, 2))
        }
        "saved" => saved_setting(scope, &state, &args),
        "clear" => clear_setting(scope, &state, &args),
        "isUrlOverride" => {
            settings_string_arg(scope, args.get(scope, 1), "SettingsStore name")?;
            settings_string_arg(scope, args.get(scope, 2), "SettingsStore key")?;
            Ok(scope.bool(false))
        }
        "save" => save_setting(scope, &state, &args),
        "subscribe" => subscribe_listener(scope, &state, &args),
        "unsubscribe" => unsubscribe_listener(scope, &state, &args),
        _ => Err(cb::type_error(scope, "unknown SettingsStore operation")),
    }
}

/// `saved`: the stored raw value of a setting, `null` without a local-state service and
/// `undefined` when nothing is stored.
fn saved_setting<'js>(
    scope: &mut Scope<'js>,
    state: &SettingsState,
    args: &CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let name = settings_string_arg(scope, args.get(scope, 1), "SettingsStore name")?;
    let key = settings_string_arg(scope, args.get(scope, 2), "SettingsStore key")?;
    let Some(slot) = state.local_state.as_ref() else {
        return Ok(scope.null());
    };
    let identity = slot.identity(LocalStateDomain::ScriptRuntimeSettings);
    match settings_raw(slot, &identity, &name, &key) {
        Ok(Some(raw)) => scope
            .string(&raw)
            .map_err(|error| allocation_error(scope, error, "SettingsStore saved value")),
        Ok(None) => Ok(scope.undefined()),
        Err(error) => Err(settings_error(
            scope,
            &format!("SettingsStore read refused: {error:?}"),
        )),
    }
}

/// `clear`: removes a setting from its namespace and from the legacy fallback namespace.
fn clear_setting<'js>(
    scope: &mut Scope<'js>,
    state: &SettingsState,
    args: &CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let name = settings_string_arg(scope, args.get(scope, 1), "SettingsStore name")?;
    let key = settings_string_arg(scope, args.get(scope, 2), "SettingsStore key")?;
    let slot = state
        .local_state
        .as_ref()
        .ok_or_else(|| settings_error(scope, "SettingsStore local-state service is unavailable"))?;
    let identity = slot.identity(LocalStateDomain::ScriptRuntimeSettings);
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
    Ok(scope.undefined())
}

/// `save`: stores a setting, then tells the listeners about it.
fn save_setting<'js>(
    scope: &mut Scope<'js>,
    state: &SettingsState,
    args: &CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let name = settings_string_arg(scope, args.get(scope, 1), "SettingsStore name")?;
    let key = settings_string_arg(scope, args.get(scope, 2), "SettingsStore key")?;
    let raw = settings_string_arg(scope, args.get(scope, 3), "SettingsStore raw value")?;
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
fn subscribe_listener<'js>(
    scope: &mut Scope<'js>,
    state: &SettingsState,
    args: &CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let callback_value = args.get(scope, 1);
    let Some(callback) = callback_value.as_fn() else {
        return Err(cb::type_error(
            scope,
            "SettingsStore.onChange listener must be a function",
        ));
    };
    let mut listeners = state.listeners.borrow_mut();
    let duplicate = listeners
        .iter()
        .any(|listener| holds(scope, listener, &callback_value));
    if !duplicate {
        add_listener(scope, state, &mut listeners, callback)?;
    }
    Ok(scope.undefined())
}

/// Whether `listener` holds `callback`.
fn holds<'js>(scope: &Scope<'js>, listener: &SettingsListener, callback: &Val<'js>) -> bool {
    listener
        .callback
        .as_ref()
        .and_then(|current| current.open(scope))
        .is_some_and(|current| current.into_val().strict_equals(callback))
}

/// Adds `callback` to `listeners`, in the first vacated slot when there is one.
fn add_listener<'js>(
    scope: &mut Scope<'js>,
    state: &SettingsState,
    listeners: &mut Vec<SettingsListener>,
    callback: FnVal<'js>,
) -> JsResult<'js, ()> {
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
        callback: Some(RootFn::new(scope, callback)),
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
fn unsubscribe_listener<'js>(
    scope: &mut Scope<'js>,
    state: &SettingsState,
    args: &CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let callback = args.get(scope, 1);
    if !callback.is_function() {
        return Err(cb::type_error(
            scope,
            "SettingsStore unsubscribe listener must be a function",
        ));
    };
    let mut listeners = state.listeners.borrow_mut();
    if let Some(listener) = listeners
        .iter_mut()
        .find(|listener| holds(scope, listener, &callback))
    {
        listener.callback.take();
    }
    Ok(scope.undefined())
}

pub(super) fn resolve_settings<'js>(
    scope: &mut Scope<'js>,
    state: &SettingsState,
    name: &str,
    schema: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let schema = if schema.is_null_or_undefined() {
        scope.new_object()?.into_val()
    } else {
        schema
    };
    let keys = schema_keys(scope, &schema)?;
    let identity = state
        .local_state
        .as_ref()
        .map(|slot| slot.identity(LocalStateDomain::ScriptRuntimeSettings));
    let result = scope.new_object()?;
    for index in 0..keys.len() {
        let key = keys.get(scope, index)?;
        let key_text = key
            .as_rust_string()
            .ok_or_else(|| cb::type_error(scope, "SettingsStore schema key is not a string"))?;
        let definition = cb::get(scope, &schema, &key_text)?;
        let value = match stored_raw(scope, state, identity.as_ref(), name, &key_text)? {
            Some(raw) => parse_setting_value(scope, definition, &raw)?,
            None => cb::get(scope, &definition, "default")?,
        };
        cb::assign(scope, result.as_val(), key, value)?;
    }
    Ok(result.into_val())
}

/// `Object.keys(schema)`, which must be an array.
fn schema_keys<'js>(scope: &Scope<'js>, schema: &Val<'js>) -> JsResult<'js, Arr<'js>> {
    let object_ctor = scope.global().get(scope, "Object")?;
    let keys = cb::call_method(
        scope,
        &object_ctor,
        "keys",
        std::slice::from_ref(schema),
        "Object.keys",
    )?;
    keys.as_arr()
        .ok_or_else(|| cb::type_error(scope, "SettingsStore schema keys are not an array"))
}

/// The stored raw value of `name`'s `key`, or `None` without a local-state service.
fn stored_raw<'js>(
    scope: &mut Scope<'js>,
    state: &SettingsState,
    identity: Option<&DomainIdentity>,
    name: &str,
    key: &str,
) -> JsResult<'js, Option<String>> {
    match (state.local_state.as_ref(), identity) {
        (Some(slot), Some(identity)) => settings_raw(slot, identity, name, key).map_err(|error| {
            settings_error(scope, &format!("SettingsStore read refused: {error:?}"))
        }),
        _ => Ok(None),
    }
}

pub(super) fn settings_string_arg<'js>(
    scope: &mut Scope<'js>,
    value: Val<'js>,
    label: &str,
) -> JsResult<'js, String> {
    value
        .as_rust_string()
        .ok_or_else(|| cb::type_error(scope, &format!("{label} must be a string")))
}

pub(super) fn settings_error<'js>(scope: &Scope<'js>, message: &str) -> cb::Throw<'js> {
    scope.error_val(message)
}

pub(super) const MAX_SETTINGS_LISTENERS: usize = 256;

pub(super) fn notify_settings_listeners<'js>(
    scope: &mut Scope<'js>,
    state: &SettingsState,
    name: &str,
    key: &str,
    raw: &str,
) -> JsResult<'js, Val<'js>> {
    let name = scope
        .string(name)
        .map_err(|error| allocation_error(scope, error, "SettingsStore name"))?;
    let key = scope
        .string(key)
        .map_err(|error| allocation_error(scope, error, "SettingsStore key"))?;
    let raw = scope
        .string(raw)
        .map_err(|error| allocation_error(scope, error, "SettingsStore raw value"))?;
    let callback_args = [name, key, raw];
    let mut cursor = None;
    while let Some((order, callback)) = next_listener(scope, state, cursor) {
        cursor = Some(order);
        match callback.call(scope, scope.undefined(), &callback_args) {
            Ok(_) | Err(cb::Throw::Value(_)) => {}
            Err(cb::Throw::Terminated) => return Err(cb::Throw::Terminated),
        }
    }
    Ok(scope.undefined())
}

/// The live listener that comes first in order after `cursor`, with its callback.
fn next_listener<'js>(
    scope: &mut Scope<'js>,
    state: &SettingsState,
    cursor: Option<u64>,
) -> Option<(u64, FnVal<'js>)> {
    let listeners = state.listeners.borrow();
    let listener = listeners
        .iter()
        .filter(|listener| listener.callback.is_some() && after_cursor(cursor, listener.order))
        .min_by_key(|listener| listener.order)?;
    let callback = listener.callback.as_ref()?;
    Some((listener.order, callback.open(scope)?))
}

/// Whether `order` comes after `cursor`; with no cursor every order does.
fn after_cursor(cursor: Option<u64>, order: u64) -> bool {
    cursor.is_none_or(|last| order > last)
}
