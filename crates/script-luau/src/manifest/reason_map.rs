use std::fmt;

use script::manifest::ManifestValidationReason;

use super::reason::{KeyKind, ManifestReason};
use super::{MAX_DEPTH, SOURCE_LIMIT_BYTES};

impl ManifestReason {
    /// The stable machine-readable code of the reason.
    pub fn code(&self) -> &'static str {
        code_reader(self)
            .or_else(|| code_statement(self))
            .or_else(|| code_number(self))
            .or_else(|| code_field(self))
            .or_else(|| code_capability(self))
            .or_else(|| code_setting(self))
            .or_else(|| code_options(self))
            .or_else(|| code_tail(self))
            .expect("every manifest reason has a stable code")
    }
}

fn code_reader(reason: &ManifestReason) -> Option<&'static str> {
    match reason {
        ManifestReason::FileTooLarge { .. } => Some("luau-manifest-file-too-large"),
        ManifestReason::MissingManifest => Some("luau-manifest-required"),
        ManifestReason::ExpectedTable => Some("luau-manifest-expected-table"),
        ManifestReason::UnterminatedComment => Some("luau-manifest-unterminated-comment"),
        ManifestReason::UnterminatedString => Some("luau-manifest-unterminated-string"),
        ManifestReason::UnexpectedEnd => Some("luau-manifest-unexpected-end"),
        ManifestReason::UnexpectedToken(_) => Some("luau-manifest-unexpected-token"),
        _ => None,
    }
}

fn code_statement(reason: &ManifestReason) -> Option<&'static str> {
    match reason {
        ManifestReason::TrailingExpression => Some("luau-manifest-trailing-expression"),
        ManifestReason::Expression(_) => Some("luau-manifest-nonliteral"),
        ManifestReason::Key(KeyKind::Computed) => Some("luau-manifest-computed-key"),
        ManifestReason::Key(KeyKind::Reserved(_)) => Some("luau-manifest-reserved-key"),
        ManifestReason::Key(KeyKind::Duplicate(_)) => Some("luau-manifest-duplicate-key"),
        ManifestReason::Key(KeyKind::Mixed) => Some("luau-manifest-mixed-table"),
        ManifestReason::TooDeep => Some("luau-manifest-too-deep"),
        _ => None,
    }
}

fn code_number(reason: &ManifestReason) -> Option<&'static str> {
    match reason {
        ManifestReason::MalformedNumber => Some("luau-manifest-number-malformed"),
        ManifestReason::NonFiniteNumber => Some("luau-manifest-number-nonfinite"),
        ManifestReason::UnsupportedEscape(_) => Some("luau-manifest-escape-unsupported"),
        ManifestReason::InvalidUnicodeEscape => Some("luau-manifest-escape-unicode"),
        ManifestReason::UnknownField(_) => Some("manifest-unknown-field"),
        ManifestReason::MissingField(_) => Some("manifest-required-field"),
        ManifestReason::WrongType(_) => Some("manifest-field-type"),
        _ => None,
    }
}

fn code_field(reason: &ManifestReason) -> Option<&'static str> {
    match reason {
        ManifestReason::Empty => Some("manifest-empty-field"),
        ManifestReason::Whitespace => Some("manifest-field-whitespace"),
        ManifestReason::ControlCharacter => Some("manifest-field-control"),
        ManifestReason::DuplicateTag(_) => Some("manifest-duplicate-tag"),
        ManifestReason::MalformedApiVersion => Some("api-version-malformed"),
        ManifestReason::UnsupportedApiVersion(_) => Some("api-version-unsupported"),
        ManifestReason::UnknownCapability(_) => Some("capability-unknown"),
        _ => None,
    }
}

fn code_capability(reason: &ManifestReason) -> Option<&'static str> {
    match reason {
        ManifestReason::UnsupportedCapability(_) => Some("luau-capability-unsupported"),
        ManifestReason::DuplicateCapability(_) => Some("capability-duplicate"),
        ManifestReason::InvalidSettingId => Some("setting-id-invalid"),
        ManifestReason::MissingSettingType => Some("setting-type-missing"),
        ManifestReason::UnknownSettingType(_) => Some("setting-type-unknown"),
        ManifestReason::MissingSettingDefault => Some("setting-default-missing"),
        ManifestReason::UnknownSettingField(_) => Some("setting-unknown-field"),
        _ => None,
    }
}

