//! The static manifest reader of a Luau script (ADR 0023 item 18).
//!
//! Luau syntax and source erasure stay in this frontend. Parsed literals are
//! projected by `script::manifest`, which owns the shared schema validation
//! and `SettingDef` construction. This reader starts no VM and runs no script
//! code: every refusal is typed and retains a source position.

use std::fmt;
use std::ops::Range;

#[cfg(feature = "scenario-luau")]
use std::sync::Arc;

use script::manifest::literal::{LiteralValue, SpannedLiteral, SpannedProperty};
use script::manifest::{
    project_manifest, ManifestValidationOptions, ManifestValidationReason, ScriptManifest,
};
#[cfg(feature = "scenario-luau")]
use script::surface::extension::ExtensionValue;

/// The largest `.luau` file of the product, in bytes (ADR 0023 item 18).
pub const SOURCE_LIMIT_BYTES: usize = 256 * 1024;

/// The deepest table nesting that the reader accepts. A valid manifest nests
/// five levels (`settings`, one setting, `showIf`, `anyOf`); the cap keeps the
/// recursion of the reader bounded on hostile input.
const MAX_DEPTH: usize = 16;

const BOM: &str = "\u{feff}";

/// Words that Luau reserves; none is a table key.
const RESERVED_WORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local",
    "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

/// The kind of expression that the closed grammar refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpressionKind {
    /// A name used as a value.
    Identifier,
    /// A call, a method call, or a call with a string or table argument.
    Call,
    /// A `function` expression.
    Function,
    /// The value `nil`.
    Nil,
    /// An operator, a length, a concatenation or an index.
    Operator,
    /// A backtick string.
    InterpolatedString,
    /// A long-bracket string.
    LongString,
    /// A hexadecimal or binary number.
    NonDecimalNumber,
}

impl ExpressionKind {
    fn text(self) -> &'static str {
        match self {
            Self::Identifier => "an identifier",
            Self::Call => "a call",
            Self::Function => "a function",
            Self::Nil => "nil",
            Self::Operator => "an operator",
            Self::InterpolatedString => "an interpolated string",
            Self::LongString => "a long-bracket string",
            Self::NonDecimalNumber => "a hexadecimal or binary number",
        }
    }
}

/// The key form that the closed grammar refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyKind {
    /// `[expression] = value` where the expression is not a quoted string.
    Computed,
    /// A reserved word of Luau used as a name key.
    Reserved(String),
    /// The same key twice in one table.
    Duplicate(String),
    /// A table with both `key = value` fields and positional items.
    Mixed,
}

