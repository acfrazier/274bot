use std::fmt;
use std::ops::Range;
use std::path::PathBuf;

/// Typed reason for a rejected script declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclarationReason {
    /// The source does not parse as the selected JavaScript or TypeScript media.
    Syntax,
    /// The reserved export has an invalid declaration form.
    Export(ExportReason),
    /// A literal value or property violates the closed grammar.
    Literal(LiteralReason),
    /// A JS v2 declaration is unsupported or invalid.
    Manifest(ManifestReason),
    /// A host capability is invalid for this declaration.
    Capability(CapabilityReason),
}

/// Invalid forms of the reserved `manifest` or `hostCapabilities` exports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportReason {
    /// More than one declaration supplies the reserved export.
    Duplicate,
    /// The export is not one direct, simple `export const` declaration.
    NotDirectConst,
    /// A direct const declaration has no initializer.
    MissingInitializer,
    /// Runtime code reads or re-exports an erased declaration.
    RuntimeReference,
}

/// Closed expression categories used by literal diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpressionKind {
    Identifier,
    PropertyAccess,
    Call,
    NewExpression,
    Function,
    ArrowFunction,
    Class,
    Spread,
    ShorthandProperty,
    Getter,
    Setter,
    Method,
    Template,
    Null,
    Undefined,
    NaN,
    Infinity,
    BigInt,
    UnaryExpression,
    BinaryExpression,
    ConditionalExpression,
    Assignment,
    Sequence,
    Await,
    Yield,
    Update,
    This,
    Super,
    Import,
    RegularExpression,
    Jsx,
    OtherExpression,
}

impl ExpressionKind {
    /// Stable spelling used by declaration diagnostics.
    pub const fn as_str(self) -> &'static str {
        EXPRESSION_KIND_SPELLINGS[self as usize]
    }
}

/// Spellings of [`ExpressionKind`] in declaration order, indexed by discriminant.
const EXPRESSION_KIND_SPELLINGS: [&str; 32] = [
    "identifier",
    "property access",
    "call",
    "new expression",
    "function",
    "arrow function",
    "class",
    "spread",
    "shorthand property",
    "getter",
    "setter",
    "method",
    "template",
    "null",
    "undefined",
    "NaN",
    "Infinity",
    "BigInt",
    "unary expression",
    "binary expression",
    "conditional expression",
    "assignment",
    "sequence",
    "await",
    "yield",
    "update",
    "this",
    "super",
    "import",
    "regular expression",
    "JSX",
    "other expression",
];
const _: () =
    assert!(EXPRESSION_KIND_SPELLINGS.len() == ExpressionKind::OtherExpression as usize + 1);

/// TypeScript wrappers that cannot appear in a compile-time declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsupportedWrapper {
    /// The TypeScript non-null assertion operator.
    TsNonNull,
}

/// Invalid property-name categories in the closed literal grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    Numeric,
    BigInt,
}

/// Literal grammar failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiteralReason {
    /// The expression is not a supported literal.
    Expression(ExpressionKind),
    /// The wrapper is not accepted around a literal.
    UnsupportedWrapper(UnsupportedWrapper),
    /// The property name is computed.
    ComputedKey,
    /// The property name has a non-string key type.
    KeyKind(KeyKind),
    /// The object uses the special prototype key.
    PrototypeKey,
    /// The object repeats a cooked property key.
    DuplicateKey(String),
    /// The array contains a hole.
    SparseArray,
    /// The numeric value is not finite.
    NonFinite,
    /// A string token contains an unpaired UTF-16 surrogate escape.
    LoneSurrogate,
}

/// Unsupported JS v2 declaration markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestReason {
    UnsupportedNativeJs,
    WrongType(&'static str),
}

/// Host capability declaration errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityReason {
    /// `hostCapabilities` is present outside compat v1.
    WrongFamily,
    /// Unknown host capability name.
    Unknown(String),
    /// Repeated host capability name.
    Duplicate(String),
}

/// Structured source location and stable diagnostic for a rejected declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptDeclarationError {
    /// The origin file that contains the rejected declaration.
    pub path: PathBuf,
    /// Zero-based byte range in the original, BOM-preserving source.
    pub span: Range<usize>,
    /// Stable dotted path to the manifest field or declaration.
    pub field_path: String,
    /// Typed refusal reason.
    pub reason: Box<DeclarationReason>,
    line: usize,
    column: usize,
}

