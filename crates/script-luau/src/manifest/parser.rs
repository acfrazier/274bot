use std::ops::Range;

use script::manifest::literal::{LiteralValue, SpannedLiteral, SpannedProperty};

use super::reason::{ExpressionKind, KeyKind, ManifestError, ManifestReason};
use super::{BOM, MAX_DEPTH};

/// Words that Luau reserves; none is a table key.
const RESERVED_WORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local",
    "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

pub(super) struct Parser<'a> {
    source: &'a str,
    bytes: &'a [u8],
    pub(super) pos: usize,
}

pub(super) type Parsed<T> = Result<T, ManifestError>;

fn is_identifier_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

impl<'a> Parser<'a> {
    pub(super) fn new(source: &'a str) -> Self {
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

    pub(super) fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    pub(super) fn error(
        &self,
        span: Range<usize>,
        field_path: &str,
        reason: ManifestReason,
    ) -> ManifestError {
        ManifestError::new(self.source, span, field_path, reason)
    }

    fn fail<T>(&self, span: Range<usize>, reason: ManifestReason) -> Parsed<T> {
        Err(self.error(span, "manifest", reason))
    }

    /// Skips white space and comments. A directive such as `--!strict` is a comment.
    pub(super) fn trivia(&mut self) -> Parsed<()> {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c) => self.pos += 1,
                Some(b'-') if self.peek_at(1) == Some(b'-') => {
                    let start = self.pos;
                    self.pos += 2;
                    if let Some(level) = long_bracket_level(self) {
                        skip_long_bracket(self, start, level)?;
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

    /// Reads a name at the cursor.
    pub(super) fn identifier(&mut self) -> Option<&'a str> {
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
    pub(super) fn statement_end(&mut self) -> Parsed<usize> {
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
                    trivia_comment(self)?;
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

    pub(super) fn table(&mut self, depth: usize) -> Parsed<SpannedLiteral> {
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
            value_separator(self, open)?;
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
            Some(b'[') if long_bracket_level(self).is_none() => Some(self.bracket_key()?),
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
            Some(b'-') => LiteralValue::Number(self.number()?),
            Some(byte) if byte.is_ascii_digit() => LiteralValue::Number(self.number()?),
            Some(byte) if is_identifier_start(byte) => self.word()?,
            Some(byte) => refused_value(self, start, byte)?,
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
                    || long_bracket_level(&ahead).is_some()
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
        digits(self);
        fraction_exponent(self, start)?;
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
            if u32::from(ch) == u32::from(quote) {
                self.pos += 1;
                return Ok((text, start..self.pos));
            }
            if ch == '\\' {
                escape(self, &mut text, start)?;
                continue;
            }
            if matches!(ch, '\n' | '\r') {
                return self.fail(start..self.pos, ManifestReason::UnterminatedString);
            }
            text.push(ch);
            self.pos += ch.len_utf8();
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

/// At `[` with `=`s and a second `[`: the level of the bracket, and the
/// cursor stays on the first `[`.
fn long_bracket_level(parser: &Parser<'_>) -> Option<usize> {
    if parser.peek() != Some(b'[') {
        return None;
    }
    let mut level = 0;
    while parser.peek_at(1 + level) == Some(b'=') {
        level += 1;
    }
    (parser.peek_at(1 + level) == Some(b'[')).then_some(level)
}

fn skip_long_bracket(parser: &mut Parser<'_>, start: usize, level: usize) -> Parsed<()> {
    let close = {
        let mut close = String::with_capacity(level + 2);
        close.push(']');
        close.push_str(&"=".repeat(level));
        close.push(']');
        close
    };
    let body = parser.pos + level + 2;
    match parser.source[body..].find(&close) {
        Some(offset) => {
            parser.pos = body + offset + close.len();
            Ok(())
        }
        None => parser.fail(
            start..parser.source.len(),
            ManifestReason::UnterminatedComment,
        ),
    }
}

/// Skips the one comment at the cursor, which starts with `--`.
fn trivia_comment(parser: &mut Parser<'_>) -> Parsed<()> {
    let start = parser.pos;
    parser.pos += 2;
    if let Some(level) = long_bracket_level(parser) {
        skip_long_bracket(parser, start, level)
    } else {
        while !matches!(parser.peek(), None | Some(b'\n')) {
            parser.pos += 1;
        }
        Ok(())
    }
}

fn digits(parser: &mut Parser<'_>) {
    while parser.peek().is_some_and(|byte| byte.is_ascii_digit()) {
        parser.pos += 1;
    }
}

/// The separator after a table item: `,`, `;`, or the closing `}`.
fn value_separator(parser: &mut Parser<'_>, open: usize) -> Parsed<()> {
    match parser.peek() {
        Some(b',' | b';') => {
            parser.pos += 1;
            Ok(())
        }
        Some(b'}') => Ok(()),
        None => parser.fail(open..parser.source.len(), ManifestReason::UnexpectedEnd),
        Some(byte) => Err(parser.after_value(byte)),
    }
}

/// The refusal for a value byte that is not a literal.
fn refused_value(parser: &mut Parser<'_>, start: usize, byte: u8) -> Parsed<LiteralValue> {
    match byte {
        b'`' => parser.fail(
            start..start + 1,
            ManifestReason::Expression(ExpressionKind::InterpolatedString),
        ),
        b'[' => {
            let kind = if long_bracket_level(parser).is_some() {
                ExpressionKind::LongString
            } else {
                ExpressionKind::Operator
            };
            parser.fail(start..start + 1, ManifestReason::Expression(kind))
        }
        b'+' | b'*' | b'/' | b'%' | b'^' | b'#' | b'<' | b'>' | b'=' | b'~' | b'&' | b'|'
        | b'.' => parser.fail(
            start..start + 1,
            ManifestReason::Expression(ExpressionKind::Operator),
        ),
        b'(' => parser.fail(
            start..start + 1,
            ManifestReason::Expression(ExpressionKind::Call),
        ),
        _ => parser.fail(start..start + 1, ManifestReason::UnexpectedToken("a value")),
    }
}

/// One `\` escape at the cursor, appended to `text`.
fn escape(parser: &mut Parser<'_>, text: &mut String, start: usize) -> Parsed<()> {
    let escape_start = parser.pos;
    parser.pos += 1;
    let Some(escape) = parser.source[parser.pos..].chars().next() else {
        return parser.fail(start..parser.pos, ManifestReason::UnterminatedString);
    };
    parser.pos += escape.len_utf8();
    match escape {
        'n' => text.push('\n'),
        'r' => text.push('\r'),
        't' => text.push('\t'),
        '\\' | '"' | '\'' => text.push(escape),
        'u' => text.push(parser.unicode_escape(escape_start)?),
        other => {
            return parser.fail(
                escape_start..parser.pos,
                ManifestReason::UnsupportedEscape(other),
            );
        }
    }
    Ok(())
}

/// The `.digits` and `eE` parts of a number, when present.
fn fraction_exponent(parser: &mut Parser<'_>, start: usize) -> Parsed<()> {
    if parser.peek() == Some(b'.') {
        if !parser.peek_at(1).is_some_and(|byte| byte.is_ascii_digit()) {
            return parser.fail(start..parser.pos + 1, ManifestReason::MalformedNumber);
        }
        parser.pos += 1;
        digits(parser);
    }
    if matches!(parser.peek(), Some(b'e' | b'E')) {
        parser.pos += 1;
        if matches!(parser.peek(), Some(b'+' | b'-')) {
            parser.pos += 1;
        }
        if !parser.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            return parser.fail(start..parser.pos + 1, ManifestReason::MalformedNumber);
        }
        digits(parser);
    }
    Ok(())
}
