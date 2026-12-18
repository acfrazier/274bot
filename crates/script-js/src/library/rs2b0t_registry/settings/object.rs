use std::collections::HashMap;
use std::iter::Peekable;
use std::str::Chars;

use super::alchemy::scan_item_option_spec;
use super::consts::{const_eq_rhs, resolve_string_array_ident};
use super::export::{resolve_setting_ident, take_ident, SettingsContext};
use super::records::{resolve_string_const_ident, scan_setting_option_labels};
use super::values::{
    inferred_options_from, options_ident, parse_setting_identifier, revision_fact_spread_options,
    scan_setting_literal, scan_setting_options, setting_raw_value,
};
use super::{find_matching_bracket, quoted_after, scan_quoted, ItemOptionSpec, SettingDef};

pub(super) fn parse_settings_object(
    obj: &str,
    ctx: SettingsContext<'_>,
) -> Result<Vec<SettingDef>, String> {
    let inner = obj.trim();
    let inner = inner.strip_prefix('{').unwrap_or(inner);
    let inner = inner.strip_suffix('}').unwrap_or(inner);
    let mut out = Vec::new();
    let mut rest = inner;
    while !rest.trim().is_empty() {
        rest = rest.trim_start();
        if rest.starts_with('}') || rest.is_empty() {
            break;
        }
        if let Some(after_dots) = rest.strip_prefix("...") {
            let expr = after_dots.trim_start();
            if let Some(body) = resolve_spread_settings(expr, ctx) {
                out.extend(parse_settings_object(&body, ctx)?);
            }
            let Some(after_expr) = skip_expression(expr) else {
                break;
            };
            rest = after_expr.trim_start();
            if rest.starts_with(',') {
                rest = &rest[1..];
            }
            continue;
        }
        let Some((def, after_value)) = parse_named_setting_entry(rest, ctx)? else {
            break;
        };
        if let Some(def) = def {
            out.push(def);
        }
        rest = after_value.trim_start();
        if rest.starts_with(',') {
            rest = &rest[1..];
        }
    }
    Ok(out)
}

/// One `id: …` entry of the object body. `Ok(None)` stops the walk; the
/// inner `Option<SettingDef>` is `None` for an entry the scanner skips
/// without publishing a definition.
fn parse_named_setting_entry<'a>(
    rest: &'a str,
    ctx: SettingsContext<'_>,
) -> Result<Option<(Option<SettingDef>, &'a str)>, String> {
    let Some(colon) = rest.find(':') else {
        return Ok(None);
    };
    let id = rest[..colon]
        .trim()
        .trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
        .to_string();
    if id.is_empty() {
        return Ok(None);
    }
    let after_colon = rest[colon + 1..].trim_start();
    if after_colon.starts_with('{') {
        return parse_braced_entry(&id, after_colon, ctx);
    }
    if let Some((ident, after_ident)) = take_ident(after_colon) {
        let leftover = after_ident.trim_start();
        if !leftover.starts_with('.') && !leftover.starts_with('(') {
            if let Some(body) = resolve_setting_ident(ctx, ident) {
                let def = parse_setting_def(&id, &body, ctx)?;
                return Ok(Some((Some(def), after_ident)));
            }
        }
    }
    let Some(after_expr) = skip_expression(after_colon) else {
        return Ok(None);
    };
    Ok(Some((None, after_expr)))
}

/// The `{ … }` object value of an entry: its definition, or `None` when the
/// braces never close (the entry is skipped, not published).
fn parse_braced_entry<'a>(
    id: &str,
    after_colon: &'a str,
    ctx: SettingsContext<'_>,
) -> Result<Option<(Option<SettingDef>, &'a str)>, String> {
    let Some(end) = find_matching_bracket(after_colon, '{', '}') else {
        return Ok(None);
    };
    let def = parse_setting_def(id, &after_colon[..=end], ctx)?;
    Ok(Some((Some(def), &after_colon[end + 1..])))
}

/// Bare `...IDENT` or `...Object.fromEntries(…)`.
/// Unknown call expressions stay unresolved; the caller still skips them.
fn resolve_spread_settings(expr: &str, ctx: SettingsContext<'_>) -> Option<String> {
    let expr = expr.trim_start();
    if let Some((ident, after)) = take_ident(expr) {
        let after = after.trim_start();
        if !after.starts_with('.') && !after.starts_with('(') {
            return resolve_setting_ident(ctx, ident);
        }
    }
    resolve_from_entries_settings(expr, ctx)
}

