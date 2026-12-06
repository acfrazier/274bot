use super::consts::catalog_option_values;
use super::consts::const_eq_rhs;
use super::export::take_ident;
use super::object::skip_expression;
use super::{find_matching_bracket, parse_string_array, quoted_after, scan_quoted};

/// `IDENT.map(param => param.field)` of a same-file object-literal array.
/// Field `key` is reserved for the high-alchemy item-option walker.
pub(super) fn take_map_call<'a>(
    ident: &str,
    after_ident: &'a str,
    file_src: &str,
) -> Result<Option<(Vec<String>, &'a str)>, String> {
    let Some((field, rest)) = parse_map_call_head(after_ident) else {
        return Ok(None);
    };
    if field == "key" {
        return Ok(None);
    }
    let Some(vals) = map_call_field_values(ident, field, file_src)? else {
        return Ok(None);
    };
    Ok(Some((vals, rest)))
}

/// The `.map(param => param.field)` head plus its two closing parens.
/// `None` when the text is not that exact form.
fn parse_map_call_head(after: &str) -> Option<(&str, &str)> {
    let rest = parse_map_lambda_head(after)?;
    let (field, rest) = parse_map_lambda_field(rest)?;
    Some((field, rest))
}

/// `.map(param =>` through the `param.` receiver check.
fn parse_map_lambda_head(after: &str) -> Option<&str> {
    let rest = after.trim_start().strip_prefix('.')?.trim_start();
    let rest = rest.strip_prefix("map")?.trim_start();
    let rest = rest.strip_prefix('(')?.trim_start();
    let rest = rest.strip_prefix('(').unwrap_or(rest).trim_start();
    let (param, after_param) = take_ident(rest)?;
    let rest = after_param.trim_start();
    let rest = rest.strip_prefix(')').unwrap_or(rest).trim_start();
    let rest = rest.strip_prefix("=>")?.trim_start();
    let (recv, after_recv) = take_ident(rest)?;
    if recv != param {
        return None;
    }
    after_recv.trim_start().strip_prefix('.')
}

/// `param.field` plus the two closing parens of the map call.
fn parse_map_lambda_field(rest: &str) -> Option<(&str, &str)> {
    let (field, after_field) = take_ident(rest.trim_start())?;
    let rest = after_field.trim_start();
    let rest = rest.strip_prefix(')').unwrap_or(rest).trim_start();
    let rest = rest.strip_prefix(')').unwrap_or(rest).trim_start();
    Some((field, rest))
}

/// The mapped field's values: a same-file object array, else the catalog
/// option table.
fn map_call_field_values(
    ident: &str,
    field: &str,
    file_src: &str,
) -> Result<Option<Vec<String>>, String> {
    if let Some(rhs) = const_eq_rhs(file_src, ident) {
        return Ok(object_array_field_values(rhs, field, file_src));
    }
    catalog_option_values(ident)
}

pub(super) fn quoted_object_const_field(
    file_src: &str,
    ident: &str,
    field: &str,
) -> Option<String> {
    let rhs = const_eq_rhs(file_src, ident)?.trim_start();
    if !rhs.starts_with('{') {
        return None;
    }
    quoted_field_in_object(rhs, field)
}

/// Quoted `field:` values from a same-file `[ { … }, … ]`. Constructor
/// elements (`row(...)`) fail closed so metadata can own those tables.
pub(super) fn object_array_field_values(
    rhs: &str,
    field: &str,
    file_src: &str,
) -> Option<Vec<String>> {
    let _ = file_src;
    let s = rhs.trim_start();
    if !s.starts_with('[') {
        return None;
    }
    let end = find_matching_bracket(s, '[', ']')?;
    let mut rest = s[1..end].trim_start();
    let mut out = Vec::new();
    while !rest.is_empty() {
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
            continue;
        }
        if !rest.starts_with('{') {
            return None;
        }
        let obj_end = find_matching_bracket(rest, '{', '}')?;
        out.push(quoted_field_in_object(&rest[..=obj_end], field)?);
        rest = rest[obj_end + 1..].trim_start();
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
        } else if !rest.is_empty() {
            return None;
        }
    }
    Some(out)
}

