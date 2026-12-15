//! Bundled & folder-override registry for Quester v2 quest documents.

use super::schema::QuestDoc;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, LazyLock};

const BUNDLED_289: &[(&str, &str)] = &[
    ("cook", include_str!("../../paths_v2/289/cook.json")),
    ("dragon", include_str!("../../paths_v2/289/dragon.json")),
    (
        "elemental_workshop",
        include_str!("../../paths_v2/289/elemental_workshop.json"),
    ),
    ("hunt", include_str!("../../paths_v2/289/hunt.json")),
    ("upass", include_str!("../../paths_v2/289/upass.json")),
];

static PARSED_289: LazyLock<BTreeMap<String, Arc<QuestDoc>>> = LazyLock::new(|| {
    let mut map = BTreeMap::new();
    for &(id, raw) in BUNDLED_289 {
        let doc: QuestDoc = serde_json::from_str(raw)
            .unwrap_or_else(|err| panic!("invalid bundled quester_v2 doc `{id}`: {err}"));
        map.insert(doc.id.clone(), Arc::new(doc));
    }
    map
});

/// Look up a bundled v2 quest document by id.
pub fn bundled_quest(id: &str) -> Option<Arc<QuestDoc>> {
    PARSED_289.get(id).cloned()
}

/// List all bundled v2 quest summaries `(id, display)`.
pub fn bundled_quest_list() -> Vec<(String, String)> {
    PARSED_289
        .values()
        .map(|doc| (doc.id.clone(), doc.display.clone()))
        .collect()
}

/// Load a quest document from `folder/<id>.json` if present, otherwise bundled.
pub fn load_quest(id: &str, folder: Option<&Path>) -> Result<Arc<QuestDoc>, String> {
    if let Some(dir) = folder {
        let path = dir.join(format!("{id}.json"));
        if path.is_file() {
            let text = std::fs::read_to_string(&path)
                .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
            let doc: QuestDoc = serde_json::from_str(&text)
                .map_err(|err| format!("invalid {}: {err}", path.display()))?;
            return Ok(Arc::new(doc));
        }
    }
    bundled_quest(id).ok_or_else(|| format!("unknown v2 quest `{id}`"))
}
