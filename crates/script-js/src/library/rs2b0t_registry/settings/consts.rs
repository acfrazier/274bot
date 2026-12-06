use script::card::catalog_option_table;

use super::export::{skip_ts_type_to_eq, take_ident};
use super::records::{
    ident_alias_rhs, object_array_field_values, object_keys_call, quoted_object_const_field,
    resolve_string_const_ident, take_map_call,
};
use super::{find_matching_bracket, scan_quoted};

pub(super) fn catalog_option_values(ident: &str) -> Result<Option<Vec<String>>, String> {
    catalog_option_table(ident)
        .map(|rows| rows.map(rows_to_vec))
        .map_err(|error| format!("{error:?}"))
}

fn rows_to_vec(rows: &[String]) -> Vec<String> {
    rows.to_vec()
}

/// Static `const NAME = ['a', 'b']` (or a same-file / shim alias of one).
/// Does not evaluate `Object.keys(...)` or other TypeScript.
pub(super) fn resolve_string_array_ident(
    file_src: &str,
    ident: &str,
) -> Result<Option<Vec<String>>, String> {
    resolve_string_array_ident_visited(file_src, ident, &mut Vec::new())
}

fn resolve_string_array_ident_visited(
    file_src: &str,
    ident: &str,
    stack: &mut Vec<String>,
) -> Result<Option<Vec<String>>, String> {
    if stack.iter().any(|s| s == ident) {
        return Ok(None);
    }
    stack.push(ident.to_string());
    if let Some(arr) = string_array_literal_in(file_src, ident)? {
        return Ok(Some(arr));
    }
    if let Some(alias) = string_array_alias_in(file_src, ident) {
        return resolve_string_array_ident_visited(file_src, &alias, stack);
    }
    for shim in [
        include_str!("../../../shim/banking.js"),
        include_str!("../../../shim/combat_style.js"),
        include_str!("../../../shim/data/pickpocket_targets.js"),
        include_str!("../../../shim/food.js"),
        include_str!("../../../shim/steal_rules.js"),
    ] {
        if let Some(resolved) = resolve_string_array_in_shim(shim, ident, stack)? {
            return Ok(resolved);
        }
    }
    if let Some(rhs) = const_eq_rhs(file_src, ident) {
        let trimmed = rhs.trim_start();
        if let Some(arr) = mapped_or_labels_from_rhs(trimmed, file_src)? {
            return Ok(Some(arr));
        }
    }
    catalog_option_values(ident)
}

/// A mapped/keys RHS, else a `label`-field object array, in that order.
fn mapped_or_labels_from_rhs(trimmed: &str, file_src: &str) -> Result<Option<Vec<String>>, String> {
    if let Some(arr) = parse_mapped_or_keys_rhs(trimmed, file_src)? {
        return Ok(Some(arr));
    }
    if let Some(labels) = object_array_field_values(trimmed, "label", file_src) {
        return Ok(Some(labels));
    }
    Ok(None)
}

/// Literal array, alias chain, or mapped/keys RHS inside one shim source.
fn resolve_string_array_in_shim(
    shim: &str,
    ident: &str,
    stack: &mut Vec<String>,
) -> Result<Option<Option<Vec<String>>>, String> {
    if let Some(arr) = string_array_literal_in(shim, ident)? {
        return Ok(Some(Some(arr)));
    }
    if let Some(alias) = string_array_alias_in(shim, ident) {
        return Ok(Some(resolve_string_array_ident_visited(
            shim, &alias, stack,
        )?));
    }
    if let Some(rhs) = const_eq_rhs(shim, ident) {
        if let Some(arr) = parse_mapped_or_keys_rhs(rhs.trim_start(), shim)? {
            return Ok(Some(Some(arr)));
        }
    }
    Ok(None)
}

fn parse_mapped_or_keys_rhs(rhs: &str, file_src: &str) -> Result<Option<Vec<String>>, String> {
    if let Some(keys) = object_keys_call(rhs, file_src)? {
        return Ok(Some(keys));
    }
    if let Some((base, after)) = take_ident(rhs) {
        if after.trim_start().starts_with(".map") {
            if let Some((vals, _)) = take_map_call(base, after.trim_start(), file_src)? {
                return Ok(Some(vals));
            }
        }
    }
    Ok(None)
}

pub(super) fn const_eq_rhs<'a>(src: &'a str, ident: &str) -> Option<&'a str> {
    let needles = [format!("export const {ident}"), format!("const {ident}")];
    for needle in needles {
        let mut search = src;
        while let Some(idx) = search.find(&needle) {
            let abs = src.len() - search.len() + idx;
            let after = &search[idx + needle.len()..];
            let cont = after
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
            if cont || !const_decl_is_live(src, abs) {
                search = &search[idx + 1..];
                continue;
            }
            let mut rest = after.trim_start();
            if rest.starts_with(':') {
                rest = skip_ts_type_to_eq(rest)?;
            }
            let rest = rest.strip_prefix('=')?.trim_start();
            return Some(rest);
        }
    }
    None
}

