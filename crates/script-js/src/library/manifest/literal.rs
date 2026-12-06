use super::errors::{
    DeclarationReason, ExpressionKind, KeyKind, LiteralReason, ScriptDeclarationError,
    UnsupportedWrapper,
};
use deno_ast::swc::ast::{
    ArrayLit, CallExpr, Callee, Expr, Lit, ObjectLit, Prop, PropName, PropOrSpread, UnaryExpr,
    UnaryOp,
};
use deno_ast::swc::common::{Span, Spanned};
use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

use script::manifest::literal::{LiteralValue, SpannedLiteral as SpannedValue, SpannedProperty};

/// Where a literal sits in the manifest source: the parsed slice, its offset
/// in the original file, and the file's path and text for diagnostics.
#[derive(Clone, Copy)]
struct Ctx<'a> {
    parsed_text: &'a str,
    source_offset: usize,
    path: &'a Path,
    original_source: &'a str,
}

impl Ctx<'_> {
    fn range(self, span: Span) -> Range<usize> {
        source_range(span, self.parsed_text, self.source_offset)
    }

    fn error(
        self,
        span: Range<usize>,
        field_path: &str,
        reason: DeclarationReason,
    ) -> ScriptDeclarationError {
        ScriptDeclarationError::new(self.path, self.original_source, span, field_path, reason)
    }

    fn expression(
        self,
        span: Range<usize>,
        field_path: &str,
        kind: ExpressionKind,
    ) -> ScriptDeclarationError {
        self.error(
            span,
            field_path,
            DeclarationReason::Literal(LiteralReason::Expression(kind)),
        )
    }
}

pub(super) fn parse_literal(
    expr: &Expr,
    parsed_text: &str,
    source_offset: usize,
    path: &Path,
    original_source: &str,
    field_path: &str,
) -> Result<SpannedValue, ScriptDeclarationError> {
    let cx = Ctx {
        parsed_text,
        source_offset,
        path,
        original_source,
    };
    literal_value(cx, expr, field_path)
}

fn literal_value(
    cx: Ctx<'_>,
    expr: &Expr,
    field_path: &str,
) -> Result<SpannedValue, ScriptDeclarationError> {
    let (expr, wrapper_span) = unwrap_wrappers(cx, expr, field_path)?;
    let span = cx.range(expr.span());
    let value = match expr {
        Expr::Lit(Lit::Str(string)) => {
            LiteralValue::String(decode_string(cx, string.span, field_path)?)
        }
        Expr::Lit(Lit::Bool(boolean)) => LiteralValue::Boolean(boolean.value),
        Expr::Lit(Lit::Num(number)) => {
            LiteralValue::Number(finite_number(cx, number.value, span, field_path)?)
        }
        Expr::Array(array) => LiteralValue::Array(parse_array(cx, array, field_path)?),
        Expr::Object(object) => LiteralValue::Object(parse_object(cx, object, field_path)?),
        Expr::Unary(unary) if unary.op == UnaryOp::Minus => {
            LiteralValue::Number(negated_number(cx, unary, span, field_path)?)
        }
        other => return Err(cx.expression(span, field_path, expression_kind(other))),
    };
    Ok(SpannedValue {
        value,
        span: wrapper_span.unwrap_or_else(|| cx.range(expr.span())),
    })
}

fn finite_number(
    cx: Ctx<'_>,
    value: f64,
    span: Range<usize>,
    field_path: &str,
) -> Result<f64, ScriptDeclarationError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(cx.error(
            span,
            field_path,
            DeclarationReason::Literal(LiteralReason::NonFinite),
        ))
    }
}

/// `-<number literal>`; any other operand is reported as the unary expression.
fn negated_number(
    cx: Ctx<'_>,
    unary: &UnaryExpr,
    span: Range<usize>,
    field_path: &str,
) -> Result<f64, ScriptDeclarationError> {
    let (operand, _) = unwrap_wrappers(cx, &unary.arg, field_path)?;
    let Expr::Lit(Lit::Num(number)) = operand else {
        return Err(cx.expression(span, field_path, unary_kind(unary)));
    };
    finite_number(cx, -number.value, span, field_path)
}

fn parse_array(
    cx: Ctx<'_>,
    array: &ArrayLit,
    field_path: &str,
) -> Result<Vec<SpannedValue>, ScriptDeclarationError> {
    let mut values = Vec::with_capacity(array.elems.len());
    for (index, element) in array.elems.iter().enumerate() {
        let Some(element) = element else {
            return Err(cx.error(
                cx.range(array.span),
                field_path,
                DeclarationReason::Literal(LiteralReason::SparseArray),
            ));
        };
        if element.spread.is_some() {
            return Err(cx.expression(
                cx.range(element.span()),
                &format!("{field_path}[{index}]"),
                ExpressionKind::Spread,
            ));
        }
        values.push(literal_value(
            cx,
            &element.expr,
            &format!("{field_path}[{index}]"),
        )?);
    }
    Ok(values)
}