impl ScriptDeclarationError {
    pub(super) fn new(
        path: &std::path::Path,
        source: &str,
        span: Range<usize>,
        field_path: impl Into<String>,
        reason: DeclarationReason,
    ) -> Self {
        let (line, column) = line_column(source, span.start);
        Self {
            path: path.to_path_buf(),
            span,
            field_path: field_path.into(),
            reason: Box::new(reason),
            line,
            column,
        }
    }
    /// Returns the typed refusal reason.
    pub fn reason(&self) -> &DeclarationReason {
        self.reason.as_ref()
    }

    /// Returns the stable machine-readable diagnostic code.
    pub fn code(&self) -> &'static str {
        match self.reason.as_ref() {
            DeclarationReason::Syntax => "script-source-syntax",
            DeclarationReason::Export(reason) => export_code(reason),
            DeclarationReason::Literal(reason) => literal_code(reason),
            DeclarationReason::Manifest(ManifestReason::UnsupportedNativeJs) => "js-v2-unsupported",
            DeclarationReason::Manifest(ManifestReason::WrongType(_)) => "manifest-field-type",
            DeclarationReason::Capability(reason) => capability_code(reason),
        }
    }

    /// Returns the stable, plain-text reason associated with this diagnostic.
    pub fn reason_text(&self) -> String {
        match self.reason.as_ref() {
            DeclarationReason::Syntax => {
                "source is not a valid JavaScript or TypeScript module".into()
            }
            DeclarationReason::Export(reason) => export_text(reason).into(),
            DeclarationReason::Literal(reason) => literal_text(reason),
            DeclarationReason::Manifest(ManifestReason::UnsupportedNativeJs) => {
                "JS v2 native scripts are no longer supported; write native scripts in Luau (.luau) or use a compat v1 export"
                    .into()
            }
            DeclarationReason::Manifest(ManifestReason::WrongType(expected)) => {
                format!("expected {expected}")
            }
            DeclarationReason::Capability(reason) => capability_text(reason),
        }
    }
}

fn export_code(reason: &ExportReason) -> &'static str {
    match reason {
        ExportReason::Duplicate => "script-declaration-duplicate",
        ExportReason::NotDirectConst => "script-declaration-form",
        ExportReason::MissingInitializer => "script-declaration-initializer",
        ExportReason::RuntimeReference => "script-declaration-runtime-reference",
    }
}

fn literal_code(reason: &LiteralReason) -> &'static str {
    match reason {
        LiteralReason::Expression(_) => "script-declaration-nonliteral",
        LiteralReason::UnsupportedWrapper(_) => "script-declaration-wrapper",
        LiteralReason::ComputedKey => "script-declaration-computed-key",
        LiteralReason::KeyKind(_) => "script-declaration-key-kind",
        LiteralReason::PrototypeKey => "script-declaration-prototype-key",
        LiteralReason::DuplicateKey(_) => "script-declaration-duplicate-key",
        LiteralReason::SparseArray => "script-declaration-sparse-array",
        LiteralReason::NonFinite => "script-declaration-number-nonfinite",
        LiteralReason::LoneSurrogate => "script-declaration-lone-surrogate",
    }
}

fn capability_code(reason: &CapabilityReason) -> &'static str {
    match reason {
        CapabilityReason::WrongFamily => "host-capabilities-api-conflict",
        CapabilityReason::Unknown(_) => "host-capability-unknown",
        CapabilityReason::Duplicate(_) => "host-capability-duplicate",
    }
}

fn export_text(reason: &ExportReason) -> &'static str {
    match reason {
        ExportReason::Duplicate => "declaration must occur exactly once",
        ExportReason::NotDirectConst => "declaration must be a direct export const",
        ExportReason::MissingInitializer => "declaration has no initializer",
        ExportReason::RuntimeReference => {
            "declaration is host metadata and cannot be used at runtime"
        }
    }
}

