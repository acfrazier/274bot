//! `$RS2B0T` registry parse: static scan of `src/bot/scripts/index.ts`.
//! The catalog is never executed here — no V8 runtime, no isolate. Register names become the picker names (they may differ from
//! the folder); the matched `import … from './…'` path is the file to read
//! A successful explicit selection persists the root so later boots can
//! find the catalog without `$RS2B0T` set.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[path = "rs2b0t_registry/paths.rs"]
mod paths;
#[path = "rs2b0t_registry/settings.rs"]
mod settings;

use script::card::{
    ItemOptionCandidate, ItemOptionSpec, RegistryCard, ScriptKind, ScriptSource, SettingDef,
};

pub use paths::absolute_clean;
pub use paths::{registry_index_path, script_file_path};

pub use settings::insert_shop_db_from_root;
use settings::parse_settings_export;
pub use settings::{settings_schema_from_source, try_settings_schema_from_source};

/// Named import binding: local alias maps to module path and exported const name.
#[derive(Debug, Clone)]
struct ImportBinding {
    rel_path: String,
    export_name: String,
}

/// Parsed register block fields from `ScriptRegistry.register({…})`.
#[derive(Debug, Clone)]
struct RegisterInfo {
    name: String,
    ctor: String,
    description: String,
    category: String,
    tags: Vec<String>,
    version: String,
    settings_schema_ident: Option<String>,
}

/// Read the file holding catalog script registrations below `root` within
/// `max_bytes`. Older rs2b0t trees register directly in `src/bot/scripts/index.ts`;
/// newer trees delegate via `ScriptRegistry.installBuiltins(builtins)` imported
/// from a sibling module (e.g. `./builtins.ts`).
pub fn read_registry_declarations(
    root: &Path,
    max_bytes: usize,
) -> Result<(PathBuf, String), String> {
    let index = registry_index_path(root);
    let index_ts = vault::read_regular_file(&index, max_bytes as u64)
        .map_err(|error| format!("{}: {error}", index.display()))?;
    if !scan_registers(&index_ts).is_empty() {
        return Ok((index, index_ts));
    }
    if let Some(rel) = delegated_builtins_rel(&index_ts) {
        if let Some(builtins_path) = script_file_path(root, &rel) {
            let builtins_ts = vault::read_regular_file(&builtins_path, max_bytes as u64)
                .map_err(|error| format!("{}: {error}", builtins_path.display()))?;
            return Ok((builtins_path, builtins_ts));
        }
    }
    Ok((index, index_ts))
}

