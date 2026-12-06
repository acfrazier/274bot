//! Operator script settings are held by the local-state service. This module
//! keeps card identities and the pure settings-bag projection.

use serde_json::{Map, Value};

use crate::card::{ScriptSource, SettingDef};

/// Stable key for a `(source, name)` card in the operator settings domain.
pub fn card_key(source: ScriptSource, name: &str) -> String {
    format!("{}:{name}", source_key(source))
}

fn source_key(source: ScriptSource) -> &'static str {
    match source {
        ScriptSource::Catalog => "catalog",
        ScriptSource::File => "file",
        ScriptSource::Builtin => "builtin",
    }
}

/// The profile-global setting (frozen `SettingsStore.globalBag()`): the
/// account's clue duel partner. It rides every settings bag a run receives
/// and the isolate installs it as `globalSettingsBag`, apart from the card's.
pub const CLUE_DUEL_PARTNER: &str = "clueDuelPartner";

/// Build the operator bag: schema defaults, operator overrides, inject last.
pub fn merge_bag(
    schema: &[SettingDef],
    overrides: &Map<String, Value>,
    inject: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let mut bag = Map::new();
    for def in schema {
        if let Some(default) = def.default.as_deref() {
            bag.insert(def.id.clone(), default_for_type(&def.ty, default));
        }
    }
    for (k, v) in overrides {
        bag.insert(k.clone(), v.clone());
    }
    if let Some(inject) = inject {
        for (k, v) in inject {
            bag.insert(k.clone(), v.clone());
        }
    }
    for def in schema {
        if let Some(v) = bag.get_mut(&def.id) {
            *v = coerce_setting_value(&def.ty, v);
        }
    }
    bag
}

/// Normalize a stored setting value to the JSON shape the prelude expects.
pub fn coerce_setting_value(ty: &str, value: &Value) -> Value {
    match ty {
        "number" => coerce_number(value),
        "tile" => coerce_tile(value),
        "list" | "string[]" => coerce_list(value),
        _ => value.clone(),
    }
}
/// A keyed failure while validating a saved setting value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid saved value for setting `{setting}`: {kind}")]
pub struct SavedSettingValueError {
    pub setting: String,
    pub kind: SavedSettingValueErrorKind,
}

/// The reason a saved setting value does not match its current schema.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SavedSettingValueErrorKind {
    #[error("the setting has no default")]
    MissingDefault,
    #[error("the value has the wrong type")]
    WrongType,
    #[error("the number is outside its declared range")]
    OutsideRange,
    #[error("the setting has an invalid numeric range")]
    InvalidRange,
    #[error("the tile must contain only integer x, z, and level fields, with level from 0 to 3")]
    InvalidTile,
    #[error("the value is not a current option")]
    InvalidOption,
    #[error("the list contains a value that is not a current option")]
    InvalidListOption,
    #[error(transparent)]
    Loadout(#[from] crate::loadouts_store::LoadoutResolutionError),
}

/// Return the value of a setting's literal default.
pub fn setting_default_value(def: &SettingDef) -> Option<Value> {
    def.default
        .as_deref()
        .map(|default| default_for_type(&def.ty, default))
}

/// Validate one raw saved value without coercing, clipping, or replacing it.
///
/// `options` must contain the current values supplied by an `optionsFrom`
/// source. Static choices come from `def.options`.
pub fn validate_saved_setting_value(
    def: &SettingDef,
    value: &Value,
    options: &[String],
    loadouts: &[api::loadout::Loadout],
) -> Result<(), SavedSettingValueError> {
    if def.id == "loadout" && def.ty != "string" {
        return Err(saved_error(def, SavedSettingValueErrorKind::WrongType));
    }

    let choices = if def.options_from.is_some() {
        Some(options)
    } else if def.options.is_empty() {
        None
    } else {
        Some(def.options.as_slice())
    };

    match def.ty.as_str() {
        "boolean" => validate_boolean(def, value),
        "number" => validate_number(def, value),
        "string" => validate_string(def, value, choices, loadouts),
        "string[]" | "list" => validate_list(def, value, choices),
        "tile" => validate_tile(def, value),
        _ => Err(saved_error(def, SavedSettingValueErrorKind::WrongType)),
    }
}