/// The typed reason of a refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestReason {
    /// The file is larger than [`SOURCE_LIMIT_BYTES`].
    FileTooLarge { bytes: usize },
    /// The first statement of the file is not `manifest`.
    MissingManifest,
    /// `manifest` is not followed by one table constructor.
    ExpectedTable,
    /// A block comment has no end.
    UnterminatedComment,
    /// A string has no end on its line.
    UnterminatedString,
    /// A table or the file ends before the manifest statement does.
    UnexpectedEnd,
    /// A token that the grammar does not allow here. The text says what it expects.
    UnexpectedToken(&'static str),
    /// Code follows the table in the same statement.
    TrailingExpression,
    /// An expression that is not a literal.
    Expression(ExpressionKind),
    /// A key form that the grammar refuses.
    Key(KeyKind),
    /// Tables nest deeper than the reader accepts.
    TooDeep,
    /// A number that is not a decimal literal.
    MalformedNumber,
    /// A number whose value is not finite.
    NonFiniteNumber,
    /// An escape that the grammar does not list.
    UnsupportedEscape(char),
    /// A `\u{...}` escape that is not one Unicode scalar value.
    InvalidUnicodeEscape,
    /// A field of the manifest that the model does not have.
    UnknownField(String),
    /// A field of the manifest that is absent.
    MissingField(&'static str),
    /// A value of the wrong type. The text names the expected type.
    WrongType(&'static str),
    /// An empty text.
    Empty,
    /// A text with a space, tab or line break at either end.
    Whitespace,
    /// A text with a control or bidirectional-format character.
    ControlCharacter,
    /// A tag that occurs twice.
    DuplicateTag(String),
    /// `apiVersion` is not an integer in the range of `u32`.
    MalformedApiVersion,
    /// `apiVersion` is an integer other than 2.
    UnsupportedApiVersion(u32),
    /// A capability that the neutral model does not have.
    UnknownCapability(String),
    /// A capability of the model that no Luau API member uses.
    UnsupportedCapability(String),
    /// A capability occurs more than once.
    DuplicateCapability(String),
    /// A setting id that is empty, has outer space, or has a control character.
    InvalidSettingId,
    /// A setting with no `type`.
    MissingSettingType,
    /// A setting `type` outside the closed list.
    UnknownSettingType(String),
    /// A setting with no `default`.
    MissingSettingDefault,
    /// A field that a setting does not have.
    UnknownSettingField(String),
    /// A setting value of the wrong type. The text names the expected type.
    SettingWrongType(&'static str),
    /// A field that the setting type does not allow: the field and the type.
    SettingFieldNotAllowed { field: String, ty: String },
    /// A numeric bound that is not finite.
    NonFiniteBound,
    /// `min` is above `max`.
    InvertedRange,
    /// A numeric default outside `min` and `max`.
    DefaultOutsideRange,
    /// An `options` list with no entry.
    EmptyOptions,
    /// An option that occurs twice.
    DuplicateOption(String),
    /// A default that is not in `options`.
    DefaultNotOption(String),
    /// An `optionLabels` key that is not in `options`.
    UnknownOptionLabel(String),
    /// A `showIf` key that names no setting.
    UnknownReference(String),
    /// A `showIf` key that names its own setting or a setting that is no string.
    InvalidReference,
    /// A `showIf.anyOf` list with no entry.
    EmptyCondition,
    /// A `showIf.anyOf` value that occurs twice.
    DuplicateCondition(String),
    /// An `optionsFrom` outside the closed list.
    UnknownOptionSource(String),
    /// `options` and `optionsFrom` together.
    CompetingOptions,
    /// A tile default that is not `{ x, z, level }` of integers.
    InvalidTile,
}

impl ManifestReason {
    /// The stable machine-readable code of the reason.
    pub fn code(&self) -> &'static str {
        match self {
            Self::FileTooLarge { .. } => "luau-manifest-file-too-large",
            Self::MissingManifest => "luau-manifest-required",
            Self::ExpectedTable => "luau-manifest-expected-table",
            Self::UnterminatedComment => "luau-manifest-unterminated-comment",
            Self::UnterminatedString => "luau-manifest-unterminated-string",
            Self::UnexpectedEnd => "luau-manifest-unexpected-end",
            Self::UnexpectedToken(_) => "luau-manifest-unexpected-token",
            Self::TrailingExpression => "luau-manifest-trailing-expression",
            Self::Expression(_) => "luau-manifest-nonliteral",
            Self::Key(KeyKind::Computed) => "luau-manifest-computed-key",
            Self::Key(KeyKind::Reserved(_)) => "luau-manifest-reserved-key",
            Self::Key(KeyKind::Duplicate(_)) => "luau-manifest-duplicate-key",
            Self::Key(KeyKind::Mixed) => "luau-manifest-mixed-table",
            Self::TooDeep => "luau-manifest-too-deep",
            Self::MalformedNumber => "luau-manifest-number-malformed",
            Self::NonFiniteNumber => "luau-manifest-number-nonfinite",
            Self::UnsupportedEscape(_) => "luau-manifest-escape-unsupported",
            Self::InvalidUnicodeEscape => "luau-manifest-escape-unicode",
            Self::UnknownField(_) => "manifest-unknown-field",
            Self::MissingField(_) => "manifest-required-field",
            Self::WrongType(_) => "manifest-field-type",
            Self::Empty => "manifest-empty-field",
            Self::Whitespace => "manifest-field-whitespace",
            Self::ControlCharacter => "manifest-field-control",
            Self::DuplicateTag(_) => "manifest-duplicate-tag",
            Self::MalformedApiVersion => "api-version-malformed",
            Self::UnsupportedApiVersion(_) => "api-version-unsupported",
            Self::UnknownCapability(_) => "capability-unknown",
            Self::UnsupportedCapability(_) => "luau-capability-unsupported",
            Self::DuplicateCapability(_) => "capability-duplicate",
            Self::InvalidSettingId => "setting-id-invalid",
            Self::MissingSettingType => "setting-type-missing",
            Self::UnknownSettingType(_) => "setting-type-unknown",
            Self::MissingSettingDefault => "setting-default-missing",
            Self::UnknownSettingField(_) => "setting-unknown-field",
            Self::SettingWrongType(_) => "setting-field-type",
            Self::SettingFieldNotAllowed { .. } => "setting-field-not-allowed",
            Self::NonFiniteBound => "setting-number-nonfinite",
            Self::InvertedRange => "setting-range-inverted",
            Self::DefaultOutsideRange => "setting-default-outside-range",
            Self::EmptyOptions => "setting-options-empty",
            Self::DuplicateOption(_) => "setting-option-duplicate",
            Self::DefaultNotOption(_) => "setting-default-not-option",
            Self::UnknownOptionLabel(_) => "setting-option-label-unknown",
            Self::UnknownReference(_) => "setting-reference-unknown",
            Self::InvalidReference => "setting-reference-invalid",
            Self::EmptyCondition => "setting-condition-empty",
            Self::DuplicateCondition(_) => "setting-condition-duplicate",
            Self::UnknownOptionSource(_) => "setting-option-source-unknown",
            Self::CompetingOptions => "setting-options-competing",
            Self::InvalidTile => "setting-tile-invalid",
        }
    }
}

impl fmt::Display for ManifestReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FileTooLarge { bytes } => write!(
                f,
                "the file has {bytes} bytes; a Luau script has at most {SOURCE_LIMIT_BYTES}"
            ),
            Self::MissingManifest => f.write_str("the first statement must be `manifest { ... }`"),
            Self::ExpectedTable => {
                f.write_str("`manifest` must be followed by one table `{ ... }`")
            }
            Self::UnterminatedComment => f.write_str("a block comment has no end"),
            Self::UnterminatedString => f.write_str("a string has no end on its line"),
            Self::UnexpectedEnd => f.write_str("the manifest ends before its table closes"),
            Self::UnexpectedToken(expected) => write!(f, "expected {expected}"),
            Self::TrailingExpression => {
                f.write_str("the manifest statement must end at its closing `}`, with only a `;` or a comment before the line break")
            }
            Self::Expression(kind) => write!(
                f,
                "a manifest holds literals only, and {} is not a literal",
                kind.text()
            ),
            Self::Key(KeyKind::Computed) => {
                f.write_str("a computed key is not allowed; use a name or a quoted string key")
            }
            Self::Key(KeyKind::Reserved(word)) => {
                write!(f, "`{word}` is a reserved word and cannot be a name key")
            }
            Self::Key(KeyKind::Duplicate(key)) => write!(f, "the key `{key}` occurs twice"),
            Self::Key(KeyKind::Mixed) => {
                f.write_str("a table has either `key = value` fields or positional items, not both")
            }
            Self::TooDeep => write!(f, "tables nest deeper than {MAX_DEPTH} levels"),
            Self::MalformedNumber => f.write_str("expected a decimal number"),
            Self::NonFiniteNumber => f.write_str("the number is not finite"),
            Self::UnsupportedEscape(ch) => write!(
                f,
                "the escape `\\{}` is not allowed; use \\n \\r \\t \\\\ \\\" \\' or \\u{{...}}",
                ch.escape_default()
            ),
            Self::InvalidUnicodeEscape => {
                f.write_str("`\\u{...}` needs one Unicode scalar value in 1 to 8 hex digits")
            }
            Self::UnknownField(field) => write!(f, "the manifest has no field `{field}`"),
            Self::MissingField(field) => write!(f, "the manifest needs the field `{field}`"),
            Self::WrongType(expected) | Self::SettingWrongType(expected) => {
                write!(f, "expected {expected}")
            }
            Self::Empty => f.write_str("the text is empty"),
            Self::Whitespace => f.write_str("the text has white space at an end"),
            Self::ControlCharacter => {
                f.write_str("the text has a control or bidirectional-format character")
            }
            Self::DuplicateTag(tag) => write!(f, "the tag `{tag}` occurs twice"),
            Self::MalformedApiVersion => f.write_str("`apiVersion` must be an integer"),
            Self::UnsupportedApiVersion(version) => {
                write!(f, "`apiVersion` {version} is not supported; use 2")
            }
            Self::UnknownCapability(name) => write!(f, "the capability `{name}` is not known"),
            Self::UnsupportedCapability(name) => write!(
                f,
                "the Luau API has no member for the capability `{name}`; use `capabilities = {{}}`"
            ),
            Self::DuplicateCapability(name) => {
                write!(f, "the capability `{name}` occurs twice")
            }
            Self::InvalidSettingId => f.write_str(
                "a setting id is non-empty text without outer space or control characters",
            ),
            Self::MissingSettingType => f.write_str("the setting needs a `type`"),
            Self::UnknownSettingType(ty) => write!(
                f,
                "the setting type `{ty}` is not one of boolean, number, string, string[], tile"
            ),
            Self::MissingSettingDefault => f.write_str("the setting needs a `default`"),
            Self::UnknownSettingField(field) => write!(f, "a setting has no field `{field}`"),
            Self::SettingFieldNotAllowed { field, ty } => {
                write!(f, "`{field}` is not allowed for a setting of type `{ty}`")
            }
            Self::NonFiniteBound => f.write_str("the number is not finite"),
            Self::InvertedRange => f.write_str("`max` is below `min`"),
            Self::DefaultOutsideRange => f.write_str("the default is outside `min` and `max`"),
            Self::EmptyOptions => f.write_str("`options` has no entry"),
            Self::DuplicateOption(option) => write!(f, "the option `{option}` occurs twice"),
            Self::DefaultNotOption(value) => {
                write!(f, "the default `{value}` is not one of `options`")
            }
            Self::UnknownOptionLabel(option) => {
                write!(f, "`optionLabels` names `{option}`, which is not an option")
            }
            Self::UnknownReference(key) => write!(f, "`showIf` names the unknown setting `{key}`"),
            Self::InvalidReference => {
                f.write_str("`showIf.key` must name another setting of type string or string[]")
            }
            Self::EmptyCondition => f.write_str("`showIf.anyOf` has no entry"),
            Self::DuplicateCondition(value) => {
                write!(f, "the `showIf.anyOf` value `{value}` occurs twice")
            }
            Self::UnknownOptionSource(source) => write!(
                f,
                "`optionsFrom` `{source}` is not one of loadouts, named-banks"
            ),
            Self::CompetingOptions => f.write_str("`options` and `optionsFrom` exclude each other"),
            Self::InvalidTile => {
                f.write_str("a tile is `{ x, z, level }` of integers, level 0 to 3")
            }
        }
    }
}

