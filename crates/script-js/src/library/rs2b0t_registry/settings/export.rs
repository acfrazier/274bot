use std::collections::HashMap;

use super::consts::const_eq_rhs;
use super::object::parse_settings_object;
use super::{find_matching_bracket, SettingDef};

/// File-Load SETTINGS: static `export const SETTINGS = { … }` parse.
/// No V8. Identifier-valued fields that the scanner cannot inline stay
/// empty rather than aborting the walk; an unresolvable object spread inside
/// a setting definition fails closed.
pub fn settings_schema_from_source(src: &str) -> Vec<SettingDef> {
    try_settings_schema_from_source(src).unwrap_or_default()
}

/// Fallible static `export const SETTINGS = { … }` parse. Refuses any setting
/// definition whose object spread cannot be resolved.
pub fn try_settings_schema_from_source(src: &str) -> Result<Vec<SettingDef>, String> {
    parse_settings_export(src, "SETTINGS", None)
}

/// Parse `export const NAME = { … }` into setting definitions.
/// Catalog golds type the export (`export const SETTINGS: SettingsSchema = {`).
pub(crate) fn parse_settings_export(
    file_src: &str,
    export_name: &str,
    sources: Option<&HashMap<String, String>>,
) -> Result<Vec<SettingDef>, String> {
    let Some(obj) = settings_export_object(file_src, export_name) else {
        return Ok(Vec::new());
    };
    parse_settings_object(obj, file_src, sources)
}

fn setting_object_body(file_src: &str, export_name: &str) -> Option<String> {
    settings_export_object(file_src, export_name)
        .or_else(|| {
            let rhs = const_eq_rhs(file_src, export_name)?.trim_start();
            if !rhs.starts_with('{') {
                return None;
            }
            let obj_end = find_matching_bracket(rhs, '{', '}')?;
            Some(&rhs[..=obj_end])
        })
        .map(str::to_string)
}

/// Body of `export const NAME[: Type] = { … }`, including the braces.
fn settings_export_object<'a>(file_src: &'a str, export_name: &str) -> Option<&'a str> {
    let needle = format!("export const {export_name}");
    let idx = file_src.find(&needle)?;
    let mut after = file_src[idx + needle.len()..].trim_start();
    if after.starts_with(':') {
        after = skip_ts_type_to_eq(after)?;
    }
    let after = after.strip_prefix('=')?.trim_start();
    let obj_end = find_matching_bracket(after, '{', '}')?;
    Some(&after[..=obj_end])
}

/// `s` starts with `:`. Return the suffix at the assignment `=`, or `None`.
pub(super) fn skip_ts_type_to_eq(s: &str) -> Option<&str> {
    let mut angle = 0i32;
    let mut paren = 0i32;
    let mut square = 0i32;
    for (i, c) in s.char_indices() {
        match c {
            '<' => angle += 1,
            '>' => angle = angle.saturating_sub(1),
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => square += 1,
            ']' => square = square.saturating_sub(1),
            '=' if i > 0 && angle == 0 && paren == 0 && square == 0 => {
                return Some(&s[i..]);
            }
            _ => {}
        }
    }
    None
}

pub(super) fn take_ident(s: &str) -> Option<(&str, &str)> {
    let n = s
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$')
        .count();
    if n == 0 {
        None
    } else {
        Some((&s[..n], &s[n..]))
    }
}

/// Name-map only: inlined `export const` in the same file, or the host's
/// `LOADOUT_SETTING` shim. Do not evaluate TypeScript identifiers.
pub(super) fn resolve_setting_ident(file_src: &str, ident: &str) -> Option<String> {
    if ident == "LOADOUT_SETTING" {
        return setting_object_body(
            include_str!("../../../shim/loadout_setting.js"),
            "LOADOUT_SETTING",
        );
    }
    if ident == "PERIODIC_BANK_SETTINGS" {
        return Some(
            serde_json::to_string(&script::bank::PERIODIC_SETTINGS)
                .expect("the fixed bank settings fact serializes"),
        );
    }
    // Frozen `src/bot/api/combat/rangedSettings.ts:3-6`: the imported
    // static settings spread is shared with the shim's name map.
    if ident == "CUSTOM_RANGED_SETTINGS" {
        return setting_object_body(
            include_str!("../../../shim/ranged_settings.js"),
            "CUSTOM_RANGED_SETTINGS",
        );
    }
    setting_object_body(file_src, ident)
}