pub(super) fn resolve_from_entries_settings(
    expr: &str,
    ctx: SettingsContext<'_>,
) -> Option<String> {
    let rest = expr.strip_prefix("Object")?.trim_start();
    let rest = rest.strip_prefix('.')?.trim_start();
    let rest = rest.strip_prefix("fromEntries")?.trim_start();
    let rest = rest.strip_prefix('(')?.trim_start();
    if let Some(body) = resolve_object_entries_arg(rest, ctx) {
        return Some(body);
    }
    resolve_key_list_map_arg(rest, ctx)
}

fn resolve_object_entries_arg(arg: &str, ctx: SettingsContext<'_>) -> Option<String> {
    let rest = arg.strip_prefix("Object")?.trim_start();
    let rest = rest.strip_prefix('.')?.trim_start();
    let rest = rest.strip_prefix("entries")?.trim_start();
    let rest = rest.strip_prefix('(')?.trim_start();
    let (ident, _) = take_ident(rest)?;
    resolve_setting_ident(ctx, ident)
}

/// `KEYS_IDENT.map(param => [param, OBJ_IDENT[param]!])` picked from `OBJ_IDENT`.
fn resolve_key_list_map_arg(arg: &str, ctx: SettingsContext<'_>) -> Option<String> {
    let (keys_ident, obj_ident) = parse_key_list_map_idents(arg)?;
    let keys = resolve_string_array_ident(ctx.file_src, keys_ident)
        .ok()
        .flatten()?;
    let parent_body = resolve_setting_ident(ctx, obj_ident)?;
    let mut picked = Vec::with_capacity(keys.len());
    for key in keys {
        let value = setting_property_value(&parent_body, &key)?;
        picked.push(format!("{key}: {value}"));
    }
    Some(format!("{{ {} }}", picked.join(", ")))
}

fn parse_key_list_map_idents(arg: &str) -> Option<(&str, &str)> {
    let (keys_ident, after) = take_ident(arg)?;
    let rest = after.trim_start().strip_prefix('.')?.trim_start();
    let rest = rest.strip_prefix("map")?.trim_start();
    let rest = rest.strip_prefix('(')?.trim_start();
    let rest = rest.strip_prefix('(').unwrap_or(rest).trim_start();
    let (param, after_param) = take_ident(rest)?;
    let rest = after_param.trim_start();
    let rest = rest.strip_prefix(')').unwrap_or(rest).trim_start();
    let rest = rest.strip_prefix("=>")?.trim_start();
    let rest = rest.strip_prefix('[')?.trim_start();
    let (first, after_first) = take_ident(rest)?;
    if first != param {
        return None;
    }
    let rest = after_first.trim_start().strip_prefix(',')?.trim_start();
    let (obj_ident, after_obj) = take_ident(rest)?;
    let rest = after_obj.trim_start().strip_prefix('[')?.trim_start();
    let (idx, _) = take_ident(rest)?;
    if idx != param {
        return None;
    }
    Some((keys_ident, obj_ident))
}

/// Advance past one primary expression and its `.ident` / `(…)` / `[…]`
/// postfix so an unsupported spread cannot swallow the next field.
pub(super) fn skip_expression(s: &str) -> Option<&str> {
    let mut rest = s.trim_start();
    if rest.is_empty() {
        return None;
    }
    if let Some(after_new) = rest.strip_prefix("new ") {
        rest = after_new.trim_start();
    }
    let rest = skip_primary_expression(rest)?;
    skip_expression_postfix(rest)
}

/// The primary expression itself: object, array, call, string, identifier
/// or number literal.
fn skip_primary_expression(rest: &str) -> Option<&str> {
    match rest.chars().next() {
        Some('{') => skip_bracketed(rest, '{', '}'),
        Some('[') => skip_bracketed(rest, '[', ']'),
        Some('(') => skip_bracketed(rest, '(', ')'),
        _ => {
            if let Some((_, n)) = scan_quoted(rest) {
                return Some(&rest[n..]);
            }
            if let Some((_, after)) = take_ident(rest) {
                return Some(after);
            }
            if rest.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '.') {
                return Some(rest.trim_start_matches(|c: char| {
                    c.is_ascii_digit() || c == '.' || c == '-' || c == 'e' || c == 'E'
                }));
            }
            None
        }
    }
}

