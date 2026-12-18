//! Bundled & folder-override registry for Quester v2 quest documents.

use super::schema::QuestDoc;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, LazyLock};

const BUNDLED_289: &[(&str, &str)] = &[
    ("arena", include_str!("../../paths_v2/289/arena.json")),
    ("arthur", include_str!("../../paths_v2/289/arthur.json")),
    ("ball", include_str!("../../paths_v2/289/ball.json")),
    ("barcrawl", include_str!("../../paths_v2/289/barcrawl.json")),
    (
        "biohazard",
        include_str!("../../paths_v2/289/biohazard.json"),
    ),
    (
        "blackarmgang",
        include_str!("../../paths_v2/289/blackarmgang.json"),
    ),
    (
        "chompybird",
        include_str!("../../paths_v2/289/chompybird.json"),
    ),
    ("cog", include_str!("../../paths_v2/289/cog.json")),
    ("cook", include_str!("../../paths_v2/289/cook.json")),
    ("crest", include_str!("../../paths_v2/289/crest.json")),
    ("death", include_str!("../../paths_v2/289/death.json")),
    ("demon", include_str!("../../paths_v2/289/demon.json")),
    (
        "desertrescue",
        include_str!("../../paths_v2/289/desertrescue.json"),
    ),
    ("doric", include_str!("../../paths_v2/289/doric.json")),
    ("dragon", include_str!("../../paths_v2/289/dragon.json")),
    ("druid", include_str!("../../paths_v2/289/druid.json")),
    (
        "druidspirit",
        include_str!("../../paths_v2/289/druidspirit.json"),
    ),
    (
        "drunkmonk",
        include_str!("../../paths_v2/289/drunkmonk.json"),
    ),
    ("eadgar", include_str!("../../paths_v2/289/eadgar.json")),
    (
        "elemental_workshop",
        include_str!("../../paths_v2/289/elemental_workshop.json"),
    ),
    ("elena", include_str!("../../paths_v2/289/elena.json")),
    (
        "fishingcompo",
        include_str!("../../paths_v2/289/fishingcompo.json"),
    ),
    ("fluffs", include_str!("../../paths_v2/289/fluffs.json")),
    ("fortress", include_str!("../../paths_v2/289/fortress.json")),
    ("gobdip", include_str!("../../paths_v2/289/gobdip.json")),
    ("grail", include_str!("../../paths_v2/289/grail.json")),
    (
        "grandtree",
        include_str!("../../paths_v2/289/grandtree.json"),
    ),
    ("haunted", include_str!("../../paths_v2/289/haunted.json")),
    (
        "hauntedmine",
        include_str!("../../paths_v2/289/hauntedmine.json"),
    ),
    (
        "hazeelcult",
        include_str!("../../paths_v2/289/hazeelcult.json"),
    ),
    ("hero", include_str!("../../paths_v2/289/hero.json")),
    ("hetty", include_str!("../../paths_v2/289/hetty.json")),
    ("horror", include_str!("../../paths_v2/289/horror.json")),
    ("hunt", include_str!("../../paths_v2/289/hunt.json")),
    ("ikov", include_str!("../../paths_v2/289/ikov.json")),
    ("imp", include_str!("../../paths_v2/289/imp.json")),
    ("itexam", include_str!("../../paths_v2/289/itexam.json")),
    (
        "itgronigen",
        include_str!("../../paths_v2/289/itgronigen.json"),
    ),
    (
        "itwatchtower",
        include_str!("../../paths_v2/289/itwatchtower.json"),
    ),
    (
        "junglepotion",
        include_str!("../../paths_v2/289/junglepotion.json"),
    ),
    ("legends", include_str!("../../paths_v2/289/legends.json")),
    ("mcannon", include_str!("../../paths_v2/289/mcannon.json")),
    ("misc", include_str!("../../paths_v2/289/misc.json")),
    ("mm", include_str!("../../paths_v2/289/mm.json")),
    ("mortton", include_str!("../../paths_v2/289/mortton.json")),
    ("murder", include_str!("../../paths_v2/289/murder.json")),
    ("priest", include_str!("../../paths_v2/289/priest.json")),
    (
        "priestperil",
        include_str!("../../paths_v2/289/priestperil.json"),
    ),
    ("prince", include_str!("../../paths_v2/289/prince.json")),
    ("regicide", include_str!("../../paths_v2/289/regicide.json")),
    (
        "romeojuliet",
        include_str!("../../paths_v2/289/romeojuliet.json"),
    ),
    (
        "routequest",
        include_str!("../../paths_v2/289/routequest.json"),
    ),
    (
        "runemysteries",
        include_str!("../../paths_v2/289/runemysteries.json"),
    ),
    (
        "scorpcatcher",
        include_str!("../../paths_v2/289/scorpcatcher.json"),
    ),
    ("seaslug", include_str!("../../paths_v2/289/seaslug.json")),
    ("sheep", include_str!("../../paths_v2/289/sheep.json")),
    (
        "sheepherder",
        include_str!("../../paths_v2/289/sheepherder.json"),
    ),
    ("squire", include_str!("../../paths_v2/289/squire.json")),
    ("tbwt", include_str!("../../paths_v2/289/tbwt.json")),
    ("totem", include_str!("../../paths_v2/289/totem.json")),
    ("tree", include_str!("../../paths_v2/289/tree.json")),
    ("troll", include_str!("../../paths_v2/289/troll.json")),
    (
        "troll_love",
        include_str!("../../paths_v2/289/troll_love.json"),
    ),
    ("upass", include_str!("../../paths_v2/289/upass.json")),
    ("vampire", include_str!("../../paths_v2/289/vampire.json")),
    ("viking", include_str!("../../paths_v2/289/viking.json")),
    (
        "waterfall",
        include_str!("../../paths_v2/289/waterfall.json"),
    ),
    ("zanaris", include_str!("../../paths_v2/289/zanaris.json")),
    (
        "zombiequeen",
        include_str!("../../paths_v2/289/zombiequeen.json"),
    ),
];

