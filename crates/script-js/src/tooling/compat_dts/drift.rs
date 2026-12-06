//! Drift gate: structural disagreements between the authored `.d.ts` and the
//! live shim, reported as sorted, deduplicated drift strings.

use std::collections::HashMap;
use std::collections::HashSet;

use super::authored::load_authored_dts;
use super::model::{
    export_ident, module_suffix, AuthoredModule, AuthoredSurface, CompatExport, CompatSurface,
    FnParam, Member, MemberKind, ShimModule,
};
use super::overlay::{
    preserved_native_frame_member, preserved_native_inventory_member,
    preserved_overlay_has_not_impl_member, preserved_overlay_members,
};
use super::shim_surface::collect_compat_surface;
use super::tree::barrel_duplicate_value_exports;

/// Structural disagreements between the authored `.d.ts` and the live shim.
pub fn drift_against_shim(authored: &AuthoredSurface, shim: &CompatSurface) -> Vec<String> {
    let mut drifts = Vec::new();
    let mut by_spec: HashMap<String, &AuthoredModule> = HashMap::new();
    for module in &authored.modules {
        by_spec.insert(wildcard_spec(&module.specifier), module);
    }
    let barrel = authored
        .modules
        .iter()
        .find(|m| m.specifier == "@rs2b0t/api");
    let barrel_names: HashSet<String> = barrel.map(barrel_export_names).unwrap_or_default();

    for sm in &shim.modules {
        let Some(suffix) = module_suffix(&sm.specifier) else {
            continue;
        };
        let key = format!("*{suffix}");
        let Some(am) = by_spec.get(&key) else {
            drifts.push(format!("missing module {key}"));
            continue;
        };
        compare_module(sm, am, preserved_overlay_members(), &mut drifts);
    }

    for am in &authored.modules {
        check_extension_module(am, shim, &barrel_names, &mut drifts);
    }
    if let Some(barrel) = barrel {
        for dup in barrel_duplicate_value_exports(&barrel.body) {
            drifts.push(format!("@rs2b0t/api duplicate export {dup}"));
        }
    }
    drifts.sort();
    drifts.dedup();
    drifts
}

fn check_extension_module(
    am: &AuthoredModule,
    shim: &CompatSurface,
    barrel_names: &HashSet<String>,
    drifts: &mut Vec<String>,
) {
    if am.specifier == "@rs2b0t/api" || extension_module_in_shim(am, shim) {
        return;
    }
    let value_exports: Vec<&str> = am
        .exports
        .iter()
        .map(export_ident)
        .filter(|n| !n.starts_with("__"))
        .collect();
    if value_exports.is_empty() {
        drifts.push(format!(
            "extension module {} has no value exports (add a typed export and barrel it)",
            am.specifier
        ));
        return;
    }
    for name in value_exports {
        if !barrel_names.contains(name) {
            drifts.push(format!(
                "extension module {} export {name} is missing from the @rs2b0t/api barrel",
                am.specifier
            ));
        }
    }
}

fn barrel_export_names(m: &AuthoredModule) -> HashSet<String> {
    m.exports
        .iter()
        .map(|e| export_ident(e).to_string())
        .collect()
}

fn extension_module_in_shim(am: &AuthoredModule, shim: &CompatSurface) -> bool {
    let want = wildcard_spec(&am.specifier);
    shim.modules
        .iter()
        .any(|sm| shim_module_matches_wildcard(sm, &want))
}

fn shim_module_matches_wildcard(sm: &ShimModule, want: &str) -> bool {
    module_suffix(&sm.specifier).is_some_and(|s| format!("*{s}") == want)
}

fn wildcard_spec(spec: &str) -> String {
    if spec.starts_with('*') || spec == "@rs2b0t/api" {
        spec.to_string()
    } else if let Some(suffix) = module_suffix(spec) {
        format!("*{suffix}")
    } else {
        spec.to_string()
    }
}

fn inherited_export(exp: &CompatExport, available: &[&CompatExport]) -> CompatExport {
    let mut resolved = exp.clone();
    let mut base = match exp {
        CompatExport::Class { super_name, .. } => super_name.as_deref(),
        _ => return resolved,
    };
    let mut seen = HashSet::new();
    while let Some(name) = base {
        if !seen.insert(name) {
            break;
        }
        let Some(CompatExport::Class {
            members: inherited,
            super_name,
            ..
        }) = available.iter().find(|e| export_ident(e) == name).copied()
        else {
            break;
        };
        if let CompatExport::Class { members, .. } = &mut resolved {
            for member in inherited {
                if member.kind != MemberKind::Constructor
                    && !members.iter().any(|m| m.name == member.name)
                {
                    members.push(member.clone());
                }
            }
        }
        base = super_name.as_deref();
    }
    resolved
}