/// The text after a balanced `{ … }`, `[…]`, or `(…)` group.
fn skip_bracketed(rest: &str, open: char, close: char) -> Option<&str> {
    let end = find_matching_bracket(rest, open, close)?;
    Some(&rest[end + 1..])
}

/// `.ident` / `(…)` / `[…]` postfixes after the primary.
fn skip_expression_postfix(mut rest: &str) -> Option<&str> {
    loop {
        rest = rest.trim_start();
        if let Some(after_dot) = rest.strip_prefix('.') {
            let after_dot = after_dot.trim_start();
            let Some((_, after_ident)) = take_ident(after_dot) else {
                break;
            };
            rest = after_ident;
            continue;
        }
        if rest.starts_with('(') {
            let end = find_matching_bracket(rest, '(', ')')?;
            rest = &rest[end + 1..];
            continue;
        }
        if rest.starts_with('[') {
            let end = find_matching_bracket(rest, '[', ']')?;
            rest = &rest[end + 1..];
            continue;
        }
        break;
    }
    Some(rest)
}

/// The `options` / `optionsFrom` / item-option-spec trio of one definition.
struct SettingOptions {
    options: Vec<String>,
    options_from: Option<String>,
    item_option_spec: Option<ItemOptionSpec>,
}

fn parse_setting_def(id: &str, obj: &str, ctx: SettingsContext<'_>) -> Result<SettingDef, String> {
    let expanded = expand_setting_object(id, obj, ctx)?;
    let obj = expanded.as_str();
    let file_src = ctx.file_src;
    let ty = quoted_property(obj, "type").unwrap_or_default();
    if ty.is_empty() {
        return Err(format!("setting '{id}': missing setting type"));
    }
    let SettingOptions {
        options,
        options_from,
        item_option_spec,
    } = parse_setting_options(obj, file_src, ctx.sources)?;
    let default = setting_property_value(obj, "default")
        .map(|value| scan_setting_literal(&value, Some(file_src)))
        .transpose()?
        .flatten();
    let min = setting_bound(obj, "min")?;
    let max = setting_bound(obj, "max")?;
    let step = setting_bound(obj, "step")?;
    Ok(SettingDef {
        id: id.to_string(),
        ty,
        default,
        label: quoted_property(obj, "label"),
        min,
        max,
        step,
        options,
        option_labels: option_labels_of(obj, file_src),
        group: quoted_property(obj, "group"),
        show_if: scan_key_show_if(obj, file_src),
        options_from,
        csv_toggle: csv_toggle_of(obj),
        help: quoted_property(obj, "help"),
        item_option_spec,
    })
}

/// A quoted string property value, or `None`.
fn quoted_property(obj: &str, key: &str) -> Option<String> {
    setting_property_value(obj, key).and_then(|value| quoted_after(&value))
}

/// The `optionLabels` array of a definition.
fn option_labels_of(obj: &str, file_src: &str) -> Vec<String> {
    setting_property_value(obj, "optionLabels")
        .map(|value| scan_setting_option_labels(&value, file_src))
        .unwrap_or_default()
}

/// The `csvToggle` raw value of a definition.
fn csv_toggle_of(obj: &str) -> Option<String> {
    setting_property_value(obj, "csvToggle").and_then(|value| setting_raw_value(&value))
}

fn parse_setting_options(
    obj: &str,
    file_src: &str,
    sources: Option<&HashMap<String, String>>,
) -> Result<SettingOptions, String> {
    let options_value = setting_property_value(obj, "options");
    let options_ident = options_value.as_deref().and_then(options_ident);
    let mixed = options_value
        .as_deref()
        .and_then(revision_fact_spread_options);
    let options = if let Some((_, values)) = &mixed {
        values.clone()
    } else if let Some(value) = options_value.as_deref() {
        scan_setting_options(value, file_src, sources)?
    } else {
        Vec::new()
    };
    let item_option_spec = if options.is_empty() && mixed.is_none() {
        options_ident.and_then(|ident| scan_item_option_spec(ident, file_src))
    } else {
        None
    };
    let options_from = resolve_options_from(
        obj,
        mixed.as_ref(),
        options_ident,
        &options,
        item_option_spec.as_ref(),
    )?;
    Ok(SettingOptions {
        options,
        options_from,
        item_option_spec,
    })
}

