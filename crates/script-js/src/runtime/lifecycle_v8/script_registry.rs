use super::*;
pub(super) struct RegistryEntry {
    pub(super) metadata: v8::Global<v8::Object>,
    pub(super) origin: Option<String>,
}

#[derive(Default)]
pub(super) struct RegistryState {
    pub(super) entries: RefCell<Vec<RegistryEntry>>,
    pub(super) by_name: RefCell<HashMap<String, usize>>,
    pub(super) by_origin: RefCell<HashMap<String, usize>>,
    pub(super) runtime_context: RefCell<Option<Arc<ScriptRuntimeContext>>>,
    /// The run view handed to scripts, cached for the generation it was built for.
    pub(super) context_view: RefCell<Option<(u64, v8::Global<v8::Object>)>>,
    /// The script asked its run to stop (`ScriptRunner.stop`, `requestFinish`).
    pub(super) clean_stop: RefCell<Option<CleanStopRequest>>,
}

pub(super) fn state_for_scope(scope: &v8::PinScope) -> Option<Rc<RegistryState>> {
    crate::runtime::v8_runtime::slot::<RegistryState>(scope)
}

pub(super) fn registry_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = dispatch(scope, args);
    cb::finish(scope, rv, result);
}

pub(super) fn dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let op = args.get(0);
    if !op.is_string() {
        return Err(cb::type_error(
            scope,
            "ScriptRegistry operation must be a string",
        ));
    }
    let op = op.to_rust_string_lossy(scope);
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptRegistry native state is not installed"))?;
    match op.as_str() {
        "register" => {
            let metadata = args.get(1);
            let metadata = v8::Local::<v8::Object>::try_from(metadata)
                .map_err(|_| cb::type_error(scope, "ScriptRegistry metadata must be an object"))?;
            register_metadata(scope, &state, metadata, None)?;
            Ok(v8::undefined(scope).into())
        }
        "registerScript" => register_script(scope, &state, args),
        "list" => list_entries(scope, &state),
        "get" => get_entry(scope, &state, &args),
        _ => Err(cb::type_error(scope, "unknown ScriptRegistry operation")),
    }
}

/// `list`: every registered metadata object, in registration order.
fn list_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &RegistryState,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let entries = state.entries.borrow();
    let length = i32::try_from(entries.len())
        .map_err(|_| cb::type_error(scope, "ScriptRegistry has too many entries"))?;
    let values = v8::Array::new(scope, length);
    for (index, entry) in entries.iter().enumerate() {
        let value = v8::Local::new(scope, &entry.metadata);
        if !values
            .set_index(scope, index as u32, value.into())
            .unwrap_or(false)
        {
            return Err(cb::type_error(
                scope,
                "ScriptRegistry list could not retain metadata",
            ));
        }
    }
    Ok(values.into())
}

/// `get`: the metadata registered under `name`, or `undefined` when none is.
fn get_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &RegistryState,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let name = args.get(1);
    if !name.is_string() {
        return Err(cb::type_error(
            scope,
            "ScriptRegistry name must be a string",
        ));
    }
    let name = name.to_rust_string_lossy(scope);
    let Some(index) = entry_index(&state.by_name.borrow(), &name) else {
        return Ok(v8::undefined(scope).into());
    };
    let entries = state.entries.borrow();
    let Some(entry) = entries.get(index) else {
        return Err(cb::type_error(
            scope,
            "ScriptRegistry index is inconsistent",
        ));
    };
    Ok(v8::Local::new(scope, &entry.metadata).into())
}

/// The entry index of `name`; `NatureCrafter` falls back to the legacy `JiveRC` entry.
fn entry_index(by_name: &HashMap<String, usize>, name: &str) -> Option<usize> {
    match by_name.get(name) {
        Some(index) => Some(*index),
        None if name == "NatureCrafter" => by_name.get("JiveRC").copied(),
        None => None,
    }
}

pub(super) fn register_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &RegistryState,
    metadata: v8::Local<'s, v8::Object>,
    origin: Option<String>,
) -> JsResult<'s, ()> {
    let name = cb::get(scope, metadata.into(), "name")?;
    if !name.is_string() {
        return Err(cb::type_error(
            scope,
            "ScriptRegistry metadata name must be a string",
        ));
    }
    let name = name.to_rust_string_lossy(scope);
    let entry = RegistryEntry {
        metadata: v8::Global::new(scope, metadata),
        origin: origin.clone(),
    };
    let existing_index = state.by_name.borrow().get(&name).copied();
    let index = if let Some(index) = existing_index {
        let old_origin = {
            let mut entries = state.entries.borrow_mut();
            let Some(current) = entries.get_mut(index) else {
                return Err(cb::type_error(
                    scope,
                    "ScriptRegistry index is inconsistent",
                ));
            };
            let old_origin = current.origin.take();
            *current = entry;
            old_origin
        };
        if let Some(old_origin) = old_origin {
            let mut by_origin = state.by_origin.borrow_mut();
            if by_origin.get(&old_origin) == Some(&index) {
                by_origin.remove(&old_origin);
            }
        }
        index
    } else {
        let index = state.entries.borrow().len();
        state.entries.borrow_mut().push(entry);
        state.by_name.borrow_mut().insert(name, index);
        index
    };
    if let Some(origin) = origin {
        state.by_origin.borrow_mut().insert(origin, index);
    }
    Ok(())
}

pub(super) fn register_script<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &RegistryState,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let manifest = args.get(1);
    let tagged = if is_bot_manifest(scope, manifest)? {
        manifest
    } else {
        let define_bot = args.get(3);
        let undefined = v8::undefined(scope).into();
        cb::call(scope, define_bot, undefined, &[manifest], "defineBot")?
    };
    let name = cb::get(scope, tagged, "name")?;
    let description = cb::get(scope, tagged, "description")?;
    let description = if description.is_null_or_undefined() {
        cb::string(scope, "")
    } else {
        description
    };
    let version = cb::get(scope, tagged, "version")?;
    let category = cb::get(scope, tagged, "category")?;
    let tags = cb::get(scope, tagged, "tags")?;
    let origin = args.get(2);
    let origin_key = if origin.is_string() {
        Some(origin.to_rust_string_lossy(scope))
    } else {
        None
    };
    let settings_schema = cb::get(scope, tagged, "settingsSchema")?;
    let create = cb::get(scope, tagged, "create")?;
    let metadata = cb::object(
        scope,
        &[
            ("name", name),
            ("description", description),
            ("version", version),
            ("category", category),
            ("tags", tags),
            ("origin", origin),
            ("settingsSchema", settings_schema),
            ("create", create),
        ],
    )?;
    let metadata = v8::Local::<v8::Object>::try_from(metadata)
        .map_err(|_| cb::type_error(scope, "ScriptMeta could not be created"))?;
    register_metadata(scope, state, metadata, origin_key)?;
    Ok(metadata.into())
}

pub(super) fn is_bot_manifest<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    if !value.is_object() || value.is_null() || value.is_function() {
        return Ok(false);
    }
    let marker = cb::get(scope, value, "__rs2b0tManifest")?;
    Ok(marker.is_number() && marker.number_value(scope) == Some(1.0))
}
