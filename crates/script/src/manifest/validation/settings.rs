//! Setting declarations of a manifest: each setting, its type, default, bounds,
//! options and `showIf` condition.

use super::*;

impl Projector {
    pub(super) fn settings(
        &self,
        value: &SpannedLiteral,
        path: &str,
    ) -> Result<Vec<SettingDef>, ManifestValidationError> {
        let Some(entries) = value.object() else {
            return Err(self.error(
                &value.span,
                path,
                ManifestValidationReason::WrongType("object"),
            ));
        };
        let mut settings = Vec::with_capacity(entries.len());
        let mut references = Vec::new();
        for entry in entries {
            let id = entry.key.as_str();
            let setting_path = format!("{path}.{id}");
            if id.is_empty() || id.trim() != id || id.chars().any(is_forbidden_display_character) {
                return Err(self.error(
                    &entry.key_span,
                    &setting_path,
                    ManifestValidationReason::InvalidSettingId,
                ));
            }
            let Some(fields) = entry.value.object() else {
                return Err(self.error(
                    &entry.value.span,
                    &setting_path,
                    ManifestValidationReason::SettingWrongType("object"),
                ));
            };
            let (setting, reference) = self.setting(id, &entry.value, fields, &setting_path)?;
            settings.push(setting);
            references.extend(reference);
        }
        self.check_references(&settings, references)?;
        Ok(settings)
    }

    /// Every `showIf` key names a string-typed setting other than its owner.
    fn check_references(
        &self,
        settings: &[SettingDef],
        references: Vec<ShowReference>,
    ) -> Result<(), ManifestValidationError> {
        for reference in references {
            let referenced = settings
                .iter()
                .find(|setting| setting.id == reference.key)
                .map(|setting| setting.ty.as_str());
            let Some(ty) = referenced else {
                return Err(self.error(
                    &reference.span,
                    &reference.path,
                    ManifestValidationReason::UnknownReference(reference.key),
                ));
            };
            if reference.owner == reference.key || !matches!(ty, "string" | "string[]") {
                return Err(self.error(
                    &reference.span,
                    &reference.path,
                    ManifestValidationReason::InvalidReference,
                ));
            }
        }
        Ok(())
    }

    fn setting(
        &self,
        id: &str,
        whole: &SpannedLiteral,
        fields: &[SpannedProperty],
        path: &str,
    ) -> Result<(SettingDef, Option<ShowReference>), ManifestValidationError> {
        self.check_setting_fields(fields, path)?;
        let ty = self.setting_type(whole, fields, path)?;
        let default = self.setting_default(whole, fields, path)?;
        let default_text = self.default_text(default, ty, &format!("{path}.default"))?;
        let label = self.optional_text(fields, "label", path)?;
        let help = self.optional_text(fields, "help", path)?;
        let group = self.optional_text(fields, "group", path)?;
        let (min, max) = self.setting_bounds(whole, fields, default, ty, path)?;
        self.reject_competing_options(fields, path)?;
        let options = self.options(fields, ty, path)?;
        let options_from = self.options_from(fields, ty, path)?;
        self.default_in_options(default, ty, &options, &format!("{path}.default"))?;
        let option_labels = self.option_labels(fields, ty, &options, path)?;
        let (show_if, reference) = self.show_if(fields, id, path)?;
        Ok((
            SettingDef {
                id: id.to_owned(),
                ty: ty.to_owned(),
                default: Some(default_text),
                label,
                min: min.map(|value| value.to_string()),
                max: max.map(|value| value.to_string()),
                step: None,
                options,
                option_labels,
                group,
                show_if,
                options_from,
                csv_toggle: None,
                help,
                item_option_spec: None,
            },
            reference,
        ))
    }

    /// Every field of a setting is one the shared setting schema defines.
    fn check_setting_fields(
        &self,
        fields: &[SpannedProperty],
        path: &str,
    ) -> Result<(), ManifestValidationError> {
        for field in fields {
            if !SETTING_FIELDS.contains(&field.key.as_str()) {
                return Err(self.error(
                    &field.key_span,
                    &format!("{path}.{}", field.key),
                    ManifestValidationReason::UnknownSettingField(field.key.clone()),
                ));
            }
        }
        Ok(())
    }