fn resolve_options_from(
    obj: &str,
    mixed: Option<&(String, Vec<String>)>,
    options_ident: Option<&str>,
    options: &[String],
    item_option_spec: Option<&ItemOptionSpec>,
) -> Result<Option<String>, String> {
    let explicit = mixed
        .map(|(from, _)| from.clone())
        .or_else(|| explicit_options_from(obj));
    match explicit {
        Some(from) => Ok(Some(from)),
        None => inferred_options_from(options_ident, options, item_option_spec),
    }
}

/// The `optionsFrom` property's identifier, when present.
fn explicit_options_from(obj: &str) -> Option<String> {
    setting_property_value(obj, "optionsFrom").and_then(|value| parse_setting_identifier(&value))
}

/// A `min` / `max` / `step` bound: a literal or a string-const / array ref.
fn setting_bound(obj: &str, key: &str) -> Result<Option<String>, String> {
    Ok(setting_property_value(obj, key)
        .map(|value| scan_setting_literal(&value, None))
        .transpose()?
        .flatten())
}

/// Expand `...IDENT` and `...OBJ.PROP[!]` spreads inside a setting definition
/// `{ … }` in left-to-right declaration order so later keys override spread
/// keys and later spreads override earlier keys (JS object-spread semantics).
/// Fails closed on any unresolvable or cyclic spread.
fn expand_setting_object(id: &str, obj: &str, ctx: SettingsContext<'_>) -> Result<String, String> {
    let mut entries = Vec::new();
    let mut visited = Vec::new();
    collect_setting_entries(id, obj, ctx, &mut visited, &mut entries)?;
    let joined = entries
        .into_iter()
        .map(|(_, raw_kv)| raw_kv)
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!("{{ {joined} }}"))
}

fn collect_setting_entries(
    id: &str,
    obj: &str,
    ctx: SettingsContext<'_>,
    visited: &mut Vec<String>,
    entries: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let raw_entries = split_top_level_object_entries(obj)
        .ok_or_else(|| format!("setting '{id}': malformed setting object"))?;
    for raw_entry in raw_entries {
        let entry = raw_entry.trim();
        if entry.is_empty() {
            continue;
        }
        if entry.starts_with("...") {
            collect_spread_setting_entry(id, entry, ctx, visited, entries)?;
            continue;
        }
        let (key, after_key) = parse_setting_entry_key(entry)
            .ok_or_else(|| format!("setting '{id}': malformed property '{entry}'"))?;
        let Some(after_colon) = after_key.trim_start().strip_prefix(':') else {
            return Err(format!("setting '{id}': malformed property '{entry}'"));
        };
        let val_slice = after_colon.trim();
        upsert_setting_entry(entries, key.clone(), format!("{key}: {val_slice}"));
    }
    Ok(())
}

/// A `...IDENT` or `...OBJ.PROP[!]` spread entry: resolve it, guard against
/// cycles, and recurse.
fn collect_spread_setting_entry(
    id: &str,
    entry: &str,
    ctx: SettingsContext<'_>,
    visited: &mut Vec<String>,
    entries: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let raw_expr = entry[3..].trim();
    let (visit_key, spread_body) = resolve_spread_entry_body(id, raw_expr, ctx, visited)?;
    visited.push(visit_key);
    collect_setting_entries(id, &spread_body, ctx, visited, entries)?;
    visited.pop();
    Ok(())
}

