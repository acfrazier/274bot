//! The checked-in `QuestDoc` JSON Schema and the bundled guide directory stay in sync.

use script::quester::registry::bundled_quest_list;
use script::quester::schema::{path_schema_path, render_path_schema};
use std::collections::BTreeSet;
use std::path::Path;

#[test]
fn path_schema_matches_generator() {
    let path = path_schema_path();
    let checked_in = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    assert!(
        checked_in == render_path_schema(),
        "{} is stale; run `cargo run -p script --features path-schema --example regen_path_schema`",
        path.display()
    );
}

#[test]
fn every_guide_file_is_bundled() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("paths/289");
    let on_disk: BTreeSet<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("read {}: {error}", dir.display()))
        .map(|entry| entry.expect("dir entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .map(|path| {
            path.file_stem()
                .expect("file stem")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    let bundled: BTreeSet<String> = bundled_quest_list().into_iter().map(|(id, _)| id).collect();
    assert_eq!(
        on_disk, bundled,
        "paths/289/*.json and BUNDLED_289 in quester/registry.rs differ"
    );
}