fn parse_object(
    cx: Ctx<'_>,
    object: &ObjectLit,
    field_path: &str,
) -> Result<Vec<SpannedProperty>, ScriptDeclarationError> {
    let mut properties = Vec::with_capacity(object.props.len());
    let mut keys = HashSet::with_capacity(object.props.len());
    for item in &object.props {
        let (key, key_span, value, property_span) = property_parts(cx, item, field_path)?;
        if key == "__proto__" {
            return Err(cx.error(
                key_span,
                &format!("{field_path}.{key}"),
                DeclarationReason::Literal(LiteralReason::PrototypeKey),
            ));
        }
        if !keys.insert(key.clone()) {
            return Err(cx.error(
                key_span,
                &format!("{field_path}.{key}"),
                DeclarationReason::Literal(LiteralReason::DuplicateKey(key)),
            ));
        }
        let nested_path = format!("{field_path}.{key}");
        let parsed_value = literal_value(cx, value, &nested_path)?;
        properties.push(SpannedProperty {
            key,
            key_span,
            value: parsed_value,
            span: cx.range(property_span),
        });
    }
    Ok(properties)
}

/// `(key, key_span, value_expression, property_span)` of one object member.
type PropertyParts<'a> = (String, Range<usize>, &'a Expr, Span);

fn property_parts<'a>(
    cx: Ctx<'_>,
    item: &'a PropOrSpread,
    field_path: &str,
) -> Result<PropertyParts<'a>, ScriptDeclarationError> {
    match item {
        PropOrSpread::Spread(spread) => {
            Err(cx.expression(cx.range(spread.span()), field_path, ExpressionKind::Spread))
        }
        PropOrSpread::Prop(property) => keyed_property_parts(cx, property, field_path),
    }
}

fn keyed_property_parts<'a>(
    cx: Ctx<'_>,
    property: &'a Prop,
    field_path: &str,
) -> Result<PropertyParts<'a>, ScriptDeclarationError> {
    match property {
        Prop::KeyValue(pair) => {
            let (key, key_span) = property_key(cx, &pair.key, field_path)?;
            Ok((key, key_span, pair.value.as_ref(), pair.span()))
        }
        Prop::Shorthand(ident) => Err(cx.expression(
            cx.range(ident.span),
            field_path,
            ExpressionKind::ShorthandProperty,
        )),
        Prop::Assign(assignment) => Err(cx.expression(
            cx.range(assignment.span),
            field_path,
            ExpressionKind::ShorthandProperty,
        )),
        Prop::Getter(getter) => {
            Err(cx.expression(cx.range(getter.span), field_path, ExpressionKind::Getter))
        }
        Prop::Setter(setter) => {
            Err(cx.expression(cx.range(setter.span), field_path, ExpressionKind::Setter))
        }
        Prop::Method(method) => {
            Err(cx.expression(cx.range(method.span()), field_path, ExpressionKind::Method))
        }
    }
}

fn property_key(
    cx: Ctx<'_>,
    key: &PropName,
    field_path: &str,
) -> Result<(String, Range<usize>), ScriptDeclarationError> {
    match key {
        PropName::Ident(ident) => Ok((ident.sym.to_string(), cx.range(ident.span))),
        PropName::Str(string) => Ok((
            decode_string(cx, string.span, field_path)?,
            cx.range(string.span),
        )),
        PropName::Num(number) => Err(cx.error(
            cx.range(number.span),
            field_path,
            DeclarationReason::Literal(LiteralReason::KeyKind(KeyKind::Numeric)),
        )),
        PropName::BigInt(number) => Err(cx.error(
            cx.range(number.span),
            field_path,
            DeclarationReason::Literal(LiteralReason::KeyKind(KeyKind::BigInt)),
        )),
        PropName::Computed(computed) => Err(cx.error(
            cx.range(computed.span),
            field_path,
            DeclarationReason::Literal(LiteralReason::ComputedKey),
        )),
    }
}