fn delegated_builtins_rel(index_ts: &str) -> Option<String> {
    let call = index_ts.find("installBuiltins(")?;
    let arg_start = call + "installBuiltins(".len();
    let ident: String = index_ts[arg_start..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
        .collect();
    if ident.is_empty() {
        return None;
    }
    let imports = scan_imports(index_ts);
    imports.get(&ident).map(|b| b.rel_path.clone())
}

/// Static parse of the catalog `index.ts` without reading sibling script files.
pub fn parse_registry(index_ts: &str) -> Result<Vec<RegistryCard>, String> {
    parse_registry_with_sources(index_ts, &HashMap::new())
}

/// Static parse of the catalog `index.ts`. Each
/// `ScriptRegistry.register({…name: '…'…})` is matched to its
/// `import … from './…'` by the `create: () => new X()` constructor
/// ident. When `sources` maps a `./…` import path to file text, `settingsSchema`
/// is resolved through named imports (including `as` aliases). No JS runs.
pub fn parse_registry_with_sources(
    index_ts: &str,
    sources: &HashMap<String, String>,
) -> Result<Vec<RegistryCard>, String> {
    RegistryIndex::parse(index_ts)?.cards_with_sources(sources)
}

/// Parse only one named registration and resolve only that registration's
/// settings schema. Catalogue preparation uses this to avoid materializing
/// every other card's schema for each changed card.
pub fn parse_registry_card_with_sources(
    index_ts: &str,
    sources: &HashMap<String, String>,
    name: &str,
) -> Result<RegistryCard, String> {
    RegistryIndex::parse(index_ts)?.card_with_sources(sources, name)
}

/// Parsed registry index retained while a bounded catalogue refresh prepares
/// each changed card without rescanning the registry for every candidate.
#[derive(Debug)]
pub struct RegistryIndex {
    imports: HashMap<String, ImportBinding>,
    registers: Vec<RegisterInfo>,
}

impl RegistryIndex {
    pub fn parse(index_ts: &str) -> Result<Self, String> {
        let imports = scan_imports(index_ts);
        let registers = scan_registers(index_ts);
        if registers.is_empty() {
            return Err("no ScriptRegistry.register calls".to_string());
        }
        Ok(Self { imports, registers })
    }

    pub fn registrations(&self) -> Result<Vec<RegistryCard>, String> {
        self.cards_with_sources(&HashMap::new())
    }

    fn cards_with_sources(
        &self,
        sources: &HashMap<String, String>,
    ) -> Result<Vec<RegistryCard>, String> {
        parse_registry_with_sources_selected(&self.imports, &self.registers, sources, None, None)
    }

    fn card_with_sources(
        &self,
        sources: &HashMap<String, String>,
        name: &str,
    ) -> Result<RegistryCard, String> {
        parse_registry_with_sources_selected(
            &self.imports,
            &self.registers,
            sources,
            Some(name),
            None,
        )?
        .into_iter()
        .next()
        .ok_or_else(|| format!("catalog {name}: registry entry no longer resolves"))
    }

    pub fn card_with_sources_bounded(
        &self,
        sources: &HashMap<String, String>,
        name: &str,
        schema_source_limit: usize,
    ) -> Result<RegistryCard, String> {
        parse_registry_with_sources_selected(
            &self.imports,
            &self.registers,
            sources,
            Some(name),
            Some(schema_source_limit),
        )?
        .into_iter()
        .next()
        .ok_or_else(|| format!("catalog {name}: registry entry no longer resolves"))
    }
}

fn parse_registry_with_sources_selected(
    imports: &HashMap<String, ImportBinding>,
    registers: &[RegisterInfo],
    sources: &HashMap<String, String>,
    target: Option<&str>,
    schema_source_limit: Option<usize>,
) -> Result<Vec<RegistryCard>, String> {
    let mut cards = Vec::new();
    for reg in registers {
        if target.is_some_and(|name| reg.name != name) {
            continue;
        }
        let Some(path) = imports.get(&reg.ctor).map(|b| b.rel_path.clone()) else {
            continue;
        };
        let settings_schema = match reg.settings_schema_ident.as_ref() {
            Some(ident) => match imports.get(ident) {
                Some(binding) => {
                    let blob = if let Some(limit) = schema_source_limit {
                        settings_blob_bounded(sources, &binding.rel_path, limit)
                            .map_err(|error| format!("{}: {error}", reg.name))?
                    } else {
                        settings_blob(sources, &binding.rel_path)
                    };
                    match blob {
                        Some(src) => parse_settings_export(
                            &src,
                            &binding.export_name,
                            Some(&binding.rel_path),
                            Some(sources),
                        )
                        .map_err(|err| format!("{}: {err}", reg.name))?,
                        None => Vec::new(),
                    }
                }
                None => Vec::new(),
            },
            None => Vec::new(),
        };
        cards.push(RegistryCard {
            name: reg.name.clone(),
            rel_path: path,
            description: reg.description.clone(),
            category: reg.category.clone(),
            tags: reg.tags.clone(),
            version: reg.version.clone(),
            settings_schema,
            kind: ScriptKind::Compat,
            source: ScriptSource::Catalog,
        });
    }
    if target.is_none() && cards.is_empty() {
        return Err("register matched no import".to_string());
    }
    Ok(cards)
}

fn lookup_source_ref<'a>(sources: &'a HashMap<String, String>, rel_path: &str) -> Option<&'a str> {
    if let Some(src) = sources.get(rel_path) {
        return Some(src);
    }
    if let Some(stem) = rel_path.strip_suffix(".js") {
        let ts_path = format!("{stem}.ts");
        if let Some(src) = sources.get(&ts_path) {
            return Some(src);
        }
    }
    None
}