/// A refusal of the manifest reader, with the position of the cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError {
    /// Zero-based byte range in the original source, with its byte-order mark.
    pub span: Range<usize>,
    /// The dotted path of the field, as `manifest.settings.mode.default`.
    pub field_path: String,
    /// The typed reason.
    pub reason: ManifestReason,
    line: usize,
    column: usize,
}

impl ManifestError {
    fn new(
        source: &str,
        span: Range<usize>,
        field_path: impl Into<String>,
        reason: ManifestReason,
    ) -> Self {
        let (line, column) = line_column(source, span.start);
        Self {
            span,
            field_path: field_path.into(),
            reason,
            line,
            column,
        }
    }

    /// The stable machine-readable code of the reason.
    pub fn code(&self) -> &'static str {
        self.reason.code()
    }

    /// The one-based line of the cause.
    pub fn line(&self) -> usize {
        self.line
    }

    /// The one-based column of the cause, in characters.
    pub fn column(&self) -> usize {
        self.column
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {} ({} at line {}, column {})",
            self.code(),
            self.reason,
            self.field_path,
            self.line,
            self.column
        )
    }
}

impl std::error::Error for ManifestError {}

/// Counts a line at each `\n`, as the Luau lexer does: `\r\n` is one break and
/// a lone `\r` is none.
fn line_column(source: &str, byte: usize) -> (usize, usize) {
    let mut line = 1;
    let mut column = 1;
    for (index, ch) in source.char_indices() {
        if index >= byte {
            break;
        }
        if ch == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    (line, column)
}

/// The neutral manifest of a Luau file and the place of its statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LuauManifest {
    manifest: ScriptManifest,
    statement: Range<usize>,
}

impl LuauManifest {
    /// The validated, language-neutral manifest.
    pub fn manifest(&self) -> &ScriptManifest {
        &self.manifest
    }

    /// Takes the neutral manifest.
    pub fn into_manifest(self) -> ScriptManifest {
        self.manifest
    }

    /// The byte range of the `manifest { ... }` statement in the source,
    /// with its optional closing `;`.
    pub fn statement(&self) -> Range<usize> {
        self.statement.clone()
    }

