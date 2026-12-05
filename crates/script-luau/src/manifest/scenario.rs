use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use script::manifest::literal::{LiteralValue, SpannedLiteral};
use script::surface::extension::ExtensionValue;

use super::parser::Parser;
use super::reason::{ManifestError, ManifestReason};
use super::{erase, line_column};

/// The maximum source size accepted by the scenario header reader.
pub const SCENARIO_SOURCE_LIMIT_BYTES: usize = 1024 * 1024;

/// VM-ready body created only by the bounded scenario-header reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioBody(Arc<str>);

impl ScenarioBody {
    /// Read the header-erased source without exposing a constructor.
    pub fn erased_text(&self) -> &str {
        &self.0
    }

    pub(crate) fn as_arc(&self) -> &Arc<str> {
        &self.0
    }
}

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

impl std::error::Error for ScenarioHeaderError {}

/// Reads a required leading scenario header without starting a VM.
pub fn read_scenario_header(source: &str) -> Result<ExtensionValue, ScenarioHeaderError> {
    read_leading_scenario_header(source).map(|(header, _)| header)
}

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
    header_trivia(&mut parser, source)?;
    let start = parser.pos;
    if parser.identifier() != Some("scenario_header") {
        return Err(ScenarioHeaderError::new(
            source,
            start..start,
            ScenarioHeaderErrorKind::MissingHeader,
        ));
    }
    header_trivia(&mut parser, source)?;
    if parser.peek() != Some(b'{') {
        return Err(ScenarioHeaderError::new(
            source,
            parser.pos..parser.pos,
            ScenarioHeaderErrorKind::InvalidLiteral(ManifestReason::ExpectedTable),
        ));
    }
    let (table, end) = header_statement(source, &mut parser)?;
    Ok((extension_value(source, table), start..end))
}

/// Skips the leading space and comments, mapping a refusal onto the header error.
fn header_trivia(parser: &mut Parser<'_>, source: &str) -> Result<(), ScenarioHeaderError> {
    parser
        .trivia()
        .map_err(|error| scenario_literal_error(source, error))
}

/// Reads the header table and the end of its statement.
fn header_statement(
    source: &str,
    parser: &mut Parser<'_>,
) -> Result<(SpannedLiteral, usize), ScenarioHeaderError> {
    let table = parser
        .table(1)
        .map_err(|error| scenario_literal_error(source, error))?;
    let end = parser
        .statement_end()
        .map_err(|error| scenario_literal_error(source, error))?;
    Ok((table, end))
}

fn scenario_literal_error(source: &str, error: ManifestError) -> ScenarioHeaderError {
    ScenarioHeaderError::new(
        source,
        error.span,
        ScenarioHeaderErrorKind::InvalidLiteral(error.reason),
    )
}

fn extension_value(source: &str, spanned: SpannedLiteral) -> ExtensionValue {
    let span = spanned.span;
    match spanned.value {
        LiteralValue::String(value) => ExtensionValue::String(value),
        LiteralValue::Number(value) => number_value(source, span, value),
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

fn number_value(source: &str, span: Range<usize>, value: f64) -> ExtensionValue {
    let token = &source[span];
    if !token.contains(['.', 'e', 'E']) {
        if let Ok(integer) = token.parse::<i64>() {
            return ExtensionValue::Integer(integer);
        }
    }
    ExtensionValue::Number(value)
}