fn lookup_source(sources: &HashMap<String, String>, rel_path: &str) -> Option<String> {
    lookup_source_ref(sources, rel_path).map(str::to_owned)
}

fn rel_dir(rel: &str) -> Option<&str> {
    let rel = rel.strip_prefix("./").unwrap_or(rel);
    rel.rsplit_once('/').map(|(d, _)| d)
}

/// Script text plus same-directory siblings (BankFletcherLogic, AlcherLogic).
fn settings_blob(sources: &HashMap<String, String>, rel_path: &str) -> Option<String> {
    settings_blob_bounded(sources, rel_path, usize::MAX)
        .ok()
        .flatten()
}

fn settings_blob_bounded(
    sources: &HashMap<String, String>,
    rel_path: &str,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    let Some(primary) = lookup_source_ref(sources, rel_path) else {
        return Ok(None);
    };
    let dir = rel_dir(rel_path);
    let mut bytes = primary.len();
    if bytes > max_bytes {
        return Err("settings schema sources exceed the preparation byte bound".into());
    }
    if let Some(dir) = dir {
        for (path, text) in sources {
            if path == rel_path || rel_dir(path) != Some(dir) {
                continue;
            }
            bytes = bytes
                .checked_add(1)
                .and_then(|bytes| bytes.checked_add(text.len()))
                .filter(|bytes| *bytes <= max_bytes)
                .ok_or_else(|| {
                    "settings schema sources exceed the preparation byte bound".to_string()
                })?;
        }
    }
    let mut blob = String::with_capacity(bytes);
    blob.push_str(primary);
    if let Some(dir) = dir {
        for (path, text) in sources {
            if path != rel_path && rel_dir(path) == Some(dir) {
                blob.push('\n');
                blob.push_str(text);
            }
        }
    }
    Ok(Some(blob))
}

/// `import … from './Logic.js'` next to `./Folder/Script.js` → `./Folder/Logic.js`.
pub fn same_dir_import_rel(script_rel: &str, import_rel: &str) -> Option<String> {
    let import = import_rel.strip_prefix("./")?;
    if import.contains('/') || import.contains('\\') || import.contains("..") {
        return None;
    }
    let dir = rel_dir(script_rel)?;
    Some(format!("./{dir}/{import}"))
}

