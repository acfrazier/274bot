//! Spanned literal values shared by script-surface parsers.
//!
//! Frontends own their source grammars and build this model without executing
//! script code. The spans are zero-based byte ranges in the original source.
use std::ops::Range;

/// One literal value and its byte range in the original source.
#[derive(Debug, Clone, PartialEq)]
pub struct SpannedLiteral {
    /// The parsed literal value.
    pub value: LiteralValue,
    /// Zero-based byte range in the original source.
    pub span: Range<usize>,
}

/// A syntax-neutral subset of literal values accepted in declarations.
#[derive(Debug, Clone, PartialEq)]
pub enum LiteralValue {
    /// A decoded Unicode string.
    String(String),
    /// A finite numeric literal.
    Number(f64),
    /// A boolean literal.
    Boolean(bool),
    /// A null-like literal when a frontend chooses to retain it.
    Null,
    /// An ordered array of literals.
    Array(Vec<SpannedLiteral>),
    /// An ordered object of named properties.
    Object(Vec<SpannedProperty>),
    /// An empty collection in a syntax where `{}` has no fixed shape.
    EmptyTable,
}

/// One object property with the source ranges needed for precise diagnostics.
#[derive(Debug, Clone, PartialEq)]
pub struct SpannedProperty {
    /// The decoded property key.
    pub key: String,
    /// Zero-based byte range of the source key.
    pub key_span: Range<usize>,
    /// The property's literal value.
    pub value: SpannedLiteral,
    /// Zero-based byte range of the full property.
    pub span: Range<usize>,
}

impl SpannedLiteral {
    /// Returns the object properties, including an empty ambiguous table.
    pub fn object(&self) -> Option<&[SpannedProperty]> {
        match &self.value {
            LiteralValue::Object(properties) => Some(properties),
            LiteralValue::EmptyTable => Some(&[]),
            _ => None,
        }
    }

    /// Returns the array items, including an empty ambiguous table.
    pub fn array(&self) -> Option<&[SpannedLiteral]> {
        match &self.value {
            LiteralValue::Array(items) => Some(items),
            LiteralValue::EmptyTable => Some(&[]),
            _ => None,
        }
    }

    /// Returns the decoded string when this value is a string literal.
    pub fn string(&self) -> Option<&str> {
        match &self.value {
            LiteralValue::String(text) => Some(text),
            _ => None,
        }
    }
}