fn code_setting(reason: &ManifestReason) -> Option<&'static str> {
    match reason {
        ManifestReason::SettingWrongType(_) => Some("setting-field-type"),
        ManifestReason::SettingFieldNotAllowed { .. } => Some("setting-field-not-allowed"),
        ManifestReason::NonFiniteBound => Some("setting-number-nonfinite"),
        ManifestReason::InvertedRange => Some("setting-range-inverted"),
        ManifestReason::DefaultOutsideRange => Some("setting-default-outside-range"),
        ManifestReason::EmptyOptions => Some("setting-options-empty"),
        ManifestReason::DuplicateOption(_) => Some("setting-option-duplicate"),
        _ => None,
    }
}

fn code_options(reason: &ManifestReason) -> Option<&'static str> {
    match reason {
        ManifestReason::DefaultNotOption(_) => Some("setting-default-not-option"),
        ManifestReason::UnknownOptionLabel(_) => Some("setting-option-label-unknown"),
        ManifestReason::UnknownReference(_) => Some("setting-reference-unknown"),
        ManifestReason::InvalidReference => Some("setting-reference-invalid"),
        ManifestReason::EmptyCondition => Some("setting-condition-empty"),
        ManifestReason::DuplicateCondition(_) => Some("setting-condition-duplicate"),
        ManifestReason::UnknownOptionSource(_) => Some("setting-option-source-unknown"),
        _ => None,
    }
}

fn code_tail(reason: &ManifestReason) -> Option<&'static str> {
    match reason {
        ManifestReason::CompetingOptions => Some("setting-options-competing"),
        ManifestReason::InvalidTile => Some("setting-tile-invalid"),
        _ => None,
    }
}

impl fmt::Display for ManifestReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_reader(self, f)
            .or_else(|| fmt_statement(self, f))
            .or_else(|| fmt_number(self, f))
            .or_else(|| fmt_field(self, f))
            .or_else(|| fmt_capability(self, f))
            .or_else(|| fmt_setting(self, f))
            .or_else(|| fmt_options(self, f))
            .or_else(|| fmt_tail(self, f))
            .expect("every manifest reason has a message")
    }
}

fn fmt_reader(reason: &ManifestReason, f: &mut fmt::Formatter<'_>) -> Option<fmt::Result> {
    match reason {
        ManifestReason::FileTooLarge { bytes } => Some(write!(
            f,
            "the file has {bytes} bytes; a Luau script has at most {SOURCE_LIMIT_BYTES}"
        )),
        ManifestReason::MissingManifest => {
            Some(f.write_str("the first statement must be `manifest { ... }`"))
        }
        ManifestReason::ExpectedTable => {
            Some(f.write_str("`manifest` must be followed by one table `{ ... }`"))
        }
        ManifestReason::UnterminatedComment => Some(f.write_str("a block comment has no end")),
        ManifestReason::UnterminatedString => Some(f.write_str("a string has no end on its line")),
        ManifestReason::UnexpectedEnd => {
            Some(f.write_str("the manifest ends before its table closes"))
        }
        ManifestReason::UnexpectedToken(expected) => Some(write!(f, "expected {expected}")),
        _ => None,
    }
}

fn fmt_statement(reason: &ManifestReason, f: &mut fmt::Formatter<'_>) -> Option<fmt::Result> {
    match reason {
        ManifestReason::TrailingExpression => Some(f.write_str("the manifest statement must end at its closing `}`, with only a `;` or a comment before the line break")),
        ManifestReason::Expression(kind) => Some(write!(
            f,
            "a manifest holds literals only, and {} is not a literal",
            kind.text()
        )),
        ManifestReason::Key(KeyKind::Computed) => Some(
            f.write_str("a computed key is not allowed; use a name or a quoted string key"),
        ),
        ManifestReason::Key(KeyKind::Reserved(word)) => {
            Some(write!(f, "`{word}` is a reserved word and cannot be a name key"))
        }
        ManifestReason::Key(KeyKind::Duplicate(key)) => {
            Some(write!(f, "the key `{key}` occurs twice"))
        }
        ManifestReason::Key(KeyKind::Mixed) => Some(
            f.write_str("a table has either `key = value` fields or positional items, not both"),
        ),
        ManifestReason::TooDeep => Some(write!(f, "tables nest deeper than {MAX_DEPTH} levels")),
        _ => None,
    }
}