pub(super) fn quoted_field_in_object(obj: &str, field: &str) -> Option<String> {
    let s = obj.trim_start();
    if !s.starts_with('{') {
        return None;
    }
    let end = find_matching_bracket(s, '{', '}')?;
    let inner = s[1..end].trim();
    let mut rest = inner;
    while !rest.is_empty() {
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
            continue;
        }
        if rest.starts_with('[') {
            let e = find_matching_bracket(rest, '[', ']')?;
            rest = skip_object_value(rest[e + 1..].trim_start())?;
            continue;
        }
        let (key, after_key) = if let Some((quoted, n)) = scan_quoted(rest) {
            (quoted, rest[n..].trim_start())
        } else {
            let (ident, after) = take_ident(rest)?;
            (ident.to_string(), after.trim_start())
        };
        let after_colon = after_key.strip_prefix(':')?.trim_start();
        if key == field {
            let (value, _) = scan_quoted(after_colon)?;
            return Some(value);
        }
        rest = skip_object_value(after_colon)?;
    }
    None
}

fn skip_object_value(after_colon: &str) -> Option<&str> {
    let rest = skip_expression(after_colon)?;
    let rest = rest.trim_start();
    if let Some(stripped) = rest.strip_prefix(',') {
        Some(stripped.trim_start())
    } else {
        Some(rest)
    }
}

/// Quoted string `const NAME = 'x'` (or a same-file alias of one).
pub(super) fn resolve_string_const_ident(file_src: &str, ident: &str) -> Option<String> {
    resolve_string_const_ident_visited(file_src, ident, &mut Vec::new())
}

fn resolve_string_const_ident_visited(
    file_src: &str,
    ident: &str,
    stack: &mut Vec<String>,
) -> Option<String> {
    if stack.iter().any(|s| s == ident) {
        return None;
    }
    stack.push(ident.to_string());
    if let Some(value) = string_const_literal_in(file_src, ident) {
        return Some(value);
    }
    if let Some(alias) = string_const_alias_in(file_src, ident) {
        return resolve_string_const_ident_visited(file_src, &alias, stack);
    }
    None
}

fn string_const_literal_in(src: &str, ident: &str) -> Option<String> {
    quoted_after(const_eq_rhs(src, ident)?)
}

fn string_const_alias_in(src: &str, ident: &str) -> Option<String> {
    let rhs = const_eq_rhs(src, ident)?;
    if quoted_after(rhs).is_some() || rhs.starts_with('[') || rhs.starts_with('{') {
        return None;
    }
    ident_alias_rhs(rhs)
}

pub(super) fn ident_alias_rhs(rhs: &str) -> Option<String> {
    let (alias, rest) = take_ident(rhs)?;
    if alias == "Object" || alias == "new" {
        return None;
    }
    let rest = rest.trim_start();
    if rest.starts_with('.') || rest.starts_with('(') {
        return None;
    }
    Some(alias.to_string())
}

pub(super) fn object_keys_call(after: &str, file_src: &str) -> Result<Option<Vec<String>>, String> {
    let Some(rest) = after.strip_prefix("Object.keys(") else {
        return Ok(None);
    };
    let rest = rest.trim_start();
    let Some((ident, _)) = take_ident(rest) else {
        return Ok(None);
    };
    if let Some(keys) = object_keys_in(file_src, ident) {
        if !keys.is_empty() {
            return Ok(Some(keys));
        }
    }
    if let Some(keys) = object_keys_in(include_str!("../../../shim/data/spelldb.js"), ident) {
        if !keys.is_empty() {
            return Ok(Some(keys));
        }
    }
    catalog_option_values(ident)
}

