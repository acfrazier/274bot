use std::collections::HashMap;

use super::super::{lookup_source_ref, resolve_script_import_rel};
use super::consts::const_eq_rhs;
use super::object::{parse_settings_object, resolve_from_entries_settings};
use super::{find_matching_bracket, SettingDef};

/// Context for resolving sibling-module imports while parsing one card's
/// `SETTINGS` schema.
#[derive(Clone, Copy)]
pub(super) struct SettingsContext<'a> {
    pub(super) file_src: &'a str,
    pub(super) primary_rel: Option<&'a str>,
    pub(super) sources: Option<&'a HashMap<String, String>>,
}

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
    parse_settings_export(src, "SETTINGS", None, None)
}

/// Parse `export const NAME = { … }` into setting definitions.
/// Catalog golds type the export (`export const SETTINGS: SettingsSchema = {`).
pub(crate) fn parse_settings_export(
    file_src: &str,
    export_name: &str,
    primary_rel: Option<&str>,
    sources: Option<&HashMap<String, String>>,
) -> Result<Vec<SettingDef>, String> {
    let ctx = SettingsContext {
        file_src,
        primary_rel,
        sources,
    };
    let Some(obj) = settings_export_object(file_src, export_name, ctx) else {
        return Ok(Vec::new());
    };
    parse_settings_object(&obj, ctx)
}

fn setting_object_body(
    file_src: &str,
    export_name: &str,
    ctx: SettingsContext<'_>,
) -> Option<String> {
    settings_export_object(file_src, export_name, ctx).or_else(|| {
        let rhs = const_eq_rhs(file_src, export_name)?.trim_start();
        if !rhs.starts_with('{') {
            return None;
        }
        let obj_end = find_matching_bracket(rhs, '{', '}')?;
        Some(rhs[..=obj_end].to_string())
    })
}

/// Body of `export const NAME[: Type] = { … }` (or `Object.fromEntries(...)`),
/// including the braces.
fn settings_export_object(
    file_src: &str,
    export_name: &str,
    ctx: SettingsContext<'_>,
) -> Option<String> {
    let needle = format!("export const {export_name}");
    let idx = file_src.find(&needle)?;
    let mut after = file_src[idx + needle.len()..].trim_start();
    if after.starts_with(':') {
        after = skip_ts_type_to_eq(after)?;
    }
    let after = after.strip_prefix('=')?.trim_start();
    if after.starts_with('{') {
        let obj_end = find_matching_bracket(after, '{', '}')?;
        return Some(after[..=obj_end].to_string());
    }
    resolve_from_entries_settings(after, ctx)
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

/// Name-map only: inlined `export const` in the same file, same-directory
/// sibling imports (`import { SETTINGS as demons } from './JiveDemons.js'`),
/// or the host's `LOADOUT_SETTING` shim. Do not evaluate TypeScript.
pub(super) fn resolve_setting_ident(ctx: SettingsContext<'_>, ident: &str) -> Option<String> {
    if ident == "LOADOUT_SETTING" {
        return setting_object_body(
            include_str!("../../../shim/loadout_setting.js"),
            "LOADOUT_SETTING",
            ctx,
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
            ctx,
        );
    }
    if let Some(body) = resolve_imported_setting_ident(ctx, ident) {
        return Some(body);
    }
    setting_object_body(ctx.file_src, ident, ctx)
}

fn resolve_imported_setting_ident(ctx: SettingsContext<'_>, ident: &str) -> Option<String> {
    let primary_rel = ctx.primary_rel?;
    let sources = ctx.sources?;
    let primary_src = lookup_source_ref(sources, primary_rel)?;
    for import in crate::library::module_imports::module_imports(primary_src) {
        let Some(target_rel) = resolve_script_import_rel(primary_rel, &import.specifier) else {
            continue;
        };
        for (local, export_name) in import.bindings {
            if local != ident || export_name == "default" {
                continue;
            }
            let target_src = lookup_source_ref(sources, &target_rel)?;
            let target_ctx = SettingsContext {
                file_src: target_src,
                primary_rel: Some(&target_rel),
                sources: Some(sources),
            };
            return setting_object_body(target_src, &export_name, target_ctx);
        }
    }
    None
}