fn fmt_number(reason: &ManifestReason, f: &mut fmt::Formatter<'_>) -> Option<fmt::Result> {
    match reason {
        ManifestReason::MalformedNumber => Some(f.write_str("expected a decimal number")),
        ManifestReason::NonFiniteNumber => Some(f.write_str("the number is not finite")),
        ManifestReason::UnsupportedEscape(ch) => Some(write!(
            f,
            "the escape `\\{}` is not allowed; use \\n \\r \\t \\\\ \\\" \\' or \\u{{...}}",
            ch.escape_default()
        )),
        ManifestReason::InvalidUnicodeEscape => {
            Some(f.write_str("`\\u{...}` needs one Unicode scalar value in 1 to 8 hex digits"))
        }
        ManifestReason::UnknownField(field) => {
            Some(write!(f, "the manifest has no field `{field}`"))
        }
        ManifestReason::MissingField(field) => {
            Some(write!(f, "the manifest needs the field `{field}`"))
        }
        ManifestReason::WrongType(expected) | ManifestReason::SettingWrongType(expected) => {
            Some(write!(f, "expected {expected}"))
        }
        _ => None,
    }
}

fn fmt_field(reason: &ManifestReason, f: &mut fmt::Formatter<'_>) -> Option<fmt::Result> {
    match reason {
        ManifestReason::Empty => Some(f.write_str("the text is empty")),
        ManifestReason::Whitespace => Some(f.write_str("the text has white space at an end")),
        ManifestReason::ControlCharacter => {
            Some(f.write_str("the text has a control or bidirectional-format character"))
        }
        ManifestReason::DuplicateTag(tag) => Some(write!(f, "the tag `{tag}` occurs twice")),
        ManifestReason::MalformedApiVersion => Some(f.write_str("`apiVersion` must be an integer")),
        ManifestReason::UnsupportedApiVersion(version) => {
            Some(write!(f, "`apiVersion` {version} is not supported; use 2"))
        }
        ManifestReason::UnknownCapability(name) => {
            Some(write!(f, "the capability `{name}` is not known"))
        }
        _ => None,
    }
}

fn fmt_capability(reason: &ManifestReason, f: &mut fmt::Formatter<'_>) -> Option<fmt::Result> {
    match reason {
        ManifestReason::UnsupportedCapability(name) => Some(write!(
            f,
            "the Luau API has no member for the capability `{name}`; use `capabilities = {{}}`"
        )),
        ManifestReason::DuplicateCapability(name) => {
            Some(write!(f, "the capability `{name}` occurs twice"))
        }
        ManifestReason::InvalidSettingId => Some(
            f.write_str("a setting id is non-empty text without outer space or control characters"),
        ),
        ManifestReason::MissingSettingType => Some(f.write_str("the setting needs a `type`")),
        ManifestReason::UnknownSettingType(ty) => Some(write!(
            f,
            "the setting type `{ty}` is not one of boolean, number, string, string[], tile"
        )),
        ManifestReason::MissingSettingDefault => Some(f.write_str("the setting needs a `default`")),
        ManifestReason::UnknownSettingField(field) => {
            Some(write!(f, "a setting has no field `{field}`"))
        }
        _ => None,
    }
}