fn unwrap_wrappers<'a>(
    cx: Ctx<'_>,
    mut expr: &'a Expr,
    field_path: &str,
) -> Result<(&'a Expr, Option<Range<usize>>), ScriptDeclarationError> {
    let mut full_span = None;
    loop {
        let (inner, span) = match expr {
            Expr::Paren(wrapper) => (&*wrapper.expr, wrapper.span),
            Expr::TsAs(wrapper) => (&*wrapper.expr, wrapper.span),
            Expr::TsTypeAssertion(wrapper) => (&*wrapper.expr, wrapper.span),
            Expr::TsConstAssertion(wrapper) => (&*wrapper.expr, wrapper.span),
            Expr::TsSatisfies(wrapper) => (&*wrapper.expr, wrapper.span),
            Expr::TsNonNull(wrapper) => {
                return Err(cx.error(
                    cx.range(wrapper.span),
                    field_path,
                    DeclarationReason::Literal(LiteralReason::UnsupportedWrapper(
                        UnsupportedWrapper::TsNonNull,
                    )),
                ));
            }
            _ => break,
        };
        full_span.get_or_insert_with(|| cx.range(span));
        expr = inner;
    }
    Ok((expr, full_span))
}

fn expression_kind(expr: &Expr) -> ExpressionKind {
    match expr {
        Expr::Ident(ident) => identifier_kind(ident.sym.as_ref()),
        Expr::Unary(unary) => unary_kind(unary),
        Expr::Call(call) => call_kind(call),
        Expr::Lit(lit) => literal_kind(lit),
        Expr::Member(_) | Expr::SuperProp(_) | Expr::OptChain(_) => ExpressionKind::PropertyAccess,
        Expr::New(_) => ExpressionKind::NewExpression,
        Expr::Fn(_) => ExpressionKind::Function,
        Expr::Arrow(_) => ExpressionKind::ArrowFunction,
        Expr::Class(_) => ExpressionKind::Class,
        _ => compound_kind(expr),
    }
}

fn literal_kind(lit: &Lit) -> ExpressionKind {
    match lit {
        Lit::Null(_) => ExpressionKind::Null,
        Lit::BigInt(_) => ExpressionKind::BigInt,
        Lit::Regex(_) => ExpressionKind::RegularExpression,
        _ => ExpressionKind::OtherExpression,
    }
}

/// Operators and await/yield/update expressions.
fn compound_kind(expr: &Expr) -> ExpressionKind {
    match expr {
        Expr::Bin(_) => ExpressionKind::BinaryExpression,
        Expr::Cond(_) => ExpressionKind::ConditionalExpression,
        Expr::Assign(_) => ExpressionKind::Assignment,
        Expr::Seq(_) => ExpressionKind::Sequence,
        Expr::Await(_) => ExpressionKind::Await,
        Expr::Yield(_) => ExpressionKind::Yield,
        Expr::Update(_) => ExpressionKind::Update,
        _ => keyword_kind(expr),
    }
}

/// Template, `this`, `import.meta`, and JSX expressions; the rest are other expressions.
fn keyword_kind(expr: &Expr) -> ExpressionKind {
    match expr {
        Expr::Tpl(_) | Expr::TaggedTpl(_) => ExpressionKind::Template,
        Expr::This(_) => ExpressionKind::This,
        Expr::MetaProp(_) => ExpressionKind::Import,
        Expr::JSXElement(_)
        | Expr::JSXFragment(_)
        | Expr::JSXMember(_)
        | Expr::JSXNamespacedName(_) => ExpressionKind::Jsx,
        _ => ExpressionKind::OtherExpression,
    }
}

fn identifier_kind(name: &str) -> ExpressionKind {
    match name {
        "undefined" => ExpressionKind::Undefined,
        "NaN" => ExpressionKind::NaN,
        "Infinity" => ExpressionKind::Infinity,
        _ => ExpressionKind::Identifier,
    }
}

/// `void 0` is the spelling of `undefined`; every other unary is a unary expression.
fn unary_kind(unary: &UnaryExpr) -> ExpressionKind {
    let void_zero = unary.op == UnaryOp::Void
        && matches!(&*unary.arg, Expr::Lit(Lit::Num(number)) if number.value == 0.0);
    if void_zero {
        ExpressionKind::Undefined
    } else {
        ExpressionKind::UnaryExpression
    }
}

fn call_kind(call: &CallExpr) -> ExpressionKind {
    if matches!(call.callee, Callee::Import(_)) {
        ExpressionKind::Import
    } else {
        ExpressionKind::Call
    }
}

fn source_range(span: Span, parsed_text: &str, source_offset: usize) -> Range<usize> {
    let parser_start = deno_ast::StartSourcePos::START_SOURCE_POS.as_byte_pos().0 as usize;
    let start = (span.lo.0 as usize)
        .saturating_sub(parser_start)
        .saturating_add(source_offset)
        .min(parsed_text.len().saturating_add(source_offset));
    let end = (span.hi.0 as usize)
        .saturating_sub(parser_start)
        .saturating_add(source_offset)
        .min(parsed_text.len().saturating_add(source_offset));
    start..end.max(start)
}

