//! Unit tests for the sibling-graph preparation walk.

use super::*;

/// A scratch catalog tree under the process temp directory. Returns
/// `(root, card_path)`; the test removes `root` when done.
fn scratch_tree(name: &str) -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "274bot-sibling-graph-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let card_dir = root.join("src/bot/scripts/Card");
    std::fs::create_dir_all(&card_dir).expect("create card dir");
    std::fs::create_dir_all(root.join("src/bot/data")).expect("create data dir");
    let card_path = card_dir.join("Card.ts");
    (root, card_path)
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).expect("write test source");
}

fn drive(mut work: PreparationSiblingWork) -> Vec<PreparationSibling> {
    loop {
        match work.step() {
            Ok(true) => {}
            Ok(false) => break,
            Err(error) => panic!("sibling work: {error}"),
        }
    }
    work.finish()
}

/// (a) A shared module reached through two import forms — the card's
/// curated `../../data/X.js` and a data module's own `./X.js` — emits
/// exactly one node, so its URL never carries two sources.
#[test]
fn shared_module_reached_by_two_import_forms_emits_once() {
    let (root, card_path) = scratch_tree("shared");
    write(
        &card_path,
        "import { locations } from '../../data/fishingLocations.js';\n\
         import { ranges } from '../../data/cookingRanges.js';\n\
         export default class Card {}\n",
    );
    write(
        &root.join("src/bot/data/fishingLocations.ts"),
        "import { ranges } from './cookingRanges.js';\n\
         export const locations = ranges;\n",
    );
    write(
        &root.join("src/bot/data/cookingRanges.ts"),
        "export const ranges = { alpha: 1, beta: 2 };\n",
    );

    let origin = std::fs::read_to_string(&card_path).expect("read card");
    let nodes = drive(
        PreparationSiblingWork::new(&card_path, &origin, MAX_PREPARATION_SOURCE_BYTES)
            .expect("work"),
    );

    let cooking: Vec<&PreparationSibling> = nodes
        .iter()
        .filter(|(_, url, _, _)| url == "/rs2b0t/bot/data/cookingRanges.js")
        .collect();
    assert_eq!(
        cooking.len(),
        1,
        "cookingRanges must emit once, got {nodes:#?}"
    );
    assert_eq!(
        cooking[0].2,
        root.join("src/bot/data/cookingRanges.ts")
            .canonicalize()
            .expect("canonical cookingRanges")
    );
    assert_eq!(
        nodes
            .iter()
            .filter(|(_, url, _, _)| url == "/rs2b0t/bot/data/fishingLocations.js")
            .count(),
        1,
        "fishingLocations must emit once, got {nodes:#?}"
    );
    assert_eq!(
        nodes.len(),
        2,
        "only the two data modules emit, got {nodes:#?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// (b) A card's own same-dir `./foo.js` shadows a same-named file in a
/// data folder: the card-folder copy wins even once a data module's
/// folder is known to the graph.
#[test]
fn card_own_folder_shadows_data_folder_sibling() {
    let (root, card_path) = scratch_tree("shadow");
    write(
        &card_path,
        "import { curated } from '../../data/cookingRanges.js';\n\
         import { own } from './own.js';\n\
         export default class Card {}\n",
    );
    write(
        &root.join("src/bot/data/cookingRanges.ts"),
        "export const curated = 1;\n",
    );
    write(
        &card_path.with_file_name("own.js"),
        "export const own = 'card';\n",
    );
    write(
        &root.join("src/bot/data/own.js"),
        "export const own = 'data';\n",
    );

    let origin = std::fs::read_to_string(&card_path).expect("read card");
    let nodes = drive(
        PreparationSiblingWork::new(&card_path, &origin, MAX_PREPARATION_SOURCE_BYTES)
            .expect("work"),
    );

    let own: Vec<&PreparationSibling> = nodes
        .iter()
        .filter(|(_, url, _, _)| url == "/rs2b0t/bot/scripts/bot/own.js")
        .collect();
    assert_eq!(own.len(), 1, "own.js must emit once, got {nodes:#?}");
    assert_eq!(
        own[0].2,
        card_path
            .with_file_name("own.js")
            .canonicalize()
            .expect("canonical own"),
        "the card folder's own.js must win over the data folder's"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// (c) A data module's own `./own.js` resolves inside the data folder even when
/// the card also has a same-named `./own.js`: both emit under their own URLs
/// with no cross-folder hijacking or specifier collision.
#[test]
fn data_module_relative_import_stays_in_data_folder() {
    let (root, card_path) = scratch_tree("data-rel");
    write(
        &card_path,
        "import { locations } from '../../data/fishingLocations.js';\n\
         import { own } from './own.js';\n\
         export default class Card {}\n",
    );
    write(
        &root.join("src/bot/data/fishingLocations.ts"),
        "import { own } from './own.js';\n\
         export const locations = own;\n",
    );
    write(
        &card_path.with_file_name("own.js"),
        "export const own = 'card';\n",
    );
    write(
        &root.join("src/bot/data/own.js"),
        "export const own = 'data';\n",
    );

    let origin = std::fs::read_to_string(&card_path).expect("read card");
    let nodes = drive(
        PreparationSiblingWork::new(&card_path, &origin, MAX_PREPARATION_SOURCE_BYTES)
            .expect("work"),
    );

    let card_own: Vec<&PreparationSibling> = nodes
        .iter()
        .filter(|(_, url, _, _)| url == "/rs2b0t/bot/scripts/bot/own.js")
        .collect();
    let data_own: Vec<&PreparationSibling> = nodes
        .iter()
        .filter(|(_, url, _, _)| url == "/rs2b0t/bot/data/own.js")
        .collect();
    assert_eq!(card_own.len(), 1, "card own.js must emit: {nodes:#?}");
    assert_eq!(card_own[0].3, "export const own = 'card';\n");
    assert_eq!(data_own.len(), 1, "data own.js must emit: {nodes:#?}");
    assert_eq!(data_own[0].3, "export const own = 'data';\n");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cross_folder_sibling_resolves_its_own_relative_and_aliases_card_sibling() {
    let (root, card_path) = scratch_tree("cross-folder");
    let other_dir = root.join("src/bot/scripts/Other");
    std::fs::create_dir_all(&other_dir).expect("create other dir");
    write(
        &card_path,
        "import { shared } from './shared.js';\n\
         import { helper } from '../Other/helper.js';\n\
         export default class Card {}\n",
    );
    write(
        &card_path.with_file_name("shared.ts"),
        "export const shared = 1;\n",
    );
    write(
        &other_dir.join("helper.ts"),
        "import { leaf } from './leaf.js';\n\
         import { shared } from '../Card/shared.js';\n\
         export const helper = leaf + shared;\n",
    );
    write(&other_dir.join("leaf.ts"), "export const leaf = 2;\n");

    let origin = std::fs::read_to_string(&card_path).expect("read card");
    let nodes = drive(
        PreparationSiblingWork::new(&card_path, &origin, MAX_PREPARATION_SOURCE_BYTES)
            .expect("work"),
    );

    assert!(nodes
        .iter()
        .any(|(_, url, _, _)| url == "/rs2b0t/bot/scripts/Other/leaf.js"));
    let card_url = "/rs2b0t/bot/scripts/bot/shared.js";
    let cross_url = "/rs2b0t/bot/scripts/Card/shared.js";
    let card_node = nodes
        .iter()
        .find(|(_, url, _, _)| url == card_url)
        .expect("card-relative shared.js emits");
    let cross_node = nodes
        .iter()
        .find(|(_, url, _, _)| url == cross_url)
        .expect("cross-folder back-import emits");
    let expected_source = "export const shared = 1;\n";
    let one_is_source_other_aliases = (card_node.3 == expected_source
        && cross_node.3 == format!("export * from '{card_url}';\n"))
        || (cross_node.3 == expected_source
            && card_node.3 == format!("export * from '{cross_url}';\n"));
    assert!(
        one_is_source_other_aliases,
        "expected one primary module and one re-export alias, got card={:?}, cross={:?}",
        card_node.3, cross_node.3
    );

    let _ = std::fs::remove_dir_all(&root);
}
