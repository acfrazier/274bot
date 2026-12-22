use super::*;
pub(super) struct RegistryEntry {
    pub(super) metadata: RootVal,
    pub(super) origin: Option<String>,
}

#[derive(Default)]
pub(super) struct RegistryState {
    pub(super) entries: RefCell<Vec<RegistryEntry>>,
    pub(super) by_name: RefCell<HashMap<String, usize>>,
    pub(super) by_origin: RefCell<HashMap<String, usize>>,
    pub(super) runtime_context: RefCell<Option<Arc<ScriptRuntimeContext>>>,
    /// The run view handed to scripts, cached for the generation it was built for.
    pub(super) context_view: RefCell<Option<(u64, RootVal)>>,
    /// The script asked its run to stop (`ScriptRunner.stop`, `requestFinish`).
    pub(super) clean_stop: RefCell<Option<CleanStopRequest>>,
}

pub(super) fn state_for_scope(scope: &Scope<'_>) -> Option<Rc<RegistryState>> {
    crate::runtime::v8_runtime::slot::<RegistryState>(scope)
}

pub(super) fn registry_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let op = args
        .get(scope, 0)
        .as_rust_string()
        .ok_or_else(|| cb::type_error(scope, "ScriptRegistry operation must be a string"))?;
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptRegistry native state is not installed"))?;
    match op.as_str() {
        "register" => {
            let metadata = args.get(scope, 1);
            if !metadata.is_object() {
                return Err(cb::type_error(
                    scope,
                    "ScriptRegistry metadata must be an object",
                ));
            }
            register_metadata(scope, &state, metadata, None)?;
            Ok(scope.undefined())
        }
        "registerScript" => register_script(scope, &state, args),
        "list" => list_entries(scope, &state),
        "get" => get_entry(scope, &state, &args),
        _ => Err(cb::type_error(scope, "unknown ScriptRegistry operation")),
    }
}

/// `list`: every registered metadata object, in registration order.
fn list_entries<'js>(scope: &mut Scope<'js>, state: &RegistryState) -> JsResult<'js, Val<'js>> {
    let len = state.entries.borrow().len();
    i32::try_from(len).map_err(|_| cb::type_error(scope, "ScriptRegistry has too many entries"))?;
    let values = scope
        .new_array()?
        .into_val()
        .as_obj()
        .ok_or_else(|| cb::type_error(scope, "ScriptRegistry list allocation failed"))?;
    for index in 0..len {
        let metadata = state.entries.borrow()[index].metadata.open(scope);
        values
            .create_data_property(scope, &index.to_string(), metadata)
            .map_err(|error| {
                allocation_error(
                    scope,
                    error,
                    "ScriptRegistry list could not retain metadata",
                )
            })?;
    }
    Ok(values.into_val())
}

/// `get`: the metadata registered under `name`, or `undefined` when none is.
fn get_entry<'js>(
    scope: &mut Scope<'js>,
    state: &RegistryState,
    args: &CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let name = args
        .get(scope, 1)
        .as_rust_string()
        .ok_or_else(|| cb::type_error(scope, "ScriptRegistry name must be a string"))?;
    let Some(index) = entry_index(&state.by_name.borrow(), &name) else {
        return Ok(scope.undefined());
    };
    let entries = state.entries.borrow();
    let Some(entry) = entries.get(index) else {
        return Err(cb::type_error(
            scope,
            "ScriptRegistry index is inconsistent",
        ));
    };
    Ok(entry.metadata.open(scope))
}

/// The entry index of `name`; `NatureCrafter` falls back to the legacy `JiveRC` entry.
fn entry_index(by_name: &HashMap<String, usize>, name: &str) -> Option<usize> {
    match by_name.get(name) {
        Some(index) => Some(*index),
        None if name == "NatureCrafter" => by_name.get("JiveRC").copied(),
        None => None,
    }
}

pub(super) fn register_metadata<'js>(
    scope: &mut Scope<'js>,
    state: &RegistryState,
    metadata: Val<'js>,
    origin: Option<String>,
) -> JsResult<'js, ()> {
    let name = cb::get(scope, &metadata, "name")?
        .as_rust_string()
        .ok_or_else(|| cb::type_error(scope, "ScriptRegistry metadata name must be a string"))?;
    let entry = RegistryEntry {
        metadata: RootVal::new(scope, metadata),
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

pub(super) fn register_script<'js>(
    scope: &mut Scope<'js>,
    state: &RegistryState,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let manifest = args.get(scope, 1);
    let tagged = if is_bot_manifest(scope, &manifest)? {
        manifest
    } else {
        let define_bot = args.get(scope, 3);
        let undefined = scope.undefined();
        cb::call(scope, &define_bot, undefined, &[manifest], "defineBot")?
    };
    let name = cb::get(scope, &tagged, "name")?;
    let description = cb::get(scope, &tagged, "description")?;
    let description = if description.is_null_or_undefined() {
        cb::string(scope, "")
    } else {
        description
    };
    let version = cb::get(scope, &tagged, "version")?;
    let category = cb::get(scope, &tagged, "category")?;
    let tags = cb::get(scope, &tagged, "tags")?;
    let origin = args.get(scope, 2);
    let origin_key = origin.as_rust_string();
    let settings_schema = cb::get(scope, &tagged, "settingsSchema")?;
    let create = cb::get(scope, &tagged, "create")?;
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
    register_metadata(scope, state, metadata.clone(), origin_key)?;
    Ok(metadata)
}

pub(super) fn is_bot_manifest<'js>(
    scope: &mut Scope<'js>,
    value: &Val<'js>,
) -> JsResult<'js, bool> {
    if !value.is_object() || value.is_null() || value.is_function() {
        return Ok(false);
    }
    let marker = cb::get(scope, value, "__rs2b0tManifest")?;
    Ok(marker.as_f64() == Some(1.0))
}