fn compare_module(
    shim: &ShimModule,
    authored: &AuthoredModule,
    preserved_members: &[(String, String)],
    drifts: &mut Vec<String>,
) {
    let label = wildcard_spec(&authored.specifier);
    let shim_types: Vec<_> = shim.exports.iter().chain(&shim.privates).collect();
    let declaration_types: Vec<_> = authored.exports.iter().chain(&authored.privates).collect();
    for exp in &shim.exports {
        let name = export_ident(exp);
        if name.starts_with("__") {
            continue;
        }
        let Some(dts) = find_declared_export(authored, name) else {
            drifts.push(format!("{label} missing export {name}"));
            continue;
        };
        compare_export(
            &label,
            &inherited_export(exp, &shim_types),
            &inherited_export(dts, &declaration_types),
            preserved_members,
            drifts,
        );
    }
    for exp in &authored.exports {
        let name = export_ident(exp);
        if name.starts_with("__") {
            continue;
        }
        let found = shim
            .exports
            .iter()
            .chain(shim.privates.iter())
            .any(|e| export_ident(e) == name);
        if !found {
            drifts.push(format!("{label} extra authored export {name}"));
        }
    }
    for exp in &shim.privates {
        let name = export_ident(exp);
        let found = authored
            .privates
            .iter()
            .chain(authored.exports.iter())
            .any(|e| export_ident(e) == name);
        if !found {
            drifts.push(format!("{label} missing private type {name}"));
        }
    }
    if let Some(def) = &shim.default_export {
        compare_default_export(&label, def, authored, drifts);
    }
}

fn find_declared_export<'a>(authored: &'a AuthoredModule, name: &str) -> Option<&'a CompatExport> {
    authored
        .exports
        .iter()
        .chain(authored.privates.iter())
        .find(|e| export_ident(e) == name)
}

fn compare_default_export(
    label: &str,
    def: &str,
    authored: &AuthoredModule,
    drifts: &mut Vec<String>,
) {
    match &authored.default_export {
        Some(d) if d == def => {}
        Some(d) => drifts.push(format!("{label} default export {d} != shim {def}")),
        None => {
            let class_default = authored.exports.iter().any(
                |e| matches!(e, CompatExport::Class { name, default: true, .. } if name == def),
            );
            if !class_default {
                drifts.push(format!("{label} missing default export {def}"));
            }
        }
    }
}

fn compare_export(
    label: &str,
    shim: &CompatExport,
    dts: &CompatExport,
    preserved_members: &[(String, String)],
    drifts: &mut Vec<String>,
) {
    match (shim, dts) {
        (
            CompatExport::Function {
                name,
                params,
                is_async: shim_async,
                ..
            },
            CompatExport::Function {
                params: dparams,
                is_async: declaration_async,
                allows_non_promise,
                ..
            },
        ) => {
            compare_params(label, name, params, dparams, drifts);
            let contract = AsyncContract {
                label,
                symbol: name.as_str(),
                member: None,
                shim_async: *shim_async,
                declaration_async: *declaration_async,
                declaration_allows_non_promise: *allows_non_promise,
            };
            compare_async_contract(&contract, drifts);
        }
        (
            CompatExport::Object { name, members },
            CompatExport::Object {
                members: dmembers, ..
            },
        )
        | (
            CompatExport::Object { name, members },
            CompatExport::Class {
                members: dmembers, ..
            },
        )
        | (
            CompatExport::Class { name, members, .. },
            CompatExport::Object {
                members: dmembers, ..
            },
        ) => {
            let members = MemberCompare {
                label,
                owner: name.as_str(),
                shim: members,
                dts: dmembers,
                dts_extends_error: false,
            };
            compare_members(&members, preserved_members, drifts);
        }
        (
            CompatExport::Class { name, members, .. },
            CompatExport::Class {
                members: dmembers,
                super_name: dts_super_name,
                ..
            },
        ) => {
            let members = MemberCompare {
                label,
                owner: name.as_str(),
                shim: members,
                dts: dmembers,
                dts_extends_error: dts_super_name.as_deref() == Some("Error"),
            };
            compare_members(&members, preserved_members, drifts);
        }
        (CompatExport::Value { name }, _) => {
            if export_ident(dts) != name.as_str() {
                drifts.push(format!("{label} {name} kind mismatch"));
            }
        }
        (shim, dts) => {
            let sn = export_ident(shim);
            let dn = export_ident(dts);
            if kind_tag(shim) != kind_tag(dts) {
                drifts.push(format!("{label} {sn}/{dn} kind mismatch"));
            }
        }
    }
}

#[derive(Clone, Copy)]
struct AsyncContract<'a> {
    label: &'a str,
    symbol: &'a str,
    member: Option<&'a str>,
    shim_async: bool,
    declaration_async: bool,
    declaration_allows_non_promise: bool,
}