    /// The body that the run compiles: `source` with the statement and a
    /// leading byte-order mark replaced by spaces. Every line break stays, so
    /// a line number of the VM is a line number of the file. `source` must be
    /// the text that this manifest was read from.
    pub fn erased_source(&self, source: &str) -> String {
        erase(source, &self.statement)
    }
}

/// Reads the manifest of one `.luau` file without a VM.
pub fn read_manifest(source: &str) -> Result<LuauManifest, ManifestError> {
    match read_leading(source)? {
        Some(read) => Ok(read),
        None => Err(ManifestError::new(
            source,
            leading_trivia_end(source),
            "manifest",
            ManifestReason::MissingManifest,
        )),
    }
}

/// The body that the run compiles. `Ok(None)` when the first statement is not
/// `manifest`: the run then compiles the file as it is. A leading `manifest`
/// that the reader refuses is an error, so a broken manifest never reaches the
/// compiler.
pub(crate) fn erase_manifest(source: &str) -> Result<Option<String>, ManifestError> {
    Ok(read_leading(source)?.map(|read| read.erased_source(source)))
}

#[cfg(feature = "scenario-luau")]
/// The maximum source size accepted by the scenario header reader.
pub const SCENARIO_SOURCE_LIMIT_BYTES: usize = 1024 * 1024;

/// VM-ready body created only by the bounded scenario-header reader.
#[cfg(feature = "scenario-luau")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioBody(Arc<str>);

#[cfg(feature = "scenario-luau")]
impl ScenarioBody {
    /// Read the header-erased source without exposing a constructor.
    pub fn erased_text(&self) -> &str {
        &self.0
    }

    pub(crate) fn as_arc(&self) -> &Arc<str> {
        &self.0
    }
}

#[cfg(feature = "scenario-luau")]
/// A retained source, its VM-ready header-erased body, and its plain header.
#[derive(Debug, Clone, PartialEq)]
pub struct ScenarioSource {
    /// The exact UTF-8 bytes supplied to the bounded reader.
    pub source: Arc<str>,
    /// The same source with the first header replaced by spaces.
    pub erased: ScenarioBody,
    /// The header as bounded plain values, with no VM objects.
    pub header: ExtensionValue,
}

#[cfg(feature = "scenario-luau")]
/// The reason a leading `scenario_header` could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScenarioHeaderErrorKind {
    /// The first statement is not `scenario_header { ... }`.
    MissingHeader,
    /// The source exceeds the one-megabyte file bound.
    FileTooLarge {
        /// The observed source size.
        bytes: usize,
    },
    /// The first statement is not a closed literal header.
    InvalidLiteral(ManifestReason),
}

#[cfg(feature = "scenario-luau")]
/// A static scenario-header refusal with its source position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioHeaderError {
    /// Zero-based byte range in the original source.
    pub span: Range<usize>,
    /// The stable failure category.
    pub kind: ScenarioHeaderErrorKind,
    line: usize,
    column: usize,
}

#[cfg(feature = "scenario-luau")]
impl ScenarioHeaderError {
    fn new(source: &str, span: Range<usize>, kind: ScenarioHeaderErrorKind) -> Self {
        let (line, column) = line_column(source, span.start);
        Self {
            span,
            kind,
            line,
            column,
        }
    }

    /// The stable machine-readable error code.
    pub fn code(&self) -> &'static str {
        match &self.kind {
            ScenarioHeaderErrorKind::MissingHeader => "luau-scenario-header-required",
            ScenarioHeaderErrorKind::FileTooLarge { .. } => "luau-scenario-header-file-too-large",
            ScenarioHeaderErrorKind::InvalidLiteral(_) => "luau-scenario-header-invalid",
        }
    }

    /// The one-based line of the cause.
    pub fn line(&self) -> usize {
        self.line
    }

    /// The one-based column of the cause, in characters.
    pub fn column(&self) -> usize {
        self.column
    }
}

#[cfg(feature = "scenario-luau")]
impl fmt::Display for ScenarioHeaderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            ScenarioHeaderErrorKind::MissingHeader => write!(
                formatter,
                "{}: first statement must be `scenario_header {{ ... }}` (line {}, column {})",
                self.code(),
                self.line,
                self.column
            ),
            ScenarioHeaderErrorKind::FileTooLarge { bytes } => write!(
                formatter,
                "{}: source has {bytes} bytes; limit is {SCENARIO_SOURCE_LIMIT_BYTES} (line {}, column {})",
                self.code(),
                self.line,
                self.column
            ),
            ScenarioHeaderErrorKind::InvalidLiteral(reason) => write!(
                formatter,
                "{}: {reason} (line {}, column {})",
                self.code(),
                self.line,
                self.column
            ),
        }
    }
}

#[cfg(feature = "scenario-luau")]
impl std::error::Error for ScenarioHeaderError {}

#[cfg(feature = "scenario-luau")]
/// Reads a required leading scenario header without starting a VM.
pub fn read_scenario_header(source: &str) -> Result<ExtensionValue, ScenarioHeaderError> {
    read_leading_scenario_header(source).map(|(header, _)| header)
}

#[cfg(feature = "scenario-luau")]
/// Retains one source read and prepares its erased VM body and plain header.
pub fn scenario_source(source: Arc<str>) -> Result<ScenarioSource, ScenarioHeaderError> {
    let (header, statement) = read_leading_scenario_header(&source)?;
    let erased = Arc::<str>::from(erase(&source, &statement));
    Ok(ScenarioSource {
        source,
        erased: ScenarioBody(erased),
        header,
    })
}

/// Identifies a header at the first non-comment token, including a malformed one.
pub(crate) fn begins_scenario_header(source: &str) -> bool {
    let mut parser = Parser::new(source);
    parser.trivia().is_ok() && parser.identifier() == Some("scenario_header")
}