fn fmt_setting(reason: &ManifestReason, f: &mut fmt::Formatter<'_>) -> Option<fmt::Result> {
    match reason {
        ManifestReason::SettingFieldNotAllowed { field, ty } => Some(write!(
            f,
            "`{field}` is not allowed for a setting of type `{ty}`"
        )),
        ManifestReason::NonFiniteBound => Some(f.write_str("the number is not finite")),
        ManifestReason::InvertedRange => Some(f.write_str("`max` is below `min`")),
        ManifestReason::DefaultOutsideRange => {
            Some(f.write_str("the default is outside `min` and `max`"))
        }
        ManifestReason::EmptyOptions => Some(f.write_str("`options` has no entry")),
        ManifestReason::DuplicateOption(option) => {
            Some(write!(f, "the option `{option}` occurs twice"))
        }
        ManifestReason::DefaultNotOption(value) => {
            Some(write!(f, "the default `{value}` is not one of `options`"))
        }
        _ => None,
    }
}

fn fmt_options(reason: &ManifestReason, f: &mut fmt::Formatter<'_>) -> Option<fmt::Result> {
    match reason {
        ManifestReason::UnknownOptionLabel(option) => Some(write!(
            f,
            "`optionLabels` names `{option}`, which is not an option"
        )),
        ManifestReason::UnknownReference(key) => {
            Some(write!(f, "`showIf` names the unknown setting `{key}`"))
        }
        ManifestReason::InvalidReference => {
            Some(f.write_str("`showIf.key` must name another setting of type string or string[]"))
        }
        ManifestReason::EmptyCondition => Some(f.write_str("`showIf.anyOf` has no entry")),
        ManifestReason::DuplicateCondition(value) => {
            Some(write!(f, "the `showIf.anyOf` value `{value}` occurs twice"))
        }
        ManifestReason::UnknownOptionSource(source) => Some(write!(
            f,
            "`optionsFrom` `{source}` is not one of loadouts, named-banks"
        )),
        ManifestReason::CompetingOptions => {
            Some(f.write_str("`options` and `optionsFrom` exclude each other"))
        }
        _ => None,
    }
}

fn fmt_tail(reason: &ManifestReason, f: &mut fmt::Formatter<'_>) -> Option<fmt::Result> {
    match reason {
        ManifestReason::InvalidTile => {
            Some(f.write_str("a tile is `{ x, z, level }` of integers, level 0 to 3"))
        }
        _ => None,
    }
}

impl From<ManifestValidationReason> for ManifestReason {
    fn from(reason: ManifestValidationReason) -> Self {
        match reason {
            reason @ (ManifestValidationReason::UnknownField(_)
            | ManifestValidationReason::MissingField(_)
            | ManifestValidationReason::WrongType(_)
            | ManifestValidationReason::Empty
            | ManifestValidationReason::Whitespace
            | ManifestValidationReason::ControlCharacter
            | ManifestValidationReason::DuplicateTag(_)) => from_reader(reason),
            reason @ (ManifestValidationReason::MalformedApiVersion
            | ManifestValidationReason::UnsupportedApiVersion(_)
            | ManifestValidationReason::UnknownCapability(_)
            | ManifestValidationReason::UnsupportedCapability(_)
            | ManifestValidationReason::DuplicateCapability(_)
            | ManifestValidationReason::InvalidSettingId
            | ManifestValidationReason::MissingSettingType) => from_api(reason),
            reason @ (ManifestValidationReason::UnknownSettingType(_)
            | ManifestValidationReason::MissingSettingDefault
            | ManifestValidationReason::UnknownSettingField(_)
            | ManifestValidationReason::SettingWrongType(_)
            | ManifestValidationReason::SettingFieldNotAllowed { .. }
            | ManifestValidationReason::NonFiniteBound
            | ManifestValidationReason::InvertedRange) => from_setting(reason),
            reason @ (ManifestValidationReason::DefaultOutsideRange
            | ManifestValidationReason::EmptyOptions
            | ManifestValidationReason::DuplicateOption(_)
            | ManifestValidationReason::DefaultNotOption(_)
            | ManifestValidationReason::UnknownOptionLabel(_)
            | ManifestValidationReason::UnknownReference(_)
            | ManifestValidationReason::InvalidReference) => from_options(reason),
            reason => from_tail(reason),
        }
    }
}

