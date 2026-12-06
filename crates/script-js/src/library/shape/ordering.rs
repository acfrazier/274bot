//! Evaluation order of the sibling modules a bot loads as side modules.

use std::collections::{HashMap, HashSet};

use super::scan::sibling_js_imports;

/// `(relative, module_url, emitted_js, origin_source)`
type SiblingNode = (String, String, String, String);

/// Side modules are evaluated in list order, so a dependency goes before
/// its importer.
pub(super) fn order_siblings_deps_first(nodes: Vec<SiblingNode>) -> Vec<(String, String)> {
    if nodes.len() <= 1 {
        return nodes.into_iter().map(|(_, url, js, _)| (url, js)).collect();
    }
    let rels: HashSet<String> = nodes.iter().map(|(rel, _, _, _)| rel.clone()).collect();
    let deps = sibling_dependencies(&nodes, &rels);
    let sorted_rels = dependency_order(rels, &deps);
    let mut by_rel: HashMap<String, (String, String)> = nodes
        .into_iter()
        .map(|(rel, url, js, _)| (rel, (url, js)))
        .collect();
    sorted_rels
        .into_iter()
        .filter_map(|rel| by_rel.remove(&rel))
        .collect()
}

fn sibling_dependencies(
    nodes: &[SiblingNode],
    rels: &HashSet<String>,
) -> HashMap<String, Vec<String>> {
    let mut deps: HashMap<String, Vec<String>> = HashMap::new();
    for (rel, _, js, _) in nodes {
        // Order by emitted runtime imports. Type-only edges in the TypeScript
        // origin disappear during transpilation and must not manufacture a
        // dependency cycle (JiveKQ route ↔ party is one such graph).
        let needed: Vec<String> = sibling_js_imports(js)
            .into_iter()
            .filter(|imp| rels.contains(imp) && imp != rel)
            .collect();
        deps.insert(rel.clone(), needed);
    }
    deps
}

fn dependency_order(
    mut remaining: HashSet<String>,
    deps: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let mut sorted_rels = Vec::new();
    while !remaining.is_empty() {
        let mut ready = ready_siblings(&remaining, deps);
        if ready.is_empty() {
            let mut rest: Vec<String> = remaining.iter().cloned().collect();
            rest.sort();
            sorted_rels.extend(rest);
            break;
        }
        ready.sort();
        for r in ready {
            remaining.remove(&r);
            sorted_rels.push(r);
        }
    }
    sorted_rels
}

fn ready_siblings(remaining: &HashSet<String>, deps: &HashMap<String, Vec<String>>) -> Vec<String> {
    remaining
        .iter()
        .filter(|rel| is_ready(rel, remaining, deps))
        .cloned()
        .collect()
}

/// A sibling is ready once none of its dependencies is still unplaced.
fn is_ready(rel: &str, remaining: &HashSet<String>, deps: &HashMap<String, Vec<String>>) -> bool {
    deps.get(rel)
        .into_iter()
        .flatten()
        .all(|dep| !remaining.contains(dep))
}
