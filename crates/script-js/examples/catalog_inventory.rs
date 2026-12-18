//! Emit a reproducible JSON inventory from the real catalog loader.
//!
//! Usage: cargo run -p script-js --example catalog_inventory -- <rs2b0t-root>

#[path = "../tests/common/catalogue_store.rs"]
mod catalogue_store;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use {
    script::SettingDef, script_js::parse_registry, script_js::read_registry_declarations,
    script_js::scan_import_specifiers, script_js::script_file_path,
    script_js::settings_schema_from_source, script_js::JsCache, script_js::JsLibrary,
};

fn main() {
    if let Err(error) = run() {
        eprintln!("catalog_inventory: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let root = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or_else(|| "usage: catalog_inventory <rs2b0t-root>".to_string())?;
    let root = root
        .canonicalize()
        .map_err(|error| format!("root {}: {error}", root.display()))?;
    let scratch =
        std::env::temp_dir().join(format!("274bot-catalog-inventory-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)
        .map_err(|error| format!("scratch {}: {error}", scratch.display()))?;

    let references = Arc::new(catalogue_store::MemoryCatalogueReferences::default());
    let mut library = JsLibrary::with_cache(references, scratch.join("js-cache"));
    let registered = library.register_rs2b0t_effective(&root)?;

    let (_, index) = read_registry_declarations(&root, 4 * 1024 * 1024)
        .map_err(|error| format!("registry: {error}"))?;
    let declarations = parse_registry(&index)?;

    let mut enabled = 0usize;
    let mut import_blocked = 0usize;
    let mut cards = Vec::new();
    for card in library.cards().iter() {
        let (row, blocked) = card_json(&root, card);
        if blocked {
            import_blocked += 1;
        } else {
            enabled += 1;
        }
        cards.push(row);
    }
    let (omitted, registry_omitted) = registry_omissions(&root, &library, &declarations);

    let output = json!({
        "schema_version": 1,
        "catalog_root": root,
        "registry_path": "src/bot/scripts/index.ts",
        "registry_declaration_count": declarations.len(),
        "registered_count": registered,
        "counts": {
            "enabled": enabled,
            "import_blocked": import_blocked,
            "registry_omitted": registry_omitted,
        },
        "omitted_catalog_entries": omitted,
        "cards": cards,
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&output).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn card_json(root: &Path, card: &script_js::JsCard) -> (Value, bool) {
    let imports = import_bindings(&card.origin);
    let blocked = card.unloadable.is_some();
    let status = if blocked { "import-blocked" } else { "enabled" };
    let row = json!({
        "display_name": card.name,
        "source_path": relative_to(root, &card.path),
        "source_sha256": card.sha256,
        "category": card.category,
        "tags": card.tags,
        "shape": format!("{:?}", card.shape()),
        "settings": card.settings_schema.iter().map(setting_json).collect::<Vec<_>>(),
        "import_specifiers": scan_import_specifiers(&card.origin),
        "imported_api_members": imported_api_members(&card.origin, &imports),
        "foreign_helpers": foreign_helpers(&imports),
        "status": status,
        "block_reason": card.unloadable.as_ref().map(script_js::UnloadReason::line),
    });
    (row, blocked)
}

fn imported_api_members(origin: &str, imports: &[(String, Vec<String>)]) -> Vec<Value> {
    let mut members = Vec::new();
    for (specifier, bindings) in imports {
        if !specifier.contains("/api/") && specifier != "@rs2b0t/api" {
            continue;
        }
        for member in bindings {
            let (exported_member, local_binding) = binding_names(member);
            members.push(json!({
                "specifier": specifier,
                "exported_member": exported_member,
                "local_binding": local_binding,
                "used_members": used_members(origin, local_binding),
            }));
        }
    }
    members
}

fn foreign_helpers(imports: &[(String, Vec<String>)]) -> Vec<Value> {
    imports
        .iter()
        .filter(|(specifier, _)| !specifier.contains("/api/") && specifier != "@rs2b0t/api")
        .map(|(specifier, members)| json!({"specifier": specifier, "members": members}))
        .collect()
}

fn registry_omissions(
    root: &Path,
    library: &script_js::JsLibrary,
    declarations: &[script::card::RegistryCard],
) -> (Vec<Value>, usize) {
    let mut omitted = Vec::new();
    let mut registry_omitted = 0usize;
    for declaration in declarations {
        if library
            .cards()
            .iter()
            .any(|card| card.name == declaration.name)
        {
            continue;
        }
        registry_omitted += 1;
        let path = script_file_path(root, &declaration.rel_path);
        let origin = path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok());
        omitted.push(json!({
            "display_name": declaration.name,
            "source_path": path.as_ref().map(|path| relative_to(root, path)),
            "source_sha256": origin.as_ref().map(|origin| JsCache::origin_sha(origin.as_bytes())),
            "settings": origin.as_ref().map(|origin| {
                settings_schema_from_source(origin).iter().map(setting_json).collect::<Vec<_>>()
            }).unwrap_or_default(),
            "status": "registry-omitted",
            "reason": "registry declaration did not produce a JsLibrary card",
        }));
    }
    (omitted, registry_omitted)
}

fn relative_to(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn setting_json(setting: &SettingDef) -> Value {
    json!({
        "id": setting.id,
        "type": setting.ty,
        "default": setting.default,
        "label": setting.label,
        "min": setting.min,
        "max": setting.max,
        "step": setting.step,
        "options": setting.options,
        "option_labels": setting.option_labels,
        "group": setting.group,
        "show_if": setting.show_if,
        "options_from": setting.options_from,
        "csv_toggle": setting.csv_toggle,
        "help": setting.help,
    })
}

fn import_bindings(source: &str) -> Vec<(String, Vec<String>)> {
    let mut imports = Vec::new();
    for statement in source.split(';') {
        let statement = statement.trim_start();
        let Some(statement) = statement.strip_prefix("import ") else {
            continue;
        };
        let statement = statement.strip_prefix("type ").unwrap_or(statement);
        let Some((clause, quoted)) = statement.rsplit_once(" from ") else {
            continue;
        };
        let Some(specifier) = quoted_specifier(quoted.trim()) else {
            continue;
        };
        imports.push((specifier, clause_members(clause.trim())));
    }
    imports
}

fn clause_members(clause: &str) -> Vec<String> {
    let mut members = Vec::new();
    let Some(open) = clause.find('{') else {
        if clause.starts_with("* as ") {
            members.push(clause.to_string());
        } else if !clause.is_empty() {
            members.push(format!("default as {clause}"));
        }
        return members;
    };
    let default = clause[..open].trim().trim_end_matches(',').trim();
    if !default.is_empty() {
        members.push(format!("default as {default}"));
    }
    if let Some(close) = clause.rfind('}') {
        for member in clause[open + 1..close].split(',') {
            let member = member.trim().strip_prefix("type ").unwrap_or(member.trim());
            if !member.is_empty() {
                members.push(member.to_string());
            }
        }
    }
    members
}

fn quoted_specifier(value: &str) -> Option<String> {
    let quote = value.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let rest = &value[quote.len_utf8()..];
    let end = rest.find(quote)?;
    Some(rest[..end].to_string())
}

fn binding_names(member: &str) -> (&str, &str) {
    if let Some(local) = member.strip_prefix("default as ") {
        return ("default", local.trim());
    }
    if let Some((exported, local)) = member.split_once(" as ") {
        return (exported.trim(), local.trim());
    }
    (member, member)
}

fn used_members(source: &str, binding: &str) -> Vec<String> {
    let needle = format!("{binding}.");
    let mut out = Vec::new();
    let mut offset = 0usize;
    while let Some(relative) = source[offset..].find(&needle) {
        let start = offset + relative;
        let boundary_ok = start == 0
            || !source[..start]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '$');
        let member_start = start + needle.len();
        let member: String = source[member_start..]
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '$')
            .collect();
        if boundary_ok && !member.is_empty() {
            let used = format!("{binding}.{member}");
            if !out.contains(&used) {
                out.push(used);
            }
        }
        offset = member_start;
    }
    if out.is_empty() {
        out.push(binding.to_string());
    }
    out
}