#[cfg(feature = "scenario-luau")]
fn read_leading_scenario_header(
    source: &str,
) -> Result<(ExtensionValue, Range<usize>), ScenarioHeaderError> {
    if source.len() > SCENARIO_SOURCE_LIMIT_BYTES {
        return Err(ScenarioHeaderError::new(
            source,
            0..0,
            ScenarioHeaderErrorKind::FileTooLarge {
                bytes: source.len(),
            },
        ));
    }
    let mut parser = Parser::new(source);
    parser
        .trivia()
        .map_err(|error| scenario_literal_error(source, error))?;
    let start = parser.pos;
    if parser.identifier() != Some("scenario_header") {
        return Err(ScenarioHeaderError::new(
            source,
            start..start,
            ScenarioHeaderErrorKind::MissingHeader,
        ));
    }
    parser
        .trivia()
        .map_err(|error| scenario_literal_error(source, error))?;
    if parser.peek() != Some(b'{') {
        return Err(ScenarioHeaderError::new(
            source,
            parser.pos..parser.pos,
            ScenarioHeaderErrorKind::InvalidLiteral(ManifestReason::ExpectedTable),
        ));
    }
    let table = parser
        .table(1)
        .map_err(|error| scenario_literal_error(source, error))?;
    let end = parser
        .statement_end()
        .map_err(|error| scenario_literal_error(source, error))?;
    Ok((extension_value(source, table), start..end))
}

#[cfg(feature = "scenario-luau")]
fn scenario_literal_error(source: &str, error: ManifestError) -> ScenarioHeaderError {
    ScenarioHeaderError::new(
        source,
        error.span,
        ScenarioHeaderErrorKind::InvalidLiteral(error.reason),
    )
}

#[cfg(feature = "scenario-luau")]
fn extension_value(source: &str, spanned: SpannedLiteral) -> ExtensionValue {
    let span = spanned.span;
    match spanned.value {
        LiteralValue::String(value) => ExtensionValue::String(value),
        LiteralValue::Number(value) => {
            let token = &source[span];
            if !token.contains(['.', 'e', 'E']) {
                if let Ok(integer) = token.parse::<i64>() {
                    return ExtensionValue::Integer(integer);
                }
            }
            ExtensionValue::Number(value)
        }
        LiteralValue::Boolean(value) => ExtensionValue::Boolean(value),
        LiteralValue::Array(items) => ExtensionValue::List(
            items
                .into_iter()
                .map(|item| extension_value(source, item))
                .collect(),
        ),
        LiteralValue::Object(properties) => ExtensionValue::Named(
            properties
                .into_iter()
                .map(|property| (property.key, extension_value(source, property.value)))
                .collect(),
        ),
        LiteralValue::EmptyTable => ExtensionValue::Named(Vec::new()),
        LiteralValue::Null => unreachable!("the Luau literal parser rejects nil"),
    }
}

fn leading_trivia_end(source: &str) -> Range<usize> {
    let mut parser = Parser::new(source);
    // A refused comment leaves the cursor at the comment: that is the place to name.
    let _ = parser.trivia();
    let at = parser.pos.min(source.len());
    at..at
}

fn read_leading(source: &str) -> Result<Option<LuauManifest>, ManifestError> {
    if source.len() > SOURCE_LIMIT_BYTES {
        return Err(ManifestError::new(
            source,
            0..0,
            "manifest",
            ManifestReason::FileTooLarge {
                bytes: source.len(),
            },
        ));
    }
    let mut parser = Parser::new(source);
    parser.trivia()?;
    let start = parser.pos;
    if parser.identifier() != Some("manifest") {
        return Ok(None);
    }
    parser.trivia()?;
    if parser.peek() != Some(b'{') {
        return Err(parser.error(
            parser.pos..parser.pos,
            "manifest",
            ManifestReason::ExpectedTable,
        ));
    }
    let table = parser.table(1)?;
    let end = parser.statement_end()?;
    let manifest = project_manifest(&table, ManifestValidationOptions::LUAU).map_err(|error| {
        ManifestError::new(source, error.span, error.field_path, error.reason.into())
    })?;
    Ok(Some(LuauManifest {
        manifest,
        statement: start..end,
    }))
}

fn erase(source: &str, statement: &Range<usize>) -> String {
    let mut out = String::with_capacity(source.len());
    let (bom, rest) = match source.strip_prefix(BOM) {
        Some(rest) => {
            out.push_str(&" ".repeat(BOM.len()));
            (BOM.len(), rest)
        }
        None => (0, source),
    };
    let before = statement.start - bom;
    let inside = statement.end - bom;
    out.push_str(&rest[..before]);
    for ch in rest[before..inside].chars() {
        if matches!(ch, '\n' | '\r') {
            out.push(ch);
        } else {
            for _ in 0..ch.len_utf8() {
                out.push(' ');
            }
        }
    }
    out.push_str(&rest[inside..]);
    out
}

// ---------------------------------------------------------------------------
// The parser

struct Parser<'a> {
    source: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

type Parsed<T> = Result<T, ManifestError>;

