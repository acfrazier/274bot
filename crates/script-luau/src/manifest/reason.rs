use std::fmt;
use std::ops::Range;

use super::line_column;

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
    pub(super) fn text(self) -> &'static str {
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
    pub(super) fn new(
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
