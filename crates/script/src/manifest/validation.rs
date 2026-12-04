//! Syntax-independent projection of literals onto the native manifest model.
use std::collections::HashSet;
use std::ops::Range;

use crate::card::SettingDef;
use crate::manifest::literal::{LiteralValue, SpannedLiteral, SpannedProperty};
use crate::manifest::{DeclaredHostCapabilities, HostCapability, ManifestText, ScriptManifest};

/// Frontend-specific policy used while validating the shared manifest schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManifestValidationOptions {
    /// Whether this frontend exposes the declared host capabilities.
    pub capabilities_allowed: bool,
}

impl ManifestValidationOptions {
    /// Policy for the Luau frontend, which has no capability-backed API member.
    pub const LUAU: Self = Self {
        capabilities_allowed: false,
    };

    /// Policy for a frontend that supports the shared capability set.
    pub const CAPABILITIES_ALLOWED: Self = Self {
        capabilities_allowed: true,
    };
}

/// A neutral validation failure with its source span and field path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestValidationError {
    /// Zero-based byte range in the original source.
    pub span: Range<usize>,
    /// Dotted path to the manifest field that failed validation.
    pub field_path: String,
    /// The syntax-independent validation reason.
    pub reason: ManifestValidationReason,
}

/// Syntax-independent reasons for rejecting a native manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestValidationReason {
    /// The manifest contains a field outside the shared schema.
    UnknownField(String),
    /// A required manifest field is absent.
    MissingField(&'static str),
    /// A value does not have the required type.
    WrongType(&'static str),
    /// A text value is empty.
    Empty,
    /// A text value has leading or trailing whitespace.
    Whitespace,
    /// A text value contains a forbidden display character.
    ControlCharacter,
    /// A tag occurs more than once.
    DuplicateTag(String),
    /// The API version is not an integer in the `u32` range.
    MalformedApiVersion,
    /// The API version is an integer other than 2.
    UnsupportedApiVersion(u32),
    /// A capability name is not part of the shared capability set.
    UnknownCapability(String),
    /// A capability name is not supported by the current frontend.
    UnsupportedCapability(String),
    /// A capability occurs more than once.
    DuplicateCapability(String),
    /// A setting id is empty, padded, or contains a forbidden display character.
    InvalidSettingId,
    /// A setting has no `type` field.
    MissingSettingType,
    /// A setting type is outside the shared closed list.
    UnknownSettingType(String),
    /// A setting has no `default` field.
    MissingSettingDefault,
    /// A setting contains a field outside the shared setting schema.
    UnknownSettingField(String),
    /// A setting value does not have the required type.
    SettingWrongType(&'static str),
    /// A field is not allowed for the declared setting type.
    SettingFieldNotAllowed { field: String, ty: String },
    /// A numeric bound is not finite.
    NonFiniteBound,
    /// A setting's `min` is greater than its `max`.
    InvertedRange,
    /// A numeric default is outside its declared bounds.
    DefaultOutsideRange,
    /// An options list is empty.
    EmptyOptions,
    /// An option occurs more than once.
    DuplicateOption(String),
    /// A string default is not present in its options list.
    DefaultNotOption(String),
    /// An option label names no option.
    UnknownOptionLabel(String),
    /// A `showIf` condition names no setting.
    UnknownReference(String),
    /// A `showIf` condition refers to itself or to a non-string setting.
    InvalidReference,
    /// A `showIf.anyOf` list is empty.
    EmptyCondition,
    /// A `showIf.anyOf` value occurs more than once.
    DuplicateCondition(String),
    /// An `optionsFrom` source is outside the shared closed list.
    UnknownOptionSource(String),
    /// A setting declares both `options` and `optionsFrom`.
    CompetingOptions,
    /// A tile default is not a valid `{ x, z, level }` integer object.
    InvalidTile,
}

const MANIFEST_FIELDS: &[&str] = &[
    "apiVersion",
    "name",
    "version",
    "author",
    "description",
    "category",
    "tags",
    "settings",
    "capabilities",
];

const SETTING_FIELDS: &[&str] = &[
    "type",
    "default",
    "label",
    "min",
    "max",
    "options",
    "optionLabels",
    "group",
    "showIf",
    "optionsFrom",
    "help",
];

/// Projects and validates one neutral literal as the shared native manifest.
pub fn project_manifest(
    literal: &SpannedLiteral,
    options: ManifestValidationOptions,
) -> Result<ScriptManifest, ManifestValidationError> {
    Projector { options }.manifest(literal)
}

/// Decodes a capability list using the shared capability names and policy.
///
/// `field_path` is supplied by the frontend because compat declarations use a
/// different field name from the native manifest.
pub fn validate_capabilities(
    literal: &SpannedLiteral,
    field_path: &str,
    capabilities_allowed: bool,
) -> Result<DeclaredHostCapabilities, ManifestValidationError> {
    let Some(items) = literal.array() else {
        return Err(validation_error(
            &literal.span,
            field_path,
            ManifestValidationReason::WrongType("array of strings"),
        ));
    };
    if !capabilities_allowed {
        let Some(item) = items.first() else {
            return Ok(DeclaredHostCapabilities::EMPTY);
        };
        let Some(name) = item.string() else {
            return Err(validation_error(
                &item.span,
                field_path,
                ManifestValidationReason::WrongType("string"),
            ));
        };
        let reason = match name {
            "host-packet-protocol" => {
                ManifestValidationReason::UnsupportedCapability(name.to_owned())
            }
            _ => ManifestValidationReason::UnknownCapability(name.to_owned()),
        };
        return Err(validation_error(&item.span, field_path, reason));
    }

    let mut seen = HashSet::with_capacity(items.len());
    let mut capabilities = DeclaredHostCapabilities::EMPTY;
    for item in items {
        let Some(name) = item.string() else {
            return Err(validation_error(
                &item.span,
                field_path,
                ManifestValidationReason::WrongType("string"),
            ));
        };
        if !seen.insert(name) {
            return Err(validation_error(
                &item.span,
                field_path,
                ManifestValidationReason::DuplicateCapability(name.to_owned()),
            ));
        }
        match name {
            "host-packet-protocol" => {
                capabilities = [HostCapability::HostPacketProtocol].into_iter().collect();
            }
            _ => {
                return Err(validation_error(
                    &item.span,
                    field_path,
                    ManifestValidationReason::UnknownCapability(name.to_owned()),
                ));
            }
        }
    }
    Ok(capabilities)
}

struct Projector {
    options: ManifestValidationOptions,
}

impl Projector {
    fn error(
        &self,
        span: &Range<usize>,
        field_path: &str,
        reason: ManifestValidationReason,
    ) -> ManifestValidationError {
        validation_error(span, field_path, reason)
    }

    fn manifest(
        &self,
        literal: &SpannedLiteral,
    ) -> Result<ScriptManifest, ManifestValidationError> {
        let Some(entries) = literal.object() else {
            return Err(self.error(
                &literal.span,
                "manifest",
                ManifestValidationReason::WrongType("object"),
            ));
        };
        let mut api_version = None;
        let mut texts: [Option<String>; 5] = Default::default();
        let mut tags = None;
        let mut settings = None;
        let mut capabilities = None;
        for entry in entries {
            let path = format!("manifest.{}", entry.key);
            let value = &entry.value;
            match entry.key.as_str() {
                "apiVersion" => api_version = Some(self.api_version(value, &path)?),
                "name" => texts[0] = Some(self.required_text(value, &path)?),
                "version" => texts[1] = Some(self.required_text(value, &path)?),
                "author" => texts[2] = Some(self.required_text(value, &path)?),
                "description" => texts[3] = Some(self.required_text(value, &path)?),
                "category" => texts[4] = Some(self.required_text(value, &path)?),
                "tags" => tags = Some(self.tags(value, &path)?),
                "settings" => settings = Some(self.settings(value, &path)?),
                "capabilities" => {
                    capabilities = Some(validate_capabilities(
                        value,
                        &path,
                        self.options.capabilities_allowed,
                    )?);
                }
                _ => {
                    return Err(self.error(
                        &entry.key_span,
                        &path,
                        ManifestValidationReason::UnknownField(entry.key.clone()),
                    ));
                }
            }
        }
        let [name, version, author, description, category] = texts;
        let (
            Some(api_version),
            Some(name),
            Some(version),
            Some(author),
            Some(description),
            Some(category),
            Some(tags),
            Some(settings),
            Some(capabilities),
        ) = (
            api_version,
            name,
            version,
            author,
            description,
            category,
            tags,
            settings,
            capabilities,
        )
        else {
            let missing = MANIFEST_FIELDS
                .iter()
                .find(|field| get(entries, field).is_none())
                .copied()
                .unwrap_or("apiVersion");
            return Err(self.error(
                &literal.span,
                &format!("manifest.{missing}"),
                ManifestValidationReason::MissingField(missing),
            ));
        };
        Ok(ScriptManifest::new(
            api_version,
            ManifestText {
                name,
                version,
                author,
                description,
                category,
            },
            tags,
            settings,
            capabilities,
        ))
    }

    fn api_version(
        &self,
        value: &SpannedLiteral,
        path: &str,
    ) -> Result<u32, ManifestValidationError> {
        let LiteralValue::Number(number) = value.value else {
            return Err(self.error(
                &value.span,
                path,
                ManifestValidationReason::WrongType("integer numeric literal"),
            ));
        };
        if number.fract() != 0.0 || number < 0.0 || number > f64::from(u32::MAX) {
            return Err(self.error(
                &value.span,
                path,
                ManifestValidationReason::MalformedApiVersion,
            ));
        }
        let version = number as u32;
        if version != 2 {
            return Err(self.error(
                &value.span,
                path,
                ManifestValidationReason::UnsupportedApiVersion(version),
            ));
        }
        Ok(version)
    }

    fn required_text(
        &self,
        value: &SpannedLiteral,
        path: &str,
    ) -> Result<String, ManifestValidationError> {
        let Some(text) = value.string() else {
            return Err(self.error(
                &value.span,
                path,
                ManifestValidationReason::WrongType("string"),
            ));
        };
        self.display_text(text, &value.span, path)?;
        if text.is_empty() {
            return Err(self.error(&value.span, path, ManifestValidationReason::Empty));
        }
        if text.trim() != text {
            return Err(self.error(&value.span, path, ManifestValidationReason::Whitespace));
        }
        Ok(text.to_owned())
    }

    fn display_text(
        &self,
        text: &str,
        span: &Range<usize>,
        path: &str,
    ) -> Result<(), ManifestValidationError> {
        if text.chars().any(is_forbidden_display_character) {
            return Err(self.error(span, path, ManifestValidationReason::ControlCharacter));
        }
        Ok(())
    }

    fn tags(
        &self,
        value: &SpannedLiteral,
        path: &str,
    ) -> Result<Vec<String>, ManifestValidationError> {
        let Some(items) = value.array() else {
            return Err(self.error(
                &value.span,
                path,
                ManifestValidationReason::WrongType("array of strings"),
            ));
        };
        let mut tags = Vec::with_capacity(items.len());
        let mut seen = HashSet::with_capacity(items.len());
        for item in items {
            let Some(tag) = item.string() else {
                return Err(self.error(
                    &item.span,
                    path,
                    ManifestValidationReason::WrongType("string"),
                ));
            };
            self.display_text(tag, &item.span, path)?;
            if tag.is_empty() {
                return Err(self.error(&item.span, path, ManifestValidationReason::Empty));
            }
            if !seen.insert(tag) {
                return Err(self.error(
                    &item.span,
                    path,
                    ManifestValidationReason::DuplicateTag(tag.to_owned()),
                ));
            }
            tags.push(tag.to_owned());
        }
        Ok(tags)
    }

    fn settings(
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
        Ok(settings)
    }

    fn setting(
        &self,
        id: &str,
        whole: &SpannedLiteral,
        fields: &[SpannedProperty],
        path: &str,
    ) -> Result<(SettingDef, Option<ShowReference>), ManifestValidationError> {
        for field in fields {
            if !SETTING_FIELDS.contains(&field.key.as_str()) {
                return Err(self.error(
                    &field.key_span,
                    &format!("{path}.{}", field.key),
                    ManifestValidationReason::UnknownSettingField(field.key.clone()),
                ));
            }
        }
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
        let Some(default) = get(fields, "default") else {
            return Err(self.error(
                &whole.span,
                &format!("{path}.default"),
                ManifestValidationReason::MissingSettingDefault,
            ));
        };
        let default_text = self.default_text(default, ty, &format!("{path}.default"))?;
        let label = self.optional_text(fields, "label", path)?;
        let help = self.optional_text(fields, "help", path)?;
        let group = self.optional_text(fields, "group", path)?;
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
        if let (Some(_), Some(from)) = (get(fields, "options"), get(fields, "optionsFrom")) {
            return Err(self.error(
                &from.span,
                &format!("{path}.optionsFrom"),
                ManifestValidationReason::CompetingOptions,
            ));
        }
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
            .map(|option| {
                by_option
                    .iter()
                    .find(|(key, _)| *key == option)
                    .map_or_else(|| option.clone(), |(_, text)| (*text).to_owned())
            })
            .collect())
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
        let Some(condition) = value.object() else {
            return Err(self.error(
                &value.span,
                &condition_path,
                ManifestValidationReason::SettingWrongType("object"),
            ));
        };
        for field in condition {
            if !matches!(field.key.as_str(), "key" | "anyOf") {
                return Err(self.error(
                    &field.key_span,
                    &format!("{condition_path}.{}", field.key),
                    ManifestValidationReason::UnknownSettingField(field.key.clone()),
                ));
            }
        }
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
        let cooked = self.distinct_strings(
            any_of,
            &any_of_path,
            ManifestValidationReason::EmptyCondition,
            ManifestValidationReason::DuplicateCondition,
        )?;
        let serialized = serde_json::json!({
            "key": key,
            "anyOf": cooked,
        })
        .to_string();
        Ok((
            Some(serialized),
            Some(ShowReference {
                owner: owner.to_owned(),
                key,
                path: key_path,
                span: key_value.span.clone(),
            }),
        ))
    }

    fn default_text(
        &self,
        value: &SpannedLiteral,
        ty: &str,
        path: &str,
    ) -> Result<String, ManifestValidationError> {
        let mismatch = match (ty, &value.value) {
            ("boolean", LiteralValue::Boolean(value)) => return Ok(value.to_string()),
            ("number", LiteralValue::Number(value)) => return Ok(value.to_string()),
            ("string", LiteralValue::String(value)) => return Ok(value.clone()),
            (
                "string[]",
                LiteralValue::Array(_) | LiteralValue::Object(_) | LiteralValue::EmptyTable,
            ) => {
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
                return Ok(serde_json::json!(strings).to_string());
            }
            (
                "tile",
                LiteralValue::Array(_) | LiteralValue::Object(_) | LiteralValue::EmptyTable,
            ) => {
                let tile = value.object().and_then(parse_tile);
                return match tile {
                    Some(tile) => Ok(tile.to_string()),
                    None => {
                        Err(self.error(&value.span, path, ManifestValidationReason::InvalidTile))
                    }
                };
            }
            ("boolean", _) => "boolean",
            ("number", _) => "number",
            ("string", _) => "string",
            ("string[]", _) => "array of strings",
            _ => "tile object",
        };
        Err(self.error(
            &value.span,
            path,
            ManifestValidationReason::SettingWrongType(mismatch),
        ))
    }
}

struct ShowReference {
    owner: String,
    key: String,
    path: String,
    span: Range<usize>,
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

fn get<'a>(properties: &'a [SpannedProperty], key: &str) -> Option<&'a SpannedLiteral> {
    properties
        .iter()
        .find(|property| property.key == key)
        .map(|property| &property.value)
}

fn validation_error(
    span: &Range<usize>,
    field_path: &str,
    reason: ManifestValidationReason,
) -> ManifestValidationError {
    ManifestValidationError {
        span: span.clone(),
        field_path: field_path.to_owned(),
        reason,
    }
}

fn is_forbidden_display_character(ch: char) -> bool {
    matches!(u32::from(ch),
        0x0000..=0x001f
            | 0x007f..=0x009f
            | 0x2028..=0x2029
            | 0x202a..=0x202e
            | 0x2066..=0x2069
    )
}