    /// The setting's `type`: present, a string, and one of the closed list.
    fn setting_type<'a>(
        &self,
        whole: &SpannedLiteral,
        fields: &'a [SpannedProperty],
        path: &str,
    ) -> Result<&'a str, ManifestValidationError> {
        let Some(ty_value) = get(fields, "type") else {
            return Err(self.error(
                &whole.span,
                &format!("{path}.type"),
                ManifestValidationReason::MissingSettingType,
            ));
        };
        let ty = self.setting_string(ty_value, &format!("{path}.type"))?;
        if !matches!(ty, "boolean" | "number" | "string" | "string[]" | "tile") {
            return Err(self.error(
                &ty_value.span,
                &format!("{path}.type"),
                ManifestValidationReason::UnknownSettingType(ty.to_owned()),
            ));
        }
        Ok(ty)
    }

    /// The setting's `default`, which must be present.
    fn setting_default<'a>(
        &self,
        whole: &SpannedLiteral,
        fields: &'a [SpannedProperty],
        path: &str,
    ) -> Result<&'a SpannedLiteral, ManifestValidationError> {
        get(fields, "default").ok_or_else(|| {
            self.error(
                &whole.span,
                &format!("{path}.default"),
                ManifestValidationReason::MissingSettingDefault,
            )
        })
    }

    /// The `min` and `max` bounds: `min` no greater than `max`, and a numeric
    /// default inside them.
    fn setting_bounds(
        &self,
        whole: &SpannedLiteral,
        fields: &[SpannedProperty],
        default: &SpannedLiteral,
        ty: &str,
        path: &str,
    ) -> Result<(Option<f64>, Option<f64>), ManifestValidationError> {
        let min = self.optional_number(fields, "min", ty, path)?;
        let max = self.optional_number(fields, "max", ty, path)?;
        if let (Some(min), Some(max_value)) = (min, max) {
            if min > max_value {
                let span = get(fields, "max").map_or(&whole.span, |value| &value.span);
                return Err(self.error(
                    span,
                    &format!("{path}.max"),
                    ManifestValidationReason::InvertedRange,
                ));
            }
        }
        if let LiteralValue::Number(number) = default.value {
            if min.is_some_and(|min| number < min) || max.is_some_and(|max| number > max) {
                return Err(self.error(
                    &default.span,
                    &format!("{path}.default"),
                    ManifestValidationReason::DefaultOutsideRange,
                ));
            }
        }
        Ok((min, max))
    }

    /// `options` and `optionsFrom` cannot both be declared.
    fn reject_competing_options(
        &self,
        fields: &[SpannedProperty],
        path: &str,
    ) -> Result<(), ManifestValidationError> {
        if let (Some(_), Some(from)) = (get(fields, "options"), get(fields, "optionsFrom")) {
            return Err(self.error(
                &from.span,
                &format!("{path}.optionsFrom"),
                ManifestValidationReason::CompetingOptions,
            ));
        }
        Ok(())
    }

    fn setting_string<'a>(
        &self,
        value: &'a SpannedLiteral,
        path: &str,
    ) -> Result<&'a str, ManifestValidationError> {
        value.string().ok_or_else(|| {
            self.error(
                &value.span,
                path,
                ManifestValidationReason::SettingWrongType("string"),
            )
        })
    }

    fn optional_text(
        &self,
        fields: &[SpannedProperty],
        field: &str,
        path: &str,
    ) -> Result<Option<String>, ManifestValidationError> {
        let Some(value) = get(fields, field) else {
            return Ok(None);
        };
        let value_path = format!("{path}.{field}");
        let text = self.setting_string(value, &value_path)?;
        self.display_text(text, &value.span, &value_path)?;
        Ok(Some(text.to_owned()))
    }

    fn not_allowed(
        &self,
        value: &SpannedLiteral,
        field: &str,
        ty: &str,
        path: &str,
    ) -> ManifestValidationError {
        self.error(
            &value.span,
            &format!("{path}.{field}"),
            ManifestValidationReason::SettingFieldNotAllowed {
                field: field.to_owned(),
                ty: ty.to_owned(),
            },
        )
    }

    fn optional_number(
        &self,
        fields: &[SpannedProperty],
        field: &str,
        ty: &str,
        path: &str,
    ) -> Result<Option<f64>, ManifestValidationError> {
        let Some(value) = get(fields, field) else {
            return Ok(None);
        };
        if ty != "number" {
            return Err(self.not_allowed(value, field, ty, path));
        }
        match value.value {
            LiteralValue::Number(number) if number.is_finite() => Ok(Some(number)),
            LiteralValue::Number(_) => Err(self.error(
                &value.span,
                &format!("{path}.{field}"),
                ManifestValidationReason::NonFiniteBound,
            )),
            _ => Err(self.error(
                &value.span,
                &format!("{path}.{field}"),
                ManifestValidationReason::SettingWrongType("number"),
            )),
        }
    }

    fn distinct_strings<'a>(
        &self,
        value: &'a SpannedLiteral,
        path: &str,
        empty: ManifestValidationReason,
        duplicate: fn(String) -> ManifestValidationReason,
    ) -> Result<Vec<&'a str>, ManifestValidationError> {
        let Some(items) = value.array() else {
            return Err(self.error(
                &value.span,
                path,
                ManifestValidationReason::SettingWrongType("array of strings"),
            ));
        };
        if items.is_empty() {
            return Err(self.error(&value.span, path, empty));
        }
        let mut seen = HashSet::with_capacity(items.len());
        let mut strings = Vec::with_capacity(items.len());
        for item in items {
            let Some(text) = item.string() else {
                return Err(self.error(
                    &item.span,
                    path,
                    ManifestValidationReason::SettingWrongType("string"),
                ));
            };
            if !seen.insert(text) {
                return Err(self.error(&item.span, path, duplicate(text.to_owned())));
            }
            strings.push(text);
        }
        Ok(strings)
    }

    fn options(
        &self,
        fields: &[SpannedProperty],
        ty: &str,
        path: &str,
    ) -> Result<Vec<String>, ManifestValidationError> {
        let Some(value) = get(fields, "options") else {
            return Ok(Vec::new());
        };
        if !matches!(ty, "string" | "string[]") {
            return Err(self.not_allowed(value, "options", ty, path));
        }
        self.distinct_strings(
            value,
            &format!("{path}.options"),
            ManifestValidationReason::EmptyOptions,
            ManifestValidationReason::DuplicateOption,
        )
        .map(|options| options.into_iter().map(str::to_owned).collect())
    }

    fn options_from(
        &self,
        fields: &[SpannedProperty],
        ty: &str,
        path: &str,
    ) -> Result<Option<String>, ManifestValidationError> {
        let Some(value) = get(fields, "optionsFrom") else {
            return Ok(None);
        };
        if !matches!(ty, "string" | "string[]") {
            return Err(self.not_allowed(value, "optionsFrom", ty, path));
        }
        let from = self.setting_string(value, &format!("{path}.optionsFrom"))?;
        if !matches!(from, "loadouts" | "named-banks") {
            return Err(self.error(
                &value.span,
                &format!("{path}.optionsFrom"),
                ManifestValidationReason::UnknownOptionSource(from.to_owned()),
            ));
        }
        Ok(Some(from.to_owned()))
    }

    fn default_in_options(
        &self,
        default: &SpannedLiteral,
        ty: &str,
        options: &[String],
        path: &str,
    ) -> Result<(), ManifestValidationError> {
        if options.is_empty() {
            return Ok(());
        }
        let values: Vec<&str> = match (&default.value, ty) {
            (LiteralValue::String(value), "string") => vec![value],
            (LiteralValue::Array(_) | LiteralValue::EmptyTable, "string[]") => default
                .array()
                .unwrap_or_default()
                .iter()
                .filter_map(SpannedLiteral::string)
                .collect(),
            _ => return Ok(()),
        };
        for value in values {
            if !options.iter().any(|option| option == value) {
                return Err(self.error(
                    &default.span,
                    path,
                    ManifestValidationReason::DefaultNotOption(value.to_owned()),
                ));
            }
        }
        Ok(())
    }

    fn option_labels(
        &self,
        fields: &[SpannedProperty],
        ty: &str,
        options: &[String],
        path: &str,
    ) -> Result<Vec<String>, ManifestValidationError> {
        let Some(value) = get(fields, "optionLabels") else {
            return Ok(Vec::new());
        };
        if !matches!(ty, "string" | "string[]") {
            return Err(self.not_allowed(value, "optionLabels", ty, path));
        }
        let labels_path = format!("{path}.optionLabels");
        let Some(labels) = value.object() else {
            return Err(self.error(
                &value.span,
                &labels_path,
                ManifestValidationReason::SettingWrongType("object"),
            ));
        };
        let mut by_option: Vec<(&str, &str)> = Vec::with_capacity(labels.len());
        for label in labels {
            let label_path = format!("{labels_path}.{}", label.key);
            let text = self.setting_string(&label.value, &label_path)?;
            self.display_text(text, &label.value.span, &label_path)?;
            if !options.iter().any(|option| option == &label.key) {
                return Err(self.error(
                    &label.key_span,
                    &label_path,
                    ManifestValidationReason::UnknownOptionLabel(label.key.clone()),
                ));
            }
            by_option.push((&label.key, text));
        }
        Ok(options
            .iter()
            .map(|option| Self::label_of(&by_option, option))
            .collect())
    }

    /// The label an option carries, or the option itself when none is declared.
    fn label_of(by_option: &[(&str, &str)], option: &str) -> String {
        by_option
            .iter()
            .find(|(key, _)| *key == option)
            .map_or_else(|| option.to_owned(), |(_, text)| (*text).to_owned())
    }

    fn show_if(
        &self,
        fields: &[SpannedProperty],
        owner: &str,
        path: &str,
    ) -> Result<(Option<String>, Option<ShowReference>), ManifestValidationError> {
        let Some(value) = get(fields, "showIf") else {
            return Ok((None, None));
        };
        let condition_path = format!("{path}.showIf");
        let condition = self.show_if_condition(value, &condition_path)?;
        let serialized = serde_json::json!({
            "key": condition.key,
            "anyOf": condition.any_of,
        })
        .to_string();
        Ok((
            Some(serialized),
            Some(ShowReference {
                owner: owner.to_owned(),
                key: condition.key,
                path: condition.key_path,
                span: condition.key_span,
            }),
        ))
    }

    /// A `showIf` condition: an object whose only fields are `key`, naming a
    /// setting, and `anyOf`, a nonempty list of strings.
    fn show_if_condition<'a>(
        &self,
        value: &'a SpannedLiteral,
        condition_path: &str,
    ) -> Result<ShowCondition<'a>, ManifestValidationError> {
        let Some(condition) = value.object() else {
            return Err(self.error(
                &value.span,
                condition_path,
                ManifestValidationReason::SettingWrongType("object"),
            ));
        };
        self.check_condition_fields(condition, condition_path)?;
        let Some(key_value) = get(condition, "key") else {
            return Err(self.error(
                &value.span,
                &format!("{condition_path}.key"),
                ManifestValidationReason::SettingWrongType("string"),
            ));
        };
        let key_path = format!("{condition_path}.key");
        let key = self.setting_string(key_value, &key_path)?.to_owned();
        let Some(any_of) = get(condition, "anyOf") else {
            return Err(self.error(
                &value.span,
                &format!("{condition_path}.anyOf"),
                ManifestValidationReason::SettingWrongType("nonempty array of strings"),
            ));
        };
        let any_of_path = format!("{condition_path}.anyOf");
        if any_of.array().is_none() {
            return Err(self.error(
                &any_of.span,
                &any_of_path,
                ManifestValidationReason::SettingWrongType("nonempty array of strings"),
            ));
        }
        let any_of = self.distinct_strings(
            any_of,
            &any_of_path,
            ManifestValidationReason::EmptyCondition,
            ManifestValidationReason::DuplicateCondition,
        )?;
        Ok(ShowCondition {
            key,
            key_path,
            key_span: key_value.span.clone(),
            any_of,
        })
    }

    /// A `showIf` condition may carry only its `key` and `anyOf` fields.
    fn check_condition_fields(
        &self,
        condition: &[SpannedProperty],
        condition_path: &str,
    ) -> Result<(), ManifestValidationError> {
        for field in condition {
            if !matches!(field.key.as_str(), "key" | "anyOf") {
                return Err(self.error(
                    &field.key_span,
                    &format!("{condition_path}.{}", field.key),
                    ManifestValidationReason::UnknownSettingField(field.key.clone()),
                ));
            }
        }
        Ok(())
    }

    fn default_text(
        &self,
        value: &SpannedLiteral,
        ty: &str,
        path: &str,
    ) -> Result<String, ManifestValidationError> {
        match (ty, &value.value) {
            ("boolean", LiteralValue::Boolean(value)) => Ok(value.to_string()),
            ("number", LiteralValue::Number(value)) => Ok(value.to_string()),
            ("string", LiteralValue::String(value)) => Ok(value.clone()),
            (
                "string[]",
                LiteralValue::Array(_) | LiteralValue::Object(_) | LiteralValue::EmptyTable,
            ) => self.string_list_default(value, path),
            (
                "tile",
                LiteralValue::Array(_) | LiteralValue::Object(_) | LiteralValue::EmptyTable,
            ) => self.tile_default(value, path),
            _ => Err(self.error(
                &value.span,
                path,
                ManifestValidationReason::SettingWrongType(mismatch_name(ty)),
            )),
        }
    }

    /// A `string[]` default: an array of strings, serialized as a JSON array.
    fn string_list_default(
        &self,
        value: &SpannedLiteral,
        path: &str,
    ) -> Result<String, ManifestValidationError> {
        let Some(items) = value.array() else {
            return Err(self.error(
                &value.span,
                path,
                ManifestValidationReason::SettingWrongType("array of strings"),
            ));
        };
        let mut strings = Vec::with_capacity(items.len());
        for item in items {
            let Some(text) = item.string() else {
                return Err(self.error(
                    &item.span,
                    path,
                    ManifestValidationReason::SettingWrongType("array of strings"),
                ));
            };
            strings.push(text);
        }
        Ok(serde_json::json!(strings).to_string())
    }

    /// A `tile` default: a `{ x, z, level }` integer object, serialized as JSON.
    fn tile_default(
        &self,
        value: &SpannedLiteral,
        path: &str,
    ) -> Result<String, ManifestValidationError> {
        match value.object().and_then(parse_tile) {
            Some(tile) => Ok(tile.to_string()),
            None => Err(self.error(&value.span, path, ManifestValidationReason::InvalidTile)),
        }
    }
}