fn is_identifier_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            bytes: source.as_bytes(),
            pos: if source.starts_with(BOM) {
                BOM.len()
            } else {
                0
            },
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn error(&self, span: Range<usize>, field_path: &str, reason: ManifestReason) -> ManifestError {
        ManifestError::new(self.source, span, field_path, reason)
    }

    fn fail<T>(&self, span: Range<usize>, reason: ManifestReason) -> Parsed<T> {
        Err(self.error(span, "manifest", reason))
    }

    /// Skips white space and comments. A directive such as `--!strict` is a comment.
    fn trivia(&mut self) -> Parsed<()> {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c) => self.pos += 1,
                Some(b'-') if self.peek_at(1) == Some(b'-') => {
                    let start = self.pos;
                    self.pos += 2;
                    if let Some(level) = self.long_bracket_level() {
                        self.skip_long_bracket(start, level)?;
                    } else {
                        while !matches!(self.peek(), None | Some(b'\n')) {
                            self.pos += 1;
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    /// At `[` with `=`s and a second `[`: the level of the bracket, and the
    /// cursor stays on the first `[`.
    fn long_bracket_level(&self) -> Option<usize> {
        if self.peek() != Some(b'[') {
            return None;
        }
        let mut level = 0;
        while self.peek_at(1 + level) == Some(b'=') {
            level += 1;
        }
        (self.peek_at(1 + level) == Some(b'[')).then_some(level)
    }

    fn skip_long_bracket(&mut self, start: usize, level: usize) -> Parsed<()> {
        let close = {
            let mut close = String::with_capacity(level + 2);
            close.push(']');
            close.push_str(&"=".repeat(level));
            close.push(']');
            close
        };
        let body = self.pos + level + 2;
        match self.source[body..].find(&close) {
            Some(offset) => {
                self.pos = body + offset + close.len();
                Ok(())
            }
            None => self.fail(
                start..self.source.len(),
                ManifestReason::UnterminatedComment,
            ),
        }
    }

    /// Reads a name at the cursor.
    fn identifier(&mut self) -> Option<&'a str> {
        let start = self.pos;
        if !self.peek().is_some_and(is_identifier_start) {
            return None;
        }
        while self.peek().is_some_and(is_identifier_byte) {
            self.pos += 1;
        }
        Some(&self.source[start..self.pos])
    }

    /// Ends the statement after its closing `}`: horizontal space, one optional
    /// `;`, then comments, and then a line break or the end of the file. Any
    /// other byte on the line would continue the statement (`} + 1`, `} (x)`)
    /// or start code beside it, so it is refused. Returns the end of the
    /// statement, with its `;`.
    fn statement_end(&mut self) -> Parsed<usize> {
        let mut end = self.pos;
        let mut semicolon = false;
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | 0x0b | 0x0c) => self.pos += 1,
                Some(b';') if !semicolon => {
                    semicolon = true;
                    self.pos += 1;
                    end = self.pos;
                }
                Some(b'-') if self.peek_at(1) == Some(b'-') => {
                    let before = self.pos;
                    self.trivia_comment()?;
                    // A block comment that spans a line break ends the line.
                    if self.source[before..self.pos].contains(['\n', '\r']) {
                        return Ok(end);
                    }
                }
                None | Some(b'\n' | b'\r') => return Ok(end),
                Some(_) => {
                    let width = self.source[self.pos..]
                        .chars()
                        .next()
                        .map_or(1, char::len_utf8);
                    return self.fail(
                        self.pos..self.pos + width,
                        ManifestReason::TrailingExpression,
                    );
                }
            }
        }
    }

    /// Skips the one comment at the cursor, which starts with `--`.
    fn trivia_comment(&mut self) -> Parsed<()> {
        let start = self.pos;
        self.pos += 2;
        if let Some(level) = self.long_bracket_level() {
            self.skip_long_bracket(start, level)
        } else {
            while !matches!(self.peek(), None | Some(b'\n')) {
                self.pos += 1;
            }
            Ok(())
        }
    }

    fn table(&mut self, depth: usize) -> Parsed<SpannedLiteral> {
        let open = self.pos;
        if depth > MAX_DEPTH {
            return self.fail(open..open + 1, ManifestReason::TooDeep);
        }
        self.pos += 1;
        let mut entries = Vec::new();
        let mut items = Vec::new();
        loop {
            self.trivia()?;
            match self.peek() {
                None => return self.fail(open..self.source.len(), ManifestReason::UnexpectedEnd),
                Some(b'}') => {
                    self.pos += 1;
                    let value = match (entries.is_empty(), items.is_empty()) {
                        (true, true) => LiteralValue::EmptyTable,
                        (true, false) => LiteralValue::Array(items),
                        (false, true) => LiteralValue::Object(entries),
                        (false, false) => unreachable!("mixed tables are refused by item()"),
                    };
                    return Ok(SpannedLiteral {
                        span: open..self.pos,
                        value,
                    });
                }
                Some(_) => {}
            }
            self.item(&mut entries, &mut items, depth)?;
            self.trivia()?;
            match self.peek() {
                Some(b',' | b';') => self.pos += 1,
                Some(b'}') => {}
                None => return self.fail(open..self.source.len(), ManifestReason::UnexpectedEnd),
                Some(byte) => return Err(self.after_value(byte)),
            }
        }
    }

    /// The refusal for a byte that follows a value where a separator is due.
    fn after_value(&self, byte: u8) -> ManifestError {
        let span = self.pos..self.pos + 1;
        let reason = match byte {
            b'(' | b':' => ManifestReason::Expression(ExpressionKind::Call),
            b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'#' | b'<' | b'>' | b'=' | b'~' | b'&'
            | b'|' | b'.' | b'[' => ManifestReason::Expression(ExpressionKind::Operator),
            _ => ManifestReason::UnexpectedToken("`,`, `;` or `}`"),
        };
        self.error(span, "manifest", reason)
    }

    fn item(
        &mut self,
        entries: &mut Vec<SpannedProperty>,
        items: &mut Vec<SpannedLiteral>,
        depth: usize,
    ) -> Parsed<()> {
        let item_start = self.pos;
        let named = match self.peek() {
            Some(b'[') if self.long_bracket_level().is_none() => Some(self.bracket_key()?),
            Some(byte) if is_identifier_start(byte) => self.name_key()?,
            _ => None,
        };
        match named {
            Some((key, key_span)) => {
                if entries.iter().any(|entry| entry.key == key) {
                    return self.fail(key_span, ManifestReason::Key(KeyKind::Duplicate(key)));
                }
                self.trivia()?;
                let value = self.value(depth)?;
                let property_end = value.span.end;
                entries.push(SpannedProperty {
                    key,
                    key_span,
                    value,
                    span: item_start..property_end,
                });
            }
            None => {
                self.pos = item_start;
                items.push(self.value(depth)?);
            }
        }
        if !entries.is_empty() && !items.is_empty() {
            return self.fail(item_start..self.pos, ManifestReason::Key(KeyKind::Mixed));
        }
        Ok(())
    }

    /// `["text"] =`. A key that is not a quoted string is a computed key.
    fn bracket_key(&mut self) -> Parsed<(String, Range<usize>)> {
        let open = self.pos;
        self.pos += 1;
        self.trivia()?;
        if !matches!(self.peek(), Some(b'"' | b'\'')) {
            return self.fail(open..self.pos + 1, ManifestReason::Key(KeyKind::Computed));
        }
        let (key, span) = self.string()?;
        self.trivia()?;
        if self.peek() != Some(b']') {
            return self.fail(open..self.pos + 1, ManifestReason::Key(KeyKind::Computed));
        }
        self.pos += 1;
        self.trivia()?;
        self.equals()?;
        Ok((key, span))
    }

    /// `name =`. `None` when the name is not a key: the cursor is then unspecified.
    fn name_key(&mut self) -> Parsed<Option<(String, Range<usize>)>> {
        let start = self.pos;
        let Some(name) = self.identifier() else {
            return Ok(None);
        };
        let span = start..self.pos;
        self.trivia()?;
        if self.peek() != Some(b'=') || self.peek_at(1) == Some(b'=') {
            return Ok(None);
        }
        if RESERVED_WORDS.contains(&name) {
            return self.fail(
                span,
                ManifestReason::Key(KeyKind::Reserved(name.to_owned())),
            );
        }
        self.pos += 1;
        Ok(Some((name.to_owned(), span)))
    }

    fn equals(&mut self) -> Parsed<()> {
        if self.peek() == Some(b'=') && self.peek_at(1) != Some(b'=') {
            self.pos += 1;
            Ok(())
        } else {
            self.fail(
                self.pos..self.pos + 1,
                ManifestReason::UnexpectedToken("`=` after the key"),
            )
        }
    }

    fn value(&mut self, depth: usize) -> Parsed<SpannedLiteral> {
        let start = self.pos;
        let value = match self.peek() {
            None => return self.fail(start..start, ManifestReason::UnexpectedEnd),
            Some(b'{') => return self.table(depth + 1),
            Some(b'"' | b'\'') => LiteralValue::String(self.string()?.0),
            Some(b'`') => {
                return self.fail(
                    start..start + 1,
                    ManifestReason::Expression(ExpressionKind::InterpolatedString),
                );
            }
            Some(b'[') => {
                let kind = if self.long_bracket_level().is_some() {
                    ExpressionKind::LongString
                } else {
                    ExpressionKind::Operator
                };
                return self.fail(start..start + 1, ManifestReason::Expression(kind));
            }
            Some(b'-') => LiteralValue::Number(self.number()?),
            Some(byte) if byte.is_ascii_digit() => LiteralValue::Number(self.number()?),
            Some(byte) if is_identifier_start(byte) => self.word()?,
            Some(
                b'+' | b'*' | b'/' | b'%' | b'^' | b'#' | b'<' | b'>' | b'=' | b'~' | b'&' | b'|'
                | b'.',
            ) => {
                return self.fail(
                    start..start + 1,
                    ManifestReason::Expression(ExpressionKind::Operator),
                );
            }
            Some(b'(') => {
                return self.fail(
                    start..start + 1,
                    ManifestReason::Expression(ExpressionKind::Call),
                );
            }
            Some(_) => {
                return self.fail(start..start + 1, ManifestReason::UnexpectedToken("a value"));
            }
        };
        Ok(SpannedLiteral {
            span: start..self.pos,
            value,
        })
    }

    /// `true` or `false`; any other name is a refused expression.
    fn word(&mut self) -> Parsed<LiteralValue> {
        let start = self.pos;
        let word = self.identifier().unwrap_or_default();
        let span = start..self.pos;
        let kind = match word {
            "true" => return Ok(LiteralValue::Boolean(true)),
            "false" => return Ok(LiteralValue::Boolean(false)),
            "nil" => ExpressionKind::Nil,
            "function" => ExpressionKind::Function,
            "not" | "and" | "or" => ExpressionKind::Operator,
            _ => {
                let mut ahead = Parser {
                    source: self.source,
                    bytes: self.bytes,
                    pos: self.pos,
                };
                ahead.trivia()?;
                if matches!(ahead.peek(), Some(b'(' | b'{' | b'"' | b'\'' | b'`'))
                    || ahead.long_bracket_level().is_some()
                {
                    ExpressionKind::Call
                } else {
                    ExpressionKind::Identifier
                }
            }
        };
        self.fail(span, ManifestReason::Expression(kind))
    }

    /// A decimal number with an optional leading minus.
    fn number(&mut self) -> Parsed<f64> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        if !self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            return self.fail(start..self.pos + 1, ManifestReason::MalformedNumber);
        }
        if self.peek() == Some(b'0') && matches!(self.peek_at(1), Some(b'x' | b'X' | b'b' | b'B')) {
            let mut end = self.pos + 2;
            while self.bytes.get(end).copied().is_some_and(is_identifier_byte) {
                end += 1;
            }
            return self.fail(
                start..end,
                ManifestReason::Expression(ExpressionKind::NonDecimalNumber),
            );
        }
        self.digits();
        if self.peek() == Some(b'.') {
            if !self.peek_at(1).is_some_and(|byte| byte.is_ascii_digit()) {
                return self.fail(start..self.pos + 1, ManifestReason::MalformedNumber);
            }
            self.pos += 1;
            self.digits();
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                return self.fail(start..self.pos + 1, ManifestReason::MalformedNumber);
            }
            self.digits();
        }
        if self.peek().is_some_and(is_identifier_byte) {
            return self.fail(start..self.pos + 1, ManifestReason::MalformedNumber);
        }
        let span = start..self.pos;
        match self.source[span.clone()].parse::<f64>() {
            Ok(number) if number.is_finite() => Ok(number),
            Ok(_) => self.fail(span, ManifestReason::NonFiniteNumber),
            Err(_) => self.fail(span, ManifestReason::MalformedNumber),
        }
    }

    fn digits(&mut self) {
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.pos += 1;
        }
    }

    /// A quoted string with the closed list of escapes.
    fn string(&mut self) -> Parsed<(String, Range<usize>)> {
        let start = self.pos;
        let quote = self.bytes[start];
        self.pos += 1;
        let mut text = String::new();
        loop {
            let Some(ch) = self.source[self.pos..].chars().next() else {
                return self.fail(start..self.pos, ManifestReason::UnterminatedString);
            };
            match ch {
                '\n' | '\r' => {
                    return self.fail(start..self.pos, ManifestReason::UnterminatedString);
                }
                '\\' => {
                    let escape_start = self.pos;
                    self.pos += 1;
                    let Some(escape) = self.source[self.pos..].chars().next() else {
                        return self.fail(start..self.pos, ManifestReason::UnterminatedString);
                    };
                    self.pos += escape.len_utf8();
                    match escape {
                        'n' => text.push('\n'),
                        'r' => text.push('\r'),
                        't' => text.push('\t'),
                        '\\' | '"' | '\'' => text.push(escape),
                        'u' => text.push(self.unicode_escape(escape_start)?),
                        other => {
                            return self.fail(
                                escape_start..self.pos,
                                ManifestReason::UnsupportedEscape(other),
                            );
                        }
                    }
                }
                _ if u32::from(ch) == u32::from(quote) => {
                    self.pos += 1;
                    return Ok((text, start..self.pos));
                }
                _ => {
                    text.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
    }

    /// `{HEX}` after `\u`: one Unicode scalar value in at most eight digits.
    fn unicode_escape(&mut self, escape_start: usize) -> Parsed<char> {
        let invalid =
            |this: &Self| this.fail(escape_start..this.pos, ManifestReason::InvalidUnicodeEscape);
        if self.peek() != Some(b'{') {
            return invalid(self);
        }
        self.pos += 1;
        let digits_start = self.pos;
        while self.peek().is_some_and(|byte| byte.is_ascii_hexdigit()) {
            self.pos += 1;
        }
        let digits = &self.source[digits_start..self.pos];
        if self.peek() != Some(b'}') || digits.is_empty() || digits.len() > 8 {
            return invalid(self);
        }
        self.pos += 1;
        match u32::from_str_radix(digits, 16)
            .ok()
            .and_then(char::from_u32)
        {
            Some(ch) => Ok(ch),
            None => invalid(self),
        }
    }
}

impl From<ManifestValidationReason> for ManifestReason {
    fn from(reason: ManifestValidationReason) -> Self {
        match reason {
            ManifestValidationReason::UnknownField(value) => Self::UnknownField(value),
            ManifestValidationReason::MissingField(value) => Self::MissingField(value),
            ManifestValidationReason::WrongType(value) => Self::WrongType(value),
            ManifestValidationReason::Empty => Self::Empty,
            ManifestValidationReason::Whitespace => Self::Whitespace,
            ManifestValidationReason::ControlCharacter => Self::ControlCharacter,
            ManifestValidationReason::DuplicateTag(value) => Self::DuplicateTag(value),
            ManifestValidationReason::MalformedApiVersion => Self::MalformedApiVersion,
            ManifestValidationReason::UnsupportedApiVersion(value) => {
                Self::UnsupportedApiVersion(value)
            }
            ManifestValidationReason::UnknownCapability(value) => Self::UnknownCapability(value),
            ManifestValidationReason::UnsupportedCapability(value) => {
                Self::UnsupportedCapability(value)
            }
            ManifestValidationReason::DuplicateCapability(value) => {
                Self::DuplicateCapability(value)
            }
            ManifestValidationReason::InvalidSettingId => Self::InvalidSettingId,
            ManifestValidationReason::MissingSettingType => Self::MissingSettingType,
            ManifestValidationReason::UnknownSettingType(value) => Self::UnknownSettingType(value),
            ManifestValidationReason::MissingSettingDefault => Self::MissingSettingDefault,
            ManifestValidationReason::UnknownSettingField(value) => {
                Self::UnknownSettingField(value)
            }
            ManifestValidationReason::SettingWrongType(value) => Self::SettingWrongType(value),
            ManifestValidationReason::SettingFieldNotAllowed { field, ty } => {
                Self::SettingFieldNotAllowed { field, ty }
            }
            ManifestValidationReason::NonFiniteBound => Self::NonFiniteBound,
            ManifestValidationReason::InvertedRange => Self::InvertedRange,
            ManifestValidationReason::DefaultOutsideRange => Self::DefaultOutsideRange,
            ManifestValidationReason::EmptyOptions => Self::EmptyOptions,
            ManifestValidationReason::DuplicateOption(value) => Self::DuplicateOption(value),
            ManifestValidationReason::DefaultNotOption(value) => Self::DefaultNotOption(value),
            ManifestValidationReason::UnknownOptionLabel(value) => Self::UnknownOptionLabel(value),
            ManifestValidationReason::UnknownReference(value) => Self::UnknownReference(value),
            ManifestValidationReason::InvalidReference => Self::InvalidReference,
            ManifestValidationReason::EmptyCondition => Self::EmptyCondition,
            ManifestValidationReason::DuplicateCondition(value) => Self::DuplicateCondition(value),
            ManifestValidationReason::UnknownOptionSource(value) => {
                Self::UnknownOptionSource(value)
            }
            ManifestValidationReason::CompetingOptions => Self::CompetingOptions,
            ManifestValidationReason::InvalidTile => Self::InvalidTile,
        }
    }
}
