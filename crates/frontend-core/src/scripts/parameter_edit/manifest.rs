use crate::scripts::Loadouts;
use crate::session::OperatorSession;
use serde_json::{Map, Value};

#[cfg(feature = "luau")]
pub(in crate::scripts) fn validate_manifest_profile_settings_for_schema<Io>(
    core: &OperatorSession<Io>,
    schema: &[script::SettingDef],
    overrides: &Map<String, Value>,
) -> Result<(), script::StartLoadError> {
    let loadouts = core
        .local_state()
        .map(Loadouts::operator)
        .unwrap_or_default();
    for def in schema {
        let default = setting_default_for(def, overrides)?;
        let value = overrides.get(&def.id).or(default.as_ref()).ok_or_else(|| {
            script::StartLoadError::SettingValue(script::SavedSettingValueError {
                setting: def.id.clone(),
                kind: script::SavedSettingValueErrorKind::MissingDefault,
            })
        })?;
        let options = resolved_option_values(def, &loadouts)?;
        if let Err(error) =
            script::validate_saved_setting_value(def, value, &options, loadouts.loadouts())
        {
            if def.id == "loadout"
                && matches!(
                    &error.kind,
                    script::SavedSettingValueErrorKind::Loadout(
                        script::loadouts_store::LoadoutResolutionError::NoLoadouts { .. }
                    )
                )
            {
                return Err(script::StartLoadError::NoLoadouts(error.to_string()));
            }
            return Err(script::StartLoadError::SettingValue(error));
        }
        validate_loadout_setting(def, value, &loadouts)?;
    }
    Ok(())
}

#[cfg(feature = "luau")]
fn resolved_option_values(
    def: &script::SettingDef,
    loadouts: &Loadouts,
) -> Result<Vec<String>, script::StartLoadError> {
    if def.options_from.is_none() {
        return Ok(Vec::new());
    }
    let resolved = script::resolve_setting_options_with_labels(def, loadouts.store(), None)
        .map_err(|error| script::StartLoadError::Refused(format!("{error:?}")))?;
    Ok(resolved.values)
}

#[cfg(feature = "luau")]
fn setting_default_for(
    def: &script::SettingDef,
    overrides: &Map<String, Value>,
) -> Result<Option<Value>, script::StartLoadError> {
    if overrides.contains_key(&def.id) {
        return Ok(None);
    }
    Some(script::setting_default_value(def).ok_or_else(|| {
        script::StartLoadError::SettingValue(script::SavedSettingValueError {
            setting: def.id.clone(),
            kind: script::SavedSettingValueErrorKind::MissingDefault,
        })
    }))
    .transpose()
}

#[cfg(feature = "luau")]
fn validate_loadout_setting(
    def: &script::SettingDef,
    value: &Value,
    loadouts: &Loadouts,
) -> Result<(), script::StartLoadError> {
    if def.id != "loadout" {
        return Ok(());
    }
    let selected = value
        .as_str()
        .expect("validated loadout setting is a string");
    if !selected.trim().is_empty() {
        return Ok(());
    }
    if let Err(error) =
        script::loadouts_store::resolve_script_loadout_setting(loadouts.loadouts(), Some(selected))
    {
        return Err(loadout_resolution_error(def, error));
    }
    Ok(())
}

#[cfg(feature = "luau")]
fn loadout_resolution_error(
    def: &script::SettingDef,
    error: script::loadouts_store::LoadoutResolutionError,
) -> script::StartLoadError {
    match error {
        error @ script::loadouts_store::LoadoutResolutionError::NoLoadouts { .. } => {
            script::StartLoadError::NoLoadouts(error.to_string())
        }
        error => script::StartLoadError::SettingValue(script::SavedSettingValueError {
            setting: def.id.clone(),
            kind: script::SavedSettingValueErrorKind::Loadout(error),
        }),
    }
}

#[cfg(feature = "luau")]
pub(super) fn validate_manifest_setting_value_for_schema<Io>(
    core: &OperatorSession<Io>,
    schema: &[script::SettingDef],
    field: &str,
    value: &Value,
) -> Result<(), String> {
    let def = schema
        .iter()
        .find(|setting| setting.id == field)
        .ok_or_else(|| format!("unknown setting: {field}"))?;
    let loadouts = core
        .local_state()
        .map(Loadouts::operator)
        .unwrap_or_default();
    let resolved = if def.options_from.is_some() {
        Some(
            script::resolve_setting_options_with_labels(def, loadouts.store(), None)
                .map_err(|error| format!("{error:?}"))?,
        )
    } else {
        None
    };
    let options = resolved
        .as_ref()
        .map_or(&[][..], |options| options.values.as_slice());
    script::validate_saved_setting_value(def, value, options, loadouts.loadouts())
        .map_err(|error| error.to_string())
}