fn saved_error(def: &SettingDef, kind: SavedSettingValueErrorKind) -> SavedSettingValueError {
    SavedSettingValueError {
        setting: def.id.clone(),
        kind,
    }
}

fn validate_boolean(def: &SettingDef, value: &Value) -> Result<(), SavedSettingValueError> {
    if value.is_boolean() {
        Ok(())
    } else {
        Err(saved_error(def, SavedSettingValueErrorKind::WrongType))
    }
}

fn validate_number(def: &SettingDef, value: &Value) -> Result<(), SavedSettingValueError> {
    let Some(number) = value.as_f64().filter(|number| number.is_finite()) else {
        return Err(saved_error(def, SavedSettingValueErrorKind::WrongType));
    };
    let min = parse_bound(def.min.as_deref()).map_err(|kind| saved_error(def, kind))?;
    let max = parse_bound(def.max.as_deref()).map_err(|kind| saved_error(def, kind))?;
    if min.is_some_and(|min| number < min) || max.is_some_and(|max| number > max) {
        return Err(saved_error(def, SavedSettingValueErrorKind::OutsideRange));
    }
    Ok(())
}

fn parse_bound(bound: Option<&str>) -> Result<Option<f64>, SavedSettingValueErrorKind> {
    match bound {
        None => Ok(None),
        Some(raw) => match raw.parse::<f64>() {
            Ok(number) if number.is_finite() => Ok(Some(number)),
            _ => Err(SavedSettingValueErrorKind::InvalidRange),
        },
    }
}

fn validate_string(
    def: &SettingDef,
    value: &Value,
    choices: Option<&[String]>,
    loadouts: &[api::loadout::Loadout],
) -> Result<(), SavedSettingValueError> {
    let Some(text) = value.as_str() else {
        return Err(saved_error(def, SavedSettingValueErrorKind::WrongType));
    };
    if def.options_from.as_deref() == Some("named-banks") && text.is_empty() {
        return Err(saved_error(def, SavedSettingValueErrorKind::InvalidOption));
    }
    if let Some(choices) = choices {
        let is_loadout = def.id == "loadout";
        let blank_loadouts = def.options_from.as_deref() == Some("loadouts") && text.is_empty();
        if !blank_loadouts && !is_loadout && !choices.iter().any(|choice| choice == text) {
            return Err(saved_error(def, SavedSettingValueErrorKind::InvalidOption));
        }
    }
    if def.id == "loadout" && !text.trim().is_empty() {
        crate::loadouts_store::resolve_script_loadout(loadouts, text)
            .map_err(|kind| saved_error(def, SavedSettingValueErrorKind::Loadout(kind)))?;
    }
    Ok(())
}

fn validate_list(
    def: &SettingDef,
    value: &Value,
    choices: Option<&[String]>,
) -> Result<(), SavedSettingValueError> {
    let Some(values) = value.as_array() else {
        return Err(saved_error(def, SavedSettingValueErrorKind::WrongType));
    };
    for value in values {
        let Some(text) = value.as_str() else {
            return Err(saved_error(def, SavedSettingValueErrorKind::WrongType));
        };
        if let Some(choices) = choices {
            if !choices.iter().any(|choice| choice == text) {
                return Err(saved_error(
                    def,
                    SavedSettingValueErrorKind::InvalidListOption,
                ));
            }
        }
    }
    Ok(())
}