/// The type name a mismatched default reports for the setting type `ty`.
fn mismatch_name(ty: &str) -> &'static str {
    match ty {
        "boolean" => "boolean",
        "number" => "number",
        "string" => "string",
        "string[]" => "array of strings",
        _ => "tile object",
    }
}

struct ShowReference {
    owner: String,
    key: String,
    path: String,
    span: Range<usize>,
}

/// The checked parts of a `showIf` condition: its setting key and its values.
struct ShowCondition<'a> {
    key: String,
    key_path: String,
    key_span: Range<usize>,
    any_of: Vec<&'a str>,
}

fn parse_tile(properties: &[SpannedProperty]) -> Option<serde_json::Value> {
    if properties.len() != 3 {
        return None;
    }
    let mut x = None;
    let mut z = None;
    let mut level = None;
    for property in properties {
        let LiteralValue::Number(number) = property.value.value else {
            return None;
        };
        if number.fract() != 0.0 || number < f64::from(i32::MIN) || number > f64::from(i32::MAX) {
            return None;
        }
        match property.key.as_str() {
            "x" => x = Some(number as i32),
            "z" => z = Some(number as i32),
            "level" if (0.0..=3.0).contains(&number) => level = Some(number as u8),
            _ => return None,
        }
    }
    Some(serde_json::json!({
        "x": x?,
        "z": z?,
        "level": level?,
    }))
}