fn resolve_spread_entry_body(
    id: &str,
    raw_expr: &str,
    ctx: SettingsContext<'_>,
    visited: &[String],
) -> Result<(String, String), String> {
    let expr = raw_expr.trim_end_matches('!').trim();
    let Some((ident, rest)) = take_ident(expr) else {
        return Err(format!(
            "setting '{id}': unresolvable spread '...{raw_expr}'"
        ));
    };
    let rest = rest.trim();
    if let Some(after_dot) = rest.strip_prefix('.') {
        let Some((prop, tail)) = take_ident(after_dot.trim_start()) else {
            return Err(format!(
                "setting '{id}': unresolvable spread '...{raw_expr}'"
            ));
        };
        if !tail.trim().is_empty() {
            return Err(format!(
                "setting '{id}': unresolvable spread '...{raw_expr}'"
            ));
        }
        let key = format!("{ident}.{prop}");
        if visited.iter().any(|seen| seen == &key) {
            return Err(format!("setting '{id}': cyclic spread '...{raw_expr}'"));
        }
        let body = resolve_setting_ident(ctx, ident)
            .and_then(|parent| setting_property_value(&parent, prop))
            .ok_or_else(|| format!("setting '{id}': unresolvable spread '...{raw_expr}'"))?;
        return Ok((key, body));
    }
    if !rest.is_empty() || matches!(ident, "PERIODIC_BANK_SETTINGS" | "CUSTOM_RANGED_SETTINGS") {
        return Err(format!(
            "setting '{id}': unresolvable spread '...{raw_expr}'"
        ));
    }
    if visited.iter().any(|seen| seen == ident) {
        return Err(format!("setting '{id}': cyclic spread '...{ident}'"));
    }
    let body = resolve_setting_ident(ctx, ident)
        .ok_or_else(|| format!("setting '{id}': unresolvable spread '...{ident}'"))?;
    Ok((ident.to_string(), body))
}

/// The quoted-or-identifier key of one setting entry.
fn parse_setting_entry_key(entry: &str) -> Option<(String, &str)> {
    if let Some((quoted, n)) = scan_quoted(entry) {
        return Some((quoted, &entry[n..]));
    }
    let (ident, after) = take_ident(entry)?;
    Some((ident.to_string(), after))
}

fn upsert_setting_entry(entries: &mut Vec<(String, String)>, key: String, raw_kv: String) {
    if let Some(pos) = entries.iter().position(|(k, _)| k == &key) {
        entries.remove(pos);
    }
    entries.push((key, raw_kv));
}

fn split_top_level_object_entries(obj: &str) -> Option<Vec<String>> {
    let trimmed = obj.trim();
    let inner = trimmed.strip_prefix('{')?.strip_suffix('}')?;
    let mut scanner = EntryScanner::default();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        scanner.feed(c, &mut chars)?;
    }
    scanner.finish()
}

/// Top-level object-entry scanner: tracks string literals, comments, and
/// nesting depth while splitting an object body into entries.
#[derive(Default)]
struct EntryScanner {
    out: Vec<String>,
    current: String,
    depths: ScanDepths,
    in_str: Option<char>,
}

impl EntryScanner {
    /// Feed one character; `None` when a string escape runs off the end or a
    /// closing bracket unbalances the nesting.
    fn feed(&mut self, c: char, chars: &mut Peekable<Chars>) -> Option<()> {
        if let Some(quote) = self.in_str {
            self.current.push(c);
            if c == '\\' {
                let escaped = chars.next()?;
                self.current.push(escaped);
            } else if c == quote {
                self.in_str = None;
            }
            return Some(());
        }
        if c == '/' && chars.peek() == Some(&'/') {
            chars.next();
            self.skip_line_comment(chars);
            return Some(());
        }
        if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            self.skip_block_comment(chars)?;
            return Some(());
        }
        self.feed_plain(c)?;
        Some(())
    }

    /// One character outside a string literal or comment.
    fn feed_plain(&mut self, c: char) -> Option<()> {
        match c {
            '\'' | '"' | '`' => {
                self.in_str = Some(c);
                self.current.push(c);
            }
            '{' | '[' | '(' => {
                self.depths.open(c);
                self.current.push(c);
            }
            '}' | ']' | ')' => {
                self.depths.close(c)?;
                self.current.push(c);
            }
            ',' if self.depths.is_top_level() => self.split_entry(),
            _ => self.current.push(c),
        }
        Some(())
    }

    /// End the current entry at a top-level comma.
    fn split_entry(&mut self) {
        let entry = self.current.trim();
        if !entry.is_empty() {
            self.out.push(entry.to_string());
        }
        self.current.clear();
    }

    /// A `//` line comment through its newline, if any.
    fn skip_line_comment(&mut self, chars: &mut Peekable<Chars>) {
        for nc in chars.by_ref() {
            if nc == '\n' {
                self.current.push('\n');
                break;
            }
        }
    }

    /// A `/* … */` block comment, replaced by one space. `None` when the
    /// comment never closes.
    fn skip_block_comment(&mut self, chars: &mut Peekable<Chars>) -> Option<()> {
        while let Some(nc) = chars.next() {
            if nc == '*' && chars.peek() == Some(&'/') {
                chars.next();
                self.current.push(' ');
                return Some(());
            }
        }
        None
    }

    /// The entries plus the trailing entry after the last character.
    fn finish(self) -> Option<Vec<String>> {
        if self.in_str.is_some() || !self.depths.is_top_level() {
            return None;
        }
        let mut out = self.out;
        let tail = self.current.trim();
        if !tail.is_empty() {
            out.push(tail.to_string());
        }
        Some(out)
    }
}