static PARSED_289: LazyLock<BTreeMap<String, Arc<QuestDoc>>> = LazyLock::new(|| {
    let mut map = BTreeMap::new();
    for &(id, raw) in BUNDLED_289 {
        let mut doc: QuestDoc = serde_json::from_str(raw)
            .unwrap_or_else(|err| panic!("invalid bundled quester_v2 doc `{id}`: {err}"));
        super::exec_repeat::expand_doc_macros(&mut doc)
            .unwrap_or_else(|err| panic!("invalid macros in bundled quester_v2 doc `{id}`: {err}"));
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

/// One row per bundled Quester v2 quest for `api.questPaths()`.
pub fn released_paths() -> &'static [crate::api_progress::QuestPathRow] {
    static ROWS: LazyLock<Vec<crate::api_progress::QuestPathRow>> = LazyLock::new(build_path_rows);
    &ROWS
}

fn build_path_rows() -> Vec<crate::api_progress::QuestPathRow> {
    PARSED_289
        .values()
        .map(|doc| path_row_for_doc(doc))
        .collect()
}

fn path_row_for_doc(doc: &QuestDoc) -> crate::api_progress::QuestPathRow {
    let mut stages: Vec<Arc<str>> = doc
        .sequences
        .iter()
        .map(|seq| Arc::from(seq.stage.to_string()))
        .collect();
    stages.push(Arc::from("complete"));
    crate::api_progress::QuestPathRow {
        id: Arc::from(doc.id.as_str()),
        display: Arc::from(doc.display.as_str()),
        journal: doc
            .sequences
            .iter()
            .any(|seq| !seq.journal_markers.is_empty()),
        draft: false,
        stages: stages.into(),
    }
}

/// Return the static bundled quest key matching `id`, if known.
pub(super) fn static_quest_id(id: &str) -> Option<&'static str> {
    let key = id.trim();
    BUNDLED_289
        .iter()
        .map(|&(name, _)| name)
        .find(|name| name.eq_ignore_ascii_case(key))
}

/// Load a quest document from `folder/<id>.json` if present, otherwise bundled.
pub fn load_quest(id: &str, folder: Option<&Path>) -> Result<Arc<QuestDoc>, String> {
    if let Some(dir) = folder {
        let path = dir.join(format!("{id}.json"));
        if path.is_file() {
            let text = std::fs::read_to_string(&path)
                .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
            let mut doc: QuestDoc = serde_json::from_str(&text)
                .map_err(|err| format!("invalid {}: {err}", path.display()))?;
            super::exec_repeat::expand_doc_macros(&mut doc)
                .map_err(|err| format!("invalid macros in {}: {err}", path.display()))?;
            return Ok(Arc::new(doc));
        }
    }
    bundled_quest(id).ok_or_else(|| format!("unknown v2 quest `{id}`"))
}