/// Resolve a relative `./` or `../` import from a script under `scripts/` without
/// escaping the `scripts/` root (e.g. `./AutoGatherer/AutoGatherer.js` +
/// `../AccountLeveler/AccountLeveler.js` → `./AccountLeveler/AccountLeveler.js`).
pub(crate) fn resolve_script_import_rel(script_rel: &str, import_rel: &str) -> Option<String> {
    if (!import_rel.starts_with("./") && !import_rel.starts_with("../"))
        || import_rel.contains('\\')
    {
        return None;
    }
    let mut parts: Vec<&str> = rel_dir(script_rel)
        .map(|d| d.split('/').filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    for seg in import_rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    (!parts.is_empty()).then(|| format!("./{}", parts.join("/")))
}

/// `ident -> import binding` for every default and named import of a relative
/// module under `./`. Parent-dir and absolute imports are ignored.
fn scan_imports(src: &str) -> HashMap<String, ImportBinding> {
    let mut imports = HashMap::new();
    for import in crate::library::module_imports::module_imports(src) {
        if !import.specifier.starts_with("./") {
            continue;
        }
        for (local, export_name) in import.bindings {
            imports.entry(local).or_insert_with(|| ImportBinding {
                rel_path: import.specifier.clone(),
                export_name,
            });
        }
    }
    imports
}

pub fn same_dir_import_rels(script_rel: &str, src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for binding in scan_imports(src).into_values() {
        if let Some(sib) = same_dir_import_rel(script_rel, &binding.rel_path) {
            if !out.contains(&sib) {
                out.push(sib);
            }
        }
    }
    out
}

/// The first `'…'` or `"…"` string in `s`, unescaping `\'` `\"` `\\`.
fn quoted_after(s: &str) -> Option<String> {
    scan_quoted(s).map(|(value, _)| value)
}

/// Quoted literal at the start of `s` (after leading whitespace).
/// Returns unescaped content and the byte length consumed from `s`.
fn scan_quoted(s: &str) -> Option<(String, usize)> {
    let trimmed = s.trim_start();
    let pad = s.len() - trimmed.len();
    let q = trimmed.chars().next()?;
    if q != '\'' && q != '"' {
        return None;
    }
    let q_len = q.len_utf8();
    let mut out = String::new();
    let mut chars = trimmed[q_len..].char_indices();
    while let Some((rel, c)) = chars.next() {
        if c == '\\' {
            let (_, next) = chars.next()?;
            out.push(match next {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                other => other,
            });
            continue;
        }
        if c == q {
            let consumed = pad + q_len + rel + q_len;
            return Some((out, consumed));
        }
        out.push(c);
    }
    None
}

/// Every register block in file order (`ScriptRegistry.register({...})` or `builtins.push({...})`).
fn scan_registers(src: &str) -> Vec<RegisterInfo> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some((open, _)) = next_register_call(src, pos) {
        let Some(block) = extract_braced_block(src, open) else {
            pos = open;
            continue;
        };
        let block_end = open + block.len();
        out.push(RegisterInfo {
            name: scan_key_quoted(&block, "name").unwrap_or_default(),
            ctor: scan_create_ident(&block).unwrap_or_default(),
            description: scan_key_quoted(&block, "description").unwrap_or_default(),
            category: scan_key_quoted(&block, "category").unwrap_or_default(),
            tags: scan_key_string_array(&block, "tags").unwrap_or_default(),
            version: scan_key_quoted(&block, "version").unwrap_or_default(),
            settings_schema_ident: scan_key_ident(&block, "settingsSchema"),
        });
        pos = block_end + 1;
    }
    out
}

fn next_register_call(src: &str, from: usize) -> Option<(usize, &'static str)> {
    const MARKERS: [&str; 2] = ["ScriptRegistry.register(", "builtins.push("];
    let slice = &src[from..];
    MARKERS
        .into_iter()
        .filter_map(|marker| {
            slice
                .find(marker)
                .map(|rel| (from + rel + marker.len(), marker))
        })
        .min_by_key(|(open, _)| *open)
}

fn scan_create_ident(block: &str) -> Option<String> {
    scan_new_after(block, "create").or_else(|| scan_key_ident(block, "create"))
}

fn extract_braced_block(src: &str, open: usize) -> Option<String> {
    let i = skip_whitespace(src, open);
    if i >= src.len() || !src[i..].starts_with('{') {
        return None;
    }
    let end = braced_block_end(src, i)?;
    Some(src[i..=end].to_string())
}

/// The character starting at byte offset `at`.
fn char_at(src: &str, at: usize) -> char {
    src[at..]
        .chars()
        .next()
        .expect("source contains a character at this valid byte offset")
}

/// Byte offset just past the character starting at `at`.
fn after_char(src: &str, at: usize) -> usize {
    at + char_at(src, at).len_utf8()
}

fn skip_whitespace(src: &str, mut i: usize) -> usize {
    while i < src.len() && char_at(src, i).is_whitespace() {
        i = after_char(src, i);
    }
    i
}

/// Byte offset of the `}` that closes the `{` at `open`, skipping string literals.
fn braced_block_end(src: &str, open: usize) -> Option<usize> {
    let mut depth = 0u32;
    let mut j = open;
    let mut in_str: Option<char> = None;
    while j < src.len() {
        let c = char_at(src, j);
        match in_str {
            Some(_) if c == '\\' => {
                j = after_escape(src, j);
                continue;
            }
            Some(q) if c == q => in_str = None,
            Some(_) => {}
            None => match c {
                '\'' | '"' => in_str = Some(c),
                '{' => depth += 1,
                '}' if depth == 1 => return Some(j),
                '}' => depth -= 1,
                _ => {}
            },
        }
        j = after_char(src, j);
    }
    None
}

/// Byte offset just past the escape sequence whose backslash is at `at`.
fn after_escape(src: &str, at: usize) -> usize {
    let next = after_char(src, at);
    if next < src.len() {
        after_char(src, next)
    } else {
        next
    }
}