fn object_keys_in(src: &str, ident: &str) -> Option<Vec<String>> {
    let rhs = const_eq_rhs(src, ident)?;
    quoted_keys_in_object(rhs)
}

fn quoted_keys_in_object(rhs: &str) -> Option<Vec<String>> {
    if !rhs.starts_with('{') {
        return None;
    }
    let end = find_matching_bracket(rhs, '{', '}')?;
    let mut rest = rhs[1..end].trim_start();
    let mut keys = Vec::new();
    while !rest.is_empty() {
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
            continue;
        }
        if rest.starts_with('[') {
            let e = find_matching_bracket(rest, '[', ']')?;
            rest = rest[e + 1..].trim_start().strip_prefix(':')?.trim_start();
            rest = skip_expression(rest)?.trim_start();
            if rest.starts_with(',') {
                rest = rest[1..].trim_start();
            }
            continue;
        }
        let (k, after_key) = if let Some((quoted, n)) = scan_quoted(rest) {
            (quoted, rest[n..].trim_start())
        } else if let Some((ident, after)) = take_ident(rest) {
            (ident.to_string(), after.trim_start())
        } else {
            break;
        };
        let after_colon = after_key.strip_prefix(':')?.trim_start();
        keys.push(k);
        rest = skip_expression(after_colon)?.trim_start();
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
        }
    }
    Some(keys)
}

pub(super) fn scan_setting_option_labels(value: &str, file_src: &str) -> Vec<String> {
    let value = value.trim_start();
    if let Some(labels) = parse_string_array(value) {
        return labels;
    }
    if let Some((ident, _)) = take_ident(value) {
        if let Some(rhs) = const_eq_rhs(file_src, ident) {
            if let Some(labels) = parse_string_record(rhs, file_src) {
                return labels;
            }
        }
    }
    Vec::new()
}

/// Values from a static `Record<string, string>` object, in declaration order.
/// Computed keys/values are accepted only when they resolve to string consts.
fn parse_string_record(rhs: &str, file_src: &str) -> Option<Vec<String>> {
    let s = rhs.trim_start();
    if !s.starts_with('{') {
        return None;
    }
    let end = find_matching_bracket(s, '{', '}')?;
    let mut rest = s[1..end].trim_start();
    let mut out = Vec::new();
    while !rest.is_empty() {
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
            continue;
        }
        let (_key, after_key) = parse_string_record_key(rest, file_src)?;
        let after_key = after_key.trim_start().strip_prefix(':')?.trim_start();
        let (value, n) = parse_string_record_value(after_key, file_src)?;
        out.push(value);
        rest = after_key[n..].trim_start();
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
        } else if !rest.is_empty() {
            return None;
        }
    }
    Some(out)
}

/// One `key:` head: a quoted key, a `[STRING_CONST]` computed key, or an
/// identifier key. Returns the key and the text right after it.
fn parse_string_record_key<'a>(rest: &'a str, file_src: &'a str) -> Option<(String, &'a str)> {
    if let Some((key, n)) = scan_quoted(rest) {
        return Some((key, &rest[n..]));
    }
    if let Some(after_open) = rest.strip_prefix('[') {
        let (ident, after_ident) = take_ident(after_open.trim_start())?;
        let after_ident = after_ident.trim_start();
        let after_close = after_ident.strip_prefix(']')?.trim_start();
        return Some((resolve_string_const_ident(file_src, ident)?, after_close));
    }
    let (key, after) = take_ident(rest)?;
    Some((key.to_string(), after))
}

/// The value after `:`: a quoted literal or a string-const identifier.
/// Returns the value and how many bytes the value consumed.
fn parse_string_record_value(after_key: &str, file_src: &str) -> Option<(String, usize)> {
    if let Some((value, n)) = scan_quoted(after_key) {
        return Some((value, n));
    }
    let (ident, after) = take_ident(after_key)?;
    let value = resolve_string_const_ident(file_src, ident)?;
    Some((value, after_key.len() - after.len()))
}
