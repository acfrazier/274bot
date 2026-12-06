use std::collections::HashMap;

use script::card::{
    catalog_option_table, is_revision_fact_option_ident, w1c_equipment_option_families,
};

use super::alchemy::take_empty_call_expression;
use super::consts::{parse_string_array_with_consts, resolve_string_array_ident};
use super::export::take_ident;
use super::records::{object_keys_call, resolve_string_const_ident, take_map_call};
use super::shop_db::resolve_preset_buyable_names;
use super::{find_matching_bracket, parse_string_array, quoted_after, scan_quoted, ItemOptionSpec};

pub(super) fn scan_setting_literal(
    value: &str,
    file_src: Option<&str>,
) -> Result<Option<String>, String> {
    let after = value.trim_start();
    if let Some(literal) = scan_literal_token(after) {
        return Ok(Some(literal));
    }
    if let Some(src) = file_src {
        if let Some((ident, _)) = take_ident(after) {
            if let Some(value) = resolve_string_const_ident(src, ident) {
                return Ok(Some(value));
            }
            if let Some(arr) = resolve_string_array_ident(src, ident)? {
                return Ok(Some(
                    serde_json::to_string(&arr).expect("string array default json"),
                ));
            }
        }
    }
    Ok(None)
}

/// Quoted string, boolean, or number literal token at the head of `after`.
fn scan_literal_token(after: &str) -> Option<String> {
    if let Some(value) = quoted_after(after) {
        return Some(value);
    }
    if after.starts_with("true") {
        return Some("true".to_string());
    }
    if after.starts_with("false") {
        return Some("false".to_string());
    }
    let num: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    if !num.is_empty() {
        return Some(num);
    }
    None
}

pub(super) fn setting_raw_value(value: &str) -> Option<String> {
    let value = value.trim_start();
    if let Some(value) = quoted_after(value) {
        return Some(value);
    }
    if value.starts_with('{') {
        let end = find_matching_bracket(value, '{', '}')?;
        return Some(value[..=end].to_string());
    }
    if value.starts_with('[') {
        let end = find_matching_bracket(value, '[', ']')?;
        return Some(value[..=end].to_string());
    }
    let atom = value
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
        .collect::<String>();
    (!atom.is_empty()).then_some(atom)
}

pub(super) fn parse_setting_identifier(value: &str) -> Option<String> {
    let value = value.trim_start();
    if let Some(value) = quoted_after(value) {
        return Some(value);
    }
    take_ident(value).map(|(ident, _)| ident.to_string())
}

/// Frozen `FireGiant.ts:78-81` and the other ranged cards combine selected
/// equipment families with a literal `Other`. Keep source order and fail
/// closed on an unknown spread rather than publishing only the literal tail.
pub(super) fn revision_fact_spread_options(raw: &str) -> Option<(String, Vec<String>)> {
    let inner = raw.strip_prefix('[')?.strip_suffix(']')?;
    if !inner.contains("...") {
        return None;
    }
    let mut families = Vec::new();
    let mut literals = Vec::new();
    for item in inner.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(ident) = item.strip_prefix("...") {
            w1c_equipment_option_families(ident)?;
            families.push(ident);
            if !literals.is_empty() {
                return None;
            }
        } else if let Some((value, n)) = scan_quoted(item) {
            if n != item.len() {
                return None;
            }
            literals.push(value);
        } else {
            return None;
        }
    }
    if families.is_empty() {
        return None;
    }
    Some((families.join(","), literals))
}

pub(super) fn inferred_options_from(
    options_ident: Option<&str>,
    options: &[String],
    item_option_spec: Option<&ItemOptionSpec>,
) -> Result<Option<String>, String> {
    if !options.is_empty() || item_option_spec.is_some() {
        return Ok(None);
    }
    let Some(ident) = options_ident else {
        return Ok(None);
    };
    if is_revision_fact_option_ident(ident)
        || catalog_option_table(ident)
            .map_err(|error| format!("{error:?}"))?
            .is_some()
    {
        return Ok(Some(ident.to_string()));
    }
    Ok(None)
}

pub(super) fn scan_setting_options(
    value: &str,
    file_src: &str,
    sources: Option<&HashMap<String, String>>,
) -> Result<Vec<String>, String> {
    let value = value.trim_start();
    if let Some(options) = scan_array_like_options(value, file_src)? {
        return Ok(options);
    }
    if let Some((ident, leftover)) = take_ident(value) {
        return scan_ident_options(ident, leftover.trim_start(), file_src, sources);
    }
    Ok(Vec::new())
}

/// Static array literal, plain string array, or `Object.keys(...)` form.
fn scan_array_like_options(value: &str, file_src: &str) -> Result<Option<Vec<String>>, String> {
    if let Some(arr) = parse_string_array_with_consts(value, file_src)? {
        return Ok(Some(arr));
    }
    if let Some(arr) = parse_string_array(value) {
        return Ok(Some(arr));
    }
    if let Some(keys) = object_keys_call(value, file_src)? {
        return Ok(Some(keys));
    }
    Ok(None)
}

/// Identifier-valued `options:` form: `.map(...)`, `presetBuyableNames()`,
/// a revision-fact ident, or a string-array alias.
fn scan_ident_options(
    ident: &str,
    leftover: &str,
    file_src: &str,
    sources: Option<&HashMap<String, String>>,
) -> Result<Vec<String>, String> {
    if leftover.starts_with(".map") {
        return Ok(take_map_call(ident, leftover, file_src)?
            .map(|(vals, _)| vals)
            .unwrap_or_default());
    }
    if ident == "presetBuyableNames" {
        if take_empty_call_expression(leftover).is_some() {
            return Ok(resolve_preset_buyable_names(file_src, sources).unwrap_or_default());
        }
        return Ok(Vec::new());
    }
    if leftover.starts_with('(') || leftover.starts_with('.') {
        return Ok(Vec::new());
    }
    if is_revision_fact_option_ident(ident) {
        return Ok(Vec::new());
    }
    Ok(resolve_string_array_ident(file_src, ident)?.unwrap_or_default())
}

pub(super) fn options_ident(value: &str) -> Option<&str> {
    let value = value.trim_start();
    if value.starts_with('[') || value.starts_with("Object.keys(") {
        return None;
    }
    let (ident, _) = take_ident(value)?;
    Some(ident)
}