/// Brace / bracket / paren nesting of the top-level object scanner.
#[derive(Default)]
struct ScanDepths {
    brace: i32,
    bracket: i32,
    paren: i32,
}

impl ScanDepths {
    fn open(&mut self, c: char) {
        match c {
            '{' => self.brace += 1,
            '[' => self.bracket += 1,
            _ => self.paren += 1,
        }
    }

    fn close(&mut self, c: char) -> Option<()> {
        match c {
            '}' => {
                self.brace -= 1;
                if self.brace < 0 {
                    return None;
                }
            }
            ']' => {
                self.bracket -= 1;
                if self.bracket < 0 {
                    return None;
                }
            }
            _ => {
                self.paren -= 1;
                if self.paren < 0 {
                    return None;
                }
            }
        }
        Some(())
    }

    fn is_top_level(&self) -> bool {
        self.brace == 0 && self.bracket == 0 && self.paren == 0
    }
}

fn setting_property_value(obj: &str, key: &str) -> Option<String> {
    for entry in split_top_level_object_entries(obj)? {
        let entry = entry.trim();
        let (entry_key, after_key) = if let Some((quoted, n)) = scan_quoted(entry) {
            (quoted, &entry[n..])
        } else if let Some((ident, after)) = take_ident(entry) {
            (ident.to_string(), after)
        } else {
            continue;
        };
        if entry_key != key {
            continue;
        }
        return after_key
            .trim_start()
            .strip_prefix(':')
            .map(|value| value.trim().to_string());
    }
    None
}

fn scan_key_show_if(obj: &str, file_src: &str) -> Option<String> {
    let raw = setting_raw_value(&setting_property_value(obj, "showIf")?)?;
    if raw.starts_with('{') {
        return Some(rewrite_show_if_any_of_idents(&raw, file_src));
    }
    if let Some(rhs) = const_eq_rhs(file_src, &raw) {
        if rhs.starts_with('{') {
            if let Some(end) = find_matching_bracket(rhs, '{', '}') {
                return Some(rewrite_show_if_any_of_idents(&rhs[..=end], file_src));
            }
        }
    }
    Some(raw)
}

/// Rewrite resolvable string-const idents inside `anyOf: […]`. Unknown or
/// computed elements leave the object unchanged so the condition is not dropped
/// and is not a partial successful parse.
fn rewrite_show_if_any_of_idents(raw: &str, file_src: &str) -> String {
    let Some(any_idx) = raw.find("anyOf:") else {
        return raw.to_string();
    };
    let after_key = &raw[any_idx + "anyOf:".len()..];
    let trimmed = after_key.trim_start();
    if !trimmed.starts_with('[') {
        return raw.to_string();
    }
    let Some(end) = find_matching_bracket(trimmed, '[', ']') else {
        return raw.to_string();
    };
    let Some(new_inner) = rewrite_any_of_elements(&trimmed[1..end], file_src) else {
        return raw.to_string();
    };
    let pad = after_key.len() - trimmed.len();
    format!(
        "{}{}[{}]{}",
        &raw[..any_idx + "anyOf:".len()],
        &after_key[..pad],
        new_inner,
        &trimmed[end + 1..]
    )
}

fn rewrite_any_of_elements(inner: &str, file_src: &str) -> Option<String> {
    let mut parts = Vec::new();
    let mut rest = inner;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        if let Some((value, n)) = scan_quoted(rest) {
            parts.push(format!("'{value}'"));
            rest = &rest[n..];
        } else if let Some((ident, after)) = take_ident(rest) {
            let value = resolve_string_const_ident(file_src, ident)?;
            parts.push(format!("'{value}'"));
            rest = after;
        } else {
            return None;
        }
        rest = rest.trim_start();
        if rest.starts_with(',') {
            rest = &rest[1..];
        } else if rest.is_empty() {
            break;
        } else {
            return None;
        }
    }
    Some(parts.join(", "))
}