fn literal_text(reason: &LiteralReason) -> String {
    match reason {
        LiteralReason::Expression(kind) => {
            format!("expected a literal value, found {}", kind.as_str())
        }
        LiteralReason::UnsupportedWrapper(UnsupportedWrapper::TsNonNull) => {
            "non-null assertion is not allowed".into()
        }
        LiteralReason::ComputedKey => "computed property names are not allowed".into(),
        LiteralReason::KeyKind(kind) => {
            format!("{} property names are not allowed", key_kind_text(kind))
        }
        LiteralReason::PrototypeKey => "__proto__ property is not allowed".into(),
        LiteralReason::DuplicateKey(key) => format!("duplicate property {}", quote(key)),
        LiteralReason::SparseArray => "array holes are not allowed".into(),
        LiteralReason::NonFinite => "number must be finite".into(),
        LiteralReason::LoneSurrogate => "unpaired surrogate escape is not allowed".into(),
    }
}

fn key_kind_text(kind: &KeyKind) -> &'static str {
    match kind {
        KeyKind::Numeric => "numeric",
        KeyKind::BigInt => "BigInt",
    }
}

fn capability_text(reason: &CapabilityReason) -> String {
    match reason {
        CapabilityReason::WrongFamily => "hostCapabilities is a compat v1 extension only".into(),
        CapabilityReason::Unknown(name) => format!("unknown host capability {}", quote(name)),
        CapabilityReason::Duplicate(name) => format!("duplicate host capability {}", quote(name)),
    }
}

impl fmt::Display for ScriptDeclarationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.path.display().to_string();
        write!(
            f,
            "{}:{}:{} {} at {}: {}",
            escape_diagnostic_text(&path),
            self.line,
            self.column,
            self.code(),
            escape_diagnostic_text(&self.field_path),
            self.reason_text()
        )
    }
}

impl std::error::Error for ScriptDeclarationError {}

/// An unresolved module needed to decide whether a reserved export is supplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedModuleError {
    /// The module that contains the unresolved import or re-export.
    pub path: PathBuf,
    /// Zero-based byte range in the original source.
    pub span: Range<usize>,
    /// The unresolved module specifier.
    pub specifier: String,
}

impl fmt::Display for UnresolvedModuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: unresolved module {}",
            self.path.display(),
            quote(&self.specifier)
        )
    }
}

impl std::error::Error for UnresolvedModuleError {}

/// Error returned by static declaration extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractionError {
    /// A source declaration failed typed validation.
    Declaration(ScriptDeclarationError),
    /// An unresolved source prevents safe export-name analysis.
    UnresolvedModule(UnresolvedModuleError),
}

impl fmt::Display for ExtractionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Declaration(error) => error.fmt(f),
            Self::UnresolvedModule(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ExtractionError {}

impl From<ScriptDeclarationError> for ExtractionError {
    fn from(value: ScriptDeclarationError) -> Self {
        Self::Declaration(value)
    }
}

impl From<UnresolvedModuleError> for ExtractionError {
    fn from(value: UnresolvedModuleError) -> Self {
        Self::UnresolvedModule(value)
    }
}
// Keep declaration errors below Clippy's large-error threshold on every target.
const _: () = assert!(std::mem::size_of::<ScriptDeclarationError>() <= 112);
const _: () = assert!(std::mem::size_of::<ExtractionError>() <= 112);

fn quote(value: &str) -> String {
    let escaped = escape_diagnostic_text(value);
    format!("\"{escaped}\"")
}

fn escape_diagnostic_text(value: &str) -> String {
    use std::fmt::Write as _;

    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            character
                if matches!(
                    character as u32,
                    0x0000..=0x001f
                        | 0x007f..=0x009f
                        | 0x2028..=0x2029
                        | 0x202a..=0x202e
                        | 0x2066..=0x2069
                ) =>
            {
                write!(escaped, "\\u{{{:X}}}", character as u32)
                    .expect("writing a diagnostic escape to a String");
            }
            character => escaped.push(character),
        }
    }
    escaped
}

fn line_column(source: &str, byte: usize) -> (usize, usize) {
    let mut end = byte.min(source.len());
    while !source.is_char_boundary(end) {
        end -= 1;
    }
    let mut line = 1;
    let mut column = 1;
    let mut previous_cr = false;
    for ch in source[..end].chars() {
        match ch {
            '\r' => {
                line += 1;
                column = 1;
                previous_cr = true;
            }
            '\n' => {
                if !previous_cr {
                    line += 1;
                }
                column = 1;
                previous_cr = false;
            }
            '\u{2028}' | '\u{2029}' => {
                line += 1;
                column = 1;
                previous_cr = false;
            }
            _ => {
                column += 1;
                previous_cr = false;
            }
        }
    }
    (line, column)
}