fn validate_tile(def: &SettingDef, value: &Value) -> Result<(), SavedSettingValueError> {
    let Some(tile) = value.as_object() else {
        return Err(saved_error(def, SavedSettingValueErrorKind::WrongType));
    };
    if tile.len() != 3
        || !valid_tile_integer(tile.get("x"))
        || !valid_tile_integer(tile.get("z"))
        || !tile
            .get("level")
            .and_then(Value::as_i64)
            .is_some_and(|level| (0..=3).contains(&level))
    {
        return Err(saved_error(def, SavedSettingValueErrorKind::InvalidTile));
    }
    Ok(())
}

fn valid_tile_integer(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_i64)
        .is_some_and(|number| i32::try_from(number).is_ok())
}

/// Serde rejects `12.0` for integer settings even though it is an exact
/// integer. Preserve fractional and out-of-range numbers for typed consumers
/// to reject rather than silently rounding them.
fn coerce_number(value: &Value) -> Value {
    match value.as_number().and_then(exact_integer) {
        Some(integer) => integer,
        None => value.clone(),
    }
}

/// The integer that a non-integer JSON number holds exactly, when it fits in
/// `u64` (non-negative) or `i64` (negative).
fn exact_integer(number: &serde_json::Number) -> Option<Value> {
    if number.is_i64() || number.is_u64() {
        return None;
    }
    let number = number.as_f64()?;
    if !number.is_finite() || number.fract() != 0.0 {
        return None;
    }
    if number >= 0.0 {
        (number < u64::MAX as f64).then(|| Value::from(number as u64))
    } else if number >= i64::MIN as f64 {
        Some(Value::from(number as i64))
    } else {
        None
    }
}

fn coerce_tile(value: &Value) -> Value {
    if let Value::Object(obj) = value {
        let x = obj.get("x").and_then(|v| v.as_i64());
        let z = obj.get("z").and_then(|v| v.as_i64());
        if let (Some(x), Some(z)) = (x, z) {
            let level = obj.get("level").and_then(|v| v.as_i64()).unwrap_or(0);
            return serde_json::json!({
                "x": x,
                "z": z,
                "level": level,
            });
        }
    }
    if let Value::String(s) = value {
        if let Ok(v) = serde_json::from_str::<Value>(s) {
            return coerce_tile(&v);
        }
        let parts: Vec<&str> = s.split(',').map(str::trim).collect();
        if parts.len() >= 2 {
            if let (Ok(x), Ok(z)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>()) {
                let level = parts
                    .get(2)
                    .and_then(|p| p.parse::<i64>().ok())
                    .unwrap_or(0);
                return serde_json::json!({ "x": x, "z": z, "level": level });
            }
        }
    }
    value.clone()
}

fn coerce_list(value: &Value) -> Value {
    if let Value::Array(items) = value {
        return Value::Array(
            items
                .iter()
                .map(|v| match v {
                    Value::String(s) => Value::String(s.clone()),
                    other => Value::String(other.to_string()),
                })
                .collect(),
        );
    }
    if let Value::String(s) = value {
        if let Ok(v) = serde_json::from_str::<Value>(s) {
            return coerce_list(&v);
        }
        if s.is_empty() {
            return Value::Array(vec![]);
        }
        return Value::Array(
            s.split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(|part| Value::String(part.to_string()))
                .collect(),
        );
    }
    value.clone()
}

fn default_for_type(ty: &str, default: &str) -> Value {
    match ty {
        "boolean" => Value::Bool(default == "true"),
        "number" => {
            let value = default
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
                .unwrap_or_else(|| Value::Number(0.into()));
            coerce_setting_value(ty, &value)
        }
        "string" => Value::String(default.to_string()),
        "tile" | "list" | "string[]" => {
            let raw = if default.starts_with('{') || default.starts_with('[') {
                serde_json::from_str(default).unwrap_or_else(|_| Value::String(default.to_string()))
            } else {
                Value::String(default.to_string())
            };
            coerce_setting_value(ty, &raw)
        }
        _ => Value::String(default.to_string()),
    }
}