/// The quoted string following the first `key:` in `block`.
fn scan_key_quoted(block: &str, key: &str) -> Option<String> {
    let mut rest = block;
    while let Some(idx) = rest.find(key) {
        let after = &rest[idx + key.len()..];
        let after = after.trim_start();
        let after = match after.strip_prefix(':') {
            Some(a) => a.trim_start(),
            None => {
                rest = after;
                continue;
            }
        };
        if let Some(v) = quoted_after(after) {
            return Some(v);
        }
        rest = after;
    }
    None
}

/// Identifier following `key:` (e.g. `settingsSchema: CHICKEN_SETTINGS`).
fn scan_key_ident(block: &str, key: &str) -> Option<String> {
    let mut rest = block;
    while let Some(idx) = rest.find(key) {
        let after = &rest[idx + key.len()..];
        let after = after.trim_start();
        let after = match after.strip_prefix(':') {
            Some(a) => a.trim_start(),
            None => {
                rest = after;
                continue;
            }
        };
        let ident = after
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect::<String>();
        if !ident.is_empty() {
            return Some(ident);
        }
        rest = after;
    }
    None
}

/// String array following `key:` (e.g. `tags: ['combat', 'money']`).
fn scan_key_string_array(block: &str, key: &str) -> Option<Vec<String>> {
    let mut rest = block;
    while let Some(idx) = rest.find(key) {
        let after = &rest[idx + key.len()..];
        let after = after.trim_start();
        let after = match after.strip_prefix(':') {
            Some(a) => a.trim_start(),
            None => {
                rest = after;
                continue;
            }
        };
        if let Some(arr) = parse_string_array(after) {
            return Some(arr);
        }
        rest = after;
    }
    None
}

fn parse_string_array(s: &str) -> Option<Vec<String>> {
    let s = s.trim_start();
    if !s.starts_with('[') {
        return None;
    }
    let end = find_matching_bracket(s, '[', ']')?;
    let inner = &s[1..end];
    let mut out = Vec::new();
    let mut rest = inner;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let q = rest.chars().next()?;
        if q != '\'' && q != '"' {
            return None;
        }
        let (value, n) = scan_quoted(rest)?;
        out.push(value);
        rest = &rest[n..];
        rest = rest.trim_start();
        if rest.starts_with(',') {
            rest = &rest[1..];
        } else if rest.is_empty() {
            break;
        } else {
            return None;
        }
    }
    Some(out)
}

fn find_matching_bracket(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_str: Option<char> = None;
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        if let Some(q) = in_str {
            in_str = after_string_char(q, c, &mut chars);
            continue;
        }
        match c {
            '\'' | '"' => in_str = Some(c),
            _ if c == open => depth += 1,
            _ if c == close && depth == 1 => return Some(i),
            _ if c == close => depth -= 1,
            _ => {}
        }
    }
    None
}

/// The string state after `c` inside a string quoted by `q`. A backslash also
/// consumes the character that follows it.
fn after_string_char(q: char, c: char, chars: &mut std::str::CharIndices<'_>) -> Option<char> {
    if c == '\\' {
        chars.next();
        Some(q)
    } else if c == q {
        None
    } else {
        Some(q)
    }
}

/// The constructor ident in `create: () => new X()`.
fn scan_new_after(block: &str, key: &str) -> Option<String> {
    let mut rest = block;
    while let Some(idx) = rest.find(key) {
        let after = &rest[idx + key.len()..];
        let Some(arrow) = after.find("=>") else {
            rest = after;
            continue;
        };
        let after_arrow = after[arrow + 2..].trim_start();
        let after_new = match after_arrow.strip_prefix("new ") {
            Some(a) => a.trim_start(),
            None => {
                rest = after;
                continue;
            }
        };
        let ident = after_new
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect::<String>();
        if !ident.is_empty() {
            return Some(ident);
        }
        rest = after;
    }
    None
}

#[cfg(test)]
#[path = "rs2b0t_registry_tests.rs"]
mod tests;