fn from_reader(reason: ManifestValidationReason) -> ManifestReason {
    match reason {
        ManifestValidationReason::UnknownField(value) => ManifestReason::UnknownField(value),
        ManifestValidationReason::MissingField(value) => ManifestReason::MissingField(value),
        ManifestValidationReason::WrongType(value) => ManifestReason::WrongType(value),
        ManifestValidationReason::Empty => ManifestReason::Empty,
        ManifestValidationReason::Whitespace => ManifestReason::Whitespace,
        ManifestValidationReason::ControlCharacter => ManifestReason::ControlCharacter,
        ManifestValidationReason::DuplicateTag(value) => ManifestReason::DuplicateTag(value),
        _ => unreachable!("the dispatch routes only reader reasons here"),
    }
}

fn from_api(reason: ManifestValidationReason) -> ManifestReason {
    match reason {
        ManifestValidationReason::MalformedApiVersion => ManifestReason::MalformedApiVersion,
        ManifestValidationReason::UnsupportedApiVersion(value) => {
            ManifestReason::UnsupportedApiVersion(value)
        }
        ManifestValidationReason::UnknownCapability(value) => {
            ManifestReason::UnknownCapability(value)
        }
        ManifestValidationReason::UnsupportedCapability(value) => {
            ManifestReason::UnsupportedCapability(value)
        }
        ManifestValidationReason::DuplicateCapability(value) => {
            ManifestReason::DuplicateCapability(value)
        }
        ManifestValidationReason::InvalidSettingId => ManifestReason::InvalidSettingId,
        ManifestValidationReason::MissingSettingType => ManifestReason::MissingSettingType,
        _ => unreachable!("the dispatch routes only api reasons here"),
    }
}

fn from_setting(reason: ManifestValidationReason) -> ManifestReason {
    match reason {
        ManifestValidationReason::UnknownSettingType(value) => {
            ManifestReason::UnknownSettingType(value)
        }
        ManifestValidationReason::MissingSettingDefault => ManifestReason::MissingSettingDefault,
        ManifestValidationReason::UnknownSettingField(value) => {
            ManifestReason::UnknownSettingField(value)
        }
        ManifestValidationReason::SettingWrongType(value) => {
            ManifestReason::SettingWrongType(value)
        }
        ManifestValidationReason::SettingFieldNotAllowed { field, ty } => {
            ManifestReason::SettingFieldNotAllowed { field, ty }
        }
        ManifestValidationReason::NonFiniteBound => ManifestReason::NonFiniteBound,
        ManifestValidationReason::InvertedRange => ManifestReason::InvertedRange,
        _ => unreachable!("the dispatch routes only setting reasons here"),
    }
}

fn from_options(reason: ManifestValidationReason) -> ManifestReason {
    match reason {
        ManifestValidationReason::DefaultOutsideRange => ManifestReason::DefaultOutsideRange,
        ManifestValidationReason::EmptyOptions => ManifestReason::EmptyOptions,
        ManifestValidationReason::DuplicateOption(value) => ManifestReason::DuplicateOption(value),
        ManifestValidationReason::DefaultNotOption(value) => {
            ManifestReason::DefaultNotOption(value)
        }
        ManifestValidationReason::UnknownOptionLabel(value) => {
            ManifestReason::UnknownOptionLabel(value)
        }
        ManifestValidationReason::UnknownReference(value) => {
            ManifestReason::UnknownReference(value)
        }
        ManifestValidationReason::InvalidReference => ManifestReason::InvalidReference,
        _ => unreachable!("the dispatch routes only option reasons here"),
    }
}

fn from_tail(reason: ManifestValidationReason) -> ManifestReason {
    match reason {
        ManifestValidationReason::EmptyCondition => ManifestReason::EmptyCondition,
        ManifestValidationReason::DuplicateCondition(value) => {
            ManifestReason::DuplicateCondition(value)
        }
        ManifestValidationReason::UnknownOptionSource(value) => {
            ManifestReason::UnknownOptionSource(value)
        }
        ManifestValidationReason::CompetingOptions => ManifestReason::CompetingOptions,
        ManifestValidationReason::InvalidTile => ManifestReason::InvalidTile,
        _ => unreachable!("the dispatch routes only tail reasons here"),
    }
}
