//! Bundled Path documents: the release indexes and Path bytes compiled into
//! the binary, for revision 289 and the revision 377 release.

use super::*;

pub(in super::super) fn bundled_path_for(
    revision: ClientRevision,
    id: &str,
) -> Option<&'static [u8]> {
    if revision != ClientRevision::R377 {
        return bundled_path(id);
    }
    if !bundled_377_row_present(id) {
        return None;
    }
    bundled_377_bytes(id)
}

fn bundled_377_row_present(id: &str) -> bool {
    BUNDLED_377_INDEX.paths.iter().any(|row| {
        row.id == id && row.unavailable.is_none() && json_file_stem(row.file.as_deref()) == Some(id)
    })
}

/// The stem of a `<id>.json` file name, when the name has that suffix.
fn json_file_stem(file: Option<&str>) -> Option<&str> {
    file?.strip_suffix(".json")
}

const BUNDLED_377_PATHS: &[(&str, &[u8])] = &[
    (
        "cook",
        include_bytes!("../../../paths/377/cook.json").as_slice(),
    ),
    (
        "imp",
        include_bytes!("../../../paths/377/imp.json").as_slice(),
    ),
    (
        "doric",
        include_bytes!("../../../paths/377/doric.json").as_slice(),
    ),
    (
        "sheep",
        include_bytes!("../../../paths/377/sheep.json").as_slice(),
    ),
    (
        "runemysteries",
        include_bytes!("../../../paths/377/runemysteries.json").as_slice(),
    ),
    (
        "romeojuliet",
        include_bytes!("../../../paths/377/romeojuliet.json").as_slice(),
    ),
    (
        "hetty",
        include_bytes!("../../../paths/377/hetty.json").as_slice(),
    ),
    (
        "gobdip",
        include_bytes!("../../../paths/377/gobdip.json").as_slice(),
    ),
    (
        "vampire",
        include_bytes!("../../../paths/377/vampire.json").as_slice(),
    ),
    (
        "demon",
        include_bytes!("../../../paths/377/demon.json").as_slice(),
    ),
    (
        "squire",
        include_bytes!("../../../paths/377/squire.json").as_slice(),
    ),
];

fn bundled_377_bytes(id: &str) -> Option<&'static [u8]> {
    BUNDLED_377_PATHS
        .iter()
        .find(|(name, _)| *name == id)
        .map(|(_, bytes)| *bytes)
}

pub(super) fn bundled_for_revision(revision: i32) -> PathRegistry {
    if revision != 377 {
        return PathRegistry::Bundled;
    }
    static BUNDLE: LazyLock<Arc<FolderPaths>> = LazyLock::new(|| Arc::new(bundled_377_folder()));
    PathRegistry::Folder(Arc::clone(&BUNDLE))
}

fn bundled_377_folder() -> FolderPaths {
    FolderPaths {
        base_revision: ClientRevision::R377,
        index: BUNDLED_377_INDEX.clone(),
        documents: HashMap::new(),
        rows: BUNDLED_377_INDEX
            .paths
            .iter()
            .map(|entry| bundled_row_for(ClientRevision::R377, entry))
            .collect(),
        diagnostics: Vec::new(),
        report: None,
    }
}

pub fn bundled_path(id: &str) -> Option<&'static [u8]> {
    bundled_in(&BUNDLED_INDEX, id)
        .then(|| compile::path_bytes(id))
        .flatten()
}

pub(super) fn bundled_in(index: &ReleaseIndex, id: &str) -> bool {
    index.schema == 1
        && index.paths.iter().any(|row| {
            row.id == id
                && row.unavailable.is_none()
                && json_file_stem(row.file.as_deref()) == Some(id)
                && compile::path_bytes(id).is_some()
        })
}