/// Whether a setting row should paint given its `showIf` raw text and the
/// current bag values. Inline `{ key: 'x', anyOf: ['y'] }` objects (the
/// legacy schema text) and the strict manifest's JSON form
/// `{"key":"x","anyOf":["y"]}` are evaluated; unresolved identifier refs
/// fail open (shown). Array master values match when any element equals an
/// `anyOf` token using the same case-sensitive scalar comparison as
/// strings. Empty arrays match nothing.
pub fn setting_visible(show_if: Option<&str>, bag: &Map<String, Value>) -> bool {
    let Some(raw) = show_if else {
        return true;
    };
    let raw = raw.trim();
    if !raw.starts_with('{') {
        return true;
    }
    let Some((key, any_of)) = show_condition(raw) else {
        return true;
    };
    match bag.get(&key) {
        Some(Value::Array(items)) => items
            .iter()
            .any(|item| any_of_holds(&any_of, &value_as_setting_str(item))),
        other => {
            let current = other.map(value_as_setting_str).unwrap_or_default();
            any_of_holds(&any_of, &current)
        }
    }
}

/// Whether one of the `anyOf` tokens equals `value` (case-sensitive).
fn any_of_holds<S: AsRef<str>>(any_of: &[S], value: &str) -> bool {
    any_of.iter().any(|v| v.as_ref() == value)
}

/// The `(key, anyOf)` of a `showIf` text: the strict manifest's JSON object,
/// else the legacy inline object literal.
fn show_condition(raw: &str) -> Option<(String, Vec<String>)> {
    if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(raw) {
        let key = object.get("key")?.as_str()?.to_owned();
        let any_of = object
            .get("anyOf")?
            .as_array()?
            .iter()
            .map(|value| value.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?;
        return Some((key, any_of));
    }
    Some((extract_quoted(raw, "key")?, extract_any_of(raw)?))
}

fn extract_quoted(raw: &str, field: &str) -> Option<String> {
    let needle = format!("{field}:");
    let after = raw.split(&needle).nth(1)?.trim_start();
    if let Some(rest) = after.strip_prefix('\'') {
        let end = rest.find('\'')?;
        return Some(rest[..end].to_string());
    }
    if let Some(rest) = after.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some(rest[..end].to_string());
    }
    None
}

fn extract_any_of(raw: &str) -> Option<Vec<String>> {
    let start = raw.find("anyOf:")? + "anyOf:".len();
    let rest = raw[start..].trim_start();
    if !rest.starts_with('[') {
        return None;
    }
    let end = rest.find(']')?;
    let inner = &rest[1..end];
    let mut out = Vec::new();
    for part in inner.split(',') {
        let part = part.trim();
        let quoted = (part.starts_with('\'') && part.ends_with('\''))
            || (part.starts_with('"') && part.ends_with('"'));
        if quoted && part.len() >= 2 {
            out.push(part[1..part.len() - 1].to_string());
        }
    }
    Some(out)
}

fn value_as_setting_str(v: &Value) -> String {
    match v {
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => String::new(),
    }
}

/// Display rows for the parameters section: `(label, value)` in schema order.
pub fn parameter_rows(schema: &[SettingDef], bag: &Map<String, Value>) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    for def in schema {
        if !setting_visible(def.show_if.as_deref(), bag) {
            continue;
        }
        let label = def.label.as_deref().unwrap_or(&def.id).to_string();
        let value = bag
            .get(&def.id)
            .map(format_setting_value)
            .unwrap_or_else(|| "—".into());
        rows.push((label, value));
    }
    rows
}

/// Format a bag value for display in typed editors.
pub fn format_setting_value(v: &Value) -> String {
    match v {
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|x| match x {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(obj) if obj.contains_key("x") && obj.contains_key("z") => format!(
            "{}, {}, {}",
            obj.get("x").map(|v| v.to_string()).unwrap_or_default(),
            obj.get("z").map(|v| v.to_string()).unwrap_or_default(),
            obj.get("level").map(|v| v.to_string()).unwrap_or_default()
        ),
        other => other.to_string(),
    }
}
