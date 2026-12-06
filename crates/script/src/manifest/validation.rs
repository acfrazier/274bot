//! Syntax-independent projection of literals onto the native manifest model.
use std::collections::HashSet;
use std::ops::Range;

use crate::card::SettingDef;
use crate::manifest::literal::{LiteralValue, SpannedLiteral, SpannedProperty};
use crate::manifest::{DeclaredHostCapabilities, HostCapability, ManifestText, ScriptManifest};

mod capabilities;
mod settings;

pub use capabilities::validate_capabilities;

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
        self.manifest_fields(entries)?.finish(literal, entries)
    }

    /// Reads each top-level manifest entry once, in source order.
    fn manifest_fields(
        &self,
        entries: &[SpannedProperty],
    ) -> Result<ManifestFields, ManifestValidationError> {
        let mut fields = ManifestFields::default();
        for entry in entries {
            let path = format!("manifest.{}", entry.key);
            let value = &entry.value;
            match entry.key.as_str() {
                "apiVersion" => fields.api_version = Some(self.api_version(value, &path)?),
                "name" => fields.texts[0] = Some(self.required_text(value, &path)?),
                "version" => fields.texts[1] = Some(self.required_text(value, &path)?),
                "author" => fields.texts[2] = Some(self.required_text(value, &path)?),
                "description" => fields.texts[3] = Some(self.required_text(value, &path)?),
                "category" => fields.texts[4] = Some(self.required_text(value, &path)?),
                "tags" => fields.tags = Some(self.tags(value, &path)?),
                "settings" => fields.settings = Some(self.settings(value, &path)?),
                "capabilities" => {
                    fields.capabilities = Some(validate_capabilities(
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
        Ok(fields)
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
}

/// The top-level manifest fields as read, before the required ones are checked.
#[derive(Default)]
struct ManifestFields {
    api_version: Option<u32>,
    texts: [Option<String>; 5],
    tags: Option<Vec<String>>,
    settings: Option<Vec<SettingDef>>,
    capabilities: Option<DeclaredHostCapabilities>,
}

impl ManifestFields {
    /// The manifest once every required field is present; otherwise the first
    /// missing one, named by its path.
    fn finish(
        self,
        literal: &SpannedLiteral,
        entries: &[SpannedProperty],
    ) -> Result<ScriptManifest, ManifestValidationError> {
        let [name, version, author, description, category] = self.texts;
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
            self.api_version,
            name,
            version,
            author,
            description,
            category,
            self.tags,
            self.settings,
            self.capabilities,
        )
        else {
            let missing = MANIFEST_FIELDS
                .iter()
                .find(|field| get(entries, field).is_none())
                .copied()
                .unwrap_or("apiVersion");
            return Err(validation_error(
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