/// `const` / `export const` at `idx` is a live declaration, not a comment.
fn const_decl_is_live(src: &str, idx: usize) -> bool {
    let line_start = src[..idx].rfind('\n').map(|i| i + 1).unwrap_or(0);
    if !src[line_start..idx].trim().is_empty() {
        return false;
    }
    !in_unclosed_block_comment(&src[..idx])
}

fn in_unclosed_block_comment(before: &str) -> bool {
    let bytes = before.as_bytes();
    let mut i = 0;
    let mut in_block = false;
    let mut in_line = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_line {
            if b == b'\n' {
                in_line = false;
            }
            i += 1;
            continue;
        }
        if in_block {
            if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                in_block = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            in_line = true;
            i += 2;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            in_block = true;
            i += 2;
            continue;
        }
        i += 1;
    }
    in_block
}

fn string_array_literal_in(src: &str, ident: &str) -> Result<Option<Vec<String>>, String> {
    let Some(rhs) = const_eq_rhs(src, ident) else {
        return Ok(None);
    };
    parse_string_array_with_consts(rhs, src)
}

/// Parse a string array whose elements are literals, string consts, or a
/// recognized finite `...IDENT` / `...IDENT.map(p => p.field)` spread.
/// `.map(... .key)` stays unresolved so high-alchemy `item_option_spec`
/// keeps ownership. Anything else dynamic remains unresolved.
pub(super) fn parse_string_array_with_consts(
    rhs: &str,
    file_src: &str,
) -> Result<Option<Vec<String>>, String> {
    let s = rhs.trim_start();
    if !s.starts_with('[') {
        return Ok(None);
    }
    let Some(end) = find_matching_bracket(s, '[', ']') else {
        return Ok(None);
    };
    let mut rest = s[1..end].trim_start();
    let mut out = Vec::new();
    while !rest.is_empty() {
        let Some((values, after)) = parse_string_array_element(rest, file_src)? else {
            return Ok(None);
        };
        out.extend(values);
        rest = after.trim_start();
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
        } else if !rest.is_empty() {
            return Ok(None);
        }
    }
    Ok(Some(out))
}

/// One element: a `...spread`, a quoted literal, or an identifier form.
fn parse_string_array_element<'a>(
    rest: &'a str,
    file_src: &'a str,
) -> Result<Option<(Vec<String>, &'a str)>, String> {
    if let Some(stripped) = rest.strip_prefix("...") {
        return parse_spread_element(stripped, file_src);
    }
    if let Some((value, n)) = scan_quoted(rest) {
        return Ok(Some((vec![value], &rest[n..])));
    }
    parse_ident_element(rest, file_src)
}

fn parse_spread_element<'a>(
    after_dots: &'a str,
    file_src: &'a str,
) -> Result<Option<(Vec<String>, &'a str)>, String> {
    let after_dots = after_dots.trim_start();
    let Some((ident, after)) = take_ident(after_dots) else {
        return Ok(None);
    };
    let after = after.trim_start();
    if after.starts_with(".map") {
        let Some((vals, after_map)) = take_map_call(ident, after, file_src)? else {
            return Ok(None);
        };
        return Ok(Some((vals, after_map)));
    }
    let Some(vals) = resolve_string_array_ident(file_src, ident)? else {
        return Ok(None);
    };
    Ok(Some((vals, after)))
}

fn parse_ident_element<'a>(
    rest: &'a str,
    file_src: &'a str,
) -> Result<Option<(Vec<String>, &'a str)>, String> {
    let Some((ident, after)) = take_ident(rest) else {
        return Ok(None);
    };
    let after = after.trim_start();
    if after.starts_with(".map") {
        let Some((vals, after_map)) = take_map_call(ident, after, file_src)? else {
            return Ok(None);
        };
        return Ok(Some((vals, after_map)));
    }
    if let Some(after_dot) = after.strip_prefix('.') {
        return parse_field_element(file_src, ident, after_dot);
    }
    let Some(value) = resolve_string_const_ident(file_src, ident) else {
        return Ok(None);
    };
    Ok(Some((vec![value], after)))
}

fn parse_field_element<'a>(
    file_src: &'a str,
    ident: &'a str,
    after_dot: &'a str,
) -> Result<Option<(Vec<String>, &'a str)>, String> {
    let after_dot = after_dot.trim_start();
    let Some((field, after_field)) = take_ident(after_dot) else {
        return Ok(None);
    };
    let Some(value) = quoted_object_const_field(file_src, ident, field) else {
        return Ok(None);
    };
    Ok(Some((vec![value], after_field)))
}

fn string_array_alias_in(src: &str, ident: &str) -> Option<String> {
    let rhs = const_eq_rhs(src, ident)?;
    if rhs.starts_with('[') {
        return None;
    }
    ident_alias_rhs(rhs)
}