fn decode_string(
    cx: Ctx<'_>,
    span: Span,
    field_path: &str,
) -> Result<String, ScriptDeclarationError> {
    let range = cx.range(span);
    let parser_start = deno_ast::StartSourcePos::START_SOURCE_POS.as_byte_pos().0 as usize;
    let start = (span.lo.0 as usize).saturating_sub(parser_start);
    let end = (span.hi.0 as usize).saturating_sub(parser_start);
    let token = cx.parsed_text.get(start..end).unwrap_or_default();
    decode_string_token(token).ok_or_else(|| {
        cx.error(
            range,
            field_path,
            DeclarationReason::Literal(LiteralReason::LoneSurrogate),
        )
    })
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// Decoded string contents, with UTF-16 surrogate pairs joined and lone
/// surrogates rejected (`None`).
#[derive(Default)]
struct Utf16Builder {
    output: String,
    pending_high: Option<u16>,
}

impl Utf16Builder {
    fn unit(&mut self, unit: u16) -> Option<()> {
        if (0xd800..=0xdbff).contains(&unit) {
            if self.pending_high.is_some() {
                return None;
            }
            self.pending_high = Some(unit);
        } else if (0xdc00..=0xdfff).contains(&unit) {
            let high = u32::from(self.pending_high.take()?) - 0xd800;
            let low = u32::from(unit) - 0xdc00;
            self.output
                .push(char::from_u32(0x1_0000 + (high << 10) + low)?);
        } else {
            if self.pending_high.is_some() {
                return None;
            }
            self.output.push(char::from_u32(u32::from(unit))?);
        }
        Some(())
    }

    fn scalar(&mut self, value: char) -> Option<()> {
        if self.pending_high.is_some() {
            return None;
        }
        self.output.push(value);
        Some(())
    }
}

fn decode_string_token(token: &str) -> Option<String> {
    let quote = token
        .chars()
        .next()
        .filter(|quote| matches!(quote, '\'' | '"'))?;
    let content = token
        .strip_prefix(quote)
        .and_then(|rest| rest.strip_suffix(quote))?;
    let mut chars: Chars<'_> = content.chars().peekable();
    let mut decoded = Utf16Builder {
        output: String::with_capacity(content.len()),
        pending_high: None,
    };
    while let Some(character) = chars.next() {
        if character != '\\' {
            decoded.scalar(character)?;
            continue;
        }
        decode_escape(&mut chars, &mut decoded)?;
    }
    decoded.pending_high.is_none().then_some(decoded.output)
}

/// One escape sequence, after its backslash.
fn decode_escape(chars: &mut Chars<'_>, out: &mut Utf16Builder) -> Option<()> {
    match chars.next()? {
        'u' => decode_unicode_escape(chars, out),
        'x' => out.scalar(char::from_u32(take_hex(chars, 2)?)?),
        '\r' => {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            Some(())
        }
        '\n' | '\u{2028}' | '\u{2029}' => Some(()),
        other => match control_escape_unit(other) {
            Some(unit) => out.unit(unit),
            None => out.scalar(other),
        },
    }
}

/// Code unit of a single-letter control escape (`\n`, `\t`, `\0`, …).
fn control_escape_unit(escape: char) -> Option<u16> {
    match escape {
        'b' => Some(8),
        'f' => Some(12),
        'n' => Some(10),
        'r' => Some(13),
        't' => Some(9),
        'v' => Some(11),
        '0' => Some(0),
        _ => None,
    }
}

/// `\uXXXX` or `\u{X…}` after the `\u`.
fn decode_unicode_escape(chars: &mut Chars<'_>, out: &mut Utf16Builder) -> Option<()> {
    if chars.peek() != Some(&'{') {
        return out.unit(take_hex(chars, 4)? as u16);
    }
    chars.next();
    let value = braced_code_point(chars)?;
    if value <= u16::MAX.into() {
        out.unit(u16::try_from(value).ok()?)
    } else {
        out.scalar(char::from_u32(value)?)
    }
}

/// Hex digits up to the closing brace; at least one digit is required.
fn braced_code_point(chars: &mut Chars<'_>) -> Option<u32> {
    let mut value = 0_u32;
    let mut digits = 0;
    loop {
        let digit = chars.next()?;
        if digit == '}' {
            break;
        }
        value = value.checked_mul(16)?.checked_add(digit.to_digit(16)?)?;
        digits += 1;
    }
    (digits > 0).then_some(value)
}

fn take_hex(chars: &mut Chars<'_>, count: usize) -> Option<u32> {
    let mut value = 0_u32;
    for _ in 0..count {
        let digit = chars.next()?.to_digit(16)?;
        value = value.checked_mul(16)?.checked_add(digit)?;
    }
    Some(value)
}