fn compare_async_contract(contract: &AsyncContract<'_>, drifts: &mut Vec<String>) {
    let AsyncContract {
        label,
        symbol,
        member,
        shim_async,
        declaration_async,
        declaration_allows_non_promise,
    } = *contract;
    let subject = member.map_or_else(|| symbol.to_string(), |name| format!("{symbol}.{name}"));
    if shim_async && !declaration_async {
        drifts.push(format!(
            "{label} {subject} async-ness: shim returns a Promise, declaration is not Promise<T>"
        ));
    } else if !shim_async && declaration_async && !declaration_allows_non_promise {
        drifts.push(format!(
            "{label} {subject} async-ness: shim does not return a Promise, declaration requires Promise<T>"
        ));
    }
}

fn kind_tag(exp: &CompatExport) -> &'static str {
    match exp {
        CompatExport::Class { .. } => "class",
        CompatExport::Object { .. } => "object",
        CompatExport::Function { .. } => "function",
        CompatExport::Value { .. } => "value",
    }
}

struct MemberCompare<'a> {
    label: &'a str,
    owner: &'a str,
    shim: &'a [Member],
    dts: &'a [Member],
    dts_extends_error: bool,
}

fn compare_members(
    members: &MemberCompare<'_>,
    preserved_members: &[(String, String)],
    drifts: &mut Vec<String>,
) {
    for m in members.shim {
        let Some(d) = members.dts.iter().find(|x| x.name == m.name) else {
            // A JS class has an implicit zero-argument constructor when its
            // declaration omits one; only explicit constructor parameters drift.
            if m.kind == MemberKind::Constructor && m.params.is_empty() {
                continue;
            }
            // Error subclasses inherit `name` without redeclaring it.
            if members.dts_extends_error && m.kind == MemberKind::Field && m.name == "name" {
                continue;
            }
            drifts.push(format!(
                "{} {} missing member {}",
                members.label, members.owner, m.name
            ));
            continue;
        };
        if m.kind == MemberKind::Method || m.kind == MemberKind::Constructor {
            compare_params(
                members.label,
                &format!("{}.{}", members.owner, m.name),
                &m.params,
                &d.params,
                drifts,
            );
            let contract = AsyncContract {
                label: members.label,
                symbol: members.owner,
                member: Some(m.name.as_str()),
                shim_async: m.is_async,
                declaration_async: d.is_async,
                declaration_allows_non_promise: d.allows_non_promise,
            };
            compare_async_contract(&contract, drifts);
        }
    }
    let preserved_owner = preserved_members
        .iter()
        .any(|(module, member)| module == members.label && member == members.owner);
    for d in members.dts {
        if members.shim.iter().any(|m| m.name == d.name) {
            continue;
        }
        let allowed_preserved_member = preserved_owner
            && (d.is_abstract
                || preserved_overlay_has_not_impl_member(members.label, members.owner, &d.name)
                || preserved_native_frame_member(members.label, members.owner, &d.name)
                || preserved_native_inventory_member(members.label, members.owner, &d.name));
        if !allowed_preserved_member {
            drifts.push(format!(
                "{} {} extra authored member {}",
                members.label, members.owner, d.name
            ));
        }
    }
}

fn compare_params(
    label: &str,
    owner: &str,
    shim: &[FnParam],
    dts: &[FnParam],
    drifts: &mut Vec<String>,
) {
    let shim_req = shim.iter().filter(|p| !p.optional && !p.rest).count();
    let dts_req = dts.iter().filter(|p| !p.optional && !p.rest).count();
    if dts_req > shim_req {
        drifts.push(format!(
            "{label} {owner} arity: declaration requires {dts_req} params, shim requires {shim_req}"
        ));
    }
    let dts_slots = dts.iter().filter(|p| !p.rest).count();
    let dts_has_rest = dts.iter().any(|p| p.rest);
    if dts_slots < shim_req && !dts_has_rest {
        drifts.push(format!(
            "{label} {owner} arity: declaration has {dts_slots} params, shim requires {shim_req}"
        ));
    }
    if dts.len() > shim.len() {
        for p in &dts[shim.len()..] {
            if !p.optional && !p.rest {
                drifts.push(format!(
                    "{label} {owner} extra required parameter {}",
                    p.name
                ));
            }
        }
    }
}

pub fn check_compat_dts_drift() -> Result<(), String> {
    let authored = load_authored_dts()?;
    let shim = collect_compat_surface();
    let drifts = drift_against_shim(&authored, &shim);
    if drifts.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "authored compat-js declarations drifted from the live shim:\n  {}",
            drifts.join("\n  ")
        ))
    }
}
