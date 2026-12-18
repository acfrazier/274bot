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
    let urls: HashSet<String> = nodes.iter().map(|(_, url, _, _)| url.clone()).collect();
    let deps = sibling_dependencies(&nodes, &urls);
    let sorted_urls = dependency_order(urls, &deps);
    let mut by_url: HashMap<String, String> =
        nodes.into_iter().map(|(_, url, js, _)| (url, js)).collect();
    sorted_urls
        .into_iter()
        .filter_map(|url| by_url.remove(&url).map(|js| (url, js)))
        .collect()
}

fn resolve_dep_url(importer_url: &str, import_rel: &str) -> Option<String> {
    if let Some(name) = import_rel.strip_prefix("./") {
        let dir = importer_url.rsplit_once('/')?.0;
        return Some(format!("{dir}/{name}"));
    }
    super::specifiers::sibling_module_url(import_rel)
}

fn sibling_dependencies(
    nodes: &[SiblingNode],
    urls: &HashSet<String>,
) -> HashMap<String, Vec<String>> {
    let mut deps: HashMap<String, Vec<String>> = HashMap::new();
    for (_, url, js, _) in nodes {
        let needed: Vec<String> = sibling_js_imports(js)
            .into_iter()
            .filter_map(|imp| resolve_dep_url(url, &imp))
            .filter(|dep| urls.contains(dep) && dep != url)
            .collect();
        deps.insert(url.clone(), needed);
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
